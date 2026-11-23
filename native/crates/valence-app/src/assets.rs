//! Bundled assets: Roboto (variable, latin; converted from @fontsource-variable/roboto), the
//! Material Icons (Rounded) SVGs and the app icons.

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};

#[derive(rust_embed::RustEmbed)]
#[folder = "assets"]
#[exclude = "*.txt"]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::get(path).map(|f| f.data))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Self::iter().filter(|p| p.starts_with(path)).map(SharedString::from).collect())
    }
}

pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = ["fonts/Roboto-latin-wght.ttf", "fonts/Roboto-latin-wght-italic.ttf"]
        .iter()
        .filter_map(|f| Assets::get(f).map(|e| e.data))
        .collect();
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("couldn't load Roboto: {e:#}");
    }
}

pub fn bytes(path: &str) -> Option<Cow<'static, [u8]>> {
    Assets::get(path).map(|f| f.data)
}
