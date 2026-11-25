//! What the HA pages show: pages and entities as HA's template returns them.
//! The firmware's `ha.rs` fills an [`HaState`] with [`parse`]; the renderer
//! fills one from a saved reply.

use heapless::{String, Vec};

/// Most pages (`Dial: ...` labels) and entities over all pages.
pub const PAGES_MAX: usize = 6;
pub const ENT_MAX: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HaLink {
    /// No HA address on the settings page.
    Off,
    Connecting,
    Up,
    /// HA answered 401: the token is wrong or was revoked.
    BadToken,
    /// The token works but its user is not an admin (template refused).
    NotAdmin,
    /// Can't reach HA (or it didn't answer).
    Down,
}

/// What the dial does with an entity, from its domain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// on/off: tap toggles.
    Toggle,
    /// scene / script: tap runs it.
    Run,
    /// button: tap presses it.
    Press,
    /// input_number: the knob sets the value, tap sends it.
    Number,
    /// sensors and anything else: shown, not touched.
    ReadOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Num {
    pub min: i32,
    pub max: i32,
    pub step: i32,
    /// A `script.<x>_go` exists for this `input_number.<x>_target`: sending
    /// the value also runs it (the rotator's GO).
    pub go: bool,
    /// A `script.<x>_stop` exists too (the rotator's STOP).
    pub stop: bool,
}

#[derive(Clone, Debug)]
pub struct Entity {
    pub id: String<64>,
    /// HA's name, without a "Shack " prefix and a "(...)" tail.
    pub name: String<32>,
    /// HA's state ("on", "off", "21.5", "unavailable"...).
    pub state: String<16>,
    pub unit: String<8>,
    /// The unit was degrees (dropped from `unit`: the fonts have no '°').
    pub deg: bool,
    pub kind: Kind,
    /// A tap asks first (everything that acts except lights,
    /// input_booleans, fans and media players).
    pub confirm: bool,
    /// Dimmable lights: HA's brightness, 0..=255 (0 while off).
    pub level: Option<u8>,
    pub num: Option<Num>,
}

impl Entity {
    pub fn domain(&self) -> &str {
        self.id.split('.').next().unwrap_or("")
    }

    pub fn is_on(&self) -> bool {
        matches!(self.state.as_str(), "on" | "open" | "playing" | "home" | "unlocked")
    }

    pub fn unavailable(&self) -> bool {
        matches!(self.state.as_str(), "unavailable" | "unknown" | "")
    }

    /// The state as a whole number ("315.0" -> 315).
    pub fn value(&self) -> Option<i32> {
        self.state.parse::<f32>().ok().map(|v| libm::roundf(v) as i32)
    }

    pub fn valuef(&self) -> Option<f32> {
        self.state.parse::<f32>().ok()
    }

    /// Brightness in percent for a dimmable light.
    pub fn pct(&self) -> Option<u8> {
        self.level.map(|l| ((l as u32 * 100 + 127) / 255) as u8)
    }

    /// A rotator target: an input_number in degrees with a GO script.
    pub fn is_compass(&self) -> bool {
        self.kind == Kind::Number && self.deg && self.num.is_some_and(|n| n.go)
    }
}

#[derive(Clone, Debug)]
pub struct HaPage {
    pub name: String<16>,
    /// The page's entities are `entities[start..start + len]`.
    pub start: u8,
    pub len: u8,
}

#[derive(Clone, Debug)]
pub struct HaState {
    pub link: HaLink,
    pub pages: Vec<HaPage, PAGES_MAX>,
    pub entities: Vec<Entity, ENT_MAX>,
}

impl Default for HaState {
    fn default() -> Self {
        Self::new()
    }
}

impl HaState {
    pub const fn new() -> Self {
        Self { link: HaLink::Off, pages: Vec::new(), entities: Vec::new() }
    }

    pub fn page(&self, p: usize) -> &[Entity] {
        match self.pages.get(p) {
            Some(pg) => {
                let a = (pg.start as usize).min(self.entities.len());
                let b = (a + pg.len as usize).min(self.entities.len());
                &self.entities[a..b]
            }
            None => &[],
        }
    }

    pub fn find(&self, id: &str) -> Option<&Entity> {
        self.entities.iter().find(|e| e.id == id)
    }

    /// The page shown as the lightning screen, if there is one.
    pub fn is_lightning(&self, p: usize) -> bool {
        self.pages.get(p).is_some_and(|pg| pg.name.eq_ignore_ascii_case("lightning"))
    }
}

pub fn kind_of(domain: &str) -> (Kind, bool) {
    match domain {
        // One tap, no question: harmless to get wrong.
        "light" | "input_boolean" | "fan" | "media_player" => (Kind::Toggle, false),
        // Ask first: these switch shack power or move things.
        "switch" | "automation" | "siren" | "humidifier" | "cover" => (Kind::Toggle, true),
        "scene" | "script" => (Kind::Run, true),
        "button" | "input_button" => (Kind::Press, true),
        "input_number" => (Kind::Number, false),
        _ => (Kind::ReadOnly, false),
    }
}

/// Copy text the screen fonts can draw (ASCII only), trimmed.
pub fn ascii<const N: usize>(v: &str) -> String<N> {
    let mut out: String<N> = String::new();
    for c in v.trim().chars() {
        let c = match c {
            // "27 °C" -> "27 C", "313 °" -> "313": the font has no degree sign.
            '°' => continue,
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => '-',
        };
        if out.push(c).is_err() {
            break;
        }
    }
    let t = out.trim_end().len();
    out.truncate(t);
    out
}

/// "rotator target" -> "Rotator target".
fn cap<const N: usize>(s: &mut String<N>) {
    if let Some(c) = s.chars().next()
        && c.is_ascii_lowercase()
    {
        let rest: String<N> = ascii(&s[1..]);
        s.clear();
        let _ = s.push(c.to_ascii_uppercase());
        let _ = s.push_str(&rest);
    }
}

/// Parse the template's output: `P|<page>` starts a page, then
/// `E|<id>|<name>|<state>|<unit>|<extra>` per entity. `extra` is the
/// brightness of a dimmable light, or `min,max,step,go,stop` of an
/// input_number. A page name may start with a number for its order
/// ("1 Shack"); the number is not shown.
pub fn parse(body: &str, st: &mut HaState) {
    st.pages.clear();
    st.entities.clear();
    for line in body.lines() {
        let mut f = line.split('|');
        match f.next() {
            Some("P") => {
                let raw = f.next().unwrap_or("").trim();
                let raw = raw.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
                let name = ascii(raw);
                let start = st.entities.len() as u8;
                if st.pages.push(HaPage { name, start, len: 0 }).is_err() {
                    break;
                }
            }
            Some("E") => {
                let Some(page) = st.pages.last_mut() else { continue };
                let id = f.next().unwrap_or("");
                let mut name: String<32> = ascii(f.next().unwrap_or(id));
                cap(&mut name);
                let state = ascii(f.next().unwrap_or(""));
                let raw_unit = f.next().unwrap_or("");
                let deg = raw_unit.contains('°') || raw_unit.trim().eq_ignore_ascii_case("deg");
                let unit = if deg { String::new() } else { ascii(raw_unit) };
                let extra = f.next().unwrap_or("");
                let domain = id.split('.').next().unwrap_or("");
                let (kind, confirm) = kind_of(domain);
                let level = if domain == "light" { extra.parse::<u8>().ok() } else { None };
                let num = if kind == Kind::Number {
                    let mut n = extra.split(',').map(|v| v.parse::<i32>().unwrap_or(0));
                    let min = n.next().unwrap_or(0);
                    let max = n.next().unwrap_or(100);
                    let step = n.next().unwrap_or(1);
                    let go = n.next() == Some(1);
                    let stop = n.next() == Some(1);
                    Some(Num { min, max: max.max(min), step: step.max(1), go, stop })
                } else {
                    None
                };
                let e = Entity { id: ascii(id), name, state, unit, deg, kind, confirm, level, num };
                if st.entities.push(e).is_err() {
                    break;
                }
                page.len += 1;
            }
            _ => {}
        }
    }
}
