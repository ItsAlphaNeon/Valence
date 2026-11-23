//! A tiny evaluator for the design tokens in `theme.css` (vendored as `assets/theme.css`).
//!
//! The Electron renderer defines every colour and size as a CSS custom property on `:root`, with
//! palettes, light/dark, density and album-art theming as attribute selectors on `<html>`. Rather
//! than hard-coding those values, the native app reads the same file: [`TokenSheet`] keeps each
//! `:root[...]` rule, [`TokenSheet::resolve`] picks the rules that match the current context in
//! CSS cascade order (specificity, then source order; user themes and runtime values last) and
//! [`Tokens`] evaluates `var()`, `rgb()`, `hsl()`, hex and `color-mix()` (srgb / oklab) the way the
//! browser does.

use std::collections::HashMap;

/// Which attribute selectors are "on" (the `data-*` attributes of `<html>` in the web build).
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub theme: String,
    pub scheme: String,
    pub art: String,
    pub density: String,
    pub motion: String,
}

impl Context {
    fn get(&self, attr: &str) -> &str {
        match attr {
            "data-theme" => &self.theme,
            "data-scheme" => &self.scheme,
            "data-art" => &self.art,
            "data-density" => &self.density,
            "data-motion" => &self.motion,
            _ => "",
        }
    }
}

#[derive(Debug, Clone)]
struct Rule {
    conds: Vec<(String, String)>,
    spec: u32,
    decls: Vec<(String, String)>,
}

/// The parsed `:root` rules of a stylesheet, in source order.
#[derive(Debug, Clone, Default)]
pub struct TokenSheet {
    rules: Vec<Rule>,
    /// `@property --x { initial-value: … }`: what `--x` is when no rule sets it.
    initial: Vec<(String, String)>,
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// `:root[data-a='x'][data-b='y']` → conditions, or None for any other selector.
fn parse_selector(sel: &str) -> Option<Vec<(String, String)>> {
    let mut rest = sel.trim().strip_prefix(":root")?;
    let mut conds = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(conds);
        }
        // Extra `:root`s (user themes use `:root:root:root` for specificity).
        if let Some(r) = rest.strip_prefix(":root") {
            rest = r;
            continue;
        }
        let r = rest.strip_prefix('[')?;
        let end = r.find(']')?;
        let inner = &r[..end];
        let (attr, val) = inner.split_once('=')?;
        let val = val.trim().trim_matches(|c| c == '\'' || c == '"');
        conds.push((attr.trim().to_string(), val.to_string()));
        rest = &r[end + 1..];
    }
}

fn parse_decls(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // Declarations can contain parentheses with semicolons? Not in our tokens; split on ';'.
    for d in body.split(';') {
        let Some((k, v)) = d.split_once(':') else { continue };
        let k = k.trim();
        if let Some(name) = k.strip_prefix("--") {
            let v = v.split_whitespace().collect::<Vec<_>>().join(" ");
            out.push((name.to_string(), v));
        }
    }
    out
}

impl TokenSheet {
    pub fn parse(css: &str) -> Self {
        let css = strip_comments(css);
        let mut rules = Vec::new();
        let mut initial = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        let mut sel_start = 0usize;
        let mut selector = String::new();
        for (i, ch) in css.char_indices() {
            match ch {
                '{' => {
                    if depth == 0 {
                        selector = css[sel_start..i].trim().to_string();
                        start = i + 1;
                    }
                    depth += 1;
                }
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let body = &css[start..i];
                        if let Some(name) = selector.strip_prefix("@property") {
                            let name = name.trim().trim_start_matches("--").to_string();
                            let value = body.split(';').find_map(|d| {
                                let (k, v) = d.split_once(':')?;
                                (k.trim() == "initial-value").then(|| v.trim().to_string())
                            });
                            if let Some(value) = value {
                                initial.push((name, value));
                            }
                        } else if !selector.starts_with('@') && !body.contains('{') {
                            for part in selector.split(',') {
                                if let Some(conds) = parse_selector(part) {
                                    let decls = parse_decls(body);
                                    if !decls.is_empty() {
                                        let spec = 1 + conds.len() as u32 + part.matches(":root").count() as u32 - 1;
                                        rules.push(Rule { conds: conds.clone(), spec, decls });
                                    }
                                }
                            }
                        }
                        sel_start = i + 1;
                    }
                }
                _ => {}
            }
        }
        Self { rules, initial }
    }

    /// Adds a rule after everything parsed so far (same cascade semantics as a later `<style>`).
    pub fn push(&mut self, conds: Vec<(String, String)>, spec: u32, decls: Vec<(String, String)>) {
        if !decls.is_empty() {
            self.rules.push(Rule { conds, spec, decls });
        }
    }

    /// The token values in effect for `ctx`, with `inline` (the web build's `style=""` on `<html>`)
    /// winning over every rule.
    pub fn resolve(&self, ctx: &Context, inline: &[(String, String)]) -> Tokens {
        let mut matching: Vec<(u32, usize, &Rule)> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.conds.iter().all(|(a, v)| ctx.get(a) == v))
            .map(|(i, r)| (r.spec, i, r))
            .collect();
        matching.sort_by_key(|(s, i, _)| (*s, *i));
        let mut raw: HashMap<String, String> = self.initial.iter().cloned().collect();
        for (_, _, r) in matching {
            for (k, v) in &r.decls {
                raw.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in inline {
            raw.insert(k.trim_start_matches("--").to_string(), v.clone());
        }
        Tokens { raw }
    }
}

/// Resolved token values for one context.
#[derive(Debug, Clone, Default)]
pub struct Tokens {
    raw: HashMap<String, String>,
}

/// Straight (not premultiplied) sRGB, components 0..=1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0., g: 0., b: 0., a: 0. };
    #[cfg(test)]
    pub fn rgb8(r: f32, g: f32, b: f32) -> Self {
        Rgba { r: r / 255., g: g / 255., b: b / 255., a: 1. }
    }
}

impl Tokens {
    /// The fully substituted text of a token (all `var()`s replaced).
    pub fn text(&self, name: &str) -> Option<String> {
        self.raw.get(name).map(|v| self.substitute(v, 0))
    }

    fn substitute(&self, v: &str, depth: u32) -> String {
        if depth > 16 || !v.contains("var(") {
            return v.to_string();
        }
        let mut out = String::new();
        let mut rest = v;
        while let Some(i) = rest.find("var(") {
            out.push_str(&rest[..i]);
            let inner_start = i + 4;
            let Some(len) = matching_paren(&rest[inner_start..]) else {
                out.push_str(&rest[i..]);
                return out;
            };
            let inner = &rest[inner_start..inner_start + len];
            let (name, fallback) = match split_top(inner, ',').as_slice() {
                [n] => (n.trim().to_string(), None),
                [n, rest @ ..] => (n.trim().to_string(), Some(rest.join(","))),
                [] => (String::new(), None),
            };
            let name = name.trim_start_matches("--");
            let val = match self.raw.get(name) {
                Some(x) => self.substitute(x, depth + 1),
                None => fallback.map(|f| self.substitute(f.trim(), depth + 1)).unwrap_or_default(),
            };
            out.push_str(&val);
            rest = &rest[inner_start + len + 1..];
        }
        out.push_str(rest);
        out
    }

    pub fn color(&self, name: &str) -> Option<Rgba> {
        parse_color(&self.text(name)?)
    }

    /// A length in px (`14px`, `0`), or a plain number.
    pub fn number(&self, name: &str) -> Option<f32> {
        parse_number(&self.text(name)?)
    }

    /// Shadow `x y blur [spread] color` (first layer).
    pub fn shadow(&self, name: &str) -> Option<(f32, f32, f32, Rgba)> {
        let t = self.text(name)?;
        let first = split_top(&t, ',').into_iter().next()?;
        let parts = split_top(first.trim(), ' ');
        let mut nums = Vec::new();
        let mut color = None;
        for p in parts {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            if let Some(c) = parse_color(p) {
                color = Some(c);
            } else if let Some(n) = parse_number(p) {
                nums.push(n);
            }
        }
        if nums.len() < 2 {
            return None;
        }
        Some((nums[0], nums[1], nums.get(2).copied().unwrap_or(0.), color.unwrap_or(Rgba::TRANSPARENT)))
    }
}

fn matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits on `sep` outside parentheses.
fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c)
            }
            ')' => {
                depth -= 1;
                cur.push(c)
            }
            c if c == sep && depth == 0 => {
                if sep != ' ' || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || sep != ' ' {
        out.push(cur);
    }
    out
}

pub fn parse_number(s: &str) -> Option<f32> {
    let s = s.trim();
    let s = s.strip_suffix("px").or_else(|| s.strip_suffix("ms")).unwrap_or(s);
    s.parse::<f32>().ok()
}

fn hex(s: &str) -> Option<Rgba> {
    let h = s.strip_prefix('#')?;
    let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
    let dup = |x: u8| x * 17;
    let (r, g, b, a) = match h.len() {
        3 => (dup(v(0, 1)?), dup(v(1, 1)?), dup(v(2, 1)?), 255),
        4 => (dup(v(0, 1)?), dup(v(1, 1)?), dup(v(2, 1)?), dup(v(3, 1)?)),
        6 => (v(0, 2)?, v(2, 2)?, v(4, 2)?, 255),
        8 => (v(0, 2)?, v(2, 2)?, v(4, 2)?, v(6, 2)?),
        _ => return None,
    };
    Some(Rgba { r: r as f32 / 255., g: g as f32 / 255., b: b as f32 / 255., a: a as f32 / 255. })
}

fn channel(s: &str, scale: f32) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return Some(p.trim().parse::<f32>().ok()? / 100.);
    }
    Some(s.parse::<f32>().ok()? / scale)
}

/// Components of `rgb()` / `hsl()`: space or comma separated, optional `/ alpha`.
fn func_args(inner: &str) -> (Vec<String>, Option<String>) {
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let parts: Vec<String> = main.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()).map(str::to_string).collect();
    if alpha.is_none() && parts.len() == 4 {
        let mut p = parts;
        let a = p.pop();
        return (p, a);
    }
    (parts, alpha)
}

pub fn parse_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    match s.to_ascii_lowercase().as_str() {
        "transparent" => return Some(Rgba::TRANSPARENT),
        "black" => return Some(Rgba { r: 0., g: 0., b: 0., a: 1. }),
        "white" => return Some(Rgba { r: 1., g: 1., b: 1., a: 1. }),
        _ => {}
    }
    if s.starts_with('#') {
        return hex(s);
    }
    let open = s.find('(')?;
    let name = s[..open].trim().to_ascii_lowercase();
    let inner = &s[open + 1..open + 1 + matching_paren(&s[open + 1..])?];
    match name.as_str() {
        "rgb" | "rgba" => {
            let (p, a) = func_args(inner);
            if p.len() != 3 {
                return None;
            }
            let a = a.and_then(|a| channel(&a, 1.)).unwrap_or(1.);
            Some(Rgba { r: channel(&p[0], 255.)?, g: channel(&p[1], 255.)?, b: channel(&p[2], 255.)?, a })
        }
        "hsl" | "hsla" => {
            let (p, a) = func_args(inner);
            if p.len() != 3 {
                return None;
            }
            let h = p[0].trim_end_matches("deg").parse::<f32>().ok()? / 360.;
            let sat = channel(&p[1], 100.)?;
            let l = channel(&p[2], 100.)?;
            let (r, g, b) = hsl_to_rgb(h.rem_euclid(1.), sat, l);
            Some(Rgba { r, g, b, a: a.and_then(|a| channel(&a, 1.)).unwrap_or(1.) })
        }
        "color-mix" => color_mix(inner),
        _ => None,
    }
}

fn color_mix(inner: &str) -> Option<Rgba> {
    let parts = split_top(inner, ',');
    if parts.len() != 3 {
        return None;
    }
    let space = parts[0].trim().strip_prefix("in")?.trim().to_ascii_lowercase();
    let item = |s: &str| -> Option<(Rgba, Option<f32>)> {
        let s = s.trim();
        // A trailing percentage outside any parentheses.
        let toks = split_top(s, ' ');
        if let Some(last) = toks.last()
            && let Some(p) = last.trim().strip_suffix('%')
            && let Ok(p) = p.parse::<f32>()
        {
            let color = toks[..toks.len() - 1].join(" ");
            return Some((parse_color(&color)?, Some(p / 100.)));
        }
        Some((parse_color(s)?, None))
    };
    let (c1, p1) = item(&parts[1])?;
    let (c2, p2) = item(&parts[2])?;
    let (p1, p2) = match (p1, p2) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, 1. - a),
        (None, Some(b)) => (1. - b, b),
        (None, None) => (0.5, 0.5),
    };
    let sum = p1 + p2;
    if sum <= 0. {
        return None;
    }
    let (w1, w2) = (p1 / sum, p2 / sum);
    let alpha_mult = sum.min(1.);
    let a = c1.a * w1 + c2.a * w2;
    if a <= 0. {
        return Some(Rgba::TRANSPARENT);
    }
    // Premultiplied interpolation, as CSS Color 5 specifies.
    let (x1, x2) = if space == "oklab" { (to_oklab(c1), to_oklab(c2)) } else { ([c1.r, c1.g, c1.b], [c2.r, c2.g, c2.b]) };
    let mut m = [0f32; 3];
    for i in 0..3 {
        m[i] = (x1[i] * c1.a * w1 + x2[i] * c2.a * w2) / a;
    }
    let [r, g, b] = if space == "oklab" { from_oklab(m) } else { m };
    Some(Rgba { r: r.clamp(0., 1.), g: g.clamp(0., 1.), b: b.clamp(0., 1.), a: (a * alpha_mult).clamp(0., 1.) })
}

fn srgb_to_lin(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
fn lin_to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.max(0.).powf(1. / 2.4) - 0.055 }
}

#[allow(clippy::excessive_precision)] // the OKLab matrices, as published
fn to_oklab(c: Rgba) -> [f32; 3] {
    let (r, g, b) = (srgb_to_lin(c.r), srgb_to_lin(c.g), srgb_to_lin(c.b));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

#[allow(clippy::excessive_precision)]
fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    [
        lin_to_srgb(4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_),
        lin_to_srgb(-1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_),
        lin_to_srgb(-0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_),
    ]
}

pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    if s == 0. {
        return (l, l, l);
    }
    let f = |p: f32, q: f32, mut t: f32| {
        if t < 0. {
            t += 1.
        }
        if t > 1. {
            t -= 1.
        }
        if t < 1. / 6. {
            return p + (q - p) * 6. * t;
        }
        if t < 0.5 {
            return q;
        }
        if t < 2. / 3. {
            return p + (q - p) * (2. / 3. - t) * 6.;
        }
        p
    };
    let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
    let p = 2. * l - q;
    (f(p, q, h + 1. / 3.), f(p, q, h), f(p, q, h - 1. / 3.))
}

pub fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.;
    if max == min {
        return (0., 0., l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2. - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6. } else { 0. }
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    (h / 6., s, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSS: &str = include_str!("../../assets/theme.css");

    fn ctx(theme: &str, scheme: &str, art: &str) -> Context {
        Context { theme: theme.into(), scheme: scheme.into(), art: art.into(), density: "comfortable".into(), motion: "system".into() }
    }

    #[test]
    fn dark_defaults() {
        let s = TokenSheet::parse(CSS);
        let t = s.resolve(&ctx("dark", "dark", "accent"), &[]);
        assert_eq!(t.color("base"), Some(Rgba::rgb8(0x21 as f32, 0x21 as f32, 0x21 as f32)));
        assert_eq!(t.number("topbar-h"), Some(56.));
        let acc = t.color("accent").unwrap();
        assert!((acc.r - 101. / 255.).abs() < 1e-4);
        let soft = t.color("accent-soft").unwrap();
        assert!((soft.a - 0.18).abs() < 1e-4);
    }

    #[test]
    fn light_and_palettes() {
        let s = TokenSheet::parse(CSS);
        let t = s.resolve(&ctx("light", "light", "accent"), &[]);
        assert_eq!(t.color("panel"), Some(Rgba::rgb8(250., 250., 250.)));
        let t = s.resolve(&ctx("paper", "light", "accent"), &[]);
        assert_eq!(t.color("fg"), hex("#2b241e"));
        let t = s.resolve(&ctx("black", "dark", "full"), &[("art-r".into(), "200".into())]);
        let base = t.color("base").unwrap();
        assert!(base.r > base.b);
        // --art-g/--art-b fall back to their @property initial values.
        assert_eq!(t.text("art"), Some("rgb(200 64 72)".into()));
    }

    #[test]
    fn compact_density() {
        let s = TokenSheet::parse(CSS);
        let mut c = ctx("dark", "dark", "accent");
        c.density = "compact".into();
        assert_eq!(s.resolve(&c, &[]).number("row-h"), Some(44.));
    }

    #[test]
    fn mix_with_transparent() {
        let c = parse_color("color-mix(in srgb, #65ffa0 16%, transparent)").unwrap();
        assert!((c.a - 0.16).abs() < 1e-3 && (c.g - 1.).abs() < 1e-3);
    }
}
