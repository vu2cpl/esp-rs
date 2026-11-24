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
