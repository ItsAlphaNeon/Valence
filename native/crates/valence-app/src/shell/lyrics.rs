//! Lyrics for the current track (port of `shell/LyricsView.tsx`): synced LRC scrolls and highlights
//! with playback (click a line to seek); plain lyrics render as text. Scrolling yourself pauses
//! the follow for four seconds.

use std::time::{Duration, Instant};

use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled, Window, div, point,
    prelude::FluentBuilder, px,
};

use crate::{
    backend::PlayerCommand,
    format::active_line,
    state::{app_state, cmd, playback},
    theme::theme,
    ui::{Icon, empty, scroll, spinner},
};

/// Lyrics lead the audio slightly so the highlight lands as the line is sung.
const LEAD_MS: u64 = 250;

pub struct LyricsView {
    pub big: bool,
    scroll: ScrollHandle,
    user_scrolled: Option<Instant>,
    last_track: Option<i64>,
    last_idx: i64,
    target: Option<f32>,
}

impl LyricsView {
    pub fn new(big: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::state::position_tick(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        LyricsView { big, scroll: ScrollHandle::new(), user_scrolled: None, last_track: None, last_idx: -1, target: None }
    }
}

impl Render for LyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let pb = playback(cx).read(cx);
        let pos = pb.position_ms;
        let track_id = pb.current_track_id();
        let lyrics = app_state(cx).read(cx).lyrics.clone();
        if track_id.is_none() {
            return div().id("lyrics").size_full().child(empty(Some(Icon::Lyrics), "Nothing playing", None, &t));
        }
        if self.last_track != track_id {
            self.last_track = track_id;
            self.last_idx = -1;
            self.target = None;
            scroll::set_scroll_y(&self.scroll, 0.);
        }
        let lyrics = match lyrics {
            Some((id, l)) if Some(id) == track_id => l,
            _ => return div().id("lyrics").size_full().flex().justify_center().py(px(80.)).child(spinner(18., &t)),
        };
        let Some(lyrics) = lyrics else {
            return div().id("lyrics").size_full().child(empty(
                Some(Icon::Lyrics),
                "No lyrics",
                Some(div().child("Lyrics are fetched from LRCLIB on import when available.").into_any_element()),
                &t,
            ));
        };
        let idx = if lyrics.synced { active_line(&lyrics.lines, pos + LEAD_MS) } else { -1 };
        let paused = self.user_scrolled.is_some_and(|at| at.elapsed() < Duration::from_secs(4));
        if lyrics.synced
            && idx >= 0
            && idx != self.last_idx
            && !paused
            && let Some(b) = scroll::child_rect(&self.scroll, idx as usize + 1)
        {
            let vh = scroll::viewport_h(&self.scroll);
            self.target = Some((scroll::scroll_y(&self.scroll) + f32::from(b.origin.y) - vh * 0.36).max(0.));
        }
        self.last_idx = idx;
        // Ease towards the target line.
        if let Some(target) = self.target {
            let y = scroll::scroll_y(&self.scroll);
            let d = target - y;
            if d.abs() < 1. || paused || !t.motion {
                scroll::set_scroll_y(&self.scroll, target);
                self.target = None;
            } else {
                scroll::set_scroll_y(&self.scroll, y + d * 0.18);
                window.request_animation_frame();
            }
        }
        let scale = t.lyrics_scale;
        let size = if self.big { 34. } else { 22. } * scale;
        let synced = lyrics.synced;
        let vh = scroll::viewport_h(&self.scroll).max(400.);
        let (pad_top, pad_bottom) = if self.big { (vh * 0.18, vh * 0.45) } else { (10., vh * 0.4) };
        div()
            .id("lyrics")
            .size_full()
            .relative()
            .child(
                div()
                    .id("lyrics-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll_wheel(cx.listener(|this, _, _, _| {
                        this.user_scrolled = Some(Instant::now());
                        this.target = None;
                    }))
                    .child(div().h(px(pad_top)))
                    .children(lyrics.lines.iter().enumerate().map(|(i, l)| {
                        let on = synced && i as i64 == idx;
                        let past = synced && (i as i64) < idx;
                        let color = if !synced {
                            t.fg_2
                        } else if on {
                            t.fg
                        } else if past {
                            t.fg_2
                        } else {
                            t.fg_3
                        };
                        let at = l.t;
                        let text =
                            if l.text.is_empty() { if synced { "♪".to_string() } else { " ".to_string() } } else { l.text.clone() };
                        div()
                            .id(("lyric", i))
                            .px(px(if self.big { 0. } else { 6. }))
                            .pb(px(size * if synced { 0.6 } else { 0.45 }))
                            .text_size(px(if synced { size } else { size * 0.75 }))
                            .font_weight(if synced { gpui::FontWeight::BOLD } else { gpui::FontWeight::SEMIBOLD })
                            .line_height(gpui::relative(1.35))
                            .text_color(color)
                            .when(past, |d| d.opacity(0.75))
                            .when(synced, |d| {
                                d.cursor_pointer().hover(|s| s.text_color(t.fg_2).underline()).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(ms) = at {
                                            this.user_scrolled = None;
                                            cmd(cx, PlayerCommand::Seek(ms));
                                            cmd(cx, PlayerCommand::Play);
                                        }
                                    },
                                ))
                            })
                            .child(text)
                    }))
                    .child(div().h(px(pad_bottom))),
            )
            .child(scroll::scrollbar("lyrics-bar", &self.scroll))
            .map(|d| {
                let _ = point(px(0.), px(0.));
                d
            })
    }
}
