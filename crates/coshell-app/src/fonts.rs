//! The two faces: one for the interface, one for code (the terminal and whatever is typed
//! into it). Bundled ones are in `assets/fonts/README.md`; the code face can be any
//! fixed-width font installed on this computer.

use std::cell::Cell;
use std::sync::OnceLock;

use iced::Font;
use iced::advanced::graphics::text::cosmic_text::{fontdb, skrifa};
use iced::font::Weight;
use skrifa::MetadataProvider;

macro_rules! font_file {
    ($path:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/", $path)).as_slice()
    };
}

pub const FILES: [&[u8]; 6] = [
    font_file!("CoShellSans-Regular.ttf"),
    font_file!("CoShellSans-Medium.ttf"),
    font_file!("CoShellSans-SemiBold.ttf"),
    font_file!("CoShellSans-Bold.ttf"),
    // Regular and bold only: lighter emphasis (medium) draws as regular, semibold as bold.
    font_file!("HackNerdFont-Regular.ttf"),
    font_file!("HackNerdFont-Bold.ttf"),
];

/// On a Mac the system's own Korean face, whose Latin and Hangul share a baseline; elsewhere the
/// bundled Inter + Noto Sans KR. (San Francisco is spaced by a table this text engine does not
/// read, so its letters would touch.)
pub const SANS: Font = Font::with_name(if cfg!(target_os = "macos") { "Apple SD Gothic Neo" } else { "CoShell Sans" });
/// The bundled code face: the default, and where the icon glyphs are.
pub const HACK: Font = Font::with_name("Hack Nerd Font");

const WEIGHTS: [(u16, Weight); 9] = [
    (100, Weight::Thin),
    (200, Weight::ExtraLight),
    (300, Weight::Light),
    (400, Weight::Normal),
    (500, Weight::Medium),
    (600, Weight::Semibold),
    (700, Weight::Bold),
    (800, Weight::ExtraBold),
    (900, Weight::Black),
];

fn number(w: Weight) -> u16 {
    WEIGHTS.iter().find(|(_, x)| *x == w).map_or(400, |(n, _)| *n)
}

/// A code face: its name and the weights it comes in, one bit for each of `WEIGHTS`.
///
/// Asked for a weight a family lacks, the text engine draws those words in some other font, so
/// only weights that are there are ever asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    name: &'static str,
    weights: u16,
}

impl Face {
    pub const DEFAULT: Face = Face { name: "Hack Nerd Font", weights: 1 << 3 | 1 << 6 };

    /// This face at `w`, or at the nearest weight it has (the heavier of two as near).
    pub fn at(self, w: Weight) -> Font {
        let near = WEIGHTS.iter().enumerate().filter(|(i, _)| self.weights & (1 << i) != 0).min_by_key(|(_, (n, _))| (n.abs_diff(number(w)), u16::MAX - n));
        Font { weight: near.map_or(Weight::Normal, |(_, (_, w))| *w), ..Font::with_name(self.name) }
    }
}

thread_local! {
    /// The code face and size in use. Everything is drawn on one thread; a test has its own.
    static CODE: Cell<(Face, f32)> = const { Cell::new((Face::DEFAULT, crate::settings::FONT_SIZE_DEFAULT)) };
}

/// Use `family` (empty or not installed: the bundled one) at `size` for code from now on.
pub fn set_code(family: &str, size: f32) {
    let (now, _) = CODE.get();
    let face = if now.name == family { now } else { face(family).unwrap_or(Face::DEFAULT) };
    CODE.set((face, size));
}

/// The code face at a weight.
pub fn code(w: Weight) -> Font {
    CODE.get().0.at(w)
}

/// The code face, regular.
pub fn mono() -> Font {
    code(Weight::Normal)
}

/// The size of code in the terminal (the setting, ⌘+ and ⌘−).
pub fn code_size() -> f32 {
    CODE.get().1
}

/// The installed family called `name`, ready to draw.
pub fn face(name: &str) -> Option<Face> {
    if name.is_empty() {
        return Some(Face::DEFAULT);
    }
    let mut system = iced::advanced::graphics::text::font_system().write().ok()?;
    let db = system.raw().db_mut();
    let faces: Vec<fontdb::FaceInfo> = upright(db).filter(|f| f.families.iter().any(|(n, _)| n == name)).cloned().collect();
    let mut weights = faces.iter().fold(0, |all, f| all | bit(f.weight.0));
    // A variable font is listed at one weight only. Listing the others too lets them be asked
    // for; the engine then draws them along the font's weight axis.
    if let [only] = faces.as_slice()
        && let Some((min, max)) = db.with_face_data(only.id, weight_axis).flatten()
    {
        for (n, _) in WEIGHTS.into_iter().filter(|(n, _)| (min..=max).contains(&f32::from(*n)) && *n != only.weight.0) {
            db.push_face_info(fontdb::FaceInfo { weight: fontdb::Weight(n), ..only.clone() });
            weights |= bit(n);
        }
    }
    // iced wants a 'static family name; this leaks one short string per font chosen.
    (weights != 0).then(|| Face { name: Box::leak(name.to_string().into_boxed_str()), weights })
}

fn bit(weight: u16) -> u16 {
    WEIGHTS.iter().position(|(n, _)| *n == weight).map_or(0, |i| 1 << i)
}

fn upright(db: &fontdb::Database) -> impl Iterator<Item = &fontdb::FaceInfo> {
    db.faces().filter(|f| f.style == fontdb::Style::Normal && f.stretch == fontdb::Stretch::Normal)
}

fn weight_axis(data: &[u8], index: u32) -> Option<(f32, f32)> {
    let axis = skrifa::FontRef::from_index(data, index).ok()?.axes().get_by_tag(skrifa::Tag::new(b"wght"))?;
    Some((axis.min_value(), axis.max_value()))
}

/// Whether narrow and wide letters take the same room. Measured, not read from the font's own
/// flag: Korean coding fonts leave that off because their Hangul is twice as wide.
fn fixed_width(data: &[u8], index: u32) -> Option<bool> {
    let font = skrifa::FontRef::from_index(data, index).ok()?;
    let (map, metrics) = (font.charmap(), font.glyph_metrics(skrifa::instance::Size::unscaled(), skrifa::instance::LocationRef::default()));
    let mut widths = "iMW0 .".chars().map(|c| metrics.advance_width(map.map(c)?));
    let first = widths.next()??;
    Some(first > 0.0 && widths.all(|w| w == Some(first)))
}

/// A fixed-width family installed here.
#[derive(Debug)]
pub struct Installed {
    /// What the setting holds.
    pub name: String,
    /// What it is called in a list: its Korean name when it has one and the app speaks Korean.
    pub label: String,
    /// All its names, for searching.
    pub names: String,
    pub face: Face,
}

/// San Francisco Mono as the system carries it, hidden from font lists by its leading dot.
const SF_MONO: &str = ".SF NS Mono";

/// Every fixed-width family installed, by name. The first call reads each candidate's file
/// (some 40 ms for a Mac's fonts), so it waits until the setting is looked at.
pub fn installed() -> &'static [Installed] {
    static ALL: OnceLock<Vec<Installed>> = OnceLock::new();
    ALL.get_or_init(|| {
        let Ok(db) = iced::advanced::graphics::text::font_system().write().map(|mut s| s.raw().db().clone()) else { return Vec::new() };
        let mut found: std::collections::BTreeMap<String, Installed> = Default::default();
        for f in upright(&db) {
            let Some((name, _)) = f.families.first() else { continue };
            if (name.starts_with('.') && name != SF_MONO) || name == Face::DEFAULT.name {
                continue;
            }
            if found.contains_key(name) || db.with_face_data(f.id, fixed_width).flatten() != Some(true) {
                continue;
            }
            let label = match f.families.iter().find(|(_, l)| *l == fontdb::Language::Korean_Korea) {
                _ if name == SF_MONO => "SF Mono".to_string(),
                Some((korean, _)) if crate::i18n::current() != crate::i18n::Lang::En => korean.clone(),
                _ => name.clone(),
            };
            let names = f.families.iter().map(|(n, _)| n.as_str()).chain([label.as_str()]).collect::<Vec<_>>().join(" ");
            let Some(face) = face(name) else { continue };
            found.insert(name.clone(), Installed { name: name.clone(), label, names, face });
        }
        let mut all: Vec<Installed> = found.into_values().collect();
        all.sort_by_key(|f| f.label.to_lowercase());
        all
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_parse_with_the_expected_families() {
        let mut db = iced::advanced::graphics::text::cosmic_text::fontdb::Database::new();
        for f in super::FILES {
            db.load_font_data(f.to_vec());
        }
        let families: std::collections::BTreeSet<String> = db.faces().flat_map(|f| f.families.iter().map(|(n, _)| n.clone())).collect();
        assert_eq!(families.into_iter().collect::<Vec<_>>(), ["CoShell Sans", "Hack Nerd Font"]);
        let weights: Vec<u16> = db.faces().map(|f| f.weight.0).collect();
        assert_eq!(weights, [400, 500, 600, 700, 400, 700]);
    }

    #[test]
    fn only_weights_a_face_has_are_asked_for() {
        let at = |f: Face, w| f.at(w).weight;
        assert_eq!(at(Face::DEFAULT, Weight::Medium), Weight::Normal);
        assert_eq!(at(Face::DEFAULT, Weight::Semibold), Weight::Bold);
        let regular_only = Face { name: "x", weights: bit(400) };
        assert_eq!(at(regular_only, Weight::Bold), Weight::Normal);
        assert_eq!(at(Face { name: "x", weights: bit(400) | bit(600) }, Weight::Medium), Weight::Semibold, "the heavier of two as near");
    }

    #[test]
    fn a_font_that_is_not_here_gives_the_bundled_one() {
        set_code("No Such Font", 15.0);
        assert_eq!((mono(), code_size()), (HACK, 15.0));
    }

    /// The system's own fonts, which every Mac has.
    #[cfg(target_os = "macos")]
    #[test]
    fn installed_fixed_width_fonts_are_found() {
        let names: Vec<&str> = installed().iter().map(|f| f.name.as_str()).collect();
        assert!(["Menlo", "Monaco", SF_MONO].iter().all(|n| names.contains(n)), "{names:?}");
        assert!(["Helvetica", "Apple SD Gothic Neo", "Zapf Dingbats"].iter().all(|n| !names.contains(n)), "{names:?}");
        set_code("Menlo", 13.0);
        assert_eq!((code(Weight::Semibold).weight, mono().family), (Weight::Bold, iced::font::Family::Name("Menlo")));
        assert!(installed().iter().all(|f| f.face.weights != 0));
        // Variable: bold is drawn along its axis.
        assert_eq!(face(SF_MONO).unwrap().at(Weight::Bold).weight, Weight::Bold);
    }
}
