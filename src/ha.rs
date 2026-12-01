//! Home Assistant link for the HA pages: reads the pages and their entities
//! and acts on them over HA's REST API.
//!
//! - Pages: Manoj's own list of pages and entity IDs, in his order, written
//!   in ha_pages.local.j2 (HA labels are not used: 2026-11-25). HA supplies
//!   each entity's name and state; names are shown exactly as HA has them.
//! - State: one `POST /api/template` renders [`TEMPLATE`] (ha_pages.local.j2),
//!   which returns every page and entity as `|`-separated lines (about 1 KB).
//!   Template rendering needs an **admin** user's token: a 401 there with a
//!   working `/api/` shows as [`HaLink::NotAdmin`].
//! - Action: `POST /api/services/<domain>/<service>`.
//!
//! Polls every 3 s while an HA page is on screen, every 30 s otherwise, and
//! straight after an action. Plain HTTP, `Connection: close`, one request per
//! connection: HA is on the LAN (port 8123).
//!
//! Like [`crate::radio`], the UI never talks to the link: it reads
//! [`read_into`], sends [`Cmd`]s into [`CMDS`] (brightness through [`DIM`],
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
use heapless::String;

use crate::{radio, settings::Settings};

pub use dial_view::model::{Entity, HaLink, HaState, Kind, parse};
use dial_view::model::kind_of;

/// The template the dial asks HA to render (see the module docs).
// `ha_pages.local.j2` (repo root, not in git) when it exists, else
// `src/ha_pages.example.j2`: build.rs copies it into OUT_DIR.
const TEMPLATE: &str = include_str!(concat!(env!("OUT_DIR"), "/ha_pages.j2"));

#[derive(Clone, Copy, Debug)]
pub enum Op {
    /// Toggle, run or press, by kind.
    Tap,
    /// input_number: set this value (and run its GO script).
    Set(i32),
    /// input_number with a STOP script: run it (the rotator's STOP).
    Stop,
}

#[derive(Clone, Debug)]
pub struct Cmd {
    pub id: String<64>,
    pub op: Op,
}

/// HA's state, in PSRAM (main places it, [`init`]): in DRAM its 7 KB came
/// off core 0's stack, and the UI core's stack needed the room (2026-12-01).
static STATE: Mutex<CriticalSectionRawMutex, RefCell<Option<&'static mut HaState>>> = Mutex::new(RefCell::new(None));

/// Hand the task its state (an initialised [`HaState`] in PSRAM).
pub fn init(m: &'static mut HaState) {
    STATE.lock(|s| *s.borrow_mut() = Some(m));
}

fn with_state<R>(f: impl FnOnce(&mut HaState) -> R) -> Option<R> {
    STATE.lock(|s| s.borrow_mut().as_deref_mut().map(f))
}
/// Actions from the UI, by entity id (not index: the list may change).
pub static CMDS: Channel<CriticalSectionRawMutex, Cmd, 4> = Channel::new();
/// Light brightness from the knob, in percent; only the latest is sent.
pub static DIM: Signal<CriticalSectionRawMutex, (String<64>, u8)> = Signal::new();
/// The UI fires this when an HA page opens: poll now.
pub static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The UI sets this while an HA page is on screen: HA is polled only then.
pub static VISIBLE: AtomicBool = AtomicBool::new(false);

/// Copy HA's state into `out` in place (no big copy on the stack: the
/// state is several KB).
pub fn read_into(out: &mut HaState) {
    STATE.lock(|s| {
        let s = s.borrow();
        let Some(s) = s.as_deref() else {
            return;
        };
        out.link = s.link;
        out.pages.clear();
        let _ = out.pages.extend_from_slice(&s.pages);
        out.entities.clear();
        let _ = out.entities.extend_from_slice(&s.entities);
    });
}

fn update(f: impl FnOnce(&mut HaState)) {
    with_state(f);
    radio::CHANGED.signal(());
}

/// The template request body and the reply buffer live in static memory:
/// inside the task's future they overflowed the boot stack while it was
/// spawned (2026-11-25).
/// The request body's place in the task's PSRAM (after the reply buffer):
/// as a static it was 4.6 KB off core 0's stack, which TLS needed
/// (2026-11-26).
type Body = String<4608>;
/// A request's socket buffers and a service call's reply buffer, in the
/// task's PSRAM too: inside the task's future they were 8.7 KB of DRAM
/// (static memory), which the heap needed for SmartLink (2026-12-01).
const SOCK_RX: usize = 2048;
const SOCK_TX: usize = 4608; // the template request is ~3.2 KB
const SVC_REPLY: usize = 2048;
/// What `run` needs from main: the reply buffer, the body, then the socket
/// and service buffers.
pub const MEM_BYTES: usize = REPLY_BYTES + core::mem::size_of::<Body>() + SOCK_RX + SOCK_TX + SVC_REPLY;
/// The template reply buffer's size (it lives in PSRAM, given to [`run`]).
pub const REPLY_BYTES: usize = 6144;

/// `{"template": "<TEMPLATE>"}` with the JSON escapes.
fn template_body(b: &mut String<4608>) {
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
}

pub async fn run(stack: Stack<'static>, st: &'static Settings, buf: &'static mut [u8]) -> ! {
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
    let (buf, rest) = buf.split_at_mut(REPLY_BYTES);
    let (body_mem, rest) = rest.split_at_mut(core::mem::size_of::<Body>());
    let (sock_rx, rest) = rest.split_at_mut(SOCK_RX);
    let (sock_tx, svc) = rest.split_at_mut(SOCK_TX);
    // SAFETY: main hands over MEM_BYTES of zeroed, 4-aligned PSRAM nobody
    // else uses; all-zero is a valid empty heapless String.
    let body: &'static mut Body = unsafe { &mut *(body_mem.as_mut_ptr() as *mut Body) };
    template_body(body);
    let ha = Ha {
        stack,
        ep: IpEndpoint::new(IpAddress::Ipv4(ip), st.ha_port),
        token: &st.ha_token,
        body,
        sock: RefCell::new((sock_rx, sock_tx)),
        svc: RefCell::new(svc),
    };
    // Reply buffer for the template poll (up to ENT_MAX entities at ~90
    // bytes a line).

    loop {
        stack.wait_config_up().await;
        // Not while SmartLink signs in (short of heap, 2026-12-01).
        while crate::smartlink::busy() {
            Timer::after(Duration::from_millis(250)).await;
        }
        // Only while an HA page is on screen (Manoj, 2026-12-01): nothing
        // else reads HA, and each poll is an HTTP request the heap and Wi-Fi
        // pay for. Opening the page sets VISIBLE, then WAKE: a read at once.
        let visible = VISIBLE.load(Ordering::Relaxed);
        if visible && !st.ha_token.is_empty() {
            ha.poll(buf).await;
        }
        let wait = if visible { 3 } else { 3600 };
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
    body: &'static String<4608>,
    /// The socket's receive and send buffers (one request at a time).
    sock: RefCell<(&'static mut [u8], &'static mut [u8])>,
    /// A service call's reply.
    svc: RefCell<&'static mut [u8]>,
}

#[derive(Debug)]
enum Fail {
    Connect,
    /// Where it failed: write, read, utf8, status line or headers.
    Io(&'static str),
    Status(u16),
}

impl Ha<'_> {
    async fn poll(&self, buf: &mut [u8]) {
        let link = match self.request("POST", "/api/template", self.body, buf).await {
            Ok(body) => {
                with_state(|s| parse(body, s));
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
        let mut buf = self.svc.borrow_mut();
        if let Err(err) = self.request("POST", &path, body, &mut buf[..]).await {
            log::warn!("ha: {domain}.{service}: {err:?}");
        }
    }

    async fn act(&self, cmd: &Cmd) {
        let id = cmd.id.as_str();
        let domain = id.split('.').next().unwrap_or("");
        let found = with_state(|s| s.entities.iter().find(|e| e.id == cmd.id).cloned()).flatten();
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
            Op::Stop => {
                // input_number.rotator_target -> script.rotator_stop
                let obj = id.split_once('.').map(|(_, o)| o).unwrap_or("");
                let base = obj.strip_suffix("_target").unwrap_or(obj);
                let _ = write!(body, "{{\"entity_id\":\"script.{base}_stop\"}}");
                self.service("script", "turn_on", &body).await;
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
        let mut bufs = self.sock.borrow_mut();
        let (rx, tx) = &mut *bufs;
        let mut sock = TcpSocket::new(self.stack, &mut rx[..], &mut tx[..]);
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
