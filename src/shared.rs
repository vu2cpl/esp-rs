//! Process-wide state that several tasks need: the settings (and the flash
//! they live in), and the dial's own IP address for the screen.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use esp_storage::FlashStorage;
use heapless::String;

use crate::settings::Settings;

static SETTINGS: Mutex<CriticalSectionRawMutex, RefCell<Option<Settings>>> = Mutex::new(RefCell::new(None));
static FLASH: Mutex<CriticalSectionRawMutex, RefCell<Option<FlashStorage<'static>>>> =
    Mutex::new(RefCell::new(None));
static IP: Mutex<CriticalSectionRawMutex, RefCell<String<16>>> = Mutex::new(RefCell::new(String::new()));

/// Load settings from flash once at boot and keep the flash handle for saves.
pub fn init(mut flash: FlashStorage<'static>) -> Settings {
    let st = Settings::load(&mut flash);
    SETTINGS.lock(|s| *s.borrow_mut() = Some(st.clone()));
    FLASH.lock(|f| *f.borrow_mut() = Some(flash));
    st
}

pub fn settings() -> Settings {
    SETTINGS.lock(|s| s.borrow().clone().unwrap_or_default())
}

/// Read the settings in place, without a copy (a whole copy is ~1.7 KB:
/// two of them overflowed the UI core's stack on 2026-11-27).
pub fn with_settings<R>(f: impl FnOnce(&Settings) -> R) -> R {
    // Loaded by `init` before any task starts.
    SETTINGS.lock(|s| f(s.borrow().as_ref().expect("settings loaded")))
}

/// Change the settings in place, use them now and save them from core 0
/// (like [`save_soon`], without a copy on the caller's stack).
pub fn update_soon(f: impl FnOnce(&mut Settings), restart: bool) {
    SETTINGS.lock(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            f(st);
        }
    });
    if restart {
        RESTART.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    SAVE.signal(());
}

/// A save waiting for [`save_task`], and whether to restart after it.
static SAVE: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> = embassy_sync::signal::Signal::new();
static RESTART: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Use these settings now and save them from core 0. A flash write from the
/// UI's core (1) parks core 0 mid-Wi-Fi / Bluetooth and crashes the dial
/// (2026-11-25), so the UI never writes flash itself.
pub fn save_soon(st: Settings, restart: bool) {
    SETTINGS.lock(|s| *s.borrow_mut() = Some(st));
    if restart {
        RESTART.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    SAVE.signal(());
}

/// Runs on core 0: does the saves [`save_soon`] asks for.
pub async fn save_task() -> ! {
    loop {
        SAVE.wait().await;
        // A flash write stalls the radio code for ~0.1 s: with a page on
        // Bluetooth that fails its writes (its waterfall then drops to
        // 8-byte pieces for good) or loses the link. Wait until it has gone;
        // the setting is already in use.
        let restart = RESTART.load(core::sync::atomic::Ordering::Relaxed);
        while !restart && crate::radio::uber::VIA_BLE.load(core::sync::atomic::Ordering::Relaxed) {
            embassy_time::Timer::after(embassy_time::Duration::from_secs(2)).await;
        }
        let mut ok = save_settings(settings());
        // No 4 KB free on the heap: try again for up to a minute (the
        // setting is in use already; only the flash copy waits).
        let mut tries = 0;
        while !ok && crate::settings::NO_MEM.swap(false, core::sync::atomic::Ordering::Relaxed) && tries < 30 {
            tries += 1;
            embassy_time::Timer::after(embassy_time::Duration::from_secs(2)).await;
            ok = save_settings(settings());
        }
        log::info!("settings: saved {ok}");
        if RESTART.load(core::sync::atomic::Ordering::Relaxed) {
            log::info!("settings: restarting");
            esp_hal::system::software_reset();
        }
    }
}

/// The flash, for a firmware update (`crate::ota`). Core 0 only, like the
/// settings saves; None before [`init`].
pub fn with_flash<R>(f: impl FnOnce(&mut FlashStorage<'static>) -> R) -> Option<R> {
    FLASH.lock(|fl| fl.borrow_mut().as_mut().map(f))
}

pub fn save_settings(st: Settings) -> bool {
    let ok = FLASH.lock(|f| f.borrow_mut().as_mut().map(|fl| st.save(fl)).unwrap_or(false));
    if ok {
        SETTINGS.lock(|s| *s.borrow_mut() = Some(st));
    }
    ok
}

pub fn set_ip(ip: &str) {
    IP.lock(|s| {
        let mut s = s.borrow_mut();
        s.clear();
        let _ = s.push_str(ip);
    });
}

pub fn ip() -> String<16> {
    IP.lock(|s| s.borrow().clone())
}

// ---- The USB log, written without ever waiting with interrupts off -------
//
// esp-println's USB writer waits for the port's 64-byte FIFO inside its lock,
// with interrupts disabled (50 000 polls, several ms) whenever the FIFO is
// full, i.e. whenever nobody reads the port. On 2026-11-26 the dial froze
// three times, each a few minutes after the Mac stopped reading its log: the
// scheduler's timer (TIMG0) was armed with its alarm never firing, so nothing
// that waits on time ran again (read with a debugger: `timer_tick_handler`
// never reached, core 0 spinning in the Wi-Fi task's semaphore wait, core 1
// idle). esp-rtos 0.4.0 arms that timer for "next wake-up minus now"; a
// wake-up that is already past when it is armed (after a long interrupt-free
// stretch) is the likely way it is lost. So here the waiting is done with
// interrupts as the caller has them (normally on), and a full FIFO costs one
// short wait and then nothing until the host reads again.

const USB_FIFO: *mut u32 = 0x6003_8000 as *mut u32;
const USB_CONF: *mut u32 = 0x6003_8004 as *mut u32;
/// One writer at a time (both cores log; UberSDR frames share the port).
static USB_BUSY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The host is not reading: don't wait for it again until the FIFO has room.
static USB_STUCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn usb_full() -> bool {
    // SERIAL_IN_EP_DATA_FREE (bit 1) clear = no room.
    unsafe { USB_CONF.read_volatile() & 0b10 == 0 }
}

fn usb_flush() {
    unsafe { USB_CONF.write_volatile(0b1) };
}

/// Bytes into the FIFO; false = the host is not taking them (the rest of
/// this write is dropped).
fn usb_put(bytes: &[u8]) -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    for &b in bytes {
        if usb_full() {
            usb_flush();
            if USB_STUCK.load(Relaxed) {
                return false;
            }
            // A reading host empties the FIFO within a USB frame (1 ms).
            let mut n = 0u32;
            while usb_full() {
                n += 1;
                if n > 30_000 {
                    USB_STUCK.store(true, Relaxed);
                    return false;
                }
                core::hint::spin_loop();
            }
        }
        USB_STUCK.store(false, Relaxed);
        unsafe { USB_FIFO.write_volatile(b as u32) };
    }
    true
}

/// Take the port (false = busy too long: the caller drops its output. A
/// writer that interrupted the holder on its own core would wait for ever).
fn usb_take() -> bool {
    use core::sync::atomic::Ordering::Acquire;
    let mut n = 0u32;
    while USB_BUSY.swap(true, Acquire) {
        n += 1;
        if n > 5_000 {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn usb_release() {
    usb_flush();
    USB_BUSY.store(false, core::sync::atomic::Ordering::Release);
}

/// Write raw bytes to the USB port in one piece (the UberSDR frames).
pub fn usb_write(bytes: &[u8]) {
    if usb_take() {
        usb_put(bytes);
        usb_release();
    }
}

struct UsbLine(bool);

impl core::fmt::Write for UsbLine {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if self.0 {
            self.0 = usb_put(s.as_bytes());
        }
        Ok(())
    }
}

struct UsbLog;

impl log::Log for UsbLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        use core::fmt::Write as _;
        if !self.enabled(r.metadata()) || !usb_take() {
            return;
        }
        // The same look as esp-println's logger: colour, level, text.
        let (colour, name) = match r.level() {
            log::Level::Error => ("\x1b[31m", "ERROR"),
            log::Level::Warn => ("\x1b[33m", "WARN"),
            _ => ("\x1b[32m", "INFO"),
        };
        let mut w = UsbLine(true);
        let _ = write!(w, "{colour}{name} - {}\x1b[0m\r\n", r.args());
        usb_release();
    }

    fn flush(&self) {}
}

/// Send `log`'s output to the USB port (instead of esp-println's logger).
pub fn log_init() {
    static LOG: UsbLog = UsbLog;
    let _ = log::set_logger(&LOG);
    log::set_max_level(log::LevelFilter::Info);
}

// ---- Health, for the web page's /status ----------------------------------

/// How often the guard re-armed the scheduler's timer since start.
pub static GUARD_REARMS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// Why the chip last started (set once at boot).
static RESET_REASON: Mutex<CriticalSectionRawMutex, RefCell<String<32>>> = Mutex::new(RefCell::new(String::new()));

pub fn set_reset_reason(s: &str) {
    RESET_REASON.lock(|r| {
        let mut r = r.borrow_mut();
        r.clear();
        let _ = r.push_str(&s[..s.len().min(32)]);
    });
}

pub fn reset_reason() -> String<32> {
    RESET_REASON.lock(|r| r.borrow().clone())
}

/// What the guard recorded at the last freeze (set once at boot; empty =
/// none since the last power-on).
static FREEZE_NOTE: Mutex<CriticalSectionRawMutex, RefCell<String<128>>> = Mutex::new(RefCell::new(String::new()));

pub fn set_freeze_note(s: &str) {
    FREEZE_NOTE.lock(|r| {
        let mut r = r.borrow_mut();
        r.clear();
        let _ = r.push_str(&s[..s.len().min(128)]);
    });
}

pub fn freeze_note() -> String<128> {
    FREEZE_NOTE.lock(|r| r.borrow().clone())
}

// ---- The Wi-Fi networks the dial hears, for the setup page ---------------

/// A network: its name and the strongest signal heard for it, dBm.
/// Join this network now (the dial menu's Wi-Fi list): `wifi_task` drops
/// the link and joins again by the saved `wifi_pick`.
pub static WIFI_REJOIN: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> = embassy_sync::signal::Signal::new();
static WIFI_NOW: Mutex<CriticalSectionRawMutex, RefCell<String<32>>> = Mutex::new(RefCell::new(String::new()));

/// The network the dial is on (empty = none).
pub fn wifi_now() -> String<32> {
    WIFI_NOW.lock(|n| n.borrow().clone())
}

pub fn set_wifi_now(name: &str) {
    WIFI_NOW.lock(|n| {
        let mut n = n.borrow_mut();
        n.clear();
        let _ = n.push_str(&name[..name.len().min(32)]);
    });
}

pub type Net = (String<32>, i8);
static NETS: Mutex<CriticalSectionRawMutex, RefCell<heapless::Vec<Net, 10>>> = Mutex::new(RefCell::new(heapless::Vec::new()));
/// The setup page asks for a new scan; the task that owns the radio does it.
pub static SCAN: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> = embassy_sync::signal::Signal::new();
/// A scan has finished (its result is in [`nets`]).
pub static SCAN_DONE: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> = embassy_sync::signal::Signal::new();

/// Start a new list (a scan's results follow with [`net_seen`]).
pub fn nets_clear() {
    NETS.lock(|n| n.borrow_mut().clear());
}

/// One access point heard: kept once per name, with its best signal,
/// strongest first. Hidden (empty) names are left out.
pub fn net_seen(ssid: &str, dbm: i8) {
    if ssid.is_empty() {
        return;
    }
    NETS.lock(|n| {
        let mut n = n.borrow_mut();
        if let Some(e) = n.iter_mut().find(|e| e.0.as_str() == ssid) {
            e.1 = e.1.max(dbm);
        } else {
            let mut name: String<32> = String::new();
            let _ = name.push_str(&ssid[..ssid.len().min(32)]);
            // Full: a stronger one takes the weakest one's place.
            if let Err(e) = n.push((name, dbm))
                && n.last().is_some_and(|l| l.1 < dbm)
            {
                *n.last_mut().unwrap() = e;
            }
        }
        n.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    });
}

pub fn nets() -> heapless::Vec<Net, 10> {
    NETS.lock(|n| n.borrow().clone())
}
