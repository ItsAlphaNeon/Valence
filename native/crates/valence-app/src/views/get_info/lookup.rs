//! Get Info → MusicBrainz (port of `views/library/GetInfoLookup.tsx`): identify the selected songs
//! with the same matcher imports use, let the user pick a different release, preview every field
//! that would change, then apply through `edit_tags`.

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use serde_json::{Map, Value};
use valence_metadata::{TrackLookupResult, mapping::ReleaseCandidate, scoring::MatchStatus};

use super::GetInfo;
use crate::{
    format,
    state::{self, ToastKind, backend},
    theme::Theme,
    ui::{Icon, button, ic, spinner, truncated},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Busy {
    Lookup,
    Apply,
}

#[derive(Default)]
pub(super) struct MbLookup {
    res: Option<TrackLookupResult>,
    busy: Option<Busy>,
    picked: Option<String>,
    expanded: bool,
    /// "Other releases" disclosure; None = the default (open only when nothing matched).
    others_open: Option<bool>,
}

fn label(key: &str) -> &str {
    match key {
        "title" => "Title",
        "artist" => "Artist",
        "artists" => "Artists",
        "album" => "Album",
        "albumartist" => "Album Artist",
        "albumartists" => "Album Artists",
        "artistsort" => "Sort Artist",
        "albumartistsort" => "Sort Album Artist",
        "tracknumber" => "Track",
        "totaltracks" => "Tracks",
        "discnumber" => "Disc",
        "totaldiscs" => "Discs",
        "date" => "Date",
        "originaldate" => "Original date",
        "genre" => "Genre",
        "compilation" => "Compilation",
        "isrc" => "ISRC",
        "barcode" => "Barcode",
        "label" => "Label",
        "catalognumber" => "Catalog #",
        "media" => "Media",
        "musicbrainz_recordingid" => "MB recording",
        "musicbrainz_trackid" => "MB track",
        "musicbrainz_albumid" => "MB release",
        "musicbrainz_releasegroupid" => "MB release group",
        "musicbrainz_artistid" => "MB artist",
        "musicbrainz_albumartistid" => "MB album artist",
        "releasetype" => "Release type",
        "releasestatus" => "Release status",
        "releasecountry" => "Country",
        other => other,
    }
}

/// Shown first; the rest (mostly ids) sit behind "and N more".
const PROMINENT: &[&str] = &["title", "artist", "album", "albumartist", "tracknumber", "discnumber", "date", "genre", "label"];

fn show(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "—".into(),
        Some(Value::String(s)) if s.is_empty() => "—".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect::<Vec<_>>().join("; ")
        }
        Some(Value::Bool(b)) => if *b { "Yes" } else { "No" }.into(),
        Some(other) => other.to_string(),
    }
}

fn pct(score: f64) -> String {
    format!("{}%", (score.clamp(0., 1.) * 100.).round())
}

/// The outlined status chip (`.chip`, `.chip.ok`, `.chip.warn`): green from 85%, amber from 60%.
fn score_chip(text: String, score: f64, t: &Theme) -> gpui::Div {
    let (fg, ring) = if score >= 0.85 {
        (t.ok, t.ok.opacity(0.55))
    } else if score >= 0.6 {
        (t.warn, t.warn.opacity(0.55))
    } else {
        (t.fg_2, t.border)
    };
    chip(text, fg, ring, false)
}

fn chip(text: impl Into<SharedString>, fg: gpui::Hsla, ring: gpui::Hsla, mini: bool) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(if mini { 18. } else { 22. }))
        .px(px(if mini { 6. } else { 9. }))
        .rounded_full()
        .border_1()
        .border_color(ring)
        .text_size(px(if mini { 10.5 } else { 12. }))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .child(text.into())
}

impl GetInfo {
    pub(super) fn mb_lookup(&mut self, release_id: Option<String>, cx: &mut Context<Self>) {
        self.mb.busy = Some(Busy::Lookup);
        cx.notify();
        let lib = backend(cx).lib.clone();
        let ids = self.ids.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { lib.lookup_tracks(&ids, release_id.as_deref()) }).await;
            let _ = this.update(cx, |v, cx| {
                v.mb.busy = None;
                match r {
                    Ok(r) => {
                        v.mb.picked = r.release.as_ref().map(|c| c.release_id.clone());
                        v.mb.res = Some(r);
                        v.mb.others_open = None;
                    }
                    Err(e) => state::toast(cx, format!("MusicBrainz lookup failed: {e:#}"), ToastKind::Error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn mb_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(res) = &self.mb.res else { return };
        let changes: Vec<(i64, Map<String, Value>)> =
            res.changes.iter().filter(|c| !c.patch.is_empty()).map(|c| (c.id, c.patch.clone())).collect();
        if changes.is_empty() {
            return;
        }
        self.mb.busy = Some(Busy::Apply);
        cx.notify();
        let lib = backend(cx).lib.clone();
        let win = window.window_handle();
        let n = changes.len() as u64;
        cx.spawn(async move |this, cx| {
            let (moved, errors) = cx
                .background_spawn(async move {
                    let (mut moved, mut errors) = (0u64, Vec::new());
                    // One call per song: each has its own patch.
                    for (id, patch) in &changes {
                        let r = lib.edit_tags(&[*id], patch);
                        moved += r.moved as u64;
                        errors.extend(r.errors.into_iter().map(|e| e.error));
                    }
                    (moved, errors)
                })
                .await;
            let _ = cx.update(|cx| {
                if let Some(first) = errors.first() {
                    state::toast(
                        cx,
                        format!("{} couldn’t be saved: {first}", format::plural(errors.len() as u64, "file")),
                        ToastKind::Error,
                    );
                } else {
                    let renamed = if moved > 0 { format!(" · {} renamed to match", format::plural(moved, "file")) } else { String::new() };
                    state::toast(cx, format!("Updated {}{renamed}", format::plural(n, "song")), ToastKind::Ok);
                }
            });
            // Re-read the files so the other tabs and the diff show what's on disk now.
            let _ = win.update(cx, |_, window, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.mb = MbLookup::default();
                    v.load(window, cx);
                });
            });
        })
        .detach();
    }

    pub(super) fn mb_tab(&self, cx: &mut Context<Self>, t: &Theme) -> AnyElement {
        let busy = self.mb.busy;
        let many = self.ids.len() > 1;
        let root = div().flex().flex_col().gap(px(12.)).min_h(px(220.)).text_size(px(13.));
        let Some(res) = &self.mb.res else {
            let what = if many { "these songs" } else { "this song" };
            return root
                .child(div().text_color(t.fg_2).child(format!(
                    "Match {what} against MusicBrainz, the same way imports are identified, and preview every tag it would change before anything is written."
                )))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            button("gi-mb-lookup", if busy.is_some() { "Looking up…" } else { "Look up on MusicBrainz" })
                                .primary()
                                .icon(Icon::Search)
                                .disabled(busy.is_some())
                                .on_click(cx.listener(|v, _, _, cx| v.mb_lookup(None, cx))),
                        )
                        .when(busy.is_some(), |d| d.child(spinner(16., t))),
                )
                .into_any_element();
        };

        let release_id = res.release.as_ref().map(|r| r.release_id.clone());
        let others: Vec<&ReleaseCandidate> = res.candidates.iter().filter(|c| Some(&c.release_id) != release_id.as_ref()).collect();
        let changes: Vec<_> = res.changes.iter().filter(|c| !c.patch.is_empty()).collect();
        let field_count: usize = changes.iter().map(|c| c.patch.len()).sum();

        let head = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_w_0()
            .child(match &res.release {
                // "<b>Title</b> — Artist", each part cut with "…" when the line is too narrow.
                Some(r) => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(4.))
                    .child(div().min_w_0().overflow_hidden().font_weight(gpui::FontWeight::BOLD).child(truncated(r.title.clone())))
                    .child(div().min_w_0().overflow_hidden().text_color(t.fg_2).child(truncated(format!("— {}", r.artist)))),
                None => div()
                    .flex_1()
                    .text_color(t.fg_2)
                    .child(format!("No confident match.{}", if others.is_empty() { "" } else { " Pick a release below." })),
            })
            .when(res.release.is_some(), |d| {
                let word = if res.status == MatchStatus::Auto { "Match" } else { "Possible" };
                d.child(score_chip(format!("{word} {}", pct(res.score)), res.score, t))
            });

        let changes_el = res.release.as_ref().map(|_| {
            let body = div()
                .id("gi-mb-changes")
                .flex()
                .flex_col()
                .gap(px(10.))
                .max_h(px(300.))
                .overflow_y_scroll()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .pr(px(4.));
            if changes.is_empty() {
                return body
                    .child(div().text_color(t.fg_2).child("The tags already match this release, so there's nothing to change."))
                    .into_any_element();
            }
            body.children(changes.iter().map(|c| {
                let cur = self.rows.as_ref().and_then(|rows| rows.iter().position(|r| r.id == c.id)).and_then(|i| self.tags.get(i));
                let keys: Vec<&String> = c.patch.keys().collect();
                let shown: Vec<&String> = if self.mb.expanded {
                    keys.clone()
                } else {
                    keys.iter().copied().filter(|k| PROMINENT.contains(&k.as_str())).collect()
                };
                let hidden = keys.len() - shown.len();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(t.r_sm))
                    .bg(t.surface_2)
                    .child(
                        div()
                            .mb(px(2.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(truncated(c.title.clone())),
                    )
                    .children(shown.into_iter().map(|k| {
                        let cell = || div().flex_1().min_w_0().overflow_hidden();
                        div()
                            .flex()
                            .gap(px(10.))
                            .text_size(px(12.5))
                            .child(div().w(px(110.)).flex_none().text_color(t.fg_3).child(label(k).to_string()))
                            .child(cell().text_color(t.fg_3).line_through().child(truncated(show(cur.and_then(|m| m.get(k.as_str()))))))
                            .child(cell().text_color(t.fg).child(truncated(show(c.patch.get(k.as_str())))))
                    }))
                    .when(hidden > 0, |d| {
                        // Wrapped in a row so only the text is clickable, not the panel's width.
                        d.child(
                            div().flex().child(
                                div()
                                    .id(SharedString::from(format!("gi-mb-more-{}", c.id)))
                                    .text_size(px(12.))
                                    .text_color(t.fg_3)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(t.accent))
                                    .child(format!("and {}", format::plural(hidden as u64, "more field")))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.mb.expanded = true;
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
            }))
            .into_any_element()
        });

        let others_el = (!others.is_empty()).then(|| {
            let open = self.mb.others_open.unwrap_or(res.release.is_none());
            let picked = self.mb.picked.clone();
            let file_count = self.ids.len() as u32;
            let can_use = picked.is_some() && picked != release_id && busy.is_none();
            div()
                .flex()
                .flex_col()
                // Wrapped in a row so only the label is clickable, not the panel's width.
                .child(
                    div().flex().child(
                        div()
                            .id("gi-mb-others")
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .mb(px(8.))
                            .text_color(t.fg_2)
                            .cursor_pointer()
                            .child(ic(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 16., t.fg_2))
                            .child(format!("Other releases ({})", others.len()))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.mb.others_open = Some(!open);
                                cx.notify();
                            })),
                    ),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .id("gi-mb-cands")
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .mx(px(-6.))
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                            .children(
                                others
                                    .iter()
                                    .map(|c| candidate_row(c, picked.as_deref() == Some(c.release_id.as_str()), file_count, cx, t)),
                            ),
                    )
                    .child(
                        div().flex().justify_end().mt(px(8.)).child(
                            button("gi-mb-use", if busy == Some(Busy::Lookup) { "Loading…" } else { "Use this release" })
                                .small()
                                .disabled(!can_use)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(id) = v.mb.picked.clone() {
                                        v.mb_lookup(Some(id), cx);
                                    }
                                })),
                        ),
                    )
                })
        });

        let apply_label = match busy {
            Some(Busy::Apply) => "Applying…".to_string(),
            _ if changes.is_empty() => "Nothing to apply".to_string(),
            _ => format!("Apply {}", format::plural(field_count as u64, "change")),
        };
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(t.sep)
            .child(
                button("gi-mb-again", "Look up again")
                    .ghost()
                    .small()
                    .disabled(busy.is_some())
                    .on_click(cx.listener(|v, _, _, cx| v.mb_lookup(None, cx))),
            )
            .child(div().flex_1())
            .when(busy.is_some(), |d| d.child(spinner(16., t)))
            .child(
                button("gi-mb-apply", apply_label)
                    .primary()
                    .disabled(changes.is_empty() || busy.is_some())
                    .on_click(cx.listener(|v, _, window, cx| v.mb_apply(window, cx))),
            );

        root.child(head).children(changes_el).children(others_el).child(actions).into_any_element()
    }
}

/// One release to choose (`CandidateRow` in the import Review tab).
fn candidate_row(c: &ReleaseCandidate, picked: bool, file_count: u32, cx: &mut Context<GetInfo>, t: &Theme) -> AnyElement {
    let year = c.date.as_deref().map(|d| d.chars().take(4).collect::<String>());
    let meta: Vec<String> =
        [Some(c.artist.clone()), c.date.clone(), c.country.clone(), c.format.clone(), Some(format::plural(c.track_count as u64, "track"))]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
    let mismatch = c.track_count != file_count;
    let unofficial = c.status.as_deref().filter(|s| !s.eq_ignore_ascii_case("official"));
    let id = c.release_id.clone();
    let radio = div()
        .flex_none()
        .size(px(16.))
        .rounded_full()
        .when(picked, |d| d.border(px(5.)).border_color(t.accent).bg(t.accent_fg))
        .when(!picked, |d| d.border(px(1.5)).border_color(t.fg_3));
    div()
        .id(SharedString::from(format!("gi-mb-cand-{}", c.release_id)))
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_h(px(48.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(10.))
        .cursor_pointer()
        .when(picked, |d| d.bg(t.accent_soft))
        .when(!picked, |d| d.hover(|s| s.bg(t.surface_hover)))
        .tooltip(crate::ui::tooltip(format!("MusicBrainz release {}", c.release_id)))
        .child(radio)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(c.title.clone())))
                        .when_some(year, |d, y| {
                            d.child(div().flex_none().text_color(t.fg_3).font_weight(gpui::FontWeight::NORMAL).child(format!("({y})")))
                        })
                        .when_some(c.kind.clone(), |d, k| d.child(chip(k, t.fg_2, t.border, true)))
                        .when_some(unofficial.map(String::from), |d, s| d.child(chip(s, t.warn, t.warn.opacity(0.55), true))),
                )
                .child(
                    div().text_size(px(12.5)).text_color(t.fg_2).overflow_hidden().whitespace_nowrap().child(truncated(meta.join(" · "))),
                ),
        )
        .when(mismatch, |d| {
            d.child(
                chip(format!("{} vs {file_count}", c.track_count), t.warn, t.warn.opacity(0.55), true)
                    .id(SharedString::from(format!("gi-mb-mm-{}", c.release_id)))
                    .tooltip(crate::ui::tooltip(format!(
                        "This release has {} tracks; you selected {}",
                        c.track_count,
                        format::plural(file_count as u64, "song")
                    ))),
            )
        })
        .child(score_chip(pct(c.score), c.score, t).min_w(px(46.)))
        .on_click(cx.listener(move |v, _, _, cx| {
            v.mb.picked = Some(id.clone());
            cx.notify();
        }))
        .into_any_element()
}
