//! Firmware updates over Wi-Fi (OTA).
//!
//! Two app slots (`partitions.csv`: ota_0, ota_1). An update goes into the
//! slot that is not running, is checked, and is named in "otadata"; then the
//! dial restarts into it. Two ways in:
//!
//! - **Pushed:** `POST /update` on the settings page, the app image as the
//!   body: the page's Firmware box, or `install.py --ota <dial IP>`.
//! - **Pulled:** the menu's Firmware row asks
//!   `https://vu2cpl.com/esp-dial/<build>.json` (`{"version": "0.2.1",
//!   "path": "/esp-dial/....bin", "size": 1908656}`) and downloads the image
//!   it names.
//!
//! Checks before the switch: an ESP32-S3 app image (magic byte, chip id),
//! with this build's project name in its app descriptor (the shack build and
//! the site build don't replace each other), and the SHA-256 that the image
//! carries at its end matching both what arrived and what the flash then
//! reads back.
//!
//! Rollback, in the app (espflash's bootloader has none of its own): the new
//! slot is marked New. Its first start marks it PendingVerify, and after 30 s
//! up, Valid. A start that finds PendingVerify (the new firmware restarted or
//! crashed in its first 30 s) goes back to the other slot.
//!
//! The HTTPS download does not verify the server's certificate (see
//! `net.rs`); the image's own SHA-256 catches damage, not a forged image.

extern crate alloc;

use alloc::boxed::Box;
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};

use embassy_net::Stack;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{self, PARTITION_TABLE_MAX_LEN},
};
use heapless::String;
use sha2::{Digest, Sha256};

use crate::{
    net::{Conn, NetErr, Server, TlsMem},
    shared,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The app descriptor's project name (main.rs `esp_app_desc!`): an update
/// must carry the same one.
pub const PROJECT: &str = if crate::SITE { "esp-dial-site" } else { "esp-dial" };
/// The online manifest's name: `https://vu2cpl.com/esp-dial/<BUILD>.json`.
pub const BUILD: &str = if crate::SITE { "site" } else { "shack" };

const HOST: &str = "vu2cpl.com";
const SECTOR: usize = 4096;
/// Heap an HTTPS connection wants (as for the receiver list).
const HEAP_NEED: usize = 40_000;
/// Up this long, the new firmware counts as good.
const CONFIRM_AFTER: Duration = Duration::from_secs(30);

// ------------------------------------------------------------ state

/// What the menu's Firmware row shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum State {
    Idle = 0,
    Checking,
    UpToDate,
    Available,
    /// No manifest for this build online.
    NotFound,
    Failed,
    Downloading,
    Receiving,
    Restarting,
}

static STATE: AtomicU8 = AtomicU8::new(0);
static PCT: AtomicU8 = AtomicU8::new(0);
/// Bumped on every change, so the menu knows to draw again.
static SEEN: AtomicU32 = AtomicU32::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
/// The newer version online, its image's path and size.
static OFFER: Mutex<CriticalSectionRawMutex, RefCell<(String<16>, String<96>, u32)>> =
    Mutex::new(RefCell::new((String::new(), String::new(), 0)));
/// Why the last update failed.
static NOTE: Mutex<CriticalSectionRawMutex, RefCell<&'static str>> = Mutex::new(RefCell::new(""));

#[derive(Clone, Copy)]
enum Cmd {
    Check,
    Install,
}
static CMD: Signal<CriticalSectionRawMutex, Cmd> = Signal::new();

fn set(st: State) {
    STATE.store(st as u8, Relaxed);
    SEEN.fetch_add(1, Relaxed);
    crate::radio::CHANGED.signal(());
}

fn fail(why: &'static str) {
    log::warn!("ota: {why} (heap free {} B)", esp_alloc::HEAP.free());
    NOTE.lock(|n| *n.borrow_mut() = why);
    set(State::Failed);
}

fn progress(done: u32, of: u32) {
    let p = (done as u64 * 100 / of.max(1) as u64) as u8;
    if PCT.swap(p, Relaxed) != p {
        SEEN.fetch_add(1, Relaxed);
        crate::radio::CHANGED.signal(());
    }
}

pub fn state() -> State {
    match STATE.load(Relaxed) {
        1 => State::Checking,
        2 => State::UpToDate,
        3 => State::Available,
        4 => State::NotFound,
        5 => State::Failed,
        6 => State::Downloading,
        7 => State::Receiving,
        8 => State::Restarting,
        _ => State::Idle,
    }
}

/// Changes whenever the row's text may have.
pub fn seen() -> u32 {
    SEEN.load(Relaxed)
}

/// An update is being received or downloaded.
pub fn busy() -> bool {
    BUSY.load(Relaxed)
}

/// The menu row's value.
pub fn label() -> String<48> {
    use core::fmt::Write as _;
    let mut s = String::new();
    let pct = PCT.load(Relaxed);
    let _ = match state() {
        State::Idle => write!(s, "{VERSION}"),
        State::Checking => write!(s, "{VERSION}, checking..."),
        State::UpToDate => write!(s, "{VERSION}, up to date"),
        State::Available => OFFER.lock(|o| write!(s, "{} available", o.borrow().0)),
        State::NotFound => write!(s, "{VERSION}, none online"),
        State::Failed => NOTE.lock(|n| write!(s, "failed: {}", *n.borrow())),
        State::Downloading => write!(s, "downloading {pct}%"),
        State::Receiving => write!(s, "receiving {pct}%"),
        State::Restarting => write!(s, "restarting..."),
    };
    s
}

/// The newer version on offer, if a check found one.
pub fn offer() -> Option<String<16>> {
    (state() == State::Available).then(|| OFFER.lock(|o| o.borrow().0.clone()))
}

/// Ask vu2cpl.com for a newer version (the menu). Shows "Checking" at
/// once, so the sheet never shows the last result meanwhile.
pub fn check() {
    if !busy() && !matches!(state(), State::Checking | State::Downloading | State::Restarting) {
        set(State::Checking);
        CMD.signal(Cmd::Check);
    }
}

/// The progress of a download or an upload, in percent.
pub fn pct() -> u8 {
    PCT.load(Relaxed)
}

/// The Firmware sheet's title.
pub fn title() -> String<32> {
    use core::fmt::Write as _;
    let mut s = String::new();
    let _ = match state() {
        State::Idle => write!(s, "Firmware {VERSION}"),
        State::Checking => write!(s, "Checking..."),
        State::UpToDate => write!(s, "{VERSION} is the latest"),
        State::Available => OFFER.lock(|o| write!(s, "Install {}?", o.borrow().0)),
        State::NotFound => write!(s, "None online"),
        State::Failed => write!(s, "Update failed"),
        State::Downloading => write!(s, "Downloading {}%", pct()),
        State::Receiving => write!(s, "Receiving {}%", pct()),
        State::Restarting => write!(s, "Restarting..."),
    };
    s
}

/// Download and install the version a check found (the menu).
pub fn install() {
    if !busy() && state() == State::Available {
        CMD.signal(Cmd::Install);
    }
}

// ------------------------------------------------------------ the slots

/// A zeroed `T` on the heap (internal RAM, which a flash write needs as its
/// source), without building it on the stack first.
fn zeroed<T>() -> Option<Box<T>> {
    let layout = core::alloc::Layout::new::<T>();
    // SAFETY: T is a plain byte or word array here (all-zero is valid), the
    // layout is not zero-sized, and a non-null result is owned by the Box.
    unsafe {
        let p = alloc::alloc::alloc_zeroed(layout) as *mut T;
        (!p.is_null()).then(|| Box::from_raw(p))
    }
}

/// At start-up, before the other tasks: finish or undo a fresh update.
pub fn boot_check() {
    let Some(mut pt) = zeroed::<[u8; PARTITION_TABLE_MAX_LEN]>() else { return };
    let mut back = false;
    shared::with_flash(|fl| {
        let Ok(mut u) = OtaUpdater::new(fl, &mut pt) else {
            log::warn!("ota: no update slots (the one-slot partition table): flash once over USB");
            return;
        };
        let slot = u.selected_partition();
        let st = u.current_ota_state();
        log::info!("ota: firmware {VERSION} ({PROJECT}), slot {slot:?}, state {st:?}");
        match st {
            Ok(OtaImageState::New) => {
                let _ = u.set_current_ota_state(OtaImageState::PendingVerify);
            }
            Ok(OtaImageState::PendingVerify) => {
                log::warn!("ota: the new firmware restarted before it was confirmed: back to the other slot");
                let _ = u.set_current_ota_state(OtaImageState::Invalid);
                back = u.activate_next_partition().is_ok();
            }
            _ => {}
        }
    });
    if back {
        esp_hal::system::software_reset();
    }
}

/// Up [`CONFIRM_AFTER`]: the running firmware is good.
pub async fn confirm_task() {
    // The buffer first, while the heap is still free: 30 s in, the links
    // may have taken it, and an update left unconfirmed would be undone at
    // the next restart.
    let mut pt = loop {
        match zeroed::<[u8; PARTITION_TABLE_MAX_LEN]>() {
            Some(b) => break b,
            None => Timer::after(Duration::from_secs(1)).await,
        }
    };
    Timer::after(CONFIRM_AFTER).await;
    shared::with_flash(|fl| match OtaUpdater::new(fl, &mut pt) {
        Ok(mut u) => {
            if u.current_ota_state() == Ok(OtaImageState::PendingVerify) {
                let ok = u.set_current_ota_state(OtaImageState::Valid).is_ok();
                log::info!("ota: firmware {VERSION} confirmed: {ok}");
            }
        }
        Err(e) => log::warn!("ota: could not read the slots to confirm: {e:?}"),
    });
}

/// Writes one image into the slot that is not running.
pub struct Writer {
    start: u32,
    len: u32,
    /// Bytes taken so far.
    got: u32,
    /// Bytes in flash so far (whole sectors).
    put: u32,
    sec: Box<[u32; SECTOR / 4]>,
    /// The partition table, for the switch at the end: taken at the start,
    /// as the internal heap may have no 3 KB block left by then (the first
    /// try failed so, 2026-12-01).
    pt: Box<[u8; PARTITION_TABLE_MAX_LEN]>,
    fill: usize,
    sha: Sha256,
    /// The SHA-256 at the image's end.
    want: [u8; 32],
    t0: Instant,
}

impl Drop for Writer {
    fn drop(&mut self) {
        BUSY.store(false, Relaxed);
    }
}

impl Writer {
    /// For an image of `len` bytes.
    pub fn begin(len: u32) -> Result<Self, &'static str> {
        if BUSY.swap(true, Relaxed) {
            return Err("an update is already running");
        }
        Self::open(len).inspect_err(|_| BUSY.store(false, Relaxed))
    }

    fn open(len: u32) -> Result<Self, &'static str> {
        if len < 1024 {
            return Err("too short for firmware");
        }
        let mut pt = zeroed::<[u8; PARTITION_TABLE_MAX_LEN]>().ok_or("no memory")?;
        let (start, cap) = shared::with_flash(|fl| -> Result<(u32, u32), &'static str> {
            let mut u = OtaUpdater::new(fl, &mut pt).map_err(|_| "no update slots: flash it once over USB")?;
            let sub = u.next_partition().map_err(|_| "no free slot")?.1;
            drop(u);
            let table = partitions::read_partition_table(fl, &mut pt[..]).map_err(|_| "no partition table")?;
            let e = table
                .find_partition(partitions::PartitionType::App(sub))
                .map_err(|_| "no partition table")?
                .ok_or("no free slot")?;
            Ok((e.offset(), e.len()))
        })
        .ok_or("no flash")??;
        if len > cap {
            return Err("too big for the slot");
        }
        let sec = zeroed::<[u32; SECTOR / 4]>().ok_or("no memory")?;
        log::info!("ota: writing {len} B at {start:#x}, heap free {} B", esp_alloc::HEAP.free());
        Ok(Writer { start, len, got: 0, put: 0, sec, pt, fill: 0, sha: Sha256::new(), want: [0; 32], t0: Instant::now() })
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn got(&self) -> u32 {
        self.got
    }

    fn bytes(&mut self) -> &mut [u8; SECTOR] {
        // SAFETY: [u32; SECTOR/4] and [u8; SECTOR] have the same size, and
        // u8's alignment is weaker.
        unsafe { &mut *(self.sec.as_mut_ptr() as *mut [u8; SECTOR]) }
    }

    pub fn write(&mut self, mut data: &[u8]) -> Result<(), &'static str> {
        if self.got as usize + data.len() > self.len as usize {
            return Err("more data than announced");
        }
        // The hash covers all but the last 32 bytes, which are the hash.
        let hash_end = self.len - 32;
        let mut at = self.got;
        let mut rest = data;
        while !rest.is_empty() {
            if at < hash_end {
                let n = rest.len().min((hash_end - at) as usize);
                self.sha.update(&rest[..n]);
                rest = &rest[n..];
                at += n as u32;
            } else {
                let i = (at - hash_end) as usize;
                self.want[i] = rest[0];
                rest = &rest[1..];
                at += 1;
            }
        }
        while !data.is_empty() {
            let fill = self.fill;
            let n = data.len().min(SECTOR - fill);
            self.bytes()[fill..fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            self.got += n as u32;
            data = &data[n..];
            if self.fill == SECTOR {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), &'static str> {
        let fill = self.fill;
        if self.put == 0 {
            check_head(&self.bytes()[..fill])?;
        }
        self.bytes()[fill..].fill(0xFF);
        let at = self.start + self.put;
        // SAFETY: as in `bytes`; a shared view for the write.
        let buf: &[u8; SECTOR] = unsafe { &*(self.sec.as_ptr() as *const [u8; SECTOR]) };
        let ok = shared::with_flash(|fl| fl.erase(at, at + SECTOR as u32).and_then(|_| fl.write_nor(at, buf)).is_ok())
            .unwrap_or(false);
        if !ok {
            return Err("flash write failed");
        }
        self.put += SECTOR as u32;
        self.fill = 0;
        Ok(())
    }

    /// Check what is in flash and make it the firmware the dial starts next.
    pub fn finish(mut self) -> Result<(), &'static str> {
        if self.got != self.len {
            return Err("the image did not arrive whole");
        }
        if self.fill > 0 {
            self.flush()?;
        }
        let sha = core::mem::take(&mut self.sha).finalize();
        if sha.as_slice() != self.want {
            return Err("checksum wrong: damaged on the way");
        }
        // Read it back: the flash must hold the same.
        let mut back = Sha256::new();
        let (start, len) = (self.start, self.len);
        let mut at = 0;
        while at < len - 32 {
            let n = ((len - 32 - at) as usize).min(SECTOR);
            let ok = shared::with_flash(|fl| fl.read_nor(start + at, &mut self.bytes()[..n]).is_ok()).unwrap_or(false);
            if !ok {
                return Err("flash read failed");
            }
            back.update(&self.bytes()[..n]);
            at += n as u32;
        }
        if back.finalize().as_slice() != self.want {
            return Err("the flash does not hold what was written");
        }
        let pt = &mut self.pt;
        shared::with_flash(|fl| -> Result<(), &'static str> {
            let mut u = OtaUpdater::new(fl, pt).map_err(|_| "no update slots")?;
            u.activate_next_partition().map_err(|_| "could not switch slots")?;
            u.set_current_ota_state(OtaImageState::New).map_err(|_| "could not switch slots")
        })
        .ok_or("no flash")??;
        log::info!("ota: {len} B written and checked in {} ms; starting it next", self.t0.elapsed().as_millis());
        Ok(())
    }
}

/// The first sector: an ESP32-S3 app image of this build.
fn check_head(b: &[u8]) -> Result<(), &'static str> {
    if b.len() < 112 || b[0] != 0xE9 {
        return Err("not an ESP32 firmware image");
    }
    if u16::from_le_bytes([b[12], b[13]]) != 9 {
        return Err("not for the ESP32-S3");
    }
    if u32::from_le_bytes([b[32], b[33], b[34], b[35]]) != 0xABCD_5432 {
        return Err("no app descriptor (a merged image? send the app part)");
    }
    if b[23] != 1 {
        return Err("the image carries no SHA-256");
    }
    let name = &b[80..112];
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(32)];
    if name != PROJECT.as_bytes() {
        return Err(match name {
            b"esp-dial" => "this is the shack build; this dial runs the site build",
            b"esp-dial-site" => "this is the site build; this dial runs the shack build",
            b"knob-dial" | b"knob-dial-site" => "Knob Dial firmware (before 0.2.3): flash it over USB",
            _ => "not ESP Dial firmware",
        });
    }
    let ver = &b[48..80];
    let ver = &ver[..ver.iter().position(|&c| c == 0).unwrap_or(32)];
    log::info!("ota: image {}", core::str::from_utf8(ver).unwrap_or("?"));
    Ok(())
}

/// Take a pushed image: `buf[have]` is what came with the request's
/// headers; the rest is read with `read`, into `buf`.
pub async fn receive<R>(len: u32, buf: &mut [u8], have: core::ops::Range<usize>, mut read: R) -> Result<(), &'static str>
where
    R: AsyncFnMut(&mut [u8]) -> Result<usize, ()>,
{
    let mut w = Writer::begin(len)?;
    set(State::Receiving);
    PCT.store(0, Relaxed);
    let r = async {
        w.write(&buf[have])?;
        while w.got() < w.len() {
            let want = ((w.len() - w.got()) as usize).min(buf.len());
            let n = read(&mut buf[..want]).await.map_err(|_| "the upload stopped")?;
            if n == 0 {
                return Err("the upload stopped");
            }
            w.write(&buf[..n])?;
            progress(w.got(), w.len());
        }
        w.finish()
    }
    .await;
    match r {
        Ok(()) => set(State::Restarting),
        Err(e) => fail(e),
    }
    r
}

// ------------------------------------------------------------ online

/// The download task's memory (~45 KB, PSRAM: main.rs).
pub struct OtaMem {
    pub rx: [u8; 8192],
    pub tx: [u8; 1024],
    pub chunk: [u8; 4096],
    pub tls: TlsMem,
}

pub async fn run(stack: Stack<'static>, mem: &'static mut OtaMem) -> ! {
    let OtaMem { rx, tx, chunk, tls } = mem;
    loop {
        let cmd = CMD.wait().await;
        if busy() {
            continue;
        }
        stack.wait_config_up().await;
        crate::radio::instances::make_room(HEAP_NEED).await;
        match cmd {
            Cmd::Check => {
                set(State::Checking);
                match with_timeout(Duration::from_secs(20), manifest(stack, rx, tx, chunk, tls)).await {
                    Ok(Ok(Some((v, path, size)))) => {
                        let newer = newer(&v, VERSION);
                        log::info!("ota: online {v} ({size} B at {path}), running {VERSION}");
                        OFFER.lock(|o| *o.borrow_mut() = (v, path, size));
                        set(if newer { State::Available } else { State::UpToDate });
                    }
                    Ok(Ok(None)) => set(State::NotFound),
                    Ok(Err(e)) => fail(e),
                    Err(_) => fail("vu2cpl.com did not answer"),
                }
            }
            Cmd::Install => {
                let (_, path, size) = OFFER.lock(|o| o.borrow().clone());
                set(State::Downloading);
                PCT.store(0, Relaxed);
                let r = with_timeout(Duration::from_secs(300), download(stack, &path, size, rx, tx, chunk, tls)).await;
                match r {
                    Ok(Ok(())) => {
                        set(State::Restarting);
                        Timer::after(Duration::from_millis(1500)).await;
                        esp_hal::system::software_reset();
                    }
                    Ok(Err(e)) => fail(e),
                    Err(_) => fail("the download took too long"),
                }
            }
        }
        crate::radio::instances::let_go();
    }
}

/// Open `path` on vu2cpl.com: the connection, the status code, the body's
/// length (None: unknown) and how much of the body is already in `chunk`.
async fn get<'a>(
    stack: Stack<'static>,
    path: &str,
    rx: &'a mut [u8],
    tx: &'a mut [u8],
    chunk: &mut [u8],
    tls: &'a mut TlsMem,
) -> Result<(Conn<'a>, u16, Option<u32>, usize, usize), &'static str> {
    use core::fmt::Write as _;
    let mut sock = Conn::open(stack, &Server::https(HOST), rx, tx, tls).await.map_err(|e| match e {
        NetErr::Dns => "vu2cpl.com not found (DNS)",
        _ => "could not reach vu2cpl.com",
    })?;
    let mut req: String<256> = String::new();
    let _ = write!(
        req,
        "GET {path} HTTP/1.1\r\nHost: {HOST}\r\nUser-Agent: ESP-Dial/{VERSION}\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await.map_err(|_| "could not reach vu2cpl.com")?;
    let mut n = 0;
    let body_at = loop {
        if n == chunk.len() {
            return Err("reply headers too long");
        }
        let r = sock.read(&mut chunk[n..]).await.map_err(|_| "no reply from vu2cpl.com")?;
        if r == 0 {
            return Err("no reply from vu2cpl.com");
        }
        n += r;
        if let Some(p) = chunk[..n].windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = core::str::from_utf8(&chunk[..body_at]).unwrap_or("");
    let status = head.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut len = None;
    for l in head.lines() {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok();
            }
            if k.eq_ignore_ascii_case("transfer-encoding") && v.as_bytes().windows(7).any(|w| w.eq_ignore_ascii_case(b"chunked")) {
                return Err("chunked reply (not supported)");
            }
        }
    }
    Ok((sock, status, len, body_at, n))
}

/// The online version of this build: (version, image path, size), or None
/// when there is no manifest for it.
async fn manifest(
    stack: Stack<'static>,
    rx: &mut [u8],
    tx: &mut [u8],
    chunk: &mut [u8],
    tls: &mut TlsMem,
) -> Result<Option<(String<16>, String<96>, u32)>, &'static str> {
    let mut path: String<64> = String::new();
    let _ = core::fmt::write(&mut path, format_args!("/esp-dial/{BUILD}.json"));
    let (mut sock, status, len, at, mut n) = get(stack, &path, rx, tx, chunk, tls).await?;
    if status == 404 {
        sock.abort();
        return Ok(None);
    }
    if status != 200 {
        sock.abort();
        return Err("vu2cpl.com: unexpected reply");
    }
    let end = (at + len.unwrap_or(1024).min(1024) as usize).min(chunk.len());
    while n < end {
        match sock.read(&mut chunk[n..end]).await {
            Ok(0) | Err(_) => break,
            Ok(r) => n += r,
        }
    }
    sock.abort();
    let body = core::str::from_utf8(&chunk[at..n]).map_err(|_| "bad manifest")?;
    let v = json_str(body, "version").ok_or("bad manifest")?;
    let p = json_str(body, "path").ok_or("bad manifest")?;
    let size = json_num(body, "size").ok_or("bad manifest")?;
    let mut vs = String::new();
    let mut ps = String::new();
    vs.push_str(v).map_err(|_| "bad manifest")?;
    ps.push_str(p).map_err(|_| "bad manifest")?;
    if !p.starts_with('/') {
        return Err("bad manifest");
    }
    Ok(Some((vs, ps, size)))
}

#[allow(clippy::too_many_arguments)]
async fn download(
    stack: Stack<'static>,
    path: &str,
    size: u32,
    rx: &mut [u8],
    tx: &mut [u8],
    chunk: &mut [u8],
    tls: &mut TlsMem,
) -> Result<(), &'static str> {
    let (mut sock, status, len, at, n) = get(stack, path, rx, tx, chunk, tls).await?;
    if status != 200 {
        sock.abort();
        return Err("the image is not on vu2cpl.com");
    }
    if len.is_some_and(|l| l != size) {
        sock.abort();
        return Err("the image's size is not what the manifest says");
    }
    let mut w = Writer::begin(size)?;
    let r = async {
        w.write(&chunk[at..n])?;
        while w.got() < w.len() {
            let want = ((w.len() - w.got()) as usize).min(chunk.len());
            let r = sock.read(&mut chunk[..want]).await.map_err(|_| "the download stopped")?;
            if r == 0 {
                return Err("the download stopped");
            }
            w.write(&chunk[..r])?;
            progress(w.got(), w.len());
        }
        Ok(())
    }
    .await;
    sock.abort();
    r?;
    w.finish()
}

/// `"key": "value"` in a flat JSON object.
fn json_str<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let i = json_at(body, key)?;
    let rest = body[i..].strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

fn json_num(body: &str, key: &str) -> Option<u32> {
    let i = json_at(body, key)?;
    let rest = &body[i..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Where `key`'s value starts.
fn json_at(body: &str, key: &str) -> Option<usize> {
    let mut from = 0;
    loop {
        let k = from + body[from..].find('"')?;
        let close = k + 1 + body[k + 1..].find('"')?;
        if &body[k + 1..close] == key {
            let after = &body[close + 1..];
            let colon = after.find(':')?;
            if !after[..colon].trim().is_empty() {
                from = close + 1;
                continue;
            }
            let v = &after[colon + 1..];
            return Some(close + 1 + colon + 1 + (v.len() - v.trim_start().len()));
        }
        from = close + 1;
    }
}

/// `a` is a later version than `b` (dotted numbers).
fn newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| {
        let mut v = [0u32; 3];
        for (i, p) in s.split(['.', '-', '+']).take(3).enumerate() {
            v[i] = p.parse().unwrap_or(0);
        }
        v
    };
    parts(a) > parts(b)
}
