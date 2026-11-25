//! Home Assistant link for the HA page: reads the configured entities over
//! HA's REST API and toggles / runs them.
//!
//! - State: `GET /api/states/<entity_id>` for each entity (a few hundred
//!   bytes each). One request per entity rather than `/api/template`, because
//!   template rendering needs an admin token and the per-entity reads work
//!   with any user's token.
//! - Action: `POST /api/services/<domain>/<service>` with `{"entity_id":...}`.
//!
//! Polls every 3 s while the HA page is on screen, every 30 s otherwise, and
//! straight after a tap. Plain HTTP, `Connection: close`, one request per
//! connection: HA is on the LAN (<ha-host>:8123).
//!
//! Like [`crate::radio`], the UI never talks to the link: it reads
//! [`snapshot`], sends an entity index into [`CMDS`], and redraws on
//! `radio::CHANGED`.

use core::{
    cell::RefCell,
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_futures::select::{Either, select};
use embassy_net::{IpAddress, IpEndpoint, Ipv4Address, Stack, tcp::TcpSocket};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Timer, with_timeout};
use embedded_io_async::Write;
use heapless::{String, Vec};

use crate::{radio, settings::HA_MAX, settings::Settings};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HaLink {
    /// No HA address on the settings page.
    Off,
    Connecting,
    Up,
    /// HA answered 401: the token is wrong or was revoked.
    BadToken,
    /// Can't reach HA (or it didn't answer).
    Down,
}

/// What a tap does to an entity, from its domain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// on/off: tap toggles.
    Toggle,
    /// scene / script: tap runs it.
    Run,
    /// button: tap presses it.
    Press,
    /// sensors and anything else: shown, not touched.
    ReadOnly,
}

#[derive(Clone, Debug)]
pub struct Entity {
    pub id: String<64>,
    /// The label from the settings page, else HA's friendly_name, else the id.
    pub name: String<32>,
    /// True when the name came from the settings page (don't overwrite it).
    pub fixed_name: bool,
    /// HA's state ("on", "off", "21.5", "unavailable"...); empty until read.
    pub state: String<16>,
    pub unit: String<8>,
    pub kind: Kind,
}

impl Entity {
    pub fn is_on(&self) -> bool {
        matches!(self.state.as_str(), "on" | "open" | "playing" | "home" | "unlocked")
    }

    pub fn unavailable(&self) -> bool {
        matches!(self.state.as_str(), "unavailable" | "unknown" | "")
    }
}

#[derive(Clone, Debug)]
pub struct HaState {
    pub link: HaLink,
    pub entities: Vec<Entity, HA_MAX>,
}

impl HaState {
    const fn new() -> Self {
        Self { link: HaLink::Off, entities: Vec::new() }
    }
}

static STATE: Mutex<CriticalSectionRawMutex, RefCell<HaState>> = Mutex::new(RefCell::new(HaState::new()));
/// Index into `entities` of the one the operator tapped.
pub static CMDS: Channel<CriticalSectionRawMutex, u8, 4> = Channel::new();
/// The UI fires this when the HA page opens: poll now.
pub static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The UI sets this while the HA page is on screen (faster polling).
pub static VISIBLE: AtomicBool = AtomicBool::new(false);

pub fn snapshot() -> HaState {
    STATE.lock(|s| s.borrow().clone())
}

fn update(f: impl FnOnce(&mut HaState)) {
    STATE.lock(|s| f(&mut s.borrow_mut()));
    radio::CHANGED.signal(());
}

fn kind_of(domain: &str) -> Kind {
    match domain {
        "light" | "switch" | "input_boolean" | "fan" | "automation" | "siren" | "humidifier" | "cover"
        | "media_player" => Kind::Toggle,
        "scene" | "script" => Kind::Run,
        "button" | "input_button" => Kind::Press,
        _ => Kind::ReadOnly,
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
    out
}

/// The entity list from the settings (`id` or `id=Label`, comma-separated).
fn parse_list(list: &str) -> Vec<Entity, HA_MAX> {
    let mut v = Vec::new();
    for item in list.split(',').filter(|i| !i.is_empty()) {
        let (id, label) = item.split_once('=').unwrap_or((item, ""));
        let domain = id.split('.').next().unwrap_or("");
        let fixed = !label.is_empty();
        let e = Entity {
            id: ascii(id),
            name: ascii(if fixed { label } else { id.split('.').nth(1).unwrap_or(id) }),
            fixed_name: fixed,
            state: String::new(),
            unit: String::new(),
            kind: kind_of(domain),
        };
        if v.push(e).is_err() {
            break;
        }
    }
    v
}

pub async fn run(stack: Stack<'static>, st: Settings) -> ! {
    update(|s| s.entities = parse_list(&st.ha_entities));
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
    let ha = Ha { stack, ep: IpEndpoint::new(IpAddress::Ipv4(ip), st.ha_port), token: &st.ha_token };

    loop {
        stack.wait_config_up().await;
        if !st.ha_token.is_empty() {
            ha.poll_all().await;
        }
        let wait = if VISIBLE.load(Ordering::Relaxed) { 3 } else { 30 };
        let idle = select(WAKE.wait(), Timer::after(Duration::from_secs(wait)));
        if let Either::First(idx) = select(CMDS.receive(), idle).await {
            ha.act(idx as usize).await;
            // Let HA (and the device) settle, then read the real state back.
            Timer::after(Duration::from_millis(400)).await;
        }
    }
}

struct Ha<'a> {
    stack: Stack<'static>,
    ep: IpEndpoint,
    token: &'a str,
}

#[derive(Debug)]
enum Fail {
    Connect,
    Io,
    Status(u16),
}

impl Ha<'_> {
    async fn poll_all(&self) {
        let n = STATE.lock(|s| s.borrow().entities.len());
        if n == 0 {
            // No entities yet: still check the address and token, so the
            // title says whether the link works ("API running." on 200).
            let mut buf = [0u8; 512];
            let link = match self.request("GET", "/api/", "", &mut buf).await {
                Ok(_) => HaLink::Up,
                Err(Fail::Status(401)) => HaLink::BadToken,
                Err(e) => {
                    log::warn!("ha: /api/: {e:?}");
                    HaLink::Down
                }
            };
            log::debug!("ha: no entities; link {link:?}");
            update(|s| s.link = link);
            return;
        }
        let mut any_ok = false;
        for i in 0..n {
            let Some(id) = STATE.lock(|s| s.borrow().entities.get(i).map(|e| e.id.clone())) else { break };
            let mut path: String<96> = String::new();
            let _ = write!(path, "/api/states/{id}");
            let mut buf = [0u8; 4096];
            match self.request("GET", &path, "", &mut buf).await {
                Ok(body) => {
                    any_ok = true;
                    let state: String<16> = json_str(body, "state").map(|v| ascii(&v)).unwrap_or_default();
                    let name: Option<String<32>> = json_str(body, "friendly_name").map(|v| ascii(&v));
                    let unit: String<8> = json_str(body, "unit_of_measurement").map(|v| ascii(&v)).unwrap_or_default();
                    update(|s| {
                        if let Some(e) = s.entities.get_mut(i) {
                            e.state = state;
                            e.unit = unit;
                            if let (false, Some(n)) = (e.fixed_name, name) {
                                e.name = n;
                            }
                        }
                        s.link = HaLink::Up;
                    });
                }
                Err(Fail::Status(401)) => {
                    log::warn!("ha: 401, token refused");
                    update(|s| s.link = HaLink::BadToken);
                    return;
                }
                Err(Fail::Status(404)) => {
                    any_ok = true;
                    log::warn!("ha: {id} not found");
                    update(|s| {
                        if let Some(e) = s.entities.get_mut(i) {
                            e.state.clear();
                            let _ = e.state.push_str("not found");
                        }
                    });
                }
                Err(e) => {
                    log::warn!("ha: {id}: {e:?}");
                    // HA unreachable: stop this round, don't wait out every timeout.
                    if matches!(e, Fail::Connect) {
                        break;
                    }
                }
            }
        }
        if !any_ok {
            update(|s| s.link = HaLink::Down);
        }
    }

    async fn act(&self, idx: usize) {
        let Some(e) = STATE.lock(|s| s.borrow().entities.get(idx).cloned()) else { return };
        let domain = e.id.split('.').next().unwrap_or("");
        let service = match e.kind {
            Kind::Toggle => "toggle",
            Kind::Run => "turn_on",
            Kind::Press => "press",
            Kind::ReadOnly => return,
        };
        let mut path: String<64> = String::new();
        let _ = write!(path, "/api/services/{domain}/{service}");
        let mut body: String<96> = String::new();
        let _ = write!(body, "{{\"entity_id\":\"{}\"}}", e.id);
        log::info!("ha: {service} {}", e.id);
        if e.kind == Kind::Toggle && !e.unavailable() {
            // Show the new state at once; the read-back corrects it if needed.
            let flipped = if e.is_on() { "off" } else { "on" };
            update(|s| {
                if let Some(x) = s.entities.get_mut(idx) {
                    x.state.clear();
                    let _ = x.state.push_str(flipped);
                }
            });
        }
        let mut buf = [0u8; 2048];
        if let Err(err) = self.request("POST", &path, &body, &mut buf).await {
            log::warn!("ha: {service} {}: {err:?}", e.id);
        }
    }

    /// One HTTP/1.1 request on its own connection. Returns the body (what
    /// fits in `buf`; a state is well under 4 KB).
    async fn request<'b>(&self, method: &str, path: &str, body: &str, buf: &'b mut [u8]) -> Result<&'b str, Fail> {
        let mut rx = [0u8; 2048];
        let mut tx = [0u8; 1024];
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
            sock.write_all(head.as_bytes()).await.map_err(|_| Fail::Io)?;
            sock.write_all(body.as_bytes()).await.map_err(|_| Fail::Io)?;
            sock.flush().await.map_err(|_| Fail::Io)?;
            let mut n = 0;
            loop {
                if n == buf.len() {
                    break;
                }
                match sock.read(&mut buf[n..]).await {
                    Ok(0) => break,
                    Ok(r) => n += r,
                    Err(_) if n > 0 => break,
                    Err(_) => return Err(Fail::Io),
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
        let text = core::str::from_utf8(&buf[..n]).map_err(|_| Fail::Io)?;
        let status: u16 = text.get(9..12).and_then(|s| s.parse().ok()).ok_or(Fail::Io)?;
        if !(200..300).contains(&status) {
            return Err(Fail::Status(status));
        }
        let at = text.find("\r\n\r\n").ok_or(Fail::Io)? + 4;
        Ok(&text[at..])
    }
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

/// The first `"key":"value"` string in a JSON body, unescaped. HA writes
/// `entity_id`, then `state`, then `attributes`, so the first `"state"` is the
/// entity's own. Numbers and nulls return None.
fn json_str(body: &str, key: &str) -> Option<String<64>> {
    let mut pat: String<40> = String::new();
    let _ = write!(pat, "\"{key}\":");
    let at = body.find(pat.as_str())? + pat.len();
    let rest = body[at..].trim_start().strip_prefix('"')?;
    let mut out: String<64> = String::new();
    let mut it = rest.chars();
    while let Some(c) = it.next() {
        let c = match c {
            '"' => return Some(out),
            '\\' => match it.next()? {
                'n' | 't' | 'r' => ' ',
                'u' => {
                    // \uXXXX: skip the code, the screen font is ASCII only.
                    for _ in 0..4 {
                        it.next()?;
                    }
                    '-'
                }
                x => x,
            },
            c => c,
        };
        let _ = out.push(c);
    }
    None
}
