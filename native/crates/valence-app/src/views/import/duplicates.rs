//! "Already in your library": an import whose songs match ones the library has waits here for the
//! user to say, per song, whether to skip it, replace the library copy, or keep both. Kept copies
//! can carry a version name ("Clean") so a second edition of an album becomes an album of its own.
//! Opens by itself when an import starts waiting, and from Needs Review.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::input::InputState;
use valence_import::pipeline::{DuplicateAction, DuplicateChoice, DuplicatePick, DuplicateReview, DuplicateTrack, ReviewChoice};
use valence_import::queue::{JobInfo, JobStatus};

use super::{ChipKind, chip, fmt_quality};
use crate::{
    format, imports,
    state::{self, ToastKind, app_state},
    theme::{Theme, theme},
    ui::{button, empty, pill_sized, text_input, truncated},
};

const ACTIONS: [(DuplicateAction, &str); 3] =
    [(DuplicateAction::Skip, "Skip"), (DuplicateAction::Replace, "Replace"), (DuplicateAction::KeepBoth, "Keep Both")];

/// Opens the prompt for an import waiting on duplicates.
pub fn open(cx: &mut gpui::App, job_id: Option<String>) {
    app_state(cx).update(cx, |s, cx| {
        s.duplicates = job_id;
        cx.notify();
    });
}

/// The duplicates question of a job, if it's waiting on one.
pub fn review_of(job: &JobInfo) -> Option<&DuplicateReview> {
    (job.status == JobStatus::Review).then_some(())?;
    job.review.as_ref()?.data.duplicates.as_ref()
}

pub struct DuplicatePrompt {
    job_id: String,
    picks: HashMap<usize, DuplicateAction>,
    version: Entity<InputState>,
    scroll: ScrollHandle,
    busy: bool,
    _sub: gpui::Subscription,
}

impl DuplicatePrompt {
    pub fn new(job_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = imports::model(cx);
        let review = model.read(cx).jobs.iter().find(|j| j.id == job_id).and_then(review_of).cloned();
        let picks = review.as_ref().map(|r| r.tracks.iter().map(|t| (t.index, t.suggested)).collect()).unwrap_or_default();
        let initial = review.as_ref().and_then(|r| r.version.clone()).unwrap_or_default();
        let version = text_input::new_state(window, cx, "e.g. Clean, Explicit, Deluxe", &initial);
        let _sub = cx.observe(&model, |_, _, cx| cx.notify());
        DuplicatePrompt { job_id, picks, version, scroll: ScrollHandle::new(), busy: false, _sub }
    }

    fn job(&self, cx: &gpui::App) -> Option<JobInfo> {
        imports::model(cx).read(cx).jobs.iter().find(|j| j.id == self.job_id).cloned()
    }

    fn submit(&mut self, job: &JobInfo, review: &DuplicateReview, cx: &mut Context<Self>) {
        let version = text_input::value(&self.version, cx).trim().to_string();
        let picks: Vec<DuplicatePick> = review
            .tracks
            .iter()
            .map(|t| DuplicatePick { index: t.index, action: self.picks.get(&t.index).copied().unwrap_or(t.suggested) })
            .collect();
        let count = |a: DuplicateAction| picks.iter().filter(|p| p.action == a).count();
        let (skip, replace, keep) = (count(DuplicateAction::Skip), count(DuplicateAction::Replace), count(DuplicateAction::KeepBoth));
        let new_files = review.files - review.tracks.len();
        let msg = if skip == picks.len() && new_files == 0 {
            format!("Nothing new in “{}”; keeping your library as it is", job.title)
        } else {
            let mut parts = Vec::new();
            if keep + new_files > 0 {
                parts.push(format!("adding {}", format::plural((keep + new_files) as u64, "song")));
            }
            if replace > 0 {
                parts.push(format!("replacing {}", replace));
            }
            if skip > 0 {
                parts.push(format!("skipping {}", skip));
            }
            let mut s = parts.join(", ");
            if let Some(c) = s.get(..1) {
                s = c.to_uppercase() + &s[1..];
            }
            format!("{s} from “{}”", job.title)
        };
        let choice = ReviewChoice {
            duplicates: Some(DuplicateChoice { picks, version: (!version.is_empty()).then_some(version) }),
            ..Default::default()
        };
        self.busy = true;
        cx.notify();
        let id = job.id.clone();
        imports::run(
            cx,
            "Couldn’t continue the import",
            move |svc| {
                svc.resolve_review(&id, choice);
                Ok(())
            },
            move |_, cx| {
                open(cx, None);
                state::toast(cx, msg, ToastKind::Ok);
            },
        );
    }

    fn row(&self, d: &DuplicateTrack, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let pick = self.picks.get(&d.index).copied().unwrap_or(d.suggested);
        let quality = |q: &str| fmt_quality(Some(&serde_json::Value::String(q.to_string()))).unwrap_or_default();
        let side = |label: &str, album: &str, quality: String, explicit: bool, ms: u64| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .text_size(t.fs(12.))
                .text_color(t.fg_2)
                .child(div().w(px(64.)).flex_none().text_color(t.fg_3).child(label.to_string()))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(truncated(format!("{album} · {quality} · {}", format::duration(ms)))),
                )
                .child(if explicit { chip("Explicit", ChipKind::Warn, t) } else { chip("Clean", ChipKind::Plain, t) })
        };
        let index = d.index;
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .py(px(10.))
            .border_t_1()
            .border_color(t.sep)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(truncated(format!("{} — {}", d.title, d.artist))),
                    )
                    .child(side("Importing", &d.album, quality(&d.quality), d.explicit, d.duration_ms))
                    .child(side(
                        "In library",
                        &d.existing_album,
                        quality(&d.existing_quality),
                        d.existing_explicit,
                        d.existing_duration_ms,
                    )),
            )
            .child(div().flex().flex_none().gap(px(6.)).children(ACTIONS.iter().map(|(a, label)| {
                let a = *a;
                pill_sized(SharedString::from(format!("dup-{index}-{label}")), *label, pick == a, true, t).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.picks.insert(index, a);
                        cx.notify();
                    },
                ))
            })))
            .into_any_element()
    }
}

impl Render for DuplicatePrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let modal = crate::shell::modal("duplicates", "Already in Your Library", 760., &t);
        let Some((job, review)) = self.job(cx).and_then(|j| review_of(&j).cloned().map(|r| (j, r))) else {
            return modal.child(empty(None, "This import isn’t waiting anymore", None, &t));
        };
        let picks: Vec<DuplicateAction> = review.tracks.iter().map(|d| self.picks.get(&d.index).copied().unwrap_or(d.suggested)).collect();
        let keeping = picks.contains(&DuplicateAction::KeepBoth);
        let version_empty = text_input::value(&self.version, cx).trim().is_empty();
        let focused = text_input::is_focused(&self.version, window, cx);
        let n = review.tracks.len();
        let new_files = review.files - n;
        let intro = format!(
            "{} from “{}” {} already in your library{}. Choose what to do with each.",
            format::plural(n as u64, "song"),
            job.title,
            if n == 1 { "is" } else { "are" },
            if new_files > 0 {
                format!(" ({} new {} will be added either way)", new_files, if new_files == 1 { "song" } else { "songs" })
            } else {
                String::new()
            },
        );
        let rows: Vec<AnyElement> = review.tracks.iter().map(|d| self.row(d, &t, cx)).collect();
        let all = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().text_size(t.fs(12.5)).text_color(t.fg_3).mr(px(4.)).child("All:"))
            .children(ACTIONS.iter().map(|(a, label)| {
                let a = *a;
                let on = picks.iter().all(|p| *p == a);
                let indexes: Vec<usize> = review.tracks.iter().map(|d| d.index).collect();
                pill_sized(SharedString::from(format!("dup-all-{label}")), *label, on, true, &t).on_click(cx.listener(
                    move |v, _, _, cx| {
                        for i in &indexes {
                            v.picks.insert(*i, a);
                        }
                        cx.notify();
                    },
                ))
            }));
        let hint = if !keeping {
            "Used for the new songs and any you keep both of."
        } else if version_empty {
            "Without a version name, kept copies join the same album as the library’s and get “(2)” file names."
        } else {
            "Kept copies and new songs go into their own album, e.g. “Album (Clean)”."
        };
        let (busy, j, r) = (self.busy, job.clone(), review.clone());
        modal
            .child(div().px(px(24.)).pb(px(10.)).text_size(t.fs(13.5)).text_color(t.fg_2).child(intro))
            .child(div().px(px(24.)).pb(px(6.)).flex().justify_end().child(all))
            .child(
                div()
                    .id("dup-body")
                    .px(px(24.))
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .text_size(t.fs(13.5))
                    .children(rows),
            )
            .child(
                div()
                    .px(px(24.))
                    .pt(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().w(px(280.)).child(text_input::field(Some("Version name"), &self.version, focused, &t)))
                    .child(div().text_size(t.fs(12.)).text_color(if keeping && version_empty { t.warn } else { t.fg_3 }).child(hint)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(16.))
                    .pb(px(18.))
                    .child(button("dup-cancel", "Don’t Import").danger().disabled(busy).on_click({
                        let (id, title) = (job.id.clone(), job.title.clone());
                        move |_, _, cx| {
                            let (id, title) = (id.clone(), title.clone());
                            open(cx, None);
                            imports::run(
                                cx,
                                "Couldn’t cancel the import",
                                move |svc| {
                                    svc.cancel(&id);
                                    Ok(())
                                },
                                move |_, cx| state::toast(cx, format!("Skipped “{title}”"), ToastKind::Info),
                            );
                        }
                    }))
                    .child(div().flex_1())
                    .child(
                        button("dup-later", "Decide Later")
                            .ghost()
                            .title("It waits in Import → Needs Review")
                            .on_click(|_, _, cx| open(cx, None)),
                    )
                    .child(
                        button("dup-ok", if busy { "Importing…" } else { "Continue" })
                            .primary()
                            .disabled(busy)
                            .on_click(cx.listener(move |v, _, _, cx| v.submit(&j, &r, cx))),
                    ),
            )
    }
}
