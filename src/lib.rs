#![no_std]

/// The build for other sites (`--features site`): no Home Assistant, no
/// shack addresses as defaults; the LP-500/700 and SPE meters are off until
/// set up (install.py or the setup page).
pub const SITE: bool = cfg!(feature = "site");

pub mod audio;
pub mod battery;
pub mod display;
pub mod ha;
pub mod hw;
pub mod media;
pub mod meters;
pub mod mic;
pub mod net;
pub mod ota;
pub mod shack;
pub mod name;
pub mod portal;
pub mod radio;
pub mod settings;
pub mod shared;
pub mod smartlink;
pub mod st77916_init;
pub mod tls12;
pub mod ui;
pub mod wg;
