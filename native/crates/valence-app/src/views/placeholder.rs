//! Phase-2 sections (Import, TIDAL, Bandcamp, Get Rips): the nav entries exist; the pages say
//! honestly that they're not in the native build yet.

use gpui::{Context, IntoElement, ParentElement, Render, ScrollHandle, SharedString, Styled, Window, div, px};

use crate::{
    state::{self, Route},
    theme::theme,
    ui::{Icon, button, empty, view_head},
    views::frame,
};

pub struct Placeholder {
    scroll: ScrollHandle,
    id: &'static str,
    title: &'static str,
    icon: Icon,
    what: &'static str,
}

impl Placeholder {
    pub fn import(scroll: ScrollHandle) -> Self {
        Placeholder {
            scroll,
            id: "import",
            title: "Import",
            icon: Icon::Inbox,
            what: "Importing (the queue, Needs Review, reports and Undo, the Inbox and dropping files on the window)",
        }
    }
    pub fn tidal(scroll: ScrollHandle) -> Self {
        Placeholder {
            scroll,
            id: "tidal",
            title: "TIDAL",
            icon: Icon::Wave,
            what: "TIDAL (search, favorites, album and artist pages, downloads)",
        }
    }
    pub fn bandcamp(scroll: ScrollHandle) -> Self {
        Placeholder { scroll, id: "bandcamp", title: "Bandcamp", icon: Icon::Store, what: "Bandcamp (your collection and downloads)" }
    }
    pub fn get_rips(scroll: ScrollHandle) -> Self {
        Placeholder {
            scroll,
            id: "hqrip",
            title: "Get Rips",
            icon: Icon::Download,
            what: "Get Rips (the Google Drive mirrors, SGFR and YouTube seasons)",
        }
    }
}

impl Render for Placeholder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(SharedString::from(format!(
                "{} is not in the native build yet. It comes in the next phase; until then, use the Electron app for it.",
                self.what
            )))
            .child(button("ph-lib", "Go to your library").icon(Icon::Albums).on_click(|_, _, cx| state::navigate(cx, Route::Albums)));
        frame(
            self.id,
            &self.scroll,
            vec![
                view_head(self.title, None, vec![], &t).into_any_element(),
                empty(Some(self.icon), "Not yet in the native build", Some(body.into_any_element()), &t).into_any_element(),
            ],
            cx,
        )
    }
}
