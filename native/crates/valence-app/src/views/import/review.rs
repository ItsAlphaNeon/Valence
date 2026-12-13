//! Needs Review (port of `ReviewTab.tsx`): loose imports MusicBrainz couldn't match confidently.
//! Pick a release, search for one, or import with the files' own tags.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::InputState;
use valence_import::pipeline::{DuplicateReview, ReviewChoice};
use valence_import::queue::{JobInfo, JobReview, JobStatus};
use valence_metadata::{MatchStatus, ReleaseCandidate, ReleaseSearch};

use super::{ChipKind, ImportView, chip, pct, score_kind, source_label};
use crate::{
    format, imports,
    state::{self, ToastKind},
    theme::{Theme, theme},
    ui::{Icon, button, empty, spinner, text_input, truncated},
};

#[derive(Default)]
pub struct ReviewState {
    /// The job picked in the list (when several wait).
    sel: Option<String>,
    /// The job the fields below belong to.
    job: Option<String>,
    picked: Option<String>,
    artist: Option<Entity<InputState>>,
    album: Option<Entity<InputState>>,
    barcode: Option<Entity<InputState>>,
    results: Option<Vec<ReleaseCandidate>>,
    searching: bool,
    busy: Option<&'static str>,
}

impl ReviewState {
    pub fn init(&mut self, window: &mut Window, cx: &mut gpui::App) {
        self.artist = Some(text_input::new_state(window, cx, "Artist", ""));
        self.album = Some(text_input::new_state(window, cx, "Album title", ""));
        self.barcode = Some(text_input::new_state(window, cx, "Optional", ""));
    }
}

fn most_common<'a>(xs: impl Iterator<Item = &'a str>) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut order = Vec::new();
    for x in xs.map(str::trim).filter(|x| !x.is_empty()) {
        let n = counts.entry(x).or_default();
        if *n == 0 {
            order.push(x);
        }
        *n += 1;
    }
    let mut best = ("", 0);
    for x in order {
        if counts[x] > best.1 {
            best = (x, counts[x]);
        }
    }
    best.0.to_string()
}

fn candidate_row(c: &ReleaseCandidate, picked: bool, files: usize, relevance: bool, t: &Theme, cx: &mut Context<ImportView>) -> AnyElement {
    let year = c.date.as_deref().map(|d| d.chars().take(4).collect::<String>()).filter(|y| !y.is_empty());
    let meta: Vec<String> = [
        Some(c.artist.clone()),
        c.date.clone(),
        c.country.clone(),
        c.format.clone(),
        Some(format::plural(u64::from(c.track_count), "track")),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    let mismatch = c.track_count as usize != files;
    let id = c.release_id.clone();
    let (ring, dot) = if picked { (t.accent, t.accent) } else { (t.fg_3, gpui::transparent_black()) };
    div()
        .id(SharedString::from(format!("cand-{}", c.release_id)))
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(t.r_sm))
        .cursor_pointer()
        .when(picked, |d| d.bg(t.accent_soft))
        .hover(|s| s.bg(t.surface_2))
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .rounded_full()
                .border_2()
                .border_color(ring)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(7.)).rounded_full().bg(dot)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(truncated(c.title.clone())),
                        )
                        .when_some(year, |d, y| d.child(div().flex_none().text_color(t.fg_3).child(format!("({y})"))))
                        .when_some(c.kind.clone().filter(|k| !k.is_empty()), |d, k| {
                            d.child(chip(k, ChipKind::Plain, t).h(px(18.)).text_size(px(10.5)))
                        })
                        .when_some(c.status.clone().filter(|s| !s.eq_ignore_ascii_case("official") && !s.is_empty()), |d, s| {
                            d.child(chip(s, ChipKind::Warn, t).h(px(18.)).text_size(px(10.5)))
                        }),
                )
                .child(
                    div().overflow_hidden().whitespace_nowrap().text_size(t.fs(12.5)).text_color(t.fg_2).child(truncated(meta.join(" · "))),
                ),
        )
        .when(mismatch, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("cand-mm-{}", c.release_id)))
                    .tooltip(crate::ui::tooltip(format!("This release has {} tracks; you’re importing {files} files", c.track_count)))
                    .child(chip(format!("{} vs {files}", c.track_count), ChipKind::Warn, t)),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("cand-score-{}", c.release_id)))
                .tooltip(crate::ui::tooltip(if relevance { "MusicBrainz search relevance" } else { "Match confidence" }))
                .child(chip(pct(c.score), score_kind(c.score), t)),
        )
        .on_click(cx.listener(move |v, _, _, cx| {
            v.review.picked = Some(id.clone());
            cx.notify();
        }))
        .into_any_element()
}

fn panel(title: impl Into<SharedString>, t: &Theme) -> gpui::Div {
    div()
        .mb(px(18.))
        .p(px(18.))
        .rounded(px(t.r_md))
        .border_1()
        .border_color(t.border)
        .bg(t.surface)
        .child(div().mb(px(12.)).text_size(t.fs(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.into()))
}

impl ImportView {
    fn sync_review(&mut self, job: &JobInfo, review: &JobReview, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.job.as_deref() == Some(job.id.as_str()) {
            return;
        }
        let r = &mut self.review;
        r.job = Some(job.id.clone());
        r.picked =
            if review.data.status == MatchStatus::Review { review.data.candidates.first().map(|c| c.release_id.clone()) } else { None };
        r.results = None;
        r.searching = false;
        r.busy = None;
        let artist = most_common(review.data.tracks.iter().map(|t| t.artist.as_str()));
        let album = Some(most_common(review.data.tracks.iter().map(|t| t.album.as_str())))
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| job.title.clone());
        for (input, v) in [(&r.artist, artist.as_str()), (&r.album, album.as_str()), (&r.barcode, "")] {
            if let Some(i) = input {
                text_input::set_value(i, v, window, cx);
            }
        }
    }

    fn search(&mut self, file_count: usize, known: HashSet<String>, cx: &mut Context<Self>) {
        let val =
            |i: &Option<Entity<InputState>>| i.as_ref().map(|i| text_input::value(i, cx).trim().to_string()).filter(|s| !s.is_empty());
        let q = ReleaseSearch { artist: val(&self.review.artist), album: val(&self.review.album), barcode: val(&self.review.barcode) };
        if q.album.is_none() && q.barcode.is_none() {
            state::toast(cx, "Enter an album title or a barcode to search", ToastKind::Info);
            return;
        }
        let _ = file_count;
        self.review.searching = true;
        cx.notify();
        let Some(svc) = imports::service(cx) else { return };
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { svc.search_releases(&q) }).await;
            let _ = this.update(cx, |v, cx| {
                v.review.searching = false;
                match r {
                    Ok(list) => {
                        if list.is_empty() {
                            state::toast(cx, "No releases found", ToastKind::Info);
                        }
                        v.review.results = Some(list.into_iter().filter(|c| !known.contains(&c.release_id)).collect());
                    }
                    Err(e) => state::toast(cx, format!("Search failed: {e}"), ToastKind::Error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn resolve(&mut self, job: &JobInfo, choice: ReviewChoice, picked_title: Option<String>, cx: &mut Context<Self>) {
        let as_is = choice.as_is;
        self.review.busy = Some(if as_is { "asis" } else { "resolve" });
        cx.notify();
        let (id, title) = (job.id.clone(), job.title.clone());
        let this = cx.entity().downgrade();
        imports::run(
            cx,
            "Couldn’t continue the import",
            move |svc| {
                svc.resolve_review(&id, choice);
                Ok(())
            },
            move |_, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.review.busy = None;
                    cx.notify();
                });
                let msg = if as_is {
                    format!("Importing “{title}” with its own tags")
                } else {
                    format!("Importing as “{}”", picked_title.unwrap_or_else(|| "the chosen release".into()))
                };
                state::toast(cx, msg, ToastKind::Ok);
            },
        );
    }

    fn duplicates_detail(&self, job: &JobInfo, dups: &DuplicateReview, t: &Theme) -> Vec<AnyElement> {
        let n = dups.tracks.len();
        let id = job.id.clone();
        vec![
            div()
                .mb(px(18.))
                .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::BOLD).child(job.title.clone()))
                .child(
                    div()
                        .mt(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(t.fs(13.))
                        .text_color(t.fg_2)
                        .child(chip(source_label(&job.source), ChipKind::Plain, t))
                        .child(format::plural(dups.files as u64, "file"))
                        .child(chip(format!("{n} already in library"), ChipKind::Warn, t)),
                )
                .into_any_element(),
            panel("Already in your library", t)
                .child(div().mb(px(12.)).text_color(t.fg_2).child(format!(
                    "{} in this import {} the library already has. Skip {}, replace the library copies, or keep both — for a clean and an explicit edition, keep both under a version name.",
                    format::plural(n as u64, "song"),
                    if n == 1 { "matches one" } else { "match ones" },
                    if n == 1 { "it" } else { "them" },
                )))
                .children(dups.tracks.iter().map(|d| {
                    div()
                        .flex()
                        .gap(px(12.))
                        .py(px(6.))
                        .border_t_1()
                        .border_color(t.sep)
                        .text_size(t.fs(13.))
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(d.title.clone())))
                        .child(
                            div()
                                .w(px(240.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(t.fg_2)
                                .child(truncated(d.existing_rel_path.clone())),
                        )
                }))
                .child(
                    div().mt(px(14.)).flex().justify_end().child(
                        button("imp-dups", "Choose What to Keep…")
                            .primary()
                            .on_click(move |_, _, cx| super::duplicates::open(cx, Some(id.clone()))),
                    ),
                )
                .into_any_element(),
        ]
    }

    fn review_detail(&mut self, job: &JobInfo, review: &JobReview, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        if let Some(dups) = &review.data.duplicates {
            return self.duplicates_detail(job, dups, &t);
        }
        self.sync_review(job, review, window, cx);
        let files = &review.data.tracks;
        let total: u64 = files.iter().map(|f| f.duration_ms).sum();
        let all: Vec<&ReleaseCandidate> = review.data.candidates.iter().chain(self.review.results.iter().flatten()).collect();
        let picked = all.iter().find(|c| Some(&c.release_id) == self.review.picked.as_ref()).map(|c| (*c).clone());
        let busy = self.review.busy;
        let mut out = Vec::new();

        let status_chip = if review.data.status == MatchStatus::Unmatched {
            chip("No confident match", ChipKind::Warn, &t)
        } else {
            chip(format!("Best match {}", pct(review.data.score)), score_kind(review.data.score), &t)
        };
        out.push(
            div()
                .mb(px(18.))
                .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::BOLD).child(job.title.clone()))
                .child(
                    div()
                        .mt(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(t.fs(13.))
                        .text_color(t.fg_2)
                        .child(chip(source_label(&job.source), ChipKind::Plain, &t))
                        .child(format!("{} · {}", format::plural(files.len() as u64, "file"), format::duration(total)))
                        .child(status_chip),
                )
                .into_any_element(),
        );

        // Files.
        out.push(
            panel("Files", &t)
                .children(files.iter().map(|f| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .py(px(6.))
                        .border_t_1()
                        .border_color(t.sep)
                        .text_size(t.fs(13.))
                        .child(div().w(px(24.)).flex_none().text_color(t.fg_3).child((f.index + 1).to_string()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().overflow_hidden().whitespace_nowrap().child(truncated(if f.title.is_empty() {
                                    "Untitled".into()
                                } else {
                                    f.title.clone()
                                })))
                                .when_some(f.rel_path.clone(), |d, p| {
                                    d.child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(t.fs(11.5))
                                            .text_color(t.fg_3)
                                            .child(truncated(p)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w(px(160.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(t.fg_2)
                                .child(truncated(f.artist.clone())),
                        )
                        .child(
                            div()
                                .w(px(160.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(t.fg_2)
                                .child(truncated(f.album.clone())),
                        )
                        .child(div().w(px(48.)).flex_none().text_color(t.fg_3).child(format::duration(f.duration_ms)))
                }))
                .into_any_element(),
        );

        // Candidates + search.
        let n = files.len();
        let mut cands = panel(if review.data.candidates.is_empty() { "No candidates found" } else { "Possible releases" }, &t);
        if review.data.candidates.is_empty() {
            cands = cands.child(
                div()
                    .mb(px(12.))
                    .text_color(t.fg_2)
                    .child("MusicBrainz didn’t return anything close. Search below, or import the files with their own tags."),
            );
        } else {
            for c in &review.data.candidates {
                let on = Some(&c.release_id) == self.review.picked.as_ref();
                cands = cands.child(candidate_row(c, on, n, false, &t, cx));
            }
        }
        let known: HashSet<String> = review.data.candidates.iter().map(|c| c.release_id.clone()).collect();
        let focused = |i: &Option<Entity<InputState>>| i.as_ref().is_some_and(|i| text_input::is_focused(i, window, cx));
        let (fa, fb, fc) = (focused(&self.review.artist), focused(&self.review.album), focused(&self.review.barcode));
        let field = |label: &str, i: &Option<Entity<InputState>>, f: bool, w: f32| {
            div().w(px(w)).flex_none().when_some(i.clone(), |d, i| d.child(text_input::field(Some(label), &i, f, &t)))
        };
        let searching = self.review.searching;
        let known2 = known.clone();
        cands = cands.child(
            div()
                .mt(px(14.))
                .flex()
                .items_end()
                .flex_wrap()
                .gap(px(10.))
                .on_action(cx.listener(move |v, _: &gpui_component::input::Enter, _, cx| v.search(n, known2.clone(), cx)))
                .child(field("Artist", &self.review.artist, fa, 200.))
                .child(field("Album", &self.review.album, fb, 240.))
                .child(field("Barcode", &self.review.barcode, fc, 150.))
                .child(
                    button("imp-search", "Search MusicBrainz")
                        .icon(Icon::Search)
                        .disabled(searching)
                        .on_click(cx.listener(move |v, _, _, cx| v.search(n, known.clone(), cx))),
                )
                .when(searching, |d| d.child(spinner(16., &t))),
        );
        if let Some(results) = &self.review.results {
            cands = cands.child(
                div()
                    .mt(px(16.))
                    .mb(px(6.))
                    .flex()
                    .gap(px(8.))
                    .text_size(t.fs(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Search results")
                    .child(div().text_color(t.fg_3).child(results.len().to_string())),
            );
            if results.is_empty() {
                cands = cands.child(div().text_color(t.fg_2).child("Nothing new — try a shorter title or the barcode from the case."));
            }
            let rows: Vec<AnyElement> = results
                .clone()
                .iter()
                .map(|c| {
                    let on = Some(&c.release_id) == self.review.picked.as_ref();
                    candidate_row(c, on, n, true, &t, cx)
                })
                .collect();
            cands = cands.children(rows);
        }
        out.push(cands.into_any_element());

        // Action bar.
        let (j1, j2, j3) = (job.clone(), job.clone(), job.clone());
        let picked_label = picked.as_ref().map(|c| format!("{} — {}", c.title, c.artist));
        let picked_title = picked.as_ref().map(|c| c.title.clone());
        let picked_id = picked.as_ref().map(|c| c.release_id.clone());
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(16.))
                .py(px(12.))
                .rounded(px(t.r_md))
                .border_1()
                .border_color(t.border)
                .bg(t.elev)
                .child(
                    button("imp-skip", "Don’t Import")
                        .danger()
                        .disabled(busy.is_some())
                        .title("Cancel this import; the files stay where they are")
                        .on_click(move |_, _, cx| {
                            let (id, title) = (j1.id.clone(), j1.title.clone());
                            imports::run(
                                cx,
                                "Couldn’t cancel the import",
                                move |svc| {
                                    svc.cancel(&id);
                                    Ok(())
                                },
                                move |_, cx| state::toast(cx, format!("Skipped “{title}”"), ToastKind::Info),
                            );
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(t.fg_2)
                        .child(truncated(picked_label.unwrap_or_else(|| "Choose a release, or import with the files’ own tags.".into()))),
                )
                .child(
                    button("imp-asis", if busy == Some("asis") { "Importing…" } else { "Import As-Is" })
                        .disabled(busy.is_some())
                        .title("Keep the tags already in the files")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.resolve(&j2, ReviewChoice { release_id: None, as_is: true, ..Default::default() }, None, cx)
                        })),
                )
                .child(
                    button("imp-use", if busy == Some("resolve") { "Importing…" } else { "Use This Release" })
                        .primary()
                        .disabled(picked_id.is_none() || busy.is_some())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(id) = picked_id.clone() {
                                v.resolve(
                                    &j3,
                                    ReviewChoice { release_id: Some(id), as_is: false, ..Default::default() },
                                    picked_title.clone(),
                                    cx,
                                );
                            }
                        })),
                )
                .into_any_element(),
        );
        out
    }

    pub(super) fn review_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut review: Vec<JobInfo> =
            self.model.read(cx).jobs.iter().filter(|j| j.status == JobStatus::Review && j.review.is_some()).cloned().collect();
        review.sort_by_key(|j| j.created_at);
        let cur = review.iter().find(|j| Some(&j.id) == self.review.sel.as_ref()).or(review.first()).cloned();
        let Some(cur) = cur else {
            return vec![
                empty(
                    Some(Icon::Check),
                    "Nothing needs review",
                    Some(
                        div()
                            .child("When Valence can’t confidently match an import to a MusicBrainz release, or the library already has its songs, it waits here for you to decide.")
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            ];
        };
        let Some(rv) = cur.review.clone() else { return vec![] };
        let detail = self.review_detail(&cur, &rv, window, cx);
        if review.len() < 2 {
            return detail;
        }
        let list = div().w(px(240.)).flex_none().flex().flex_col().gap(px(4.)).children(review.iter().map(|j| {
            let on = j.id == cur.id;
            let id = j.id.clone();
            let r = j.review.as_ref();
            let sub = match r.and_then(|r| r.data.duplicates.as_ref()) {
                Some(d) => format!("{} · {} already in library", format::plural(d.files as u64, "file"), d.tracks.len()),
                None => format!(
                    "{} · {}",
                    format::plural(r.map_or(0, |r| r.data.tracks.len()) as u64, "file"),
                    match r {
                        Some(r) if r.data.status == MatchStatus::Unmatched => "no match".to_string(),
                        Some(r) => format!("best {}", pct(r.data.score)),
                        None => String::new(),
                    }
                ),
            };
            div()
                .id(SharedString::from(format!("rv-{}", j.id)))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(t.r_sm))
                .cursor_pointer()
                .when(on, |d| d.bg(t.accent_soft))
                .hover(|s| s.bg(t.surface_2))
                .child(div().overflow_hidden().whitespace_nowrap().font_weight(gpui::FontWeight::MEDIUM).child(truncated(j.title.clone())))
                .child(div().text_size(t.fs(12.)).text_color(t.fg_2).child(sub))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.review.sel = Some(id.clone());
                    cx.notify();
                }))
        }));
        vec![div().flex().gap(px(20.)).items_start().child(list).child(div().flex_1().min_w_0().children(detail)).into_any_element()]
    }
}
