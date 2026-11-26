//! The dial's screens as plain code: no hardware, no network.
//!
//! The firmware draws into its PSRAM frame; `tools/render` draws the same
//! screens into a PNG on the Mac, so a screen can be checked before it is
//! flashed.

#![no_std]

pub mod ha_input;
pub mod flex_view;
pub mod ha_view;
pub mod icons;
pub mod lvfont;
pub mod model;
pub mod theme;
pub mod tx_view;
pub mod uber_menu;
pub mod uber_view;
