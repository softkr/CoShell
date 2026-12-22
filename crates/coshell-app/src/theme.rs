//! Design tokens: neutral surfaces, hairline separators drawn as a translucent wash of the ink.
//! Flat: no gradients, no coloured glows. Two appearances ([`DARK`], [`LIGHT`]) share the roles.
//!
//! Colour is kept for meaning. What is acted on is light on dark (the accent is the ink itself),
//! so the only hues on screen say something: which environment a session is on ([`env`]), and
//! whether something is fine, running, asking for care or broken.

use iced::Color;

const fn hex(rgb: u32) -> Color {
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;

macro_rules! palette {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        /// Every colour the app's own surfaces are drawn with, for one appearance.
        pub struct Palette { $(pub $name: Color,)* }
        $($(#[$doc])* pub fn $name() -> Color { current().$name })*
    };
}

palette! {
    /// Surfaces: the terminal canvas.
    bg_0,
    /// Bars and panels.
    bg_1,
    /// Elevated controls.
    bg_2,
    /// Cards on the canvas (command blocks, chat bubbles): a faint lift.
    card,
    /// Chips and quiet buttons inside cards.
    chip,
    /// The row that is current (a tab, a server, a file, a page of settings): a neutral wash,
    /// the same everywhere. The accent is for what is acted on.
    selected,
    /// The row under the pointer.
    hover,
    /// A button standing on a surface: at rest, under the pointer, pressed.
    raised,
    raised_hover,
    raised_press,
    /// The hairline round a control.
    edge,
    /// The chosen part of a segmented control, and the trough the parts lie in.
    segment,
    trough,
    /// Where something is typed.
    field,
    /// The ring round the field that has the keyboard: the system's blue.
    focus,
    /// The ground of a button that loses something, under white words.
    danger,
    /// Under anything that floats over the window: dialogs, menus, the toast.
    shadow,
    /// Hairline.
    line,
    /// Stronger border.
    line_2,
    /// Text: primary.
    text,
    /// Secondary labels.
    text_2,
    /// Tertiary labels.
    text_3,
    /// The strongest neutral: white on dark, black on light.
    slate_100,
    slate_300,
    /// A dim neutral: marks that are off.
    slate_600,
    blue,
    green,
    orange,
    purple,
    teal,
    amber_200,
    /// What is acted on: the ink itself, against the surface. No hue of its own, so it is
    /// never mistaken for an environment or a state.
    accent,
    /// Accent as text.
    accent_tx,
    /// Stronger accent: hovered links and labels.
    accent_hi,
    /// Text and icons on an accent, warning or error ground.
    on_accent,
    ok,
    /// Asking for care (a changing command, a missing key). Yellow, so it is not read as the
    /// production environment's orange.
    warn,
    err,
    err_tx,
    /// Working directories and paths.
    info,
    /// Environment: production.
    env_prod,
    /// Staging.
    env_stage,
    /// Development.
    env_dev,
    /// Text selected in the stream (a reply, a question, IN / OUT), the terminal's own selection colour.
    selection,
    /// The sidebar: on macOS a tint over the blurred desktop behind the window (the window is
    /// transparent there, see `main.rs`); a plain panel elsewhere. Dense enough that whatever
    /// is behind it still leaves a panel its labels read on.
    sidebar,
    /// Over the window, under a dialog.
    scrim,
}

/// Dark: neutral graphite, hues from the macOS dark system colours.
pub const DARK: Palette = Palette {
    bg_0: hex(0x17181B),
    bg_1: hex(0x1D1E22),
    bg_2: hex(0x26272C),
    card: alpha(WHITE, 0.055),
    chip: alpha(WHITE, 0.07),
    selected: alpha(WHITE, 0.10),
    hover: alpha(WHITE, 0.06),
    raised: alpha(WHITE, 0.085),
    raised_hover: alpha(WHITE, 0.13),
    raised_press: alpha(WHITE, 0.055),
    edge: alpha(WHITE, 0.10),
    segment: alpha(WHITE, 0.15),
    trough: alpha(BLACK, 0.22),
    field: alpha(BLACK, 0.24),
    focus: hex(0x3D9BFF),
    danger: hex(0xD62F26),
    shadow: alpha(BLACK, 0.4),
    line: alpha(WHITE, 0.09),
    line_2: alpha(WHITE, 0.15),
    text: hex(0xF5F5F7),
    text_2: hex(0xB4B5BB),
    text_3: hex(0x94959C),
    slate_100: hex(0xFFFFFF),
    slate_300: hex(0xD1D1D6),
    slate_600: hex(0x545458),
    blue: hex(0x0A84FF),
    green: hex(0x30D158),
    orange: hex(0xFF9F0A),
    purple: hex(0xBF5AF2),
    teal: hex(0x64D2FF),
    amber_200: hex(0xFFD08A),
    accent: hex(0xF5F5F7),
    accent_tx: hex(0xF5F5F7),
    accent_hi: WHITE,
    on_accent: hex(0x17181B),
    ok: hex(0x30D158),
    warn: hex(0xFFD60A),
    err: hex(0xFF453A),
    err_tx: hex(0xFF6961),
    info: hex(0x4DA3FF),
    env_prod: hex(0xFF9F0A),
    env_stage: hex(0x64D2FF),
    env_dev: hex(0xB79CFF),
    selection: hex(0x1F3A5F),
    sidebar: if cfg!(target_os = "macos") { alpha(hex(0x1D1E22), 0.74) } else { hex(0x111112) },
    scrim: alpha(BLACK, 0.45),
};

/// Light: the same roles on paper. Hues are darkened until they read as text on it.
pub const LIGHT: Palette = Palette {
    bg_0: hex(0xFCFCFD),
    bg_1: hex(0xF1F2F4),
    bg_2: hex(0xFFFFFF),
    card: hex(0xFFFFFF),
    chip: alpha(BLACK, 0.06),
    selected: alpha(BLACK, 0.09),
    hover: alpha(BLACK, 0.05),
    raised: WHITE,
    raised_hover: hex(0xF4F5F7),
    raised_press: hex(0xE8E9ED),
    edge: alpha(BLACK, 0.13),
    segment: WHITE,
    trough: alpha(BLACK, 0.07),
    field: WHITE,
    focus: hex(0x2F80ED),
    danger: hex(0xD62F26),
    shadow: alpha(BLACK, 0.18),
    line: alpha(BLACK, 0.10),
    line_2: alpha(BLACK, 0.20),
    text: hex(0x1F2328),
    text_2: hex(0x57606A),
    text_3: hex(0x5E666E),
    slate_100: hex(0x000000),
    slate_300: hex(0x32383F),
    slate_600: hex(0xAFB4BB),
    blue: hex(0x0A5FCB),
    green: hex(0x17702F),
    orange: hex(0xA84400),
    purple: hex(0x7340D6),
    teal: hex(0x176F75),
    amber_200: hex(0x7D4E00),
    accent: hex(0x1F2328),
    accent_tx: hex(0x1F2328),
    accent_hi: BLACK,
    on_accent: hex(0xFCFCFD),
    ok: hex(0x17702F),
    warn: hex(0x8A5A00),
    err: hex(0xCF222E),
    err_tx: hex(0xCF222E),
    info: hex(0x0A5FCB),
    env_prod: hex(0xA84400),
    env_stage: hex(0x176F75),
    env_dev: hex(0x6B3FD4),
    selection: hex(0xB6D7FF),
    sidebar: if cfg!(target_os = "macos") { alpha(hex(0xF1F2F4), 0.80) } else { hex(0xECEDF0) },
    scrim: alpha(BLACK, 0.25),
};

static LIGHT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The appearance the app is drawn in. Process-wide, like the language: every surface reads
/// its colours through the functions above when it is drawn.
pub fn set_light(on: bool) {
    LIGHT_ON.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed)
}

fn current() -> &'static Palette {
    if is_light() { &LIGHT } else { &DARK }
}

/// The ink at `a` opacity: a wash that lifts a surface (white on dark, black on light).
pub fn wash(a: f32) -> Color {
    alpha(if is_light() { BLACK } else { WHITE }, a)
}

/// The colour of a session's environment; none for a server that is not marked.
pub fn env(e: crate::hosts::Env) -> Option<Color> {
    use crate::hosts::Env;
    match e {
        Env::Prod => Some(env_prod()),
        Env::Stage => Some(env_stage()),
        Env::Dev => Some(env_dev()),
        Env::None => None,
    }
}

// type scale: the smallest is for figures and badges only; Hangul does not read below it.
pub const FS_XS: f32 = 11.0;
/// Secondary text: labels, hints, addresses.
pub const FS_S: f32 = 12.0;
/// Body text, controls, the terminal's stream.
pub const FS_M: f32 = 13.0;
/// A question, a dialog's lead line.
pub const FS_L: f32 = 15.0;
/// A page's title.
pub const FS_XL: f32 = 20.0;

// corner radius: small marks and chips / controls and rows / cards, dialogs, the dock
pub const R_S: f32 = 4.0;
pub const R_M: f32 = 6.0;
pub const R_L: f32 = 8.0;
// spacing between things in a row or column comes from one scale: 2 4 6 8 10 12 16 20 24
// (1 only between rows of a dense list).

/// `c` at `alpha` opacity.
pub const fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// The palette command output is drawn with on the app's own cards: the one that reads on them.
pub fn card_palette() -> &'static TermPalette {
    if is_light() { &TERM_LIGHT } else { &TERM_DARK }
}

/// Palette for a terminal colour scheme.
pub fn term_palette(scheme: crate::settings::Scheme) -> &'static TermPalette {
    use crate::settings::Scheme;
    match scheme {
        Scheme::Dark => &TERM_DARK,
        Scheme::SolarizedDark => &TERM_SOLARIZED_DARK,
        Scheme::Light => &TERM_LIGHT,
    }
}

/// Terminal palette: 16 ANSI colours + default fg/bg/cursor.
pub struct TermPalette {
    pub ansi: [Color; 16],
    pub fg: Color,
    pub bg: Color,
    pub cursor: Color,
    /// Background of selected cells.
    pub selection: Color,
}

pub const TERM_DARK: TermPalette = TermPalette {
    ansi: [
        hex(0x484F58), // black
        hex(0xFF7B72), // red
        hex(0x56D364), // green
        hex(0xE3B341), // yellow
        hex(0x79C0FF), // blue
        hex(0xD2A8FF), // magenta
        hex(0x56D4DD), // cyan
        hex(0xB1BAC4), // white
        hex(0x6E7681), // bright black
        hex(0xFFA198), // bright red
        hex(0x7EE787), // bright green
        hex(0xF2CC60), // bright yellow
        hex(0xA5D6FF), // bright blue
        hex(0xE2C5FF), // bright magenta
        hex(0xB3F0FF), // bright cyan
        hex(0xF0F6FC), // bright white
    ],
    fg: DARK.text,
    bg: DARK.bg_0,
    cursor: DARK.accent_tx,
    selection: DARK.selection,
};

pub const TERM_SOLARIZED_DARK: TermPalette = TermPalette {
    ansi: [
        hex(0x073642), // black
        hex(0xDC322F), // red
        hex(0x859900), // green
        hex(0xB58900), // yellow
        hex(0x268BD2), // blue
        hex(0xD33682), // magenta
        hex(0x2AA198), // cyan
        hex(0xEEE8D5), // white
        hex(0x586E75), // bright black (readable on the background)
        hex(0xCB4B16), // bright red
        hex(0x93A1A1), // bright green
        hex(0xB58900), // bright yellow
        hex(0x839496), // bright blue
        hex(0x6C71C4), // bright magenta
        hex(0x93A1A1), // bright cyan
        hex(0xFDF6E3), // bright white
    ],
    fg: hex(0x93A1A1),
    bg: hex(0x002B36),
    cursor: hex(0x93A1A1),
    selection: hex(0x0E4F60),
};

pub const TERM_LIGHT: TermPalette = TermPalette {
    ansi: [
        hex(0x24292F), // black
        hex(0xCF222E), // red
        hex(0x116329), // green
        hex(0x7D4E00), // yellow
        hex(0x0969DA), // blue
        hex(0x8250DF), // magenta
        hex(0x1B7C83), // cyan
        hex(0x6E7781), // white
        hex(0x57606A), // bright black
        hex(0xA40E26), // bright red
        hex(0x1A7F37), // bright green
        hex(0x633C01), // bright yellow
        hex(0x218BFF), // bright blue
        hex(0xA475F9), // bright magenta
        hex(0x3192AA), // bright cyan
        hex(0x8C959F), // bright white
    ],
    fg: hex(0x1F2328),
    bg: hex(0xFCFCFD),
    cursor: hex(0x1F2328),
    selection: hex(0xB6D7FF),
};

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn both_appearances_keep_text_and_meaning_readable() {
        for (name, p) in [("dark", &DARK), ("light", &LIGHT)] {
            // Everything that is written in a colour, on the canvas and on bars and panels.
            let inks = [
                ("text", p.text),
                ("text_2", p.text_2),
                ("text_3", p.text_3),
                ("accent", p.accent_tx),
                ("ok", p.ok),
                ("warn", p.warn),
                ("err_tx", p.err_tx),
                ("info", p.info),
                ("prod", p.env_prod),
                ("stage", p.env_stage),
                ("dev", p.env_dev),
                ("purple", p.purple),
            ];
            for (ink, c) in inks {
                for (ground, g) in [("bg_0", p.bg_0), ("bg_1", p.bg_1)] {
                    assert!(contrast(c, g) >= 4.5, "{name}: {ink} on {ground} is {:.2}", contrast(c, g));
                }
            }
            // A filled button: its label on the accent, the warning and the error.
            for (ground, g) in [("accent", p.accent), ("warn", p.warn), ("err", p.err)] {
                assert!(contrast(p.on_accent, g) >= 4.5, "{name}: label on {ground} is {:.2}", contrast(p.on_accent, g));
            }
            assert!(contrast(Color::WHITE, p.danger) >= 4.5, "{name}: label on danger is {:.2}", contrast(Color::WHITE, p.danger));
            // The two that must never be confused: care (warn) and production.
            assert_ne!(p.warn, p.env_prod, "{name}");
        }
    }

    #[test]
    fn the_app_starts_dark() {
        assert!(!is_light());
        assert_eq!(text(), DARK.text);
    }
}
