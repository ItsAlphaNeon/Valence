//! Reports (port of `ReportsTab.tsx` and `ReportDetail.tsx`): every import, newest first by day;
//! one report's summary, per-file actions, Retry and Undo.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use serde_json::Value;
use valence_import::report::{ActionKind, Identified, ImportAction, ImportReport, ReportSummary};

use super::{
    ChipKind, ImportView, chip, chip_icon, date_time, day_label, fmt_quality, group, open_report, source_icon, source_label, time_of_day,
};
use crate::{
    format, imports,
    state::{self, Confirm, ImportTab, Route, ToastKind},
    theme::{Theme, theme},
    ui::{Icon, button, empty, ic, spinner, truncated},
};

const LIST_LIMIT: u32 = 300;

#[derive(Default)]
pub struct ReportsState {
    pub rev: u64,
    list: Option<Result<Vec<ImportReport>, String>>,
    /// The open report: None while loading, Some(None) when it's gone.
    detail: Option<(String, Option<ImportReport>)>,
}

fn summary_chips(s: &ReportSummary, compact: bool, t: &Theme) -> Vec<AnyElement> {
    let mut parts = vec![
        (s.added, "added", ChipKind::Ok),
        (s.upgraded, "upgraded", ChipKind::Accent),
        (s.skipped, "skipped", ChipKind::Plain),
        (s.errors, if s.errors == 1 { "error" } else { "errors" }, ChipKind::Err),
    ];
    if !compact {
        parts.push((s.archived, "archived", ChipKind::Plain));
    }
    let shown: Vec<AnyElement> = parts
        .into_iter()
        .filter(|p| p.0 > 0)
        .map(|(n, l, k)| chip(format!("{} {l}", format::num(u64::from(n))), k, t).into_any_element())
        .collect();
    if shown.is_empty() { vec![chip("Nothing imported", ChipKind::Plain, t).into_any_element()] } else { shown }
}

fn identified_label(i: Identified) -> &'static str {
    match i {
        Identified::Auto => "Matched on MusicBrainz",
        Identified::Manual => "Release chosen by you",
        Identified::Review => "Imported without a confirmed match",
        Identified::Unmatched => "No MusicBrainz match",
        Identified::Source => "Tagged from the source",
    }
}

fn str_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn basename(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

fn describe(a: &ImportAction) -> (String, Option<String>) {
    let d = &a.detail;
    let title = str_of(d.get("title"))
        .or_else(|| a.rel_path.as_deref().map(basename).filter(|s| !s.is_empty()))
        .or_else(|| str_of(d.get("file")).map(|f| basename(&f)))
        .unwrap_or_else(|| "Untitled".into());
    let artist = str_of(d.get("artist"));
    let join = |xs: Vec<Option<String>>| Some(xs.into_iter().flatten().collect::<Vec<_>>().join(" · ")).filter(|s| !s.is_empty());
    match a.kind {
        ActionKind::Add => (title, join(vec![artist, fmt_quality(d.get("quality"))])),
        ActionKind::Upgrade => {
            let (from, to) = (fmt_quality(d.get("oldQuality")), fmt_quality(d.get("quality")));
            let q = match (from, to) {
                (Some(f), Some(t)) => Some(format!("{f} → {t}")),
                (_, t) => t,
            };
            (title, join(vec![artist, q]))
        }
        ActionKind::Skip => (title, join(vec![artist, str_of(d.get("reason"))])),
        ActionKind::Archive => {
            let kind = d.get("kind").and_then(Value::as_str);
            let what = match kind {
                Some("cover") => "Original cover",
                Some("extra") => "Extra file",
                _ => "Lossless master",
            };
            let place = if d.get("where").and_then(Value::as_str) == Some("pending") { "waiting in pending" } else { "in the Archive" };
            let title = if kind.is_some() { a.rel_path.as_deref().map(basename).unwrap_or_else(|| what.into()) } else { title };
            (title, Some(format!("{what}, {place}")))
        }
        ActionKind::Error => (title, Some(str_of(d.get("error")).unwrap_or_else(|| "Failed".into()))),
        ActionKind::Review => (title, str_of(d.get("reason"))),
    }
}

const KIND_ORDER: [ActionKind; 6] =
    [ActionKind::Error, ActionKind::Add, ActionKind::Upgrade, ActionKind::Archive, ActionKind::Skip, ActionKind::Review];

fn kind_info(k: ActionKind, t: &Theme) -> (&'static str, Icon, gpui::Hsla) {
    match k {
        ActionKind::Error => ("Errors", Icon::Warning, t.danger),
        ActionKind::Add => ("Added", Icon::Plus, t.ok),
        ActionKind::Upgrade => ("Upgraded", Icon::Download, t.accent),
        ActionKind::Archive => ("Archived", Icon::Disc, t.fg_2),
        ActionKind::Skip => ("Skipped", Icon::Check, t.fg_2),
        ActionKind::Review => ("Review", Icon::Info, t.fg_2),
    }
}

fn action_row(a: &ImportAction, t: &Theme) -> AnyElement {
    let (_, icon, color) = kind_info(a.kind, t);
    let (title, sub) = describe(a);
    let replaced =
        (a.kind == ActionKind::Upgrade).then(|| str_of(a.detail.get("replaced"))).flatten().filter(|r| Some(r) != a.rel_path.as_ref());
    let line = |s: String, c: gpui::Hsla, size: f32| {
        div().overflow_hidden().whitespace_nowrap().text_size(t.fs(size)).text_color(c).child(truncated(s))
    };
    div()
        .flex()
        .gap(px(12.))
        .px(px(16.))
        .py(px(10.))
        .border_t_1()
        .border_color(t.sep)
        .child(
            div()
                .flex_none()
                .mt(px(2.))
                .size(px(24.))
                .rounded_full()
                .bg(color.opacity(0.14))
                .flex()
                .items_center()
                .justify_center()
                .child(ic(icon, 14., color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(line(title, t.fg, 14.))
                .when_some(sub, |d, s| d.child(line(s, if a.kind == ActionKind::Error { t.danger } else { t.fg_2 }, 12.5)))
                .when_some(a.rel_path.clone(), |d, p| d.child(line(p, t.fg_3, 11.5)))
                .when_some(replaced, |d, r| d.child(line(format!("replaced {r}"), t.fg_3, 11.5))),
        )
        .into_any_element()
}

impl ImportView {
    pub(super) fn load_reports(&mut self, cx: &mut Context<Self>) {
        let Some(svc) = imports::service(cx) else { return };
        cx.spawn(async move |this, cx| {
            let list = cx.background_spawn(async move { svc.reports(LIST_LIMIT) }).await;
            let _ = this.update(cx, |v, cx| {
                v.reports.list = Some(Ok(list));
                cx.notify();
            });
        })
        .detach();
    }

    fn load_report(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(svc) = imports::service(cx) else { return };
        self.reports.detail = Some((id.clone(), None));
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn({
                    let id = id.clone();
                    async move { svc.report(&id) }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.reports.detail = Some((id, Some(r.unwrap_or_else(missing))));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reports_list(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let Some(list) = &self.reports.list else {
            if self.reports.list.is_none() {
                self.load_reports(cx);
            }
            return vec![div().flex().justify_center().py(px(60.)).child(spinner(18., &t)).into_any_element()];
        };
        let items = match list {
            Ok(i) => i.clone(),
            Err(e) => {
                return vec![
                    empty(Some(Icon::Warning), "Couldn’t load reports", Some(div().child(e.clone()).into_any_element()), &t)
                        .into_any_element(),
                ];
            }
        };
        if items.is_empty() {
            return vec![
                empty(
                    Some(Icon::Clock),
                    "No reports yet",
                    Some(
                        div()
                            .child("Every import writes a report — what was added, upgraded or skipped — and can be undone from here.")
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            ];
        }
        // A job's newest report is its current state; an older one with errors was already retried.
        let mut seen = HashSet::new();
        let with_errors = items
            .iter()
            .filter(|r| match &r.job_id {
                Some(j) if seen.insert(j.clone()) => r.summary.errors > 0 && r.undone_at.is_none(),
                _ => false,
            })
            .count();
        let mut out = Vec::new();
        if with_errors > 0 {
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(18.))
                    .px(px(16.))
                    .py(px(10.))
                    .rounded(px(t.r_md))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.surface)
                    .child(ic(Icon::Warning, 16., t.danger))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .gap(px(4.))
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format::plural(with_errors as u64, "import")))
                            .child("finished with errors"),
                    )
                    .child(
                        button("imp-retry-all", "Retry All")
                            .small()
                            .icon(Icon::Refresh)
                            .title("Run every import with errors (and every failed one) again. Files already in your library are skipped.")
                            .on_click(|_, _, cx| retry_all(cx)),
                    )
                    .into_any_element(),
            );
        }
        let mut groups: Vec<(String, Vec<&ImportReport>)> = Vec::new();
        for r in &items {
            let label = day_label(r.created_at);
            match groups.last_mut() {
                Some((l, v)) if *l == label => v.push(r),
                _ => groups.push((label, vec![r])),
            }
        }
        for (label, rs) in groups {
            let rows: Vec<AnyElement> = rs
                .iter()
                .map(|r| {
                    let id = r.id.clone();
                    let undone = r.undone_at.is_some();
                    let mut sub = format!("{} · {}", time_of_day(r.created_at), source_label(&r.source));
                    if let Some(rel) = r.summary.release.as_ref().filter(|rel| **rel != r.title) {
                        sub.push_str(&format!(" · {rel}"));
                    }
                    let chips = if undone {
                        vec![chip("Undone", ChipKind::Plain, &t).into_any_element()]
                    } else {
                        summary_chips(&r.summary, true, &t)
                    };
                    div()
                        .id(SharedString::from(format!("rep-{}", r.id)))
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .px(px(16.))
                        .py(px(10.))
                        .border_t_1()
                        .border_color(t.sep)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.surface_2))
                        .when(undone, |d| d.opacity(0.6))
                        .child(
                            div()
                                .flex_none()
                                .size(px(36.))
                                .rounded(px(t.r_sm))
                                .bg(t.surface_2)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(ic(if undone { Icon::Undo } else { source_icon(&r.source) }, 18., t.fg_2)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(truncated(r.title.clone())),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(t.fs(12.5))
                                        .text_color(t.fg_2)
                                        .child(truncated(sub)),
                                ),
                        )
                        .child(div().flex().flex_none().gap(px(6.)).children(chips))
                        .child(ic(Icon::ChevronRight, 14., t.fg_3))
                        .on_click(move |_, _, cx| open_report(cx, id.clone()))
                        .into_any_element()
                })
                .collect();
            out.push(group(&label, rs.len(), None, rows, &t));
        }
        if items.len() >= LIST_LIMIT as usize {
            out.push(
                div()
                    .text_color(t.fg_3)
                    .child(format!("Showing the latest {}.", format::plural(items.len() as u64, "report")))
                    .into_any_element(),
            );
        }
        out
    }

    pub(super) fn report_detail(&mut self, id: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let back = button("imp-back", "All Reports").small().ghost().icon(Icon::ChevronLeft).on_click(|_, _, cx| {
            let a = state::app_state(cx);
            let prev_is_list = matches!(a.read(cx).back.last(), Some(Route::Import { report: None, .. }));
            if prev_is_list {
                a.update(cx, |s, cx| s.go_back(cx));
            } else {
                state::navigate(cx, Route::Import { tab: Some(ImportTab::Reports), report: None });
            }
        });
        let mut out = vec![div().flex().mb(px(12.)).child(back).into_any_element()];
        let report = match &self.reports.detail {
            Some((rid, r)) if rid == id => r.clone(),
            _ => {
                self.load_report(id.to_string(), cx);
                None
            }
        };
        let Some(report) = report else {
            out.push(div().flex().justify_center().py(px(60.)).child(spinner(18., &t)).into_any_element());
            return out;
        };
        if report.id.is_empty() {
            out.push(
                empty(
                    Some(Icon::Warning),
                    "Report not found",
                    Some(div().child("It may have been removed, or it was made on another device.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            );
            return out;
        }
        let s = &report.summary;
        let undoable = report.undone_at.is_none() && report.actions.iter().any(|a| a.undo.is_some());
        let mut head_actions = div().flex().flex_none().items_center().gap(px(8.));
        if let (true, Some(job), None) = (s.errors > 0, report.job_id.clone(), report.undone_at) {
            let title = report.title.clone();
            head_actions = head_actions.child(
                button("imp-retry", "Retry")
                    .icon(Icon::Refresh)
                    .title("Run this import again. Files already in your library are skipped.")
                    .on_click(move |_, _, cx| retry_job(cx, job.clone(), title.clone())),
            );
        }
        head_actions = match report.undone_at {
            Some(at) => head_actions.child(chip_icon(Some(Icon::Undo), format!("Undone {}", format::date(at)), ChipKind::Plain, &t)),
            None => {
                let r = Rc::new(report.clone());
                head_actions.child(
                    button("imp-undo", "Undo Import")
                        .icon(Icon::Undo)
                        .disabled(!undoable)
                        .title(if undoable { "Roll this import back" } else { "Nothing in this import can be undone" })
                        .on_click(cx.listener(move |_, _, _, cx| confirm_undo(&r, cx))),
                )
            }
        };
        let mut meta = div()
            .mt(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(t.fs(13.))
            .text_color(t.fg_2)
            .child(chip(source_label(&report.source), ChipKind::Plain, &t))
            .child(date_time(report.created_at))
            .child(div().text_color(t.fg_3).child(format!("· {}", identified_label(s.identified))));
        if let Some(rel) = s.release.as_ref().filter(|r| **r != report.title) {
            meta =
                meta.child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_color(t.fg_3).child(truncated(format!("· {rel}"))));
        }
        out.push(
            div()
                .flex()
                .items_start()
                .gap(px(16.))
                .mb(px(18.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::BOLD).child(report.title.clone()))
                        .child(meta),
                )
                .child(head_actions)
                .into_any_element(),
        );
        // Stat tiles.
        let stats = [
            ("Added", s.added, t.ok),
            ("Upgraded", s.upgraded, t.accent),
            ("Skipped", s.skipped, t.fg),
            ("Archived", s.archived, t.fg),
            ("Errors", s.errors, t.danger),
        ];
        out.push(
            div()
                .flex()
                .gap(px(12.))
                .mb(px(22.))
                .children(stats.into_iter().map(|(label, n, c)| {
                    div()
                        .flex_1()
                        .px(px(16.))
                        .py(px(12.))
                        .rounded(px(t.r_md))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface)
                        .child(
                            div()
                                .text_size(px(24.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(if n > 0 { c } else { t.fg_3 })
                                .child(format::num(u64::from(n))),
                        )
                        .child(div().text_size(t.fs(12.5)).text_color(t.fg_2).child(label))
                }))
                .into_any_element(),
        );
        let mut any = false;
        for k in KIND_ORDER {
            let rows: Vec<AnyElement> = report.actions.iter().filter(|a| a.kind == k).map(|a| action_row(a, &t)).collect();
            if rows.is_empty() {
                continue;
            }
            any = true;
            out.push(group(kind_info(k, &t).0, rows.len(), None, rows, &t));
        }
        if !any {
            out.push(div().text_color(t.fg_2).child("This import didn’t change any files.").into_any_element());
        }
        out
    }
}

/// A report that no longer exists (shown as "Report not found").
fn missing() -> ImportReport {
    ImportReport {
        id: String::new(),
        job_id: None,
        title: String::new(),
        source: String::new(),
        created_at: 0,
        summary: ReportSummary { added: 0, upgraded: 0, skipped: 0, archived: 0, errors: 0, identified: Identified::Source, release: None },
        actions: vec![],
        undone_at: None,
    }
}

fn retry_job(cx: &mut gpui::App, job: String, title: String) {
    imports::run(
        cx,
        format!("Couldn’t retry “{title}”"),
        move |svc| Ok(svc.retry(&job)),
        move |ok, cx| {
            if ok {
                state::toast(cx, format!("Retrying “{title}”"), ToastKind::Ok);
            } else {
                state::toast(
                    cx,
                    format!("Couldn’t retry “{title}”: it was cleared from the queue, or it’s already queued"),
                    ToastKind::Error,
                );
            }
        },
    );
}

fn retry_all(cx: &mut gpui::App) {
    imports::run(
        cx,
        "Couldn’t retry the imports",
        |svc| Ok(svc.retry_errors()),
        |n, cx| {
            if n > 0 {
                state::toast(cx, format!("Retrying {}", format::plural(n as u64, "import")), ToastKind::Ok);
            } else {
                state::toast(cx, "Nothing to retry: those imports were cleared from the queue, or they’re already queued", ToastKind::Info);
            }
        },
    );
}

fn confirm_undo(report: &Rc<ImportReport>, cx: &mut Context<ImportView>) {
    let plans: Vec<_> = report.actions.iter().filter_map(|a| a.undo.as_ref()).collect();
    let removes = plans.iter().filter(|u| u.remove_library.is_some()).count();
    let restores = plans.iter().filter(|u| u.restore.is_some()).count();
    let archived = plans.iter().filter(|u| u.remove_archive.is_some()).count();
    let mut body: Vec<SharedString> = vec![format!("“{}” will be rolled back:", report.title).into()];
    if removes > 0 {
        body.push(format!("• {} it added to the library move to the Trash.", format::plural(removes as u64, "file")).into());
    }
    if restores > 0 {
        body.push(
            format!("• {} it replaced {} put back.", format::plural(restores as u64, "file"), if restores == 1 { "is" } else { "are" })
                .into(),
        );
    }
    if archived > 0 {
        body.push(format!("• {} (masters, covers, extras) move to the Trash.", format::plural(archived as u64, "archived file")).into());
    }
    body.push("Files go to the system Trash, so you can still recover them there.".into());
    let (id, title) = (report.id.clone(), report.title.clone());
    let view = cx.entity().downgrade();
    state::confirm(
        cx,
        Confirm {
            title: "Undo this import?".into(),
            body,
            ok: "Undo Import".into(),
            ok_icon: Some(Icon::Undo),
            on_ok: Rc::new(move |_, cx| {
                let (id, title, view) = (id.clone(), title.clone(), view.clone());
                imports::run(
                    cx,
                    "Undo failed",
                    move |svc| svc.undo(&id),
                    move |r, cx| {
                        match r.errors.first() {
                            Some(e) => state::toast(
                                cx,
                                format!("Undone with {}: {e}", format::plural(r.errors.len() as u64, "problem")),
                                ToastKind::Error,
                            ),
                            None => state::toast(cx, format!("Undid “{title}”"), ToastKind::Ok),
                        }
                        let _ = view.update(cx, |v, cx| {
                            v.reports.detail = None;
                            v.reports.list = None;
                            cx.notify();
                        });
                    },
                );
            }),
        },
    );
}
