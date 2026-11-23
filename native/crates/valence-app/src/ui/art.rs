//! Album artwork: cached image files from the library (`art_path(hash, size)`, resolved off the UI
//! thread and remembered), or the web build's placeholder (a diagonal gradient from the title's
//! hue with its first letter) while there's no art.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use gpui::{
    App, AppContext, Global, ImageSource, IntoElement, ObjectFit, ParentElement, RenderOnce, SharedString, Styled, StyledImage, Window,
    div, hsla, img, linear_color_stop, linear_gradient, px,
};

use crate::{format, state};

#[derive(Default)]
pub struct ArtCache {
    paths: HashMap<(String, u32), Option<PathBuf>>,
    pending: HashSet<(String, u32)>,
    scheduled: bool,
}
impl Global for ArtCache {}

/// Size buckets the library caches (anything else rounds up).
fn bucket(px: u32) -> u32 {
    [96, 128, 300, 640, 1000].into_iter().find(|b| *b >= px).unwrap_or(0)
}

/// The cached file for `hash` at `size`, or None while it's being looked up / when there is none.
pub fn art_path(hash: &str, size: u32, cx: &mut App) -> Option<PathBuf> {
    let key = (hash.to_string(), bucket(size));
    if !cx.has_global::<ArtCache>() {
        cx.set_global(ArtCache::default());
    }
    let cache = cx.global_mut::<ArtCache>();
    if let Some(p) = cache.paths.get(&key) {
        return p.clone();
    }
    cache.pending.insert(key);
    if !cache.scheduled {
        cache.scheduled = true;
        // Resolve every request of this frame in one background batch.
        cx.defer(|cx| {
            let cache = cx.global_mut::<ArtCache>();
            cache.scheduled = false;
            let batch: Vec<(String, u32)> = cache.pending.drain().collect();
            for k in &batch {
                cache.paths.insert(k.clone(), None);
            }
            let lib = state::backend(cx).lib.clone();
            cx.spawn(async move |cx| {
                let found = cx
                    .background_spawn(async move {
                        batch
                            .into_iter()
                            .map(|(h, s)| {
                                let p = lib.art_path(&h, s);
                                ((h, s), p)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let _ = cx.update(|cx| {
                    let any = found.iter().any(|(_, p)| p.is_some());
                    let cache = cx.global_mut::<ArtCache>();
                    for (k, p) in found {
                        cache.paths.insert(k, p);
                    }
                    if any {
                        cx.refresh_windows();
                    }
                });
            })
            .detach();
        });
    }
    None
}

/// Forgets cached paths (after an artwork edit).
pub fn invalidate(cx: &mut App) {
    if cx.has_global::<ArtCache>() {
        cx.global_mut::<ArtCache>().paths.clear();
    }
}

#[derive(IntoElement)]
pub struct Artwork {
    hash: Option<String>,
    path: Option<PathBuf>,
    px: u32,
    size: Option<f32>,
    radius: f32,
    title: SharedString,
    fit_width: bool,
    letter: bool,
}

impl Artwork {
    pub fn new(hash: Option<&str>, px: u32, title: impl Into<SharedString>) -> Self {
        Self {
            hash: hash.filter(|h| !h.is_empty()).map(str::to_string),
            path: None,
            px,
            size: None,
            radius: 0.,
            title: title.into(),
            fit_width: false,
            letter: true,
        }
    }
    /// Placeholder without its initial (backdrops, where a huge letter would show through).
    pub fn without_letter(mut self) -> Self {
        self.letter = false;
        self
    }
    /// An explicit image file (e.g. the archive's full-size original).
    pub fn file(mut self, p: Option<PathBuf>) -> Self {
        self.path = p;
        self
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = Some(s);
        self
    }
    pub fn radius(mut self, r: f32) -> Self {
        self.radius = r;
        self
    }
    /// Fill the parent's width, square.
    pub fn full(mut self) -> Self {
        self.fit_width = true;
        self
    }
}

pub fn placeholder(title: &str, size: Option<f32>, radius: f32) -> gpui::Div {
    let fs = size.map(|s| (s * 0.4).clamp(10., 72.)).unwrap_or(40.);
    placeholder_wash(title, radius)
        .flex()
        .items_center()
        .justify_center()
        .text_color(hsla(0., 0., 1., 0.9))
        .font_weight(gpui::FontWeight::BOLD)
        .text_size(px(fs))
        .child(format::initial(title))
}

/// The placeholder's gradient alone (the web build's diagonal gradient from the title's hue).
fn placeholder_wash(title: &str, radius: f32) -> gpui::Div {
    let h = format::title_hue(title) as f32 / 360.;
    let h2 = ((format::title_hue(title) + 40) % 360) as f32 / 360.;
    div().overflow_hidden().rounded(px(radius)).bg(linear_gradient(
        135.,
        linear_color_stop(hsla(h, 0.45, 0.58, 1.), 0.),
        linear_color_stop(hsla(h2, 0.5, 0.38, 1.), 1.),
    ))
}

impl RenderOnce for Artwork {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let path = self.path.clone().or_else(|| self.hash.as_deref().and_then(|h| art_path(h, self.px, cx)));
        let size = self.size;
        let radius = self.radius;
        let title = self.title.to_string();
        let fit = self.fit_width;
        let letter = self.letter;
        let ph = move |title: &str| if letter { placeholder(title, size, radius) } else { placeholder_wash(title, radius) };
        let sized = move |d: gpui::Div| match size {
            Some(s) => d.size(px(s)).flex_none(),
            None if fit => square(d.w_full()),
            None => d.w_full().h_full(),
        };
        match path {
            Some(p) => {
                let t2 = title.clone();
                sized(div()).rounded(px(radius)).overflow_hidden().child(
                    img(ImageSource::from(p))
                        .size_full()
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(move || ph(&t2).size_full().into_any_element()),
                )
            }
            None => sized(ph(&title)),
        }
    }
}

/// `aspect-ratio: 1`.
pub fn square<S: Styled>(mut s: S) -> S {
    s.style().aspect_ratio = Some(1.);
    s
}
