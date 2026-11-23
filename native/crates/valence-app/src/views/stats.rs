//! Listening stats (port of `views/library/Stats.tsx` and `components/Charts.tsx`): time listened,
//! plays, plays per day / hour / weekday as column charts, top songs, artists and albums, and the
//! library's size and formats.

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    backend::{ListeningStats, QueueSource, SourceKind, StatsRange},
    format,
    state::{self, Route, app_state, backend},
    theme::{Theme, theme},
    ui::{Artwork, Icon, empty, pill, tooltip},
    views::{
        albums::album_tile,
        common::{loading, set_header, shelf},
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

const RANGES: [(StatsRange, &str, &str, &str); 5] = [
    (StatsRange::Days7, "7d", "7 days", "the last 7 days"),
    (StatsRange::Days30, "30d", "30 days", "the last 30 days"),
    (StatsRange::Days90, "90d", "90 days", "the last 90 days"),
    (StatsRange::Year, "year", "Year", "the last 12 months"),
    (StatsRange::All, "all", "All time", "all time"),
];
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn hour_label(h: usize) -> String {
    match h % 24 {
        0 => "12 AM".into(),
        12 => "12 PM".into(),
        x if x < 12 => format!("{x} AM"),
        x => format!("{} PM", x - 12),
    }
}

fn minutes(ms: u64) -> String {
    let m = (ms as f64 / 60_000.).round() as u64;
    if m < 60 { format::plural(m, "minute") } else { format!("{} h {} min", m / 60, m % 60) }
}

fn compact(n: u32) -> String {
    if n >= 10_000 { format!("{:.1}k", n as f32 / 1000.) } else { format::num(n as u64) }
}

pub struct StatsView {
    range: StatsRange,
    scroll: ScrollHandle,
    data: Option<ListeningStats>,
    top: Entity<TrackTable>,
}

impl StatsView {
    pub fn new(range: Option<String>, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let range = RANGES.iter().find(|r| Some(r.1) == range.as_deref()).map(|r| r.0).unwrap_or(StatsRange::Days30);
        let mut o = opts(
            &[Col::Index, Col::Title, Col::Album, Col::Heart, Col::Plays, Col::Time],
            QueueSource::new(SourceKind::Other, Some("stats".into()), "Top songs"),
            0,
        );
        o.show_art = true;
        let top = table(&scroll, Source::Rows(Rc::new(vec![])), o, cx);
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        set_header(None, false, Some("Listening stats".into()), None, cx);
        let mut v = StatsView { range, scroll, data: None, top };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let range = self.range;
        cx.spawn(async move |this, cx| {
            let d = cx.background_spawn(async move { lib.listening_stats(range) }).await;
            let _ = this.update(cx, |v, cx| {
                let rows = d.top_tracks.iter().take(10).map(|t| {
                    let mut r = t.track.clone();
                    r.play_count = t.plays;
                    r
                });
                let rows: Vec<_> = rows.collect();
                v.top.update(cx, |t, cx| t.set_rows(rows, cx));
                v.data = Some(d);
                cx.notify();
            });
        })
        .detach();
    }
}

fn tile(label: &str, value: String, sub: Option<String>, t: &Theme) -> AnyElement {
    div()
        .min_w(px(160.))
        .px(px(18.))
        .py(px(16.))
        .rounded(px(t.r_md))
        .bg(t.panel_2)
        .child(div().text_size(px(12.5)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg_2).child(label.to_string()))
        .child(div().mt(px(4.)).text_size(px(26.)).font_weight(gpui::FontWeight::BOLD).child(value))
        .when_some(sub, |d, s| d.child(div().mt(px(2.)).text_size(px(12.)).text_color(t.fg_3).child(s)))
        .into_any_element()
}

/// Columns with hover tooltips and sparse x labels.
fn column_chart(
    id: &str,
    values: &[(String, u32, Option<String>)],
    height: f32,
    label: impl Fn(usize) -> Option<String>,
    t: &Theme,
) -> AnyElement {
    let max = values.iter().map(|v| v.1).max().unwrap_or(0).max(1) as f32;
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().h(px(height)).flex().items_end().gap(px(2.)).border_b_1().border_color(t.sep).children(values.iter().enumerate().map(
            |(i, (l, v, d))| {
                let h = (*v as f32 / max) * (height - 4.);
                let tip =
                    format!("{l}: {}{}", format::plural(*v as u64, "play"), d.as_ref().map(|d| format!(" · {d}")).unwrap_or_default());
                div().id((SharedString::from(id.to_string()), i)).flex_1().h_full().flex().items_end().tooltip(tooltip(tip)).child(
                    div()
                        .w_full()
                        .h(px(h.max(if *v > 0 { 2. } else { 0. })))
                        .rounded_t(px(2.))
                        .bg(t.accent)
                        .hover(|s| s.bg(t.accent_hover)),
                )
            },
        )))
        .child(
            div()
                .flex()
                .gap(px(2.))
                .text_size(px(11.))
                .text_color(t.fg_3)
                .children((0..values.len()).map(|i| div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().children(label(i)))),
        )
        .into_any_element()
}

fn meter(value: u32, max: u32, t: &Theme) -> AnyElement {
    div()
        .flex_1()
        .h(px(6.))
        .rounded(px(3.))
        .bg(t.surface_2)
        .child(div().h_full().rounded(px(3.)).bg(t.accent).w(gpui::relative(if max > 0 { value as f32 / max as f32 } else { 0. })))
        .into_any_element()
}

impl Render for StatsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let meta = RANGES.iter().find(|r| r.0 == self.range).copied().unwrap_or(RANGES[1]);
        let sub = match self.data.as_ref().and_then(|d| d.first_play) {
            Some(fp) => format!("Listening since {}", format::date(fp)),
            None => format!("Your listening over {}", meta.3),
        };
        let head = crate::ui::view_head("Listening stats", Some(sub.into()), vec![], &t);
        let range = self.range;
        let pills = div().flex().flex_wrap().gap(px(8.)).mb(px(18.)).children(RANGES.iter().map(|(r, id, label, _)| {
            let id = id.to_string();
            pill(SharedString::from(format!("range-{id}")), *label, *r == range, &t)
                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.go(Route::Stats { range: Some(id.clone()) }, true, cx)))
        }));
        let mut children: Vec<AnyElement> = vec![head.into_any_element(), pills.into_any_element()];
        let Some(d) = self.data.clone() else {
            children.push(loading(&t));
            return frame("stats", &self.scroll, children, cx);
        };
        if d.plays == 0 && d.skips == 0 {
            children.push(
                empty(
                    Some(Icon::Chart),
                    format!("Nothing played in {}", meta.3),
                    Some(
                        div()
                            .child(
                                "Songs count once you've listened to half of them (or four minutes). Pick a longer range or start playing.",
                            )
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            );
        } else {
            let total = (d.ms as f64 / 60_000.).round() as u64;
            let (h, m) = (total / 60, total % 60);
            let peak_hour = d.by_hour.iter().enumerate().max_by_key(|x| x.1).map(|x| x.0);
            let peak_day = d.by_weekday.iter().enumerate().max_by_key(|x| x.1).map(|x| x.0).unwrap_or(0);
            let figure = div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .when(h > 0, |dv| {
                    dv.child(div().text_size(px(56.)).font_weight(gpui::FontWeight::BOLD).child(format::num(h)))
                        .child(div().text_size(px(20.)).text_color(t.fg_2).child(if h == 1 { "hour" } else { "hours" }))
                })
                .child(div().text_size(px(56.)).font_weight(gpui::FontWeight::BOLD).child(m.to_string()))
                .child(div().text_size(px(20.)).text_color(t.fg_2).child(if m == 1 { "minute" } else { "minutes" }));
            let mut tiles = vec![
                tile(
                    "Plays",
                    compact(d.plays),
                    Some(if d.skips > 0 {
                        format!(
                            "{} · {}% skipped",
                            format::plural(d.skips as u64, "skip"),
                            (d.skips as f32 / (d.plays + d.skips) as f32 * 100.).round()
                        )
                    } else {
                        "No skips".into()
                    }),
                    &t,
                ),
                tile("Different songs", compact(d.distinct_tracks), None, &t),
                tile("Artists", compact(d.distinct_artists), None, &t),
            ];
            if let Some(ph) = peak_hour.filter(|h| d.by_hour[*h] > 0) {
                tiles.push(tile("Favorite hour", hour_label(ph), Some(format!("{}s are your busiest day", WEEKDAYS[peak_day % 7])), &t));
            }
            children.push(
                div()
                    .mb(px(24.))
                    .child(div().text_size(px(13.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg_2).child("Time listened"))
                    .child(figure)
                    .child(div().mt(px(14.)).flex().flex_wrap().gap(px(12.)).children(tiles))
                    .into_any_element(),
            );
            let card = |title: &str, chart: AnyElement| {
                div()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(t.r_md))
                    .px(px(20.))
                    .py(px(18.))
                    .mb(px(14.))
                    .bg(t.panel_2)
                    .child(div().mb(px(12.)).text_size(px(16.)).font_weight(gpui::FontWeight::BOLD).child(title.to_string()))
                    .child(chart)
            };
            if d.by_day.len() > 1 {
                let days: Vec<(String, u32, Option<String>)> =
                    d.by_day.iter().map(|x| (x.day.clone(), x.plays, (x.ms > 0).then(|| minutes(x.ms)))).collect();
                let n = days.len();
                let names = days.clone();
                children.push(
                    card(
                        "Plays per day",
                        column_chart(
                            "days",
                            &days,
                            180.,
                            move |i| {
                                let s = &names[i].0;
                                if n <= 10 || i % 7 == (n - 1) % 7 { Some(s.get(5..).unwrap_or(s).to_string()) } else { None }
                            },
                            &t,
                        ),
                    )
                    .into_any_element(),
                );
            }
            let hours: Vec<(String, u32, Option<String>)> =
                d.by_hour.iter().enumerate().map(|(h, v)| (format!("{}–{}", hour_label(h), hour_label(h + 1)), *v, None)).collect();
            let week: Vec<(String, u32, Option<String>)> =
                d.by_weekday.iter().enumerate().map(|(i, v)| (WEEKDAYS[i % 7].to_string(), *v, None)).collect();
            children.push(
                div()
                    .flex()
                    .gap(px(14.))
                    .child(card("Time of day", column_chart("hours", &hours, 150., |i| (i % 6 == 0).then(|| hour_label(i)), &t)))
                    .child(card("Day of week", column_chart("week", &week, 150., |i| Some(WEEKDAYS[i % 7].to_string()), &t)))
                    .into_any_element(),
            );
            if !d.top_tracks.is_empty() {
                children.push(
                    div()
                        .mt(px(28.))
                        .mb(px(12.))
                        .text_size(px(18.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Top songs")
                        .into_any_element(),
                );
                let idx = children.len() + 1;
                self.top.update(cx, |tt, _| tt.set_child_index(idx));
                children.push(self.top.clone().into_any_element());
            }
            if !d.top_artists.is_empty() {
                let max = d.top_artists[0].plays;
                children.push(
                    div()
                        .mt(px(28.))
                        .child(div().mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child("Top artists"))
                        .children(d.top_artists.iter().take(10).enumerate().map(|(i, a)| {
                            let name = a.name.clone();
                            div()
                                .id(("rank", i))
                                .flex()
                                .items_center()
                                .gap(px(14.))
                                .h(px(56.))
                                .px(px(8.))
                                .rounded(px(t.r_md))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.surface_2))
                                .child(div().w(px(20.)).text_color(t.fg_3).child((i + 1).to_string()))
                                .child(Artwork::new(a.art_hash.as_deref(), 96, a.name.clone()).size(40.).radius(20.))
                                .child(div().w(px(220.)).overflow_hidden().whitespace_nowrap().child(truncated(a.name.clone())))
                                .child(meter(a.plays, max, &t))
                                .child(
                                    div()
                                        .w(px(120.))
                                        .flex()
                                        .flex_col()
                                        .items_end()
                                        .child(div().font_weight(gpui::FontWeight::BOLD).child(format::plural(a.plays as u64, "play")))
                                        .child(div().text_size(px(12.)).text_color(t.fg_3).child(minutes(a.ms))),
                                )
                                .on_click(move |_, _, cx| state::navigate(cx, Route::Artist { artist: name.clone() }))
                        }))
                        .into_any_element(),
                );
            }
            if !d.top_albums.is_empty() {
                let cards = d
                    .top_albums
                    .iter()
                    .take(12)
                    .map(|a| {
                        album_tile(
                            SharedString::from(format!("top-al-{}", a.album.id)),
                            &a.album,
                            Some(format::plural(a.plays as u64, "play")),
                            None,
                            cx,
                        )
                    })
                    .collect();
                children.push(shelf("top-albums", "Top albums", None, None, cards, &t));
            }
        }
        let lib = app_state(cx).read(cx).stats.clone().unwrap_or(d.library.clone());
        children.push(
            div()
                .mt(px(28.))
                .child(div().mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child("Your library"))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(12.))
                        .child(tile(
                            "Songs",
                            compact(lib.tracks),
                            (lib.rip_tracks > 0).then(|| format!("+ {} rips", compact(lib.rip_tracks))),
                            &t,
                        ))
                        .child(tile(
                            "Albums",
                            compact(lib.albums),
                            (lib.rip_albums > 0).then(|| format!("+ {} rip albums", compact(lib.rip_albums))),
                            &t,
                        ))
                        .child(tile("Artists", compact(lib.artists), None, &t))
                        .child(tile("Playing time", format::long_duration(lib.duration_ms), None, &t))
                        .child(tile("On disk", format::bytes(lib.bytes), None, &t)),
                )
                .when(!d.formats.is_empty(), |dv| {
                    let max = d.formats[0].tracks;
                    dv.child(
                        div()
                            .mt(px(14.))
                            .rounded(px(t.r_md))
                            .px(px(20.))
                            .py(px(18.))
                            .bg(t.panel_2)
                            .child(div().mb(px(12.)).text_size(px(16.)).font_weight(gpui::FontWeight::BOLD).child("Formats"))
                            .children(d.formats.iter().take(8).map(|f| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.))
                                    .h(px(36.))
                                    .child(div().w(px(160.)).font_weight(gpui::FontWeight::BOLD).child(f.label.clone()))
                                    .child(meter(f.tracks, max, &t))
                                    .child(
                                        div()
                                            .w(px(100.))
                                            .flex()
                                            .justify_end()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .child(format::plural(f.tracks as u64, "song")),
                                    )
                            })),
                    )
                })
                .into_any_element(),
        );
        frame("stats", &self.scroll, children, cx)
    }
}
