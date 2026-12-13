//! Import (port of `views/import/ImportView.tsx`): the queue (downloads + file imports), Needs
//! Review and Reports, with the archive chip, the Inbox and the import pickers in the header.

pub mod duplicates;
mod queue;
mod reports;
mod review;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use valence_core::shared::quality::{QualityInfo, decode_source_quality};
use valence_import::archive::ArchiveStatus;
use valence_import::queue::JobStatus;

use crate::{
    format,
    imports::{self, Imports},
    state::{self, ImportTab, MenuItem, Route},
    theme::{Theme, theme},
    ui::{Icon, IconButton, button, empty, ic, pill_sized, tooltip, view_head},
    views::frame,
};

pub struct ImportView {
    tab: ImportTab,
    report: Option<String>,
    scroll: ScrollHandle,
    model: Entity<Imports>,
    show_all_finished: bool,
    review: review::ReviewState,
    reports: reports::ReportsState,
}

impl ImportView {
    pub fn new(tab: Option<ImportTab>, report: Option<String>, scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = imports::model(cx);
        cx.observe(&model, |this: &mut Self, m, cx| {
            let rev = m.read(cx).reports_rev;
            if this.reports.rev != rev {
                this.reports.rev = rev;
                this.load_reports(cx);
            }
            cx.notify();
        })
        .detach();
        let tab = if report.is_some() { ImportTab::Reports } else { tab.unwrap_or(ImportTab::Queue) };
        let mut v = ImportView {
            tab,
            report,
            scroll,
            model,
            show_all_finished: false,
            review: review::ReviewState::default(),
            reports: reports::ReportsState::default(),
        };
        v.review.init(window, cx);
        if tab == ImportTab::Reports {
            v.load_reports(cx);
        }
        crate::views::common::set_header(None, false, Some("Import".into()), None, cx);
        v
    }
}

pub fn go_tab(cx: &mut App, tab: ImportTab) {
    state::navigate(cx, Route::Import { tab: Some(tab), report: None });
}

pub fn open_report(cx: &mut App, id: String) {
    state::navigate(cx, Route::Import { tab: Some(ImportTab::Reports), report: Some(id) });
}

// ---- shared bits ----

pub fn source_label(s: &str) -> String {
    match s {
        "tidal" => "TIDAL".into(),
        "bandcamp" => "Bandcamp".into(),
        "import" => "Files".into(),
        "hqrip" => "Rip Albums".into(),
        "youtube" => "YouTube Rips".into(),
        _ => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    }
}

pub fn source_icon(s: &str) -> Icon {
    match s {
        "tidal" => Icon::Wave,
        "bandcamp" => Icon::Disc,
        "import" => Icon::Folder,
        "hqrip" | "youtube" => Icon::Star,
        _ => Icon::Download,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChipKind {
    Plain,
    Ok,
    Warn,
    Err,
    Accent,
}

fn chip_colors(kind: ChipKind, t: &Theme) -> (gpui::Hsla, gpui::Hsla) {
    match kind {
        ChipKind::Plain => (t.fg_2, t.border),
        ChipKind::Ok => (t.ok, t.ok.opacity(0.55)),
        ChipKind::Warn => (t.warn, t.warn.opacity(0.55)),
        ChipKind::Err => (t.danger, t.danger.opacity(0.55)),
        ChipKind::Accent => (t.accent, t.accent.opacity(0.55)),
    }
}

/// A small rounded label (`.chip` and its `.ok` / `.warn` / `.err` / `.accent` variants).
pub fn chip(text: impl Into<SharedString>, kind: ChipKind, t: &Theme) -> gpui::Div {
    chip_icon(None, text, kind, t)
}

pub fn chip_icon(icon: Option<Icon>, text: impl Into<SharedString>, kind: ChipKind, t: &Theme) -> gpui::Div {
    let (fg, ring) = chip_colors(kind, t);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(22.))
        .px(px(9.))
        .rounded_full()
        .border_1()
        .border_color(ring)
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .when_some(icon, |d, i| d.child(ic(i, 12., fg)))
        .child(text.into())
}

pub fn pct(score: f64) -> String {
    format!("{}%", (score.clamp(0., 1.) * 100.).round())
}

pub fn score_kind(score: f64) -> ChipKind {
    if score >= 0.85 {
        ChipKind::Ok
    } else if score >= 0.6 {
        ChipKind::Warn
    } else {
        ChipKind::Plain
    }
}

/// A quality from a report ("lossless:24:96000" or a quality object) as "FLAC 24-bit 96 kHz".
pub fn fmt_quality(q: Option<&serde_json::Value>) -> Option<String> {
    let q = q?;
    let info: QualityInfo = match q.as_str() {
        Some(s) => match decode_source_quality(Some(s)) {
            Some(i) => i,
            None => return Some(s.to_string()).filter(|s| !s.is_empty()),
        },
        None => QualityInfo {
            lossless: q.get("lossless")?.as_bool()?,
            codec: q.get("codec").and_then(|v| v.as_str()).map(str::to_string),
            bitrate: q.get("bitrate").and_then(|v| v.as_u64()).map(|v| v as u32),
            sample_rate: q.get("sampleRate").and_then(|v| v.as_u64()).map(|v| v as u32),
            bit_depth: q.get("bitDepth").and_then(|v| v.as_u64()).map(|v| v as u32),
        },
    };
    if info.lossless {
        let khz = info
            .sample_rate
            .filter(|r| *r > 0)
            .map(|r| if r % 1000 != 0 { format!("{:.1} kHz", r as f64 / 1000.) } else { format!("{} kHz", r / 1000) });
        let codec = info.codec.filter(|c| !c.is_empty()).map(|c| c.to_uppercase()).unwrap_or_else(|| "Lossless".into());
        let depth = info.bit_depth.filter(|b| *b > 0).map(|b| format!("{b}-bit"));
        return Some([Some(codec), depth, khz].into_iter().flatten().collect::<Vec<_>>().join(" "));
    }
    let codec = info.codec.unwrap_or_else(|| "lossy".into()).to_uppercase();
    Some(match info.bitrate.filter(|b| *b > 0) {
        Some(b) => format!("{codec} {} kbps", (b as f64 / 1000.).round()),
        None => codec,
    })
}

/// A titled card of rows (`.imp-group`).
pub fn group(title: &str, count: usize, aside: Option<AnyElement>, rows: Vec<AnyElement>, t: &Theme) -> AnyElement {
    div()
        .mb(px(22.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .mb(px(8.))
                .px(px(4.))
                .text_size(t.fs(12.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t.fg_2)
                .child(div().child(title.to_uppercase()))
                .child(div().font_weight(gpui::FontWeight::NORMAL).text_color(t.fg_3).child(count.to_string()))
                .when_some(aside, |d, a| d.child(div().ml_auto().child(a))),
        )
        .child(div().rounded(px(t.r_md)).border_1().border_color(t.border).bg(t.surface).overflow_hidden().children(rows))
        .into_any_element()
}

fn archive_chip(s: &ArchiveStatus, wait_for_drive: bool, t: &Theme) -> AnyElement {
    let pending = if s.pending_files > 0 { format!(" · {} pending", format::plural(s.pending_files, "file")) } else { String::new() };
    let dir = s.dir.clone().unwrap_or_default();
    let (label, kind, tip, icon) = match (&s.dir, s.online) {
        (Some(_), true) => (format!("Archive connected{pending}"), ChipKind::Ok, format!("Lossless masters go to {dir}"), Icon::Disc),
        (Some(_), false) => (
            format!("Archive offline{pending}"),
            ChipKind::Warn,
            if wait_for_drive {
                format!("{dir} isn’t reachable. TIDAL, Bandcamp and lossless imports wait until it is.")
            } else {
                format!("{dir} isn’t reachable. Masters wait in pending ({}) until it is.", format::bytes(s.pending_bytes))
            },
            Icon::Warning,
        ),
        (None, _) => (
            format!("Archive not set{pending}"),
            if s.pending_files > 0 { ChipKind::Warn } else { ChipKind::Plain },
            format!(
                "Choose an archive folder for lossless masters.{}",
                if s.pending_files > 0 { format!(" {} waiting.", format::bytes(s.pending_bytes)) } else { String::new() }
            ),
            Icon::Warning,
        ),
    };
    let c = chip_icon(Some(icon), label, kind, t).h(px(30.)).px(px(12.));
    div()
        .id("imp-archive")
        .cursor_pointer()
        .tooltip(tooltip(tip))
        .on_click(|_, _, cx| state::navigate(cx, Route::Settings { section: Some("archive".into()) }))
        .child(c)
        .into_any_element()
}

impl ImportView {
    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let m = self.model.read(cx);
        let (running, queued, review) = (m.count(JobStatus::Running), m.count(JobStatus::Queued), m.count(JobStatus::Review));
        let sub = if running + queued > 0 {
            [(running > 0).then(|| format!("{running} importing")), (queued > 0).then(|| format!("{queued} waiting"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        } else if review > 0 {
            format!("{} waiting for review", format::plural(review as u64, "import"))
        } else {
            "Nothing importing right now".into()
        };
        let wait = state::app_state(cx).read(cx).settings.get("archive.waitForDrive").and_then(|v| v.as_bool()).unwrap_or(true);
        let mut actions: Vec<AnyElement> = Vec::new();
        if let Some(a) = &m.archive {
            actions.push(archive_chip(a, wait, &t));
        }
        actions.push(button("imp-inbox", "Open Inbox").icon(Icon::Inbox).on_click(|_, _, cx| open_inbox(cx)).into_any_element());
        actions.push(
            div()
                .flex()
                .items_center()
                .child(
                    button("imp-folder", "Import Folder…")
                        .primary()
                        .icon(Icon::Folder)
                        .on_click(|_, _, cx| imports::choose_and_import(cx, true)),
                )
                .child(div().id("imp-more").ml(px(2.)).child(
                    IconButton::new("imp-more-btn", Icon::ChevronDown).size(14.).title("More import options").on_click(|e, _, cx| {
                        let pos = e.position();
                        state::show_menu(
                            cx,
                            pos,
                            vec![
                                MenuItem::new("Import Folder…", |_, cx| imports::choose_and_import(cx, true)).icon(Icon::Folder),
                                MenuItem::new("Import Files…", |_, cx| imports::choose_and_import(cx, false)).icon(Icon::Songs),
                                MenuItem::separator(),
                                MenuItem::new("Open Inbox", |_, cx| open_inbox(cx)).icon(Icon::Inbox),
                                MenuItem::new("Import Settings…", |_, cx| {
                                    state::navigate(cx, Route::Settings { section: Some("transcoding".into()) })
                                })
                                .icon(Icon::Settings),
                            ],
                        )
                    }),
                ))
                .into_any_element(),
        );
        view_head("Import", Some(sub.into()), actions, &t).into_any_element()
    }

    fn tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let m = self.model.read(cx);
        let active = m.count(JobStatus::Running) + m.count(JobStatus::Queued);
        let review = m.count(JobStatus::Review);
        let current = self.tab;
        let in_report = self.report.is_some();
        let tab = |id: &'static str, label: &str, tab: ImportTab, count: usize, warn: bool| {
            let on = current == tab;
            let mut l = div().flex().items_center().gap(px(6.)).child(label.to_string());
            if count > 0 {
                let c = if warn { t.warn } else { t.fg_2 };
                l = l.child(
                    div().text_size(t.fs(11.5)).px(px(6.)).rounded_full().bg(c.opacity(0.18)).text_color(c).child(count.to_string()),
                );
            }
            pill_sized(id, l, on, true, &t).on_click(move |_, _, cx| {
                if !on || in_report {
                    go_tab(cx, tab)
                }
            })
        };
        div()
            .flex()
            .gap(px(8.))
            .mb(px(20.))
            .child(tab("imp-tab-queue", "Queue", ImportTab::Queue, active, false))
            .child(tab("imp-tab-review", "Needs Review", ImportTab::Review, review, true))
            .child(tab("imp-tab-reports", "Reports", ImportTab::Reports, 0, false))
            .into_any_element()
    }
}

pub fn open_inbox(cx: &mut App) {
    let Some(svc) = imports::service(cx) else { return };
    let dir = svc.inbox_info().dir;
    let _ = std::fs::create_dir_all(&dir);
    if let Err(e) = valence_core::platform::shell::open_path(std::path::Path::new(&dir)) {
        state::toast(cx, format!("Couldn’t open the Inbox: {e}"), state::ToastKind::Error);
    }
}

impl Render for ImportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        if imports::service(cx).is_none() {
            return frame(
                "import",
                &self.scroll,
                vec![
                    view_head("Import", None, vec![], &t).into_any_element(),
                    empty(
                        Some(Icon::Inbox),
                        "Importing needs the real library",
                        Some(div().child("This window is running on generated data.").into_any_element()),
                        &t,
                    )
                    .into_any_element(),
                ],
                cx,
            );
        }
        let mut children = vec![self.header(cx), self.tabs(cx)];
        children.extend(match self.tab {
            ImportTab::Queue => self.queue_tab(cx),
            ImportTab::Review => self.review_tab(window, cx),
            ImportTab::Reports => match self.report.clone() {
                Some(id) => self.report_detail(&id, cx),
                None => self.reports_list(cx),
            },
        });
        frame("import", &self.scroll, children, cx)
    }
}

/// Day-bucket label for list grouping: Today, Yesterday, a weekday, or a date.
pub fn day_label(ts: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let Some(d) = Local.timestamp_millis_opt(ts).single() else { return String::new() };
    let today = Local::now().date_naive();
    let days = (today - d.date_naive()).num_days();
    match days {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => d.format("%A").to_string(),
        _ if d.year() == today.year() => d.format("%B %-d").to_string(),
        _ => d.format("%B %-d, %Y").to_string(),
    }
}

pub fn time_of_day(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ts).single().map(|d| d.format("%-I:%M %p").to_string()).unwrap_or_default()
}

pub fn date_time(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ts).single().map(|d| d.format("%b %-d, %Y, %-I:%M %p").to_string()).unwrap_or_default()
}
