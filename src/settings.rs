//! Dial settings, kept as `key=value` lines in the `dialcfg` flash partition
//! (partitions.csv). Text rather than a binary struct, so a dump is readable
//! and adding a field never needs a migration.
//!
//! Nothing here is compiled in: Wi-Fi credentials and the radio address come
//! from the setup portal (shack rule: captive portal, never compile-time
//! secrets).

use esp_storage::FlashStorage;
use heapless::String;

/// Must match the `dialcfg` offset in partitions.csv.
pub const SETTINGS_OFFSET: u32 = 0x80_0000;
const MAGIC: &str = "KD1\n";
/// Room for the Wi-Fi password, the HA token (~190 chars) and the entity list.
const MAX: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    /// SmartSDR API, TCP 4992, straight to the radio.
    Flex,
    /// AetherSDR TCI WebSocket.
    Tci,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub ssid: String<32>,
    pub pass: String<64>,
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
    pub ha_port: u16,
    /// Long-lived access token (HA profile -> Security). Never shown back on
    /// the settings page.
    pub ha_token: String<256>,
    /// Comma-separated `entity_id` or `entity_id=Label`, up to [`HA_MAX`].
    pub ha_entities: String<640>,
    /// Set by a 5 s hold on the screen: the next boot starts the setup
    /// hotspot (and clears this flag), keeping everything else.
    pub force_setup: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ssid: String::new(),
            pass: String::new(),
            backend: Backend::Flex,
            flex_host: String::new(),
            flex_bind: false,
            tci_host: String::new(),
            tci_port: 50001,
            haptic: true,
            led_ring: true,
            ha_host: String::new(),
            ha_port: 8123,
            ha_token: String::new(),
            ha_entities: String::new(),
            force_setup: false,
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
        !self.ssid.is_empty()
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
                "ha_port" => st.ha_port = v.parse().unwrap_or(8123),
                "ha_token" => st.ha_token = s(v),
                "ha_entities" => st.ha_entities = s(v),
                "force_setup" => st.force_setup = v == "1",
                _ => {}
            }
        }
        st
    }

    pub fn to_text(&self) -> String<MAX> {
        use core::fmt::Write;
        let mut out: String<MAX> = String::new();
        let _ = write!(
            out,
            "{MAGIC}ssid={}\npass={}\nbackend={}\nflex_host={}\nflex_bind={}\ntci_host={}\ntci_port={}\nhaptic={}\nled_ring={}\nha_host={}\nha_port={}\nha_token={}\nha_entities={}\nforce_setup={}\n",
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
            self.ha_entities,
            self.force_setup as u8,
        );
        out
    }

    pub fn load(flash: &mut FlashStorage<'_>) -> Self {
        let mut buf = [0u8; MAX];
        if let Err(e) = flash.read(SETTINGS_OFFSET, &mut buf) {
            log::warn!("settings read: {e:?}");
            return Settings::default();
        }
        let len = buf.iter().position(|&b| b == 0 || b == 0xFF).unwrap_or(MAX);
        match core::str::from_utf8(&buf[..len]) {
            Ok(t) if t.starts_with(MAGIC) => Settings::parse(&t[MAGIC.len()..]),
            _ => Settings::default(),
        }
    }

    pub fn save(&self, flash: &mut FlashStorage<'_>) -> bool {
        let text = self.to_text();
        let mut buf = [0u8; MAX];
        buf[..text.len()].copy_from_slice(text.as_bytes());
        // FlashStorage::write does read-modify-write and erases as needed.
        match flash.write(SETTINGS_OFFSET, &buf) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("settings write: {e:?}");
                false
            }
        }
    }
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
    for pair in body.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        match k {
            "ssid" => st.ssid = url_decode(v),
            // An empty password field keeps the stored one, so the page never
            // has to echo the password back.
            "pass" if !v.is_empty() => st.pass = url_decode(v),
            "backend" => st.backend = if v == "tci" { Backend::Tci } else { Backend::Flex },
            "flex_host" => st.flex_host = url_decode(v),
            "tci_host" => st.tci_host = url_decode(v),
            "tci_port" => st.tci_port = url_decode::<8>(v).parse().unwrap_or(50001),
            "ha_host" => st.ha_host = url_decode(v),
            "ha_port" => st.ha_port = url_decode::<8>(v).parse().unwrap_or(8123),
            // Like the Wi-Fi password: empty keeps the stored token.
            "ha_token" if !v.is_empty() => st.ha_token = url_decode(v),
            "ha_entities" => st.ha_entities = clean_entities(&url_decode::<1024>(&lines_to_commas(v))),
            _ => {}
        }
    }
    // Checkboxes are absent from the body when unticked.
    st.flex_bind = kv_form(body, "flex_bind");
    st.haptic = kv_form(body, "haptic");
    st.led_ring = kv_form(body, "led_ring");
    st
}

/// Most entities the HA page lists (one LED each on the 13-LED ring).
pub const HA_MAX: usize = 12;

/// The textarea sends one entity per line: turn the encoded line breaks into
/// commas before decoding (the decoder drops newlines).
fn lines_to_commas(v: &str) -> String<2048> {
    let mut out: String<2048> = String::new();
    let mut rest = v;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("%0D%0A").or_else(|| rest.strip_prefix("%0A")).or_else(|| rest.strip_prefix("%0D")) {
            let _ = out.push_str("%2C");
            rest = r;
        } else {
            let mut cs = rest.chars();
            if let Some(c) = cs.next() {
                let _ = out.push(c);
            }
            rest = cs.as_str();
        }
    }
    out
}

/// Keep only well-formed `domain.object_id[=Label]` items, at most HA_MAX.
pub fn clean_entities(v: &str) -> String<640> {
    let mut out: String<640> = String::new();
    let mut n = 0;
    for item in v.split(',') {
        let item = item.trim();
        let (id, label) = match item.split_once('=') {
            Some((i, l)) => (i.trim(), l.trim()),
            None => (item, ""),
        };
        let id_ok = id.len() <= 64
            && id.split_once('.').is_some_and(|(d, o)| !d.is_empty() && !o.is_empty())
            && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
        if !id_ok || n == HA_MAX {
            continue;
        }
        let mut one: String<100> = String::new();
        let _ = one.push_str(id);
        if !label.is_empty() {
            let _ = one.push('=');
            for c in label.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(24) {
                let _ = one.push(c);
            }
        }
        if (!out.is_empty() && out.push(',').is_err()) || out.push_str(&one).is_err() {
            break;
        }
        n += 1;
    }
    out
}

fn kv_form(body: &str, key: &str) -> bool {
    body.split('&').any(|p| p.split_once('=').map(|(k, _)| k == key).unwrap_or(false))
}
