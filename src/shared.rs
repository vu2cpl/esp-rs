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
        let ok = save_settings(settings());
        log::info!("settings: saved {ok}");
        if RESTART.load(core::sync::atomic::Ordering::Relaxed) {
            log::info!("settings: restarting");
            esp_hal::system::software_reset();
        }
    }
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
