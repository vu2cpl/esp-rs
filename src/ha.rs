//! Home Assistant link for the HA pages: reads the pages and their entities
//! from HA labels and acts on them over HA's REST API.
//!
//! - Pages: every HA label named `Dial: <page>` is one page, holding the
//!   entities that carry the label. Pages and entities come in alphabetical
//!   order. The operator edits them in HA; nothing is listed on the dial.
//! - State: one `POST /api/template` renders [`TEMPLATE`] (src/ha_pages.j2),
//!   which returns every page and entity as `|`-separated lines (about 1 KB).
//!   Template rendering needs an **admin** user's token: a 401 there with a
//!   working `/api/` shows as [`HaLink::NotAdmin`].
//! - Action: `POST /api/services/<domain>/<service>`.
//!
//! Polls every 3 s while an HA page is on screen, every 30 s otherwise, and
//! straight after an action. Plain HTTP, `Connection: close`, one request per
//! connection: HA is on the LAN (<ha-host>:8123).
//!
//! Like [`crate::radio`], the UI never talks to the link: it reads
//! [`snapshot`], sends [`Cmd`]s into [`CMDS`] (brightness through [`DIM`],
//! which keeps only the latest), and redraws on `radio::CHANGED`.

use core::{
    cell::RefCell,
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_futures::select::{Either, Either3, select, select3};
use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack, tcp::TcpSocket};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Timer, with_timeout};
use embedded_io_async::Write;
use heapless::{String, Vec};

use crate::{radio, settings::Settings};

/// Most pages (`Dial: ...` labels) and entities over all pages.
pub const PAGES_MAX: usize = 6;
pub const ENT_MAX: usize = 24;

/// The template the dial asks HA to render (see the module docs).
const TEMPLATE: &str = include_str!("ha_pages.j2");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HaLink {
    /// No HA address on the settings page.
    Off,
    Connecting,
    Up,
    /// HA answered 401: the token is wrong or was revoked.
    BadToken,
    /// The token works but its user is not an admin (template refused).
    NotAdmin,
    /// Can't reach HA (or it didn't answer).
    Down,
}

/// What the dial does with an entity, from its domain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// on/off: tap toggles.
    Toggle,
    /// scene / script: tap runs it.
    Run,
    /// button: tap presses it.
    Press,
    /// input_number: tap to edit, the knob sets the value, tap sends it.
    Number,
    /// sensors and anything else: shown, not touched.
    ReadOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct Num {
    pub min: i32,
    pub max: i32,
    pub step: i32,
    /// A `script.<x>_go` exists for this `input_number.<x>_target`: sending
    /// the value also runs it (the rotator's GO).
    pub go: bool,
}

#[derive(Clone, Debug)]
pub struct Entity {
    pub id: String<64>,
    /// HA's name, without a "Shack " prefix and a "(...)" tail.
    pub name: String<32>,
    /// HA's state ("on", "off", "21.5", "unavailable"...).
    pub state: String<16>,
    pub unit: String<8>,
    pub kind: Kind,
    /// A tap must be confirmed with a second tap (everything that acts except
    /// lights, input_booleans, fans and media players).
    pub confirm: bool,
    /// Dimmable lights: HA's brightness, 0..=255 (0 while off).
    pub level: Option<u8>,
    pub num: Option<Num>,
}

impl Entity {
    pub fn is_on(&self) -> bool {
        matches!(self.state.as_str(), "on" | "open" | "playing" | "home" | "unlocked")
    }

    pub fn unavailable(&self) -> bool {
        matches!(self.state.as_str(), "unavailable" | "unknown" | "")
    }

    /// The state as a whole number ("315.0" -> 315).
    pub fn value(&self) -> Option<i32> {
        self.state.parse::<f32>().ok().map(|v| libm::roundf(v) as i32)
    }
}

#[derive(Clone, Debug)]
pub struct HaPage {
    pub name: String<16>,
    /// The page's entities are `entities[start..start + len]`.
    pub start: u8,
    pub len: u8,
}

#[derive(Clone, Debug)]
pub struct HaState {
    pub link: HaLink,
    pub pages: Vec<HaPage, PAGES_MAX>,
    pub entities: Vec<Entity, ENT_MAX>,
}

impl HaState {
    const fn new() -> Self {
        Self { link: HaLink::Off, pages: Vec::new(), entities: Vec::new() }
    }

    pub fn page(&self, p: usize) -> &[Entity] {
        match self.pages.get(p) {
            Some(pg) => {
                let a = (pg.start as usize).min(self.entities.len());
                let b = (a + pg.len as usize).min(self.entities.len());
                &self.entities[a..b]
            }
            None => &[],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    /// Toggle, run or press, by kind.
    Tap,
    /// input_number: set this value (and run its GO script).
    Set(i32),
}

#[derive(Clone, Debug)]
pub struct Cmd {
    pub id: String<64>,
    pub op: Op,
}

static STATE: Mutex<CriticalSectionRawMutex, RefCell<HaState>> = Mutex::new(RefCell::new(HaState::new()));
/// Actions from the UI, by entity id (not index: the list may change).
pub static CMDS: Channel<CriticalSectionRawMutex, Cmd, 4> = Channel::new();
/// Light brightness from the knob, in percent; only the latest is sent.
pub static DIM: Signal<CriticalSectionRawMutex, (String<64>, u8)> = Signal::new();
/// The UI fires this when an HA page opens: poll now.
pub static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The UI sets this while an HA page is on screen (faster polling).
pub static VISIBLE: AtomicBool = AtomicBool::new(false);

pub fn snapshot() -> HaState {
    STATE.lock(|s| s.borrow().clone())
}

fn update(f: impl FnOnce(&mut HaState)) {
    STATE.lock(|s| f(&mut s.borrow_mut()));
    radio::CHANGED.signal(());
}

fn kind_of(domain: &str) -> (Kind, bool) {
    match domain {
        // One tap, no confirm: harmless to get wrong.
        "light" | "input_boolean" | "fan" | "media_player" => (Kind::Toggle, false),
        // Confirm: these switch shack power or move things.
        "switch" | "automation" | "siren" | "humidifier" | "cover" => (Kind::Toggle, true),
        "scene" | "script" => (Kind::Run, true),
        "button" | "input_button" => (Kind::Press, true),
        "input_number" => (Kind::Number, false),
        _ => (Kind::ReadOnly, false),
    }
}

/// Copy text the screen fonts can draw (ASCII only), trimmed.
fn ascii<const N: usize>(v: &str) -> String<N> {
    let mut out: String<N> = String::new();
    for c in v.trim().chars() {
        let c = match c {
            // "27 °C" -> "27 C", "313 °" -> "313": the font has no degree sign.
            '°' => continue,
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => '-',
        };
        if out.push(c).is_err() {
            break;
        }
    }
    let t = out.trim_end().len();
    out.truncate(t);
    out
}

/// Parse the template's output: `P|<page>` starts a page, then
/// `E|<id>|<name>|<state>|<unit>|<extra>` per entity. `extra` is the
/// brightness of a dimmable light, or `min,max,step,go` of an input_number.
fn parse(body: &str, st: &mut HaState) {
    st.pages.clear();
    st.entities.clear();
    for line in body.lines() {
        let mut f = line.split('|');
        match f.next() {
            Some("P") => {
                let name = ascii(f.next().unwrap_or(""));
                let start = st.entities.len() as u8;
                if st.pages.push(HaPage { name, start, len: 0 }).is_err() {
                    break;
                }
            }
            Some("E") => {
                let Some(page) = st.pages.last_mut() else { continue };
                let id = f.next().unwrap_or("");
                let mut name: String<32> = ascii(f.next().unwrap_or(id));
                // "rotator target" -> "Rotator target" once the prefix is gone.
                if let Some(c) = name.chars().next()
                    && c.is_ascii_lowercase()
                {
                    let rest: String<32> = ascii(&name[1..]);
                    name.clear();
                    let _ = name.push(c.to_ascii_uppercase());
                    let _ = name.push_str(&rest);
                }
                let state = ascii(f.next().unwrap_or(""));
                let unit = ascii(f.next().unwrap_or(""));
                let extra = f.next().unwrap_or("");
                let domain = id.split('.').next().unwrap_or("");
                let (kind, confirm) = kind_of(domain);
                let level = if domain == "light" { extra.parse::<u8>().ok() } else { None };
                let num = if kind == Kind::Number {
                    let mut n = extra.split(',').map(|v| v.parse::<i32>().unwrap_or(0));
                    let (min, max, step, go) =
                        (n.next().unwrap_or(0), n.next().unwrap_or(100), n.next().unwrap_or(1), n.next() == Some(1));
                    Some(Num { min, max: max.max(min), step: step.max(1), go })
                } else {
                    None
                };
                let e = Entity { id: ascii(id), name, state, unit, kind, confirm, level, num };
                if st.entities.push(e).is_err() {
                    break;
                }
                page.len += 1;
            }
            _ => {}
        }
    }
}

/// `{"template": "<TEMPLATE>"}` with the JSON escapes.
fn template_body() -> String<1536> {
    let mut b: String<1536> = String::new();
    let _ = b.push_str("{\"template\":\"");
    for c in TEMPLATE.chars() {
        match c {
            '"' => drop(b.push_str("\\\"")),
            '\\' => drop(b.push_str("\\\\")),
            '\n' => drop(b.push_str("\\n")),
            c => drop(b.push(c)),
        }
    }
    let _ = b.push_str("\"}");
    b
}

pub async fn run(stack: Stack<'static>, st: Settings) -> ! {
    let Ok(ip) = st.ha_host.parse::<Ipv4Address>() else {
        if !st.ha_host.is_empty() {
            log::warn!("ha: '{}' is not an IPv4 address", st.ha_host);
        }
        update(|s| s.link = HaLink::Off);
        loop {
            Timer::after(Duration::from_secs(3600)).await;
        }
    };
    if st.ha_token.is_empty() {
        update(|s| s.link = HaLink::BadToken);
    } else {
        update(|s| s.link = HaLink::Connecting);
    }
    let ha = Ha { stack, ep: IpEndpoint::new(IpAddress::Ipv4(ip), st.ha_port), token: &st.ha_token, body: template_body() };

    loop {
        stack.wait_config_up().await;
        if !st.ha_token.is_empty() {
            ha.poll().await;
        }
        let wait = if VISIBLE.load(Ordering::Relaxed) { 3 } else { 30 };
        let idle = select(WAKE.wait(), Timer::after(Duration::from_secs(wait)));
        match select3(CMDS.receive(), DIM.wait(), idle).await {
            Either3::First(cmd) => {
                ha.act(&cmd).await;
                // Let HA (and the device) settle, then read the real state back.
                Timer::after(Duration::from_millis(400)).await;
            }
            Either3::Second(mut d) => {
                // Send each new level while the knob turns; read back once it
                // has been still for a second.
                loop {
                    ha.dim(&d.0, d.1).await;
                    match select(DIM.wait(), Timer::after(Duration::from_secs(1))).await {
                        Either::First(n) => d = n,
                        Either::Second(_) => break,
                    }
                }
            }
            Either3::Third(_) => {}
        }
    }
}

struct Ha<'a> {
    stack: Stack<'static>,
    ep: IpEndpoint,
    token: &'a str,
    body: String<1536>,
}

#[derive(Debug)]
enum Fail {
    Connect,
    /// Where it failed: write, read, utf8, status line or headers.
    Io(&'static str),
    Status(u16),
}

impl Ha<'_> {
    async fn poll(&self) {
        let mut buf = [0u8; 4096];
        let link = match self.request("POST", "/api/template", &self.body, &mut buf).await {
            Ok(body) => {
                STATE.lock(|s| parse(body, &mut s.borrow_mut()));
                HaLink::Up
            }
            Err(Fail::Status(401 | 403)) => {
                // Bad token, or a good one whose user isn't an admin.
                let mut b = [0u8; 512];
                match self.request("GET", "/api/", "", &mut b).await {
                    Ok(_) => HaLink::NotAdmin,
                    _ => HaLink::BadToken,
                }
            }
            Err(e) => {
                // Seen on 2026-11-25 for a while with an admin token: the
                // connection reset before any reply (cause not found; it
                // cleared by itself). Not a token problem, so just "Down".
                log::warn!("ha: template: {e:?}");
                HaLink::Down
            }
        };
        if link != HaLink::Up {
            log::warn!("ha: link {link:?}");
        }
        update(|s| s.link = link);
    }

    async fn service(&self, domain: &str, service: &str, body: &str) {
        let mut path: String<64> = String::new();
        let _ = write!(path, "/api/services/{domain}/{service}");
        log::info!("ha: {domain}.{service} {body}");
        let mut buf = [0u8; 2048];
        if let Err(err) = self.request("POST", &path, body, &mut buf).await {
            log::warn!("ha: {domain}.{service}: {err:?}");
        }
    }

    async fn act(&self, cmd: &Cmd) {
        let id = cmd.id.as_str();
        let domain = id.split('.').next().unwrap_or("");
        let found = STATE.lock(|s| s.borrow().entities.iter().find(|e| e.id == cmd.id).cloned());
        let kind = found.as_ref().map(|e| e.kind).unwrap_or(kind_of(domain).0);
        let mut body: String<160> = String::new();
        match cmd.op {
            Op::Tap => {
                let service = match kind {
                    Kind::Toggle => "toggle",
                    Kind::Run => "turn_on",
                    Kind::Press => "press",
                    Kind::Number | Kind::ReadOnly => return,
                };
                if let Some(e) = found.as_ref()
                    && kind == Kind::Toggle
                    && !e.unavailable()
                {
                    // Show the new state at once; the read-back corrects it.
                    set_state(id, if e.is_on() { "off" } else { "on" });
                }
                let _ = write!(body, "{{\"entity_id\":\"{id}\"}}");
                self.service(domain, service, &body).await;
            }
            Op::Set(v) => {
                let mut s: String<16> = String::new();
                let _ = write!(s, "{v}");
                set_state(id, &s);
                let _ = write!(body, "{{\"entity_id\":\"{id}\",\"value\":{v}}}");
                self.service("input_number", "set_value", &body).await;
                if found.and_then(|e| e.num).is_some_and(|n| n.go) {
                    // input_number.rotator_target -> script.rotator_go
                    let obj = id.split_once('.').map(|(_, o)| o).unwrap_or("");
                    let base = obj.strip_suffix("_target").unwrap_or(obj);
                    body.clear();
                    let _ = write!(body, "{{\"entity_id\":\"script.{base}_go\",\"variables\":{{\"heading\":{v}}}}}");
                    self.service("script", "turn_on", &body).await;
                }
            }
        }
    }

    async fn dim(&self, id: &str, pct: u8) {
        let mut body: String<128> = String::new();
        if pct == 0 {
            let _ = write!(body, "{{\"entity_id\":\"{id}\"}}");
            self.service("light", "turn_off", &body).await;
        } else {
            let _ = write!(body, "{{\"entity_id\":\"{id}\",\"brightness_pct\":{pct}}}");
            self.service("light", "turn_on", &body).await;
        }
    }

    /// One HTTP/1.1 request on its own connection. Returns the body (what
    /// fits in `buf`).
    async fn request<'b>(&self, method: &str, path: &str, body: &str, buf: &'b mut [u8]) -> Result<&'b str, Fail> {
        let mut rx = [0u8; 2048];
        let mut tx = [0u8; 1536];
        let mut sock = TcpSocket::new(self.stack, &mut rx, &mut tx);
        sock.set_timeout(Some(Duration::from_secs(5)));
        let r = async {
            match with_timeout(Duration::from_secs(4), sock.connect(self.ep)).await {
                Ok(Ok(())) => {}
                _ => return Err(Fail::Connect),
            }
            let mut head: String<512> = String::new();
            let _ = write!(
                head,
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                self.ep,
                self.token,
                body.len()
            );
            sock.write_all(head.as_bytes()).await.map_err(|_| Fail::Io("write"))?;
            sock.write_all(body.as_bytes()).await.map_err(|_| Fail::Io("write"))?;
            sock.flush().await.map_err(|_| Fail::Io("flush"))?;
            let mut n = 0;
            loop {
                if n == buf.len() {
                    break;
                }
                match sock.read(&mut buf[n..]).await {
                    Ok(0) => break,
                    Ok(r) => n += r,
                    // Reset after part of the reply: use it only if it is whole
                    // (a cut template reply would hide the later pages).
                    Err(_) if n > 0 => {
                        if complete(&buf[..n]).is_none() {
                            return Err(Fail::Io("cut"));
                        }
                        break;
                    }
                    Err(_) => return Err(Fail::Io("read")),
                }
                // Stop once Content-Length bytes are in (don't wait for close).
                if let Some(end) = complete(&buf[..n]) {
                    n = end;
                    break;
                }
            }
            Ok(n)
        }
        .await;
        sock.close();
        let _ = with_timeout(Duration::from_millis(200), sock.flush()).await;
        sock.abort();
        let n = r?;
        let text = core::str::from_utf8(&buf[..n]).map_err(|_| Fail::Io("utf8"))?;
        let status: u16 = text.get(9..12).and_then(|s| s.parse().ok()).ok_or(Fail::Io("status"))?;
        if !(200..300).contains(&status) {
            return Err(Fail::Status(status));
        }
        let at = text.find("\r\n\r\n").ok_or(Fail::Io("headers"))? + 4;
        Ok(&text[at..])
    }
}

fn set_state(id: &str, v: &str) {
    update(|s| {
        if let Some(x) = s.entities.iter_mut().find(|e| e.id == id) {
            x.state.clear();
            let _ = x.state.push_str(v);
        }
    });
}

/// Length of the whole response once the headers and Content-Length bytes
/// of body have arrived.
fn complete(b: &[u8]) -> Option<usize> {
    let he = b.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let head = core::str::from_utf8(&b[..he]).ok()?;
    let len: usize = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
    })?;
    (b.len() >= he + len).then_some(he + len)
}
