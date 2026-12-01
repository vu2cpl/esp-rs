//! The dial's names, from the `callsign` setting (a callsign or a name,
//! up to 12 characters): "VU2CPL" on Bluetooth and the
//! UberSDR page, "VU2CPL-Dial" as the Flex station, "vu2cpl-dial" for
//! DHCP and "vu2cpl-knob-dial-setup" for the setup hotspot. Blank: the
//! same without the call ("Knob Dial", "knob-dial-setup").
//! (Manoj: just the call, no "Knob Dial" after it.)

use heapless::String;

fn call() -> String<12> {
    crate::shared::with_settings(|s| s.callsign.clone())
}

/// Letters, digits and '-' only (spaces and the rest become '-').
fn slug<const N: usize>(out: &mut String<N>, s: &str, lower: bool) {
    for c in s.trim().chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        let _ = out.push(if lower { c.to_ascii_lowercase() } else { c });
    }
}

/// "VU2CPL" (Bluetooth, the UberSDR page, the start-up chooser); "Knob
/// Dial" when no call is set.
pub fn label() -> String<24> {
    let c = call();
    let mut s = String::new();
    let _ = s.push_str(if c.trim().is_empty() { "Knob Dial" } else { c.trim() });
    s
}

/// "VU2CPL  home": the home receiver's row in the receiver list.
pub fn home() -> String<24> {
    let c = call();
    let mut s = String::new();
    let _ = s.push_str(if c.trim().is_empty() { "My" } else { c.trim() });
    let _ = s.push_str("  home");
    s
}

/// "VU2CPL-Dial": the station name the Flex shows (no spaces).
pub fn station() -> String<24> {
    let mut s = String::new();
    let c = call();
    if c.trim().is_empty() {
        let _ = s.push_str("KnobDial");
    } else {
        slug(&mut s, &c, false);
        let _ = s.push_str("-Dial");
    }
    s
}

/// "vu2cpl-dial": the DHCP host name the router lists.
pub fn host() -> String<32> {
    let mut s = String::new();
    let c = call();
    if c.trim().is_empty() {
        let _ = s.push_str("knob-dial");
    } else {
        slug(&mut s, &c, true);
        let _ = s.push_str("-dial");
    }
    s
}

/// "vu2cpl-knob-dial-setup": the setup hotspot.
pub fn ap_ssid() -> String<32> {
    let mut s = String::new();
    let c = call();
    if !c.trim().is_empty() {
        slug(&mut s, &c, true);
        let _ = s.push('-');
    }
    let _ = s.push_str("knob-dial-setup");
    s
}
