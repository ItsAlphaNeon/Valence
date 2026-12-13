//! Theme: the Electron build's design tokens (`theme.css`) resolved for the current palette,
//! light/dark scheme, density, accent and album-art colour, as a plain struct views read from.
//!
//! Inputs live in [`ThemeInputs`] (settings mirror, user themes, the playing album's colour, the
//! system appearance); [`ThemeInputs::build`] runs the same cascade the browser does over
//! `assets/theme.css` (see [`css`]) and fills [`Theme`]. The result is a GPUI global; changing an
//! input rebuilds it and refreshes every window.

pub mod css;

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use gpui::{App, Global, Hsla, Rgba as GRgba};
use serde::Deserialize;
use serde_json::Value;

use css::{Context, Rgba, TokenSheet, Tokens};

const THEME_CSS: &str = include_str!("../../assets/theme.css");

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Rgb {
    pub fn hex(s: &str) -> Option<Rgb> {
        let c = css::parse_color(s)?;
        Some(Rgb { r: c.r * 255., g: c.g * 255., b: c.b * 255. })
    }
    pub fn hsla(self) -> Hsla {
        GRgba { r: self.r / 255., g: self.g / 255., b: self.b / 255., a: 1. }.into()
    }
    pub fn alpha(self, a: f32) -> Hsla {
        GRgba { r: self.r / 255., g: self.g / 255., b: self.b / 255., a }.into()
    }
}

pub struct AccentPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub hex: &'static str,
    pub note: &'static str,
}

/// Accent presets (named after noble gases), as in `theme/accent.ts`. The first is the default.
pub const ACCENTS: &[AccentPreset] = &[
    AccentPreset { id: "neon", name: "Neon", hex: "#ff6b2c", note: "The logo’s orange" },
    AccentPreset { id: "oganesson", name: "Oganesson", hex: "#65ffa0", note: "Mint, like Musicolet" },
    AccentPreset { id: "argon", name: "Argon", hex: "#a78bfa", note: "Soft lavender" },
    AccentPreset { id: "helium", name: "Helium", hex: "#ffb45c", note: "Peach gold" },
    AccentPreset { id: "xenon", name: "Xenon", hex: "#5b9dff", note: "Electric blue" },
    AccentPreset { id: "krypton", name: "Krypton", hex: "#e9eef6", note: "Ice white" },
    AccentPreset { id: "radon", name: "Radon", hex: "#ff5f9e", note: "Rose pink" },
];

/// A palette: bundled (theme.css `data-theme`) or a user theme file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThemeDef {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// "light" / "dark"; "auto" or missing follows the system.
    pub scheme: Option<String>,
    #[serde(rename = "artTint")]
    pub art_tint: Option<bool>,
    pub accent: Option<String>,
    pub tokens: HashMap<String, String>,
    pub light: HashMap<String, String>,
    pub dark: HashMap<String, String>,
    /// Extra CSS: has no native equivalent and is ignored (reported in Settings → Appearance).
    pub css: Option<Value>,
    #[serde(skip)]
    pub file: Option<String>,
    #[serde(skip)]
    pub preview: Option<[&'static str; 4]>,
}

fn builtin(id: &str, name: &str, scheme: Option<&str>, description: &str, preview: [&'static str; 4]) -> ThemeDef {
    ThemeDef {
        id: id.into(),
        name: name.into(),
        description: Some(description.into()),
        scheme: scheme.map(Into::into),
        preview: Some(preview),
        ..Default::default()
    }
}

pub fn builtin_themes() -> Vec<ThemeDef> {
    vec![
        builtin("dark", "Dark", Some("dark"), "Ink and bone, the logo’s colours.", ["#1d2027", "#16181d", "#2a2d35", "#ede6d8"]),
        builtin("black", "Black (AMOLED)", Some("dark"), "Pure black, easy on OLED screens.", ["#0c0d10", "#000", "#1b1d22", "#ede6d8"]),
        builtin(
            "light",
            "Light",
            Some("light"),
            "Bone bars around off-white, with ink text.",
            ["#e9e5dc", "#f8f6f1", "#fffdf9", "#16181d"],
        ),
        builtin(
            "system",
            "Follow system",
            None,
            "Dark or Light, following your system setting.",
            ["#1d2027", "#16181d", "#f8f6f1", "#ede6d8"],
        ),
        builtin("midnight", "Midnight", Some("dark"), "Inky blue-black, cool and calm.", ["#121729", "#0d1120", "#222a45", "#fff"]),
        builtin("ember", "Ember", Some("dark"), "Warm, low-light browns.", ["#1c1611", "#16110d", "#30261e", "#fbf3ea"]),
        builtin("paper", "Paper", Some("light"), "Warm cream, like a liner note.", ["#ece4d7", "#faf6ef", "#fffdf8", "#2b241e"]),
    ]
}

/// User themes: `<library>/.valence/themes/*.json`.
#[derive(Debug, Clone, Default)]
pub struct UserThemes {
    pub dir: PathBuf,
    pub themes: Vec<ThemeDef>,
    pub errors: Vec<(String, String)>,
}

pub fn load_user_themes(dir: PathBuf) -> UserThemes {
    let mut out = UserThemes { dir: dir.clone(), ..Default::default() };
    let Ok(rd) = std::fs::read_dir(&dir) else { return out };
    let mut files: Vec<_> =
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))).collect();
    files.sort();
    for p in files {
        let file = p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let stem = p.file_stem().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        match std::fs::read_to_string(&p)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<ThemeDef>(&s).map_err(|e| e.to_string()))
        {
            Ok(mut t) => {
                if t.name.trim().is_empty() {
                    t.name = stem.clone();
                }
                t.id = format!("user:{stem}");
                t.file = Some(file);
                if matches!(t.scheme.as_deref(), Some("auto")) {
                    t.scheme = None;
                }
                out.themes.push(t);
            }
            Err(e) => out.errors.push((file, e)),
        }
    }
    out
}

/// What drives the theme: settings (`ui.*`), user themes, the playing album's colour, the OS.
#[derive(Clone)]
pub struct ThemeInputs {
    sheet: Arc<TokenSheet>,
    pub settings: HashMap<String, Value>,
    pub user: UserThemes,
    /// Vibrant colour of the playing album's art (`library:artColor`), if any.
    pub art: Option<Rgb>,
    pub system_dark: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtTheme {
    Off,
    Accent,
    Full,
}

/// Resolved tokens for the current state. Colours are GPUI `Hsla`. The full token set is kept
/// even where no view reads a token yet (user themes may set any of them).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Theme {
    pub dark: bool,
    pub theme_id: String,
    pub art_theme: ArtTheme,
    pub headers: bool,
    pub motion: bool,
    pub compact: bool,
    pub font_scale: f32,
    pub lyrics_scale: f32,
    pub zoom: f32,

    pub base: Hsla,
    pub panel: Hsla,
    pub panel_2: Hsla,
    pub card_hover: Hsla,
    pub elev: Hsla,
    pub elev_2: Hsla,
    pub surface: Hsla,
    pub surface_2: Hsla,
    pub surface_hover: Hsla,
    pub surface_active: Hsla,
    pub fg: Hsla,
    pub fg_2: Hsla,
    pub fg_3: Hsla,
    pub sep: Hsla,
    pub line: Hsla,
    pub border: Hsla,
    pub menu_sep: Hsla,
    pub danger: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub scrollbar: Hsla,
    pub scrollbar_hover: Hsla,
    pub accent: Hsla,
    pub accent_rgb: Rgb,
    pub accent_fg: Hsla,
    pub accent_soft: Hsla,
    pub accent_hover: Hsla,
    /// The playing album's header colour (`--art`), for full art theming and the mini player.
    pub art: Hsla,
    pub art_rgb: Rgb,
    pub shadow_pop: (f32, f32, f32, Hsla),

    pub r_xs: f32,
    pub r_sm: f32,
    pub r_md: f32,
    pub r_lg: f32,
    pub r_pill: f32,
    pub topbar_h: f32,
    pub playerbar_h: f32,
    pub sticky_top: f32,
    pub row_h: f32,
    pub row_h_plain: f32,
}

fn to_hsla(c: Rgba) -> Hsla {
    GRgba { r: c.r, g: c.g, b: c.b, a: c.a }.into()
}

fn lin(v: f32) -> f32 {
    let s = v / 255.;
    if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

pub fn lum(c: Rgb) -> f32 {
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

fn mix(c: Rgb, t: f32, toward: f32) -> Rgb {
    Rgb { r: c.r + (toward - c.r) * t, g: c.g + (toward - c.g) * t, b: c.b + (toward - c.b) * t }
}

/// Nudges the colour until it has ~3:1 contrast against the panel colour (accent.ts).
pub fn contrast_adjust(c: Rgb, dark: bool) -> Rgb {
    let bg = if dark { 0.007 } else { 1. };
    let mut cur = c;
    for _ in 0..14 {
        let l = lum(cur);
        let ratio = if dark { (l + 0.05) / (bg + 0.05) } else { (bg + 0.05) / (l + 0.05) };
        if ratio >= 3.2 {
            break;
        }
        cur = mix(cur, 0.12, if dark { 255. } else { 0. });
    }
    Rgb { r: cur.r.round(), g: cur.g.round(), b: cur.b.round() }
}

/// Black or white text on top of `c`, whichever contrasts better.
pub fn on_color(c: Rgb) -> Rgb {
    let l = lum(c);
    if (l + 0.05) / 0.05 >= 1.05 / (l + 0.05) { Rgb { r: 0., g: 0., b: 0. } } else { Rgb { r: 255., g: 255., b: 255. } }
}

/// A header-friendly version of an art colour: rich, mid-dark, never neon or muddy.
pub fn header_color(c: Rgb) -> Rgb {
    let (h, s, l) = css::rgb_to_hsl(c.r / 255., c.g / 255., c.b / 255.);
    let s2 = if s < 0.08 { s } else { s.max(0.32) }.min(0.72);
    let (r, g, b) = css::hsl_to_rgb(h, s2, l.clamp(0.24, 0.46));
    Rgb { r: (r * 255.).round(), g: (g * 255.).round(), b: (b * 255.).round() }
}

/// Resolves a `ui.accent` value (preset id, #hex, or legacy "art") to a hex colour.
pub fn accent_hex(v: Option<&Value>) -> &str {
    if let Some(Value::String(s)) = v {
        if s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit()) {
            return s.as_str();
        }
        if let Some(p) = ACCENTS.iter().find(|a| a.id == s) {
            return p.hex;
        }
    }
    ACCENTS[0].hex
}

impl ThemeInputs {
    pub fn new() -> Self {
        Self {
            sheet: Arc::new(TokenSheet::parse(THEME_CSS)),
            settings: HashMap::new(),
            user: UserThemes::default(),
            art: None,
            system_dark: true,
        }
    }

    fn str_setting(&self, k: &str) -> Option<&str> {
        self.settings.get(k).and_then(Value::as_str)
    }

    pub fn all_themes(&self) -> Vec<ThemeDef> {
        let mut v = builtin_themes();
        v.extend(self.user.themes.iter().cloned());
        v
    }

    /// The palette `ui.theme` names (legacy ids mapped), falling back to Dark.
    pub fn current_def(&self) -> ThemeDef {
        let id = self.str_setting("ui.theme").unwrap_or("dark");
        let id = match id {
            "oled" => "black",
            "musicolet" | "liquid-glass" | "liquid-glass-performance" | "solid-dark" => "dark",
            "solid-light" => "light",
            x => x,
        };
        self.all_themes().into_iter().find(|t| t.id == id).unwrap_or_else(|| builtin_themes().remove(0))
    }

    pub fn art_theme_setting(&self) -> ArtTheme {
        match self.str_setting("ui.artTheme") {
            Some("off") => ArtTheme::Off,
            Some("accent") => ArtTheme::Accent,
            Some("full") => ArtTheme::Full,
            _ => match self.str_setting("ui.accent") {
                Some(s) if s.starts_with('#') => ArtTheme::Off,
                _ => ArtTheme::Accent,
            },
        }
    }

    pub fn build(&self) -> Theme {
        let def = self.current_def();
        let dark = match def.scheme.as_deref() {
            Some("light") => false,
            Some("dark") => true,
            _ => self.system_dark,
        };
        let scheme = if dark { "dark" } else { "light" };
        let art_theme = if def.art_tint == Some(false) { ArtTheme::Off } else { self.art_theme_setting() };
        let ctx = Context {
            theme: if def.file.is_some() { scheme.to_string() } else { def.id.clone() },
            scheme: scheme.into(),
            art: match art_theme {
                ArtTheme::Off => "off",
                ArtTheme::Accent => "accent",
                ArtTheme::Full => "full",
            }
            .into(),
            density: if self.str_setting("ui.density") == Some("compact") { "compact" } else { "comfortable" }.into(),
            motion: self.str_setting("ui.motion").unwrap_or("system").into(),
        };
        // User theme rules cascade after theme.css, at `:root:root:root` specificity.
        let mut sheet = (*self.sheet).clone();
        if def.file.is_some() {
            let decls = |m: &HashMap<String, String>| {
                m.iter().map(|(k, v)| (k.trim_start_matches("--").to_string(), v.clone())).collect::<Vec<_>>()
            };
            sheet.push(vec![], 3, decls(&def.tokens));
            sheet.push(vec![("data-scheme".into(), "light".into())], 4, decls(&def.light));
            sheet.push(vec![("data-scheme".into(), "dark".into())], 4, decls(&def.dark));
        }
        // Accent: preset/custom colour, or the playing album's colour (accent.ts applyAccent).
        let chosen = self.settings.get("ui.accent");
        let fixed_hex = match chosen {
            Some(Value::String(s)) if s != "art" => accent_hex(chosen).to_string(),
            _ => def.accent.clone().unwrap_or_else(|| accent_hex(None).to_string()),
        };
        let fixed = Rgb::hex(&fixed_hex).unwrap_or(Rgb { r: 255., g: 107., b: 44. });
        let art = if art_theme != ArtTheme::Off { self.art } else { None };
        let tint = contrast_adjust(art.unwrap_or(fixed), dark);
        let art_rgb = if art_theme == ArtTheme::Full {
            art.map(header_color).unwrap_or(Rgb { r: 64., g: 64., b: 72. })
        } else {
            Rgb { r: 64., g: 64., b: 72. }
        };
        let fg_on = on_color(tint);
        let text_scale = match self.str_setting("ui.textSize") {
            Some("small") => 0.93,
            Some("large") => 1.07,
            Some("larger") => 1.14,
            _ => 1.,
        };
        let inline = vec![
            ("tint-r".to_string(), format!("{}", tint.r)),
            ("tint-g".to_string(), format!("{}", tint.g)),
            ("tint-b".to_string(), format!("{}", tint.b)),
            ("art-r".to_string(), format!("{}", art_rgb.r)),
            ("art-g".to_string(), format!("{}", art_rgb.g)),
            ("art-b".to_string(), format!("{}", art_rgb.b)),
            ("accent-fg".to_string(), if fg_on.r > 0. { "#fff".into() } else { "#000".into() }),
            ("font-scale".to_string(), format!("{text_scale}")),
        ];
        let t = sheet.resolve(&ctx, &inline);
        Theme::from_tokens(&t, self, dark, def.id, art_theme, tint, art_rgb)
    }
}

impl Default for ThemeInputs {
    fn default() -> Self {
        Self::new()
    }
}

impl Theme {
    fn from_tokens(t: &Tokens, inputs: &ThemeInputs, dark: bool, theme_id: String, art_theme: ArtTheme, tint: Rgb, art_rgb: Rgb) -> Theme {
        let c = |name: &str, fallback: &str| to_hsla(t.color(name).or_else(|| css::parse_color(fallback)).unwrap_or(Rgba::TRANSPARENT));
        let n = |name: &str, fallback: f32| t.number(name).unwrap_or(fallback);
        let shadow = t.shadow("shadow-pop").unwrap_or((0., 8., 24., Rgba { r: 0., g: 0., b: 0., a: 0.45 }));
        let s = &inputs.settings;
        let motion = !matches!(s.get("ui.motion").and_then(Value::as_str), Some("off"));
        Theme {
            dark,
            theme_id,
            art_theme,
            headers: s.get("ui.headerColors").and_then(Value::as_bool).unwrap_or(false),
            motion,
            compact: s.get("ui.density").and_then(Value::as_str) == Some("compact"),
            font_scale: n("font-scale", 1.),
            lyrics_scale: match s.get("ui.lyrics.size").and_then(Value::as_str) {
                Some("small") => 0.82,
                Some("large") => 1.22,
                _ => 1.,
            },
            zoom: s.get("ui.zoom").and_then(Value::as_f64).map(|z| z as f32).filter(|z| *z > 0.).unwrap_or(1.),
            base: c("base", "#1d2027"),
            panel: c("panel", "#16181d"),
            panel_2: c("panel-2", "#1a1c22"),
            card_hover: c("card-hover", "#20232a"),
            elev: c("elev", "#2a2d35"),
            elev_2: c("elev-2", "#363a43"),
            surface: c("surface", "#16181d"),
            surface_2: c("surface-2", "rgb(255 255 255 / 0.055)"),
            surface_hover: c("surface-hover", "rgb(255 255 255 / 0.085)"),
            surface_active: c("surface-active", "rgb(255 255 255 / 0.15)"),
            fg: c("fg", "#ede6d8"),
            fg_2: c("fg-2", "#b3ada2"),
            fg_3: c("fg-3", "#8e897f"),
            sep: c("sep", "#383838"),
            line: c("line", "#2c2c2c"),
            border: c("border", "#474747"),
            menu_sep: c("menu-sep", "#575757"),
            danger: c("danger", "#ff8a80"),
            ok: c("ok", "#65ffa0"),
            warn: c("warn", "#ffab40"),
            scrollbar: c("scrollbar", "#424242"),
            scrollbar_hover: c("scrollbar-hover", "#5a5a5a"),
            accent: c("accent", "#ff6b2c"),
            accent_rgb: tint,
            accent_fg: c("accent-fg", "#000"),
            accent_soft: c("accent-soft", "rgb(255 107 44 / 0.18)"),
            accent_hover: c("accent-hover", "#ff6b2c"),
            art: c("art", "rgb(64 64 72)"),
            art_rgb,
            shadow_pop: (shadow.0, shadow.1, shadow.2, to_hsla(shadow.3)),
            r_xs: n("r-xs", 3.),
            r_sm: n("r-sm", 4.),
            r_md: n("r-md", 6.),
            r_lg: n("r-lg", 8.),
            r_pill: n("r-pill", 999.),
            topbar_h: n("topbar-h", 56.),
            playerbar_h: n("playerbar-h", 80.),
            sticky_top: n("sticky-top", 56.),
            row_h: n("row-h", 56.),
            row_h_plain: n("row-h-plain", 48.),
        }
    }

    /// `color-mix(in srgb, <c> pct, transparent)`.
    pub fn alpha(c: Hsla, a: f32) -> Hsla {
        Hsla { a: c.a * a, ..c }
    }

    /// Over the darkened cover (Now playing) the text is light, whatever the palette.
    pub fn over_cover(&self) -> Theme {
        let w = |a: f32| Hsla { h: 0., s: 0., l: 1., a };
        Theme {
            fg: w(1.),
            fg_2: w(0.78),
            fg_3: w(0.55),
            sep: w(0.14),
            border: w(0.32),
            surface_2: w(0.08),
            surface_hover: w(0.12),
            scrollbar: w(0.25),
            ..self.clone()
        }
    }

    /// Text size scaled by Settings → Appearance → Text size.
    pub fn fs(&self, px: f32) -> gpui::Pixels {
        gpui::px(px * self.font_scale)
    }
}

/// The current theme (cheap to clone).
#[derive(Clone)]
pub struct ActiveTheme(pub Arc<Theme>);
impl Global for ActiveTheme {}

/// Theme inputs, kept so a change to one of them can rebuild the theme.
pub struct ThemeState(pub ThemeInputs);
impl Global for ThemeState {}

pub fn theme(cx: &App) -> Arc<Theme> {
    cx.global::<ActiveTheme>().0.clone()
}

/// Rebuilds the theme from the stored inputs after `f` changes them, and redraws every window.
pub fn update_inputs(cx: &mut App, f: impl FnOnce(&mut ThemeInputs)) {
    let state = &mut cx.global_mut::<ThemeState>().0;
    f(state);
    let t = state.build();
    cx.set_global(ActiveTheme(Arc::new(t)));
    cx.refresh_windows();
}

pub fn init(cx: &mut App, inputs: ThemeInputs) {
    let t = inputs.build();
    cx.set_global(ThemeState(inputs));
    cx.set_global(ActiveTheme(Arc::new(t)));
}
