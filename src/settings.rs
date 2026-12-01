//! Dial settings, kept as `key=value` lines in the `dialcfg` flash partition
//! (partitions.csv). Text rather than a binary struct, so a dump is readable
//! and adding a field never needs a migration.
//!
//! Nothing here is compiled in: Wi-Fi credentials and the radio address come
//! from the setup portal (shack rule: captive portal, never compile-time
//! secrets).

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

extern crate alloc;
use alloc::boxed::Box;
use esp_storage::FlashStorage;
use heapless::String;

/// Must match the `dialcfg` offset in partitions.csv.
pub const SETTINGS_OFFSET: u32 = 0x80_0000;
const MAGIC: &str = "KD1\n";
/// Room for four Wi-Fi networks, the HA token (~190 chars), the VPN keys
/// and the SmartLink token. 2048 until 2026-12-01; a copy is one 4 KB sector.
const MAX: usize = 3072;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    /// SmartSDR API, TCP 4992, straight to the radio.
    Flex,
    /// AetherSDR TCI WebSocket.
    Tci,
}

/// How many Wi-Fi networks the dial remembers (`ssid`/`pass` plus `more`).
pub const NETS: usize = 4;

/// One more remembered Wi-Fi network.
#[derive(Clone, Debug, Default)]
pub struct Net {
    pub ssid: String<32>,
    pub pass: String<64>,
}

#[derive(Clone, Debug)]
pub struct Settings {
    /// The first remembered Wi-Fi network. The dial joins whichever
    /// remembered network it hears strongest (`nets`).
    pub ssid: String<32>,
    pub pass: String<64>,
    /// Networks 2 to 4 (keys `ssid2`/`pass2` ...); unused ones are empty.
    pub more: [Net; NETS - 1],
    /// The network chosen on the dial (its name); empty = Auto, the
    /// strongest remembered one heard.
    pub wifi_pick: String<32>,
    pub backend: Backend,
    /// Radio IP. Empty = listen for the radio's discovery broadcast (only
    /// works on the radio's own subnet).
    pub flex_host: String<40>,
    /// Send "client bind" to the GUI client. Off by default: esp32-vukeyer
    /// found binding can wedge the radio after a GUI client restarts, and
    /// tuning works without it.
    pub flex_bind: bool,
    /// Host running AetherSDR (IPv4).
    pub tci_host: String<40>,
    pub tci_port: u16,
    pub haptic: bool,
    pub led_ring: bool,
    /// Home Assistant (the HA page). Empty host = page off.
    pub ha_host: String<40>,
    /// The UberSDR server for Receiver mode and its audio (see `net.rs`);
    /// blank = the home server.
    pub uber_server: String<72>,
    /// OWRX Receiver mode's OpenWebRX receiver (`net::Server::parse_owrx`);
    /// blank = the shack's OpenWebRX+.
    pub owrx_server: String<72>,
    /// Where the dial is, as a Maidenhead locator (`JO62` or `JO62qm`):
    /// the OpenWebRX list is ordered by distance from it. Blank = no
    /// distances (the list as it comes).
    pub locator: String<8>,
    /// The owner's callsign or name (up to 12 characters): the dial's
    /// names come from it (`name.rs`). Blank = "Knob Dial".
    pub callsign: String<12>,
    /// OWRX Receiver mode's last tuning (0 = the receiver's start frequency).
    pub owrx_hz: u32,
    pub owrx_mode: u8,
    /// LP-700-Server and spe-remote for the TX screen, `a.b.c.d[:port]`;
    /// blank = the Node-RED Pi (`meters::LP700`, `meters::SPE`).
    pub lp700_host: String<40>,
    pub spe_host: String<40>,
    /// The two meter feeds on or off (dial menu: LP-700, SPE amp).
    pub lp700_on: bool,
    pub spe_on: bool,
    /// Flex TRX panadapter span from the ZOOM page, Hz (48 kHz before it).
    pub pan_span: u32,
    pub ha_port: u16,
    /// Long-lived access token (HA profile -> Security). Never shown back on
    /// the settings page.
    pub ha_token: String<256>,
    /// Set by a 5 s hold on the screen: the next boot starts the setup
    /// hotspot (and clears this flag), keeping everything else.
    pub force_setup: bool,
    // ---- madpsy's menu (the UberSDR screen's cog); his values.
    /// UberSDR background: 0 off, 1 waterfall, 2 spectrum, 3 both.
    pub bg: u8,
    /// Waterfall lines asked of the page: false 5/s (battery), true 10/s.
    pub wf_smooth: bool,
    /// Centre readout: 0 off, 1 SNR, 2 dBFS, 3 S-meter.
    pub readout: u8,
    /// Backlight, percent.
    pub brightness: u8,
    /// Screen saver: 0 dim, 1 screen off, 2 spectrum off, 3 never, 4 dim
    /// then off.
    pub saver_mode: u8,
    pub saver_secs: u16,
    /// "Dim, then off": idle seconds before off; 0 = 3 x saver_secs.
    pub saver_off_secs: u16,
    /// Deep sleep after this many idle minutes (no page connected, not
    /// transmitting); 0 = never. The knob wakes it.
    pub sleep_mins: u16,
    /// The start-up chooser's last pick: 0 Flex Controller, 1 UberSDR
    /// Controller (the web page drives it), 2 UberSDR Receiver (the dial on
    /// Wi-Fi), 3 Flex TRX (the dial is its own Flex client), 4 OWRX
    /// Receiver (the dial an OpenWebRX listener).
    pub start_mode: u8,
    /// Receiver mode's last tuning: Hz, mode (v2 index), zoom step, volume.
    pub rx_hz: u32,
    pub rx_mode: u8,
    pub rx_zoom: u8,
    pub rx_vol: u8,
    /// WireGuard tunnel to the shack's Radio VPN for the Flex link away
    /// from home (`src/wg`): 0 off, 1 auto (only when the radio is not
    /// reachable directly), 2 always.
    pub wg_mode: u8,
    /// This dial's tunnel address (`Address` in the peer's config).
    pub wg_addr: String<24>,
    /// This dial's private key (base64). Secret: never shown back.
    pub wg_key: String<48>,
    /// The server's public key (base64).
    pub wg_peer: String<48>,
    /// The preshared key (base64), if the peer has one. Secret.
    pub wg_psk: String<48>,
    /// The server, `host:port`.
    pub wg_endpoint: String<64>,
    /// FlexRadio SmartLink for the Flex link away from home
    /// (`crate::smartlink`): 0 off, 1 auto (when the radio is not reachable
    /// directly or through the VPN), 2 always. Off while no token is set.
    pub sl_mode: u8,
    /// The SmartLink account's refresh token (from a sign-in on the Mac:
    /// `rx-hub smartlink-login`). Secret: never shown back.
    pub sl_token: String<96>,
    /// Which of the account's radios: its name, serial or callsign.
    pub sl_radio: String<24>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ssid: String::new(),
            pass: String::new(),
            more: Default::default(),
            wifi_pick: String::new(),
            backend: Backend::Flex,
            flex_host: String::new(),
            flex_bind: false,
            tci_host: String::new(),
            tci_port: 50001,
            haptic: true,
            led_ring: true,
            ha_host: String::new(),
            uber_server: String::new(),
            owrx_server: String::new(),
            locator: if crate::SITE { String::new() } else { s(crate::shack::LOCATOR) },
            callsign: if crate::SITE { String::new() } else { s(crate::shack::CALLSIGN) },
            owrx_hz: 0,
            owrx_mode: 4,
            lp700_host: String::new(),
            spe_host: String::new(),
            // A site has these only if install.py (or the setup page) says so.
            lp700_on: !crate::SITE,
            spe_on: !crate::SITE,
            pan_span: 48_000,
            ha_port: 8123,
            ha_token: String::new(),
            force_setup: false,
            // The dial never dimmed or slept before the menu: those stay off
            // until chosen (his defaults are dim after 2 min, sleep 30 min).
            bg: 3,
            wf_smooth: false,
            readout: 0,
            brightness: 100,
            saver_mode: 3,
            saver_secs: 120,
            saver_off_secs: 0,
            sleep_mins: 0,
            start_mode: 0,
            rx_hz: 14_074_000,
            rx_mode: 1,
            rx_zoom: 9,
            rx_vol: 50,
            wg_mode: 1,
            wg_addr: String::new(),
            wg_key: String::new(),
            wg_peer: String::new(),
            wg_psk: String::new(),
            // The shack's tunnel; a site sets its own.
            wg_endpoint: if crate::SITE { String::new() } else { s("vu2cpl.ddns.net:51821") },
            sl_mode: 1,
            sl_token: String::new(),
            // Blank: the account's first radio.
            sl_radio: if crate::SITE { String::new() } else { s("6600") },
        }
    }
}

fn s<const N: usize>(v: &str) -> String<N> {
    let mut out = String::new();
    for c in v.chars() {
        if out.push(c).is_err() {
            break;
        }
    }
    out
}

impl Settings {
    pub fn is_configured(&self) -> bool {
        self.nets().next().is_some()
    }

    /// Remembered network `i` (0 to NETS-1): name and password.
    pub fn net(&self, i: usize) -> (&str, &str) {
        match i {
            0 => (&self.ssid, &self.pass),
            _ => (&self.more[i - 1].ssid, &self.more[i - 1].pass),
        }
    }

    fn net_mut(&mut self, i: usize) -> (&mut String<32>, &mut String<64>) {
        match i {
            0 => (&mut self.ssid, &mut self.pass),
            _ => {
                let n = &mut self.more[i - 1];
                (&mut n.ssid, &mut n.pass)
            }
        }
    }

    /// The remembered networks that have a name, in order.
    pub fn nets(&self) -> impl Iterator<Item = (&str, &str)> {
        (0..NETS).map(|i| self.net(i)).filter(|n| !n.0.is_empty())
    }

    /// Close the gaps, so network 1 is always set when any is.
    fn compact(&mut self) {
        let mut all: [(String<32>, String<64>); NETS] = Default::default();
        let mut n = 0;
        for i in 0..NETS {
            let (a, b) = self.net(i);
            if !a.is_empty() {
                all[n] = (s(a), s(b));
                n += 1;
            }
        }
        for (i, (a, b)) in all.into_iter().enumerate() {
            let (sa, sb) = self.net_mut(i);
            *sa = a;
            *sb = b;
        }
    }

    /// Parse the text form. Unknown keys are ignored, missing ones default.
    pub fn parse(text: &str) -> Self {
        let mut st = Settings::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "ssid" => st.ssid = s(v),
                "pass" => st.pass = s(v),
                "backend" => st.backend = if v == "tci" { Backend::Tci } else { Backend::Flex },
                "flex_host" => st.flex_host = s(v),
                "flex_bind" => st.flex_bind = v == "1",
                "tci_host" => st.tci_host = s(v),
                "tci_port" => st.tci_port = v.parse().unwrap_or(50001),
                "haptic" => st.haptic = v != "0",
                "led_ring" => st.led_ring = v != "0",
                "ha_host" => st.ha_host = s(v),
                "uber_server" => st.uber_server = s(v),
                "owrx_server" => st.owrx_server = s(v),
                "locator" => st.locator = s(v),
                "callsign" => st.callsign = s(v),
                "owrx_hz" => st.owrx_hz = v.parse().unwrap_or(0),
                "owrx_mode" => st.owrx_mode = v.parse().unwrap_or(4).min(7),
                "lp700_host" => st.lp700_host = s(v),
                "spe_host" => st.spe_host = s(v),
                "lp700_on" => st.lp700_on = v != "0",
                "spe_on" => st.spe_on = v != "0",
                "pan_span" => st.pan_span = v.parse().unwrap_or(48_000),
                "ha_port" => st.ha_port = v.parse().unwrap_or(8123),
                "ha_token" => st.ha_token = s(v),
                "force_setup" => st.force_setup = v == "1",
                "bg" => st.bg = v.parse().unwrap_or(3).min(3),
                "wf_smooth" => st.wf_smooth = v == "1",
                "readout" => st.readout = v.parse().unwrap_or(0).min(3),
                "brightness" => st.brightness = v.parse().unwrap_or(100).clamp(10, 100),
                "saver_mode" => st.saver_mode = v.parse().unwrap_or(3).min(4),
                "saver_secs" => st.saver_secs = v.parse().unwrap_or(120),
                "saver_off_secs" => st.saver_off_secs = v.parse().unwrap_or(0),
                "sleep_mins" => st.sleep_mins = v.parse().unwrap_or(0),
                "start_mode" => st.start_mode = v.parse().unwrap_or(0).min(4),
                "rx_hz" => st.rx_hz = v.parse().unwrap_or(14_074_000),
                "rx_mode" => st.rx_mode = v.parse().unwrap_or(1).min(7),
                "rx_zoom" => st.rx_zoom = v.parse().unwrap_or(9).min(10),
                "rx_vol" => st.rx_vol = v.parse().unwrap_or(50).min(100),
                "wg_mode" => st.wg_mode = v.parse().unwrap_or(1).min(2),
                "wg_addr" => st.wg_addr = s(v),
                "wg_key" => st.wg_key = s(v),
                "wg_peer" => st.wg_peer = s(v),
                "wg_psk" => st.wg_psk = s(v),
                "wg_endpoint" => st.wg_endpoint = s(v),
                "sl_mode" => st.sl_mode = v.parse().unwrap_or(1).min(2),
                "sl_token" => st.sl_token = s(v),
                "sl_radio" => st.sl_radio = s(v),
                "wifi_pick" => st.wifi_pick = s(v),
                _ => {
                    if let Some((n, pass)) = net_key(k) {
                        let (a, b) = st.net_mut(n);
                        if pass {
                            *b = s(v);
                        } else {
                            *a = s(v);
                        }
                    }
                }
            }
        }
        st
    }

    /// The settings as `key=value` lines, written into `out`.
    pub fn write_text(&self, out: &mut impl core::fmt::Write) -> core::fmt::Result {
        write!(
            out,
            "{MAGIC}ssid={}\npass={}\nbackend={}\nflex_host={}\nflex_bind={}\ntci_host={}\ntci_port={}\nhaptic={}\nled_ring={}\nha_host={}\nha_port={}\nha_token={}\nforce_setup={}\nbg={}\nwf_smooth={}\nreadout={}\nbrightness={}\nsaver_mode={}\nsaver_secs={}\nsaver_off_secs={}\nsleep_mins={}\nstart_mode={}\nrx_hz={}\nrx_mode={}\nrx_zoom={}\nrx_vol={}\nuber_server={}\nowrx_server={}\nowrx_hz={}\nowrx_mode={}\nwg_mode={}\nwg_addr={}\nwg_key={}\nwg_peer={}\nwg_psk={}\nwg_endpoint={}\nlp700_host={}\nspe_host={}\nlp700_on={}\nspe_on={}\npan_span={}\n",
            self.ssid,
            self.pass,
            if self.backend == Backend::Tci { "tci" } else { "flex" },
            self.flex_host,
            self.flex_bind as u8,
            self.tci_host,
            self.tci_port,
            self.haptic as u8,
            self.led_ring as u8,
            self.ha_host,
            self.ha_port,
            self.ha_token,
            self.force_setup as u8,
            self.bg,
            self.wf_smooth as u8,
            self.readout,
            self.brightness,
            self.saver_mode,
            self.saver_secs,
            self.saver_off_secs,
            self.sleep_mins,
            self.start_mode,
            self.rx_hz,
            self.rx_mode,
            self.rx_zoom,
            self.rx_vol,
            self.uber_server,
            self.owrx_server,
            self.owrx_hz,
            self.owrx_mode,
            self.wg_mode,
            self.wg_addr,
            self.wg_key,
            self.wg_peer,
            self.wg_psk,
            self.wg_endpoint,
            self.lp700_host,
            self.spe_host,
            self.lp700_on as u8,
            self.spe_on as u8,
            self.pan_span,
        )?;
        for i in 1..NETS {
            let (a, b) = self.net(i);
            write!(out, "ssid{}={}\npass{}={}\n", i + 1, a, i + 1, b)?;
        }
        write!(out, "sl_mode={}\nsl_token={}\nsl_radio={}\n", self.sl_mode, self.sl_token, self.sl_radio)?;
        write!(out, "locator={}\ncallsign={}\n", self.locator, self.callsign)?;
        write!(out, "wifi_pick={}\n", self.wifi_pick)
    }

    /// The newest valid copy (see [`SLOTS`]); the defaults if there is none.
    pub fn load(flash: &mut FlashStorage<'_>) -> Self {
        let mut best: Option<(u32, usize, Settings)> = None;
        // At boot the heap is nearly empty: a failure here is a real bug.
        let Some(mut sector) = SectorBuf::new() else { panic!("settings: no 4 KB for reading") };
        for slot in 0..SLOTS {
            if let Some((seq, st)) = read_slot(flash, slot, &mut sector)
                && best.as_ref().is_none_or(|b| seq > b.0)
            {
                best = Some((seq, slot, st));
            }
        }
        match best {
            Some((seq, slot, st)) => {
                log::info!("settings: copy {slot}, number {seq}");
                NEWEST.store(seq, Ordering::Relaxed);
                NEWEST_SLOT.store(slot as u8, Ordering::Relaxed);
                st
            }
            None => {
                log::warn!("settings: no valid copy, defaults");
                NEWEST_SLOT.store(u8::MAX, Ordering::Relaxed);
                Settings::default()
            }
        }
    }

    /// Write a new copy into the slot that does NOT hold the newest one,
    /// read it back, and only then count it as the newest. A restart at
    /// any point leaves the previous copy valid.
    pub fn save(&self, flash: &mut FlashStorage<'_>) -> bool {
        let newest = NEWEST_SLOT.load(Ordering::Relaxed) as usize;
        let slot = if newest < SLOTS { (newest + 1) % SLOTS } else { 0 };
        let seq = NEWEST.load(Ordering::Relaxed).wrapping_add(1);
        // One word-aligned sector on the heap (internal RAM). The flash
        // driver copies through a 4 KB buffer on the stack unless the data is
        // word-aligned, and the old code also kept two 2 KB copies of the
        // text there: about 8 KB, which overflowed core 0's stack once the
        // WireGuard client had taken its share (2026-11-27).
        // With an HTTPS link opening, the heap can lack one free 4 KB block
        // (a panic and restart on 2026-12-01). Then nothing is written and
        // the save task tries again ([`NO_MEM`]).
        let Some(mut sector) = SectorBuf::new() else {
            NO_MEM.store(true, Ordering::Relaxed);
            log::warn!("settings: no 4 KB free for the save, trying again");
            return false;
        };
        let buf = sector.bytes();
        let len = {
            let mut w = SliceWriter { buf: &mut buf[HEAD..HEAD + MAX], len: 0 };
            if self.write_text(&mut w).is_err() {
                log::warn!("settings: text longer than {MAX} bytes, not saved");
                return false;
            }
            w.len
        };
        buf[..4].copy_from_slice(MAGIC2);
        buf[4..8].copy_from_slice(&seq.to_le_bytes());
        buf[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        let crc = crc32(&buf[HEAD..HEAD + len]);
        buf[12..16].copy_from_slice(&crc.to_le_bytes());
        // Only this slot's sector is touched. Erase, then write whole words.
        let at = slot_at(slot);
        let end = (HEAD + len).next_multiple_of(4);
        if let Err(e) = flash.erase(at, at + SLOT_BYTES).and_then(|_| flash.write_nor(at, &buf[..end])) {
            log::warn!("settings write: {e:?}");
            return false;
        }
        match read_slot(flash, slot, &mut sector) {
            Some((s, _)) if s == seq => {
                NEWEST.store(seq, Ordering::Relaxed);
                NEWEST_SLOT.store(slot as u8, Ordering::Relaxed);
                true
            }
            _ => {
                log::warn!("settings: copy {slot} did not read back, the old copy stays");
                false
            }
        }
    }
}

/// The last save found no 4 KB free on the heap (nothing was written).
pub static NO_MEM: AtomicBool = AtomicBool::new(false);

/// One flash sector, word-aligned, on the heap (internal RAM: the flash
/// write turns the cache off, so PSRAM can't be the source).
struct SectorBuf(Box<[u32; SLOT_BYTES as usize / 4]>);

impl SectorBuf {
    /// None when the heap has no free block that big.
    fn new() -> Option<Self> {
        let layout = core::alloc::Layout::new::<[u32; SLOT_BYTES as usize / 4]>();
        // SAFETY: the layout is not zero-sized; a non-null result is a
        // zeroed block of exactly that layout, which Box then owns.
        unsafe {
            let p = alloc::alloc::alloc_zeroed(layout) as *mut [u32; SLOT_BYTES as usize / 4];
            (!p.is_null()).then(|| SectorBuf(Box::from_raw(p)))
        }
    }
    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: u32 has no padding; the slice covers exactly the array.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_mut_ptr() as *mut u8, SLOT_BYTES as usize) }
    }
}

/// `fmt::Write` into a byte slice; fails when it is full.
struct SliceWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for SliceWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Two copies of the settings, one flash sector each. Until 2026-11-26 there
/// was one, saved by erase-then-write: a restart between the two (the dial
/// was reset and crashed many times that evening, in Receiver mode, which
/// saves its state often) left the area blank and every setting was lost.
const SLOTS: usize = 2;
const SLOT_BYTES: u32 = 0x1000;
/// A copy's header: magic, number (newest = highest), text length, CRC-32.
const MAGIC2: &[u8; 4] = b"KD2\n";
const HEAD: usize = 16;
static NEWEST: AtomicU32 = AtomicU32::new(0);
/// The slot holding the newest valid copy (255 = none).
static NEWEST_SLOT: AtomicU8 = AtomicU8::new(u8::MAX);

fn slot_at(slot: usize) -> u32 {
    SETTINGS_OFFSET + slot as u32 * SLOT_BYTES
}

/// A slot's copy if it is whole: its number and the settings. Slot 0 may
/// still hold the old single-copy format (number 0).
fn read_slot(flash: &mut FlashStorage<'_>, slot: usize, sector: &mut SectorBuf) -> Option<(u32, Settings)> {
    let buf = &mut sector.bytes()[..HEAD + MAX];
    if let Err(e) = flash.read_nor(slot_at(slot), buf) {
        log::warn!("settings read: {e:?}");
        return None;
    }
    if &buf[..4] == MAGIC2 {
        let seq = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let len = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
        let crc = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        if len > MAX || crc32(&buf[HEAD..HEAD + len]) != crc {
            return None;
        }
        let t = core::str::from_utf8(&buf[HEAD..HEAD + len]).ok()?;
        return t.strip_prefix(MAGIC).map(|t| (seq, Settings::parse(t)));
    }
    let len = buf.iter().position(|&b| b == 0 || b == 0xFF).unwrap_or(buf.len());
    let t = core::str::from_utf8(&buf[..len]).ok()?;
    t.strip_prefix(MAGIC).map(|t| (0, Settings::parse(t)))
}

/// CRC-32 (IEEE), bit by bit: a few kilobytes a few times a day.
fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Decode one `application/x-www-form-urlencoded` value.
pub fn url_decode<const N: usize>(v: &str) -> String<N> {
    let mut out: String<N> = String::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = match b[i] {
            b'+' => b' ',
            b'%' if i + 2 < b.len() => {
                let h = core::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match h {
                    Some(x) => {
                        i += 2;
                        x
                    }
                    None => b'%',
                }
            }
            x => x,
        };
        // Settings are line-based: never let a value carry a newline.
        if c != b'\n' && c != b'\r' {
            let _ = out.push(c as char);
        }
        i += 1;
    }
    out
}

/// Fill settings from a submitted setup form body.
pub fn from_form(body: &str, mut st: Settings) -> Settings {
    let old = st.clone();
    let mut typed = [false; NETS];
    for pair in body.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        // Wi-Fi networks: `ssid`/`pass` is network 1, `ssid2`/`pass2` ... the
        // others. An empty password field keeps the stored one, so the page
        // never echoes a password back; "none" means an open network.
        if let Some((n, pass)) = net_key(k) {
            let (a, b) = st.net_mut(n);
            if !pass {
                *a = url_decode(v);
            } else if url_decode::<8>(v).as_str() == "none" {
                b.clear();
                typed[n] = true;
            } else if !v.is_empty() {
                *b = url_decode(v);
                typed[n] = true;
            }
            continue;
        }
        match k {
            "backend" => st.backend = if v == "tci" { Backend::Tci } else { Backend::Flex },
            "flex_host" => st.flex_host = url_decode(v),
            "tci_host" => st.tci_host = url_decode(v),
            "tci_port" => st.tci_port = url_decode::<8>(v).parse().unwrap_or(50001),
            "ha_host" => st.ha_host = url_decode(v),
            "uber_server" => st.uber_server = url_decode(v),
            "owrx_server" => st.owrx_server = url_decode(v),
            "callsign" => {
                let l: String<16> = url_decode(v);
                st.callsign = String::new();
                for c in l.trim().chars() {
                    let _ = st.callsign.push(c);
                }
            }
            "locator" => {
                let l: String<8> = url_decode(v);
                st.locator = String::new();
                for c in l.trim().chars() {
                    let _ = st.locator.push(c);
                }
            }
            "lp700_host" => st.lp700_host = url_decode(v),
            "spe_host" => st.spe_host = url_decode(v),
            // Not on the page: for setting the start-up mode from a script
            // (0 Flex Controller, 1 Uber Controller, 2 Uber Receiver, 3 Flex TRX,
            // 4 OWRX Receiver).
            "start_mode" => st.start_mode = url_decode::<4>(v).parse().unwrap_or(st.start_mode).min(4),
            "ha_port" => st.ha_port = url_decode::<8>(v).parse().unwrap_or(8123),
            // Like the Wi-Fi password: empty keeps the stored token.
            "ha_token" if !v.is_empty() => st.ha_token = url_decode(v),
            "wg_mode" => st.wg_mode = url_decode::<4>(v).parse().unwrap_or(st.wg_mode).min(2),
            "wg_addr" => st.wg_addr = url_decode(v),
            "wg_peer" => st.wg_peer = url_decode(v),
            "wg_endpoint" => st.wg_endpoint = url_decode(v),
            // Secrets, like the Wi-Fi password: empty keeps the stored one.
            // "none" clears the preshared key.
            "wg_key" if !v.is_empty() => st.wg_key = url_decode(v),
            "wg_psk" if url_decode::<8>(v).as_str() == "none" => st.wg_psk.clear(),
            "wg_psk" if !v.is_empty() => st.wg_psk = url_decode(v),
            "sl_mode" => st.sl_mode = url_decode::<4>(v).parse().unwrap_or(st.sl_mode).min(2),
            "sl_radio" => st.sl_radio = url_decode(v),
            // A secret like the others: empty keeps it, "none" removes it.
            "sl_token" if url_decode::<8>(v).as_str() == "none" => st.sl_token.clear(),
            "sl_token" if !v.is_empty() => st.sl_token = url_decode(v),
            _ => {}
        }
    }
    // A network whose name changed (or was cleared) keeps no old password.
    for (n, typed) in typed.into_iter().enumerate() {
        if !typed && st.net(n).0 != old.net(n).0 {
            st.net_mut(n).1.clear();
        }
    }
    st.compact();
    // Checkboxes are absent from the body when unticked.
    st.flex_bind = kv_form(body, "flex_bind");
    st.haptic = kv_form(body, "haptic");
    st.led_ring = kv_form(body, "led_ring");
    // Only the site page has the meter switches (the shack's are in the menu).
    if crate::SITE {
        st.lp700_on = kv_form(body, "lp700_on");
        st.spe_on = kv_form(body, "spe_on");
    }
    st
}

/// `ssid`, `pass`, `ssid2` ... `pass4`: the network's index and whether it
/// is the password.
fn net_key(k: &str) -> Option<(usize, bool)> {
    let (rest, pass) = match k.strip_prefix("ssid") {
        Some(r) => (r, false),
        None => (k.strip_prefix("pass")?, true),
    };
    let n = if rest.is_empty() { 1 } else { rest.parse::<usize>().ok()? };
    (1..=NETS).contains(&n).then_some((n - 1, pass))
}

fn kv_form(body: &str, key: &str) -> bool {
    body.split('&').any(|p| p.split_once('=').map(|(k, _)| k == key).unwrap_or(false))
}

/// The middle of a Maidenhead locator square (4 or 6 characters, any case),
/// as (lat, lon) in degrees; `None` if it isn't one.
pub fn locator_pos(loc: &str) -> Option<(f32, f32)> {
    let b = loc.trim().as_bytes();
    if b.len() != 4 && b.len() != 6 {
        return None;
    }
    let up = |c: u8| c.to_ascii_uppercase();
    let (f0, f1) = (up(b[0]).wrapping_sub(b'A'), up(b[1]).wrapping_sub(b'A'));
    let (s0, s1) = (b[2].wrapping_sub(b'0'), b[3].wrapping_sub(b'0'));
    if f0 > 17 || f1 > 17 || s0 > 9 || s1 > 9 {
        return None;
    }
    let mut lon = f0 as f32 * 20.0 + s0 as f32 * 2.0 - 180.0;
    let mut lat = f1 as f32 * 10.0 + s1 as f32 - 90.0;
    if b.len() == 6 {
        let (t0, t1) = (up(b[4]).wrapping_sub(b'A'), up(b[5]).wrapping_sub(b'A'));
        if t0 > 23 || t1 > 23 {
            return None;
        }
        lon += t0 as f32 * (2.0 / 24.0) + 1.0 / 24.0;
        lat += t1 as f32 * (1.0 / 24.0) + 0.5 / 24.0;
    } else {
        lon += 1.0;
        lat += 0.5;
    }
    Some((lat, lon))
}
