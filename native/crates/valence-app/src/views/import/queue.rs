//! The Queue tab (port of `QueueTab.tsx`): paused-source banners, the Needs Review callout, then
//! Active / Waiting / Finished jobs.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use valence_core::model::SourceKind;
use valence_import::queue::{JobInfo, JobStatus};

use super::{ImportView, go_tab, open_report, source_icon, source_label};
use crate::{
    format, imports,
    state::{self, ImportTab, Route, ToastKind},
    theme::{Theme, theme},
    ui::{Icon, IconButton, button, empty, ic, progress_bar, truncated},
};

const FINISHED_PAGE: usize = 60;

fn status_line(job: &JobInfo, paused: Option<&String>) -> String {
    let m = job.message.clone().filter(|m| !m.is_empty());
    match job.status {
        JobStatus::Running => m.unwrap_or_else(|| {
            if job.stage.as_deref() == Some("acquire") {
                if job.source == "import" { "Preparing" } else { "Downloading" }.into()
            } else {
                "Processing".into()
            }
        }),
        JobStatus::Queued => match paused {
            Some(p) => format!("Paused — {p}"),
            None => m.unwrap_or_else(|| "Waiting".into()),
        },
        JobStatus::Review => "Needs review".into(),
        JobStatus::Done => m.unwrap_or_else(|| "Imported".into()),
        JobStatus::Failed if job.attempts > 1 => format!("Failed after {} attempts", job.attempts),
        JobStatus::Failed => "Failed".into(),
        JobStatus::Cancelled => "Cancelled".into(),
    }
}

fn source_kind(s: &str) -> Option<SourceKind> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

fn job_row(job: &JobInfo, paused: Option<&String>, t: &Theme) -> AnyElement {
    let running = job.status == JobStatus::Running;
    let finished = matches!(job.status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled);
    let icon = match job.status {
        JobStatus::Failed => Icon::Warning,
        JobStatus::Done => Icon::Check,
        _ => source_icon(&job.source),
    };
    let icon_color = match job.status {
        JobStatus::Failed => t.danger,
        JobStatus::Done => t.ok,
        _ => t.fg_2,
    };
    let id = job.id.clone();
    let title = job.title.clone();
    let act = move |what: &'static str| {
        let (id, title) = (id.clone(), title.clone());
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            let (id, title) = (id.clone(), title.clone());
            imports::run(
                cx,
                format!("Couldn’t {what} “{title}”"),
                move |svc| {
                    match what {
                        "cancel" => svc.cancel(&id),
                        "remove" => svc.remove(&id),
                        _ => {
                            if !svc.retry(&id) {
                                anyhow::bail!("it was cleared from the queue, or it’s already queued");
                            }
                        }
                    }
                    Ok(())
                },
                |_, _| {},
            );
        }
    };
    let rid = |s: &str| SharedString::from(format!("{s}-{}", job.id));
    let mut actions = div().flex().flex_none().items_center().gap(px(4.));
    if job.status == JobStatus::Review {
        actions = actions.child(button(rid("job-review"), "Review").small().primary().on_click(|_, _, cx| go_tab(cx, ImportTab::Review)));
    }
    if let (JobStatus::Done, Some(r)) = (job.status, job.report_id.clone()) {
        actions = actions.child(button(rid("job-report"), "Report").small().ghost().on_click(move |_, _, cx| open_report(cx, r.clone())));
    }
    if matches!(job.status, JobStatus::Failed | JobStatus::Cancelled) {
        actions = actions.child(IconButton::new(rid("job-retry"), Icon::Refresh).size(16.).title("Retry").on_click(act("retry")));
    }
    if running || matches!(job.status, JobStatus::Queued | JobStatus::Review) {
        actions = actions.child(IconButton::new(rid("job-cancel"), Icon::Close).size(16.).title("Cancel").on_click(act("cancel")));
    }
    if finished {
        actions =
            actions.child(IconButton::new(rid("job-remove"), Icon::Trash).size(16.).title("Remove from list").on_click(act("remove")));
    }
    let warn = job.status == JobStatus::Queued && paused.is_some();
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(16.))
        .py(px(12.))
        .border_t_1()
        .border_color(t.sep)
        .child(
            div()
                .flex_none()
                .size(px(36.))
                .rounded(px(t.r_sm))
                .bg(t.surface_2)
                .flex()
                .items_center()
                .justify_center()
                .child(ic(icon, 18., icon_color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(t.fs(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(truncated(job.title.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .text_size(t.fs(12.5))
                        .text_color(t.fg_2)
                        .child(super::chip(source_label(&job.source), super::ChipKind::Plain, t).h(px(18.)).px(px(6.)).text_size(px(10.5)))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .when(warn, |d| d.text_color(t.warn))
                                .child(truncated(status_line(job, paused))),
                        )
                        .when(finished, |d| {
                            d.child(
                                div().flex_none().text_color(t.fg_3).child(format!("· {}", format::relative_time(Some(job.updated_at)))),
                            )
                        }),
                )
                .when(running, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .mt(px(2.))
                            .child(div().flex_1().child(progress_bar(job.progress as f32, t)))
                            .child(div().text_size(t.fs(12.)).text_color(t.fg_3).child(format!("{}%", (job.progress * 100.).round()))),
                    )
                })
                .when_some(job.error.clone().filter(|_| job.status == JobStatus::Failed), |d, e| {
                    d.child(div().text_size(t.fs(12.5)).text_color(t.danger).child(e))
                }),
        )
        .child(actions)
        .into_any_element()
}

impl ImportView {
    fn paused_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        self.model
            .read(cx)
            .paused
            .iter()
            .map(|(source, reason)| {
                let login = {
                    let r = reason.to_lowercase();
                    r.contains("login") || r.contains("auth") || r.contains("sign")
                };
                let label = source_label(source);
                let kind = source_kind(source);
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .mb(px(16.))
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(t.r_md))
                    .border_1()
                    .border_color(t.warn.opacity(0.5))
                    .bg(t.surface)
                    .child(ic(Icon::Warning, 18., t.warn))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!("{label} downloads are paused")))
                            .child(div().text_color(t.fg_2).text_size(t.fs(13.)).child(reason.clone())),
                    )
                    .when(login, |d| {
                        d.child(
                            button(SharedString::from(format!("acc-{source}")), "Accounts…")
                                .small()
                                .ghost()
                                .on_click(|_, _, cx| state::navigate(cx, Route::Settings { section: Some("accounts".into()) })),
                        )
                    })
                    .child(button(SharedString::from(format!("resume-{source}")), "Resume").small().on_click(move |_, _, cx| {
                        let Some(k) = kind else { return };
                        let label = label.clone();
                        imports::run(
                            cx,
                            format!("Couldn’t resume {label}"),
                            move |svc| {
                                svc.resume_source(k);
                                Ok(())
                            },
                            move |_, cx| state::toast(cx, format!("{label} downloads resumed"), ToastKind::Ok),
                        );
                    }))
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn queue_tab(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = self.paused_banners(cx);
        let m = self.model.read(cx);
        if m.jobs.is_empty() {
            let body = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .child(
                    "Import a folder, drop music or zips onto the window, or put files in the Inbox. Downloads from TIDAL and Bandcamp show up here too.",
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(button("imp-empty-folder", "Import Folder…").primary().icon(Icon::Folder).on_click(|_, _, cx| imports::choose_and_import(cx, true)))
                        .child(button("imp-empty-inbox", "Open Inbox").icon(Icon::Inbox).on_click(|_, _, cx| super::open_inbox(cx))),
                );
            out.push(empty(Some(Icon::Inbox), "Nothing in the queue", Some(body.into_any_element()), &t).into_any_element());
            return out;
        }
        let by_created = |a: &&JobInfo, b: &&JobInfo| a.created_at.cmp(&b.created_at);
        let mut active: Vec<&JobInfo> = m.jobs.iter().filter(|j| j.status == JobStatus::Running).collect();
        active.sort_by(by_created);
        let mut waiting: Vec<&JobInfo> = m.jobs.iter().filter(|j| j.status == JobStatus::Queued).collect();
        waiting.sort_by(by_created);
        let review = m.count(JobStatus::Review);
        let mut finished: Vec<&JobInfo> =
            m.jobs.iter().filter(|j| matches!(j.status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled)).collect();
        finished.sort_by_key(|j| std::cmp::Reverse(j.updated_at));
        let clearable = finished.iter().filter(|j| j.status != JobStatus::Failed).count();
        let shown = if self.show_all_finished { finished.len() } else { finished.len().min(FINISHED_PAGE) };
        let row = |j: &&JobInfo| job_row(j, m.paused.get(&j.source), &t);

        if review > 0 {
            out.push(
                div()
                    .id("imp-review-callout")
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(18.))
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(t.r_md))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.surface)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.surface_2))
                    .child(ic(Icon::Info, 18., t.accent))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .gap(px(4.))
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!(
                                "{} need{} your review",
                                format::plural(review as u64, "import"),
                                if review == 1 { "s" } else { "" }
                            )))
                            .child(div().text_color(t.fg_2).child("— pick the right release or import as-is.")),
                    )
                    .child(ic(Icon::ChevronRight, 14., t.fg_3))
                    .on_click(|_, _, cx| go_tab(cx, ImportTab::Review))
                    .into_any_element(),
            );
        }
        if !active.is_empty() {
            out.push(super::group("Active", active.len(), None, active.iter().map(row).collect(), &t));
        }
        if !waiting.is_empty() {
            out.push(super::group("Waiting", waiting.len(), None, waiting.iter().map(row).collect(), &t));
        }
        if !finished.is_empty() {
            let aside = (clearable > 0).then(|| {
                button("imp-clear", "Clear Finished")
                    .small()
                    .ghost()
                    .title("Remove finished and cancelled imports from the list (failed ones stay)")
                    .on_click(move |_, _, cx| {
                        imports::run(
                            cx,
                            "Couldn’t clear the list",
                            |svc| {
                                svc.clear_finished();
                                Ok(())
                            },
                            move |_, cx| state::toast(cx, format!("Cleared {}", format::plural(clearable as u64, "import")), ToastKind::Ok),
                        )
                    })
                    .into_any_element()
            });
            let mut rows: Vec<AnyElement> = finished[..shown].iter().map(row).collect();
            if finished.len() > shown {
                let more = finished.len() - shown;
                rows.push(
                    div()
                        .flex()
                        .justify_center()
                        .py(px(8.))
                        .border_t_1()
                        .border_color(t.sep)
                        .child(
                            button("imp-more-finished", format!("Show {}", format::plural(more as u64, "more import")))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.show_all_finished = true;
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
            }
            out.push(super::group("Finished", finished.len(), aside, rows, &t));
        }
        out
    }
}
