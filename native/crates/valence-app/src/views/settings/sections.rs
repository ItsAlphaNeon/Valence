//! The Settings sections (ports of `views/settings/sections/*.tsx`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use serde_json::Value;

use super::*;
use crate::ui::truncated;
use crate::{
    backend::{EQ_PRESETS, PlayerCommand},
    format,
    state::{ToastKind, backend, cmd, playback},
    theme::{ACCENTS, ArtTheme, Rgb, builtin_themes},
    ui::{mouse_tracker, tooltip},
};

pub fn render(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    match v.section {
        "library" => library(cx),
        "archive" => archive(cx),
        "inbox" => inbox(cx),
        "transcoding" => transcoding(cx),
        "artwork" => artwork(v, window, cx),
        "metadata" => metadata(v, window, cx),
        "accounts" => accounts(v, window, cx),
        "siivagunner" => siivagunner(v, window, cx),
        "playback" => playback_with_eq(v, window, cx),
        "appearance" => appearance(cx),
        "discord" => discord(v, window, cx),
        _ => about(v, cx),
    }
}

fn phase2(cx: &App, what: &str) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let what = what.to_string();
    let _ = cx;
    move |_, _, cx| state::toast(cx, format!("{what} is not in the native build yet"), ToastKind::Info)
}

fn library(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let app = app_state(cx).read(cx);
    let stats = app.stats.clone();
    let scanning = app.scan.is_some();
    let root = backend(cx).lib.library_root().display().to_string();
    let dash = || "—".to_string();
    vec![
        section_head(Icon::Songs, "Library", Some("Where your music lives and how Valence keeps it tidy."), &t),
        card(
            Some("Location"),
            None,
            vec![
                path_line(Some(root), "Not set", &t),
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(18.))
                    .py(px(12.))
                    .child(stat("Songs", stats.as_ref().map(|s| format::num(s.tracks as u64)).unwrap_or_else(dash), &t))
                    .child(stat("Albums", stats.as_ref().map(|s| format::num(s.albums as u64)).unwrap_or_else(dash), &t))
                    .child(stat("Artists", stats.as_ref().map(|s| format::num(s.artists as u64)).unwrap_or_else(dash), &t))
                    .child(stat("Listening time", stats.as_ref().map(|s| format::long_duration(s.duration_ms)).unwrap_or_else(dash), &t))
                    .child(stat("On disk", stats.as_ref().map(|s| format::bytes(s.bytes)).unwrap_or_else(dash), &t))
                    .into_any_element(),
            ],
            &t,
        ),
        card(
            Some("Scan"),
            None,
            vec![
                row(
                    "Rescan library",
                    Some("Picks up files added, changed or removed outside Valence. Valence also watches the folder while it runs.".into()),
                    Some(
                        button("rescan", if scanning { "Scanning…" } else { "Rescan" })
                            .icon(Icon::Refresh)
                            .disabled(scanning)
                            .on_click(|_, _, cx| {
                                state::lib_task(cx, |l| l.rescan(), |_, cx| state::toast(cx, "Library rescanned", ToastKind::Ok))
                            })
                            .into_any_element(),
                    ),
                    &t,
                ),
                row(
                    "Full rescan",
                    Some("Re-reads tags from every file, even ones that look unchanged. Slower.".into()),
                    Some(
                        button("rescan-full", "Full rescan")
                            .ghost()
                            .disabled(scanning)
                            .on_click(|_, _, cx| {
                                state::lib_task(cx, |l| l.rescan(), |_, cx| state::toast(cx, "Library rescanned", ToastKind::Ok))
                            })
                            .into_any_element(),
                    ),
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Organization"),
            None,
            vec![row(
                "File naming",
                Some(format!(
                    "Imports are filed as {}. Editing the template is part of the import pipeline (next phase).",
                    app.setting_str("library.template", "{albumartist}/{album} ({year})/{title}")
                )),
                None,
                &t,
            )],
            &t,
        ),
    ]
}

fn archive(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let dir = app_state(cx).read(cx).settings.get("archive.dir").and_then(Value::as_str).map(str::to_string);
    vec![
        section_head(
            Icon::Disc,
            "Lossless Archive",
            Some("FLAC masters of lossless imports go here, outside the synced library. It can be on another drive."),
            &t,
        ),
        card(
            Some("Archive folder"),
            None,
            vec![
                path_line(dir.clone(), "No archive folder yet", &t),
                row(
                    if dir.is_some() { "Change folder" } else { "Choose a folder" },
                    Some("Pick a roomy local or external drive. Pending masters move there right away.".into()),
                    Some(
                        button("archive-choose", "Choose…")
                            .icon(Icon::Folder)
                            .on_click(phase2(cx, "Choosing the archive folder"))
                            .into_any_element(),
                    ),
                    &t,
                ),
                toggle_row(
                    "archive.waitForDrive",
                    true,
                    "Wait for the drive when it’s offline",
                    Some(
                        "TIDAL, Bandcamp and lossless imports wait in the queue until the archive is back, so masters never pile up on this computer’s main drive. Off: imports continue and masters wait in pending.",
                    ),
                    cx,
                ),
            ],
            &t,
        ),
    ]
}

fn inbox(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let inbox = std::env::var("VALENCE_INBOX").ok();
    vec![
        section_head(Icon::Inbox, "Inbox", Some("Drop music in the Inbox folder and Valence imports it."), &t),
        card(
            Some("Inbox folder"),
            None,
            vec![
                path_line(inbox, "~/Valence Inbox", &t),
                toggle_row(
                    "import.inbox",
                    true,
                    "Import automatically",
                    Some("Watch the Inbox and import new files once they stop changing."),
                    cx,
                ),
            ],
            &t,
        ),
        card(
            Some("How it works"),
            None,
            vec![note(
                "The import pipeline (Inbox watching, queue, Needs Review, reports) comes to the native build in the next phase; the setting above is shared with it.",
                &t,
            )],
            &t,
        ),
    ]
}

fn transcoding(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let profiles: &[(&'static str, &'static str)] = &[
        ("mp3-320", "MP3 320 kbps"),
        ("mp3-v0", "MP3 V0"),
        ("aac-256", "AAC 256 kbps"),
        ("opus-192", "Opus 192 kbps"),
        ("flac", "FLAC (no transcoding)"),
    ];
    vec![
        section_head(
            Icon::Wave,
            "Transcoding",
            Some("What lossless sources become in your library. Masters always go to the Archive."),
            &t,
        ),
        card(
            Some("Library format"),
            None,
            vec![
                row(
                    "Encode lossless imports as",
                    Some("MP3 320 plays everywhere, phones included.".into()),
                    Some(select_setting("transcode.profile", "mp3-320", profiles, Some(220.), cx)),
                    &t,
                ),
                row(
                    "Lossy imports",
                    Some(
                        "MP3, AAC, Opus and Vorbis files are kept bit-for-bit. Other lossy formats (WMA and friends) become MP3 320."
                            .into(),
                    ),
                    None,
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Loudness"),
            None,
            vec![toggle_row(
                "import.replaygain",
                true,
                "Measure ReplayGain",
                Some(
                    "Analyze each track’s loudness (EBU R128) on import and write track and album ReplayGain tags, so playback can level volume without touching the audio.",
                ),
                cx,
            )],
            &t,
        ),
    ]
}

fn artwork(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let max = app_state(cx).read(cx).setting_f64("art.maxSize", 2000.) as u32;
    let sizes: Vec<MenuItem> = [1000u32, 1200, 1500, 2000, 3000]
        .into_iter()
        .map(|s| {
            MenuItem::new(format!("{s} px"), move |_, cx| app_state(cx).update(cx, |st, cx| st.set_setting("art.maxSize", s.into(), cx)))
                .checked(s == max)
        })
        .collect();
    let _ = (v, window);
    vec![
        section_head(Icon::Albums, "Artwork", Some("Covers are embedded in every file so any player shows them."), &t),
        card(
            Some("Embedded covers"),
            None,
            vec![
                row(
                    "Maximum size",
                    Some(
                        "Larger covers are scaled down (longest side, in pixels) before being embedded. Smaller files, faster browsing."
                            .into(),
                    ),
                    Some(select_box("art-max", &format!("{max} px"), sizes, Some(140.), &t)),
                    &t,
                ),
                toggle_row(
                    "art.archiveOriginals",
                    true,
                    "Keep original covers",
                    Some(
                        "Save the full-resolution cover next to the album’s masters in the Archive (as cover-original). Covers that had to be scaled down are always kept.",
                    ),
                    cx,
                ),
            ],
            &t,
        ),
    ]
}

fn metadata(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let contact = text_setting(v, "metadata.mbContact", "Email address or website URL", window, cx);
    let acoustid = text_setting(v, "metadata.acoustidKey", "Paste your application API key", window, cx);
    vec![
        section_head(Icon::Tag, "Metadata", Some("How imports are identified and tagged."), &t),
        card(
            Some("MusicBrainz"),
            None,
            vec![
                toggle_row("metadata.musicbrainz", true, "Identify releases", Some("Look up each import on MusicBrainz. Confident matches are applied automatically; uncertain ones wait in Needs Review."), cx),
                stack_row("Contact for MusicBrainz", Some("MusicBrainz asks apps to include a way to reach the user in their requests. Optional — an email address or a web page of yours.".into()), contact, &t),
            ],
            &t,
        ),
        card(Some("AcoustID"), None, vec![stack_row("AcoustID API key", Some("Fingerprint lookups need a free application key from acoustid.org.".into()), acoustid, &t)], &t),
        card(Some("Lyrics"), None, vec![toggle_row("lyrics.fetch", true, "Fetch lyrics", Some("Look up synced (or plain) lyrics on LRCLIB during import and save them in the file’s tags."), cx)], &t),
    ]
}

fn account_card(mark: &str, name: &str, desc: &str, extra: Vec<AnyElement>, cx: &App) -> AnyElement {
    let t = theme(cx);
    let head = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(8.))
        .child(
            div()
                .size(px(36.))
                .rounded(px(10.))
                .bg(t.surface_2)
                .flex()
                .items_center()
                .justify_center()
                .font_weight(gpui::FontWeight::BOLD)
                .child(mark.to_string()),
        )
        .child(
            div()
                .flex_1()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name.to_string()))
                .child(div().text_size(px(12.5)).text_color(t.fg_2).child(desc.to_string())),
        )
        .child(button(SharedString::from(format!("acct-{name}")), "Sign in").primary().on_click(phase2(cx, &format!("{name} sign-in"))));
    let mut rows = vec![head.into_any_element()];
    rows.extend(extra);
    card(None, None, rows, &t)
}

fn accounts(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let id = text_setting(v, "tidal.clientId", "Built-in", window, cx);
    let secret = text_setting(v, "tidal.clientSecret", "Built-in", window, cx);
    vec![
        section_head(
            Icon::User,
            "Accounts",
            Some("Sign in to download what you own or stream. Sign-in and downloads come to the native build in the next phase."),
            &t,
        ),
        account_card(
            "T",
            "TIDAL",
            "Not signed in",
            vec![stack_row("Client ID", None, id, &t), stack_row("Client secret", None, secret, &t)],
            cx,
        ),
        account_card("b", "Bandcamp", "Not signed in", vec![], cx),
    ]
}

fn siivagunner(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let url = text_setting(v, "rips.youtube.playlist", "https://www.youtube.com/playlist?list=…", window, cx);
    vec![
        section_head(
            Icon::Star,
            "SiIvaGunner",
            Some("High Quality Rips live in their own section and folder. Season albums come from a YouTube playlist."),
            &t,
        ),
        card(
            Some("YouTube playlist"),
            None,
            vec![
                stack_row(
                    "Playlist link",
                    Some("A public playlist of SiIvaGunner uploads. Videos from other channels in it are skipped.".into()),
                    url,
                    &t,
                ),
                toggle_row(
                    "rips.youtube.autosync",
                    true,
                    "Sync automatically",
                    Some("On startup and every 6 hours, on this computer. New uploads in the playlist download on their own."),
                    cx,
                ),
                row(
                    "Sync now",
                    Some("Syncing and downloading come to the native build in the next phase.".into()),
                    Some(button("yt-sync", "Sync now").icon(Icon::Refresh).on_click(phase2(cx, "YouTube sync")).into_any_element()),
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Seasons"),
            None,
            vec![note("The season table (names, start dates, covers) is edited here once the YouTube sync is ported.", &t)],
            &t,
        ),
    ]
}

const BAND_FREQS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

fn fmt_db(g: f32) -> String {
    if g == 0. {
        "0".into()
    } else {
        format!("{}{}", if g > 0. { "+" } else { "−" }, if g.fract() == 0. { format!("{}", g.abs()) } else { format!("{:.1}", g.abs()) })
    }
}

#[derive(Default)]
struct EqDrag {
    band: Option<usize>,
    top: f32,
    height: f32,
}

fn equalizer(window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let eq = playback(cx).read(cx).state.eq.clone();
    let drag = window.use_keyed_state("eq-drag", cx, |_, _| EqDrag::default());
    let enabled = eq.enabled;
    let presets: Vec<MenuItem> = EQ_PRESETS
        .iter()
        .map(|p| {
            let p = p.to_string();
            let on = eq.preset == p;
            MenuItem::new(p.clone(), move |_, cx| cmd(cx, PlayerCommand::SetEqPreset(p.clone()))).checked(on)
        })
        .collect();
    let flat = eq.gains.iter().all(|g| *g == 0.);
    let dragging = drag.read(cx).band;
    let bands = div()
        .relative()
        .flex()
        .h(px(168.))
        .my(px(4.))
        .child(div().absolute().left_0().right_0().top(px(84.)).border_t_1().border_color(t.sep))
        .children(eq.gains.iter().enumerate().map(|(i, g)| {
            let pct = (g + 12.) / 24.;
            let active = dragging == Some(i);
            let (d1, d2) = (drag.clone(), drag.clone());
            let group: SharedString = "eq-band".into();
            div()
                .id(("eq-band", i))
                .group(group.clone())
                .relative()
                .flex_1()
                .h_full()
                .flex()
                .justify_center()
                .cursor_ns_resize()
                .tooltip(tooltip(format!(
                    "{} Hz: {} dB — double-click to reset",
                    if BAND_FREQS[i] >= 1000 { format!("{}k", BAND_FREQS[i] / 1000) } else { BAND_FREQS[i].to_string() },
                    fmt_db(*g)
                )))
                .child(
                    div().relative().w(px(4.)).h_full().rounded(px(2.)).bg(t.surface_active).child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .rounded(px(2.))
                            .bg(if active { t.accent } else { t.fg_3 })
                            .group_hover(group.clone(), |s| s.bg(t.accent))
                            .bottom(px(168. * pct.min(0.5)))
                            .h(px(168. * (pct - 0.5).abs())),
                    ),
                )
                .child(
                    div()
                        .absolute()
                        .left(gpui::relative(0.5))
                        .ml(px(-8.))
                        .bottom(px(168. * pct - 8.))
                        .size(px(16.))
                        .rounded_full()
                        .bg(gpui::white())
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.35),
                            offset: gpui::point(px(0.), px(1.)),
                            blur_radius: px(4.),
                            spread_radius: px(0.),
                        }]),
                )
                .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                    cx.stop_propagation();
                    if e.click_count >= 2 {
                        cmd(cx, PlayerCommand::SetEqBand(i, 0.));
                        return;
                    }
                    d1.update(cx, |d, cx| {
                        d.band = Some(i);
                        cx.notify();
                    });
                })
                .child(
                    gpui::canvas(
                        move |b, _, cx| {
                            d2.update(cx, |d, _| {
                                d.top = f32::from(b.origin.y);
                                d.height = f32::from(b.size.height);
                            })
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
        }));
    let tracker = dragging.map(|band| {
        let (d1, d2) = (drag.clone(), drag.clone());
        mouse_tracker(
            move |e, _, cx| {
                let d = d1.read(cx);
                let frac = 1. - (f32::from(e.position.y) - d.top) / d.height.max(1.);
                let g = ((frac * 24. - 12.).clamp(-12., 12.) * 2.).round() / 2.;
                if !enabled {
                    cmd(cx, PlayerCommand::SetEqEnabled(true));
                }
                cmd(cx, PlayerCommand::SetEqBand(band, g));
            },
            move |_, _, cx| {
                d2.update(cx, |d, cx| {
                    d.band = None;
                    cx.notify();
                })
            },
        )
    });
    let labels = div()
        .flex()
        .h(px(18.))
        .mt(px(4.))
        .text_size(px(10.5))
        .text_color(t.fg_2)
        .children(eq.gains.iter().map(|g| div().flex_1().flex().justify_center().child(fmt_db(*g))));
    let freqs = div().flex().h(px(18.)).text_size(px(10.5)).text_color(t.fg_3).children(
        BAND_FREQS
            .iter()
            .map(|f| div().flex_1().flex().justify_center().child(if *f >= 1000 { format!("{}k", f / 1000) } else { f.to_string() })),
    );
    let scale = div()
        .flex_none()
        .w(px(26.))
        .h(px(168.))
        .mt(px(26.))
        .flex()
        .flex_col()
        .justify_between()
        .items_end()
        .text_size(px(10.))
        .text_color(t.fg_3)
        .child("+12")
        .child("0")
        .child("−12");
    vec![
        row(
            "Equalizer",
            Some("Shape the sound with ten bands. Positive gain engages a limiter so peaks never clip.".into()),
            Some(toggle("eq-on", enabled, &t, |v, _, cx| cmd(cx, PlayerCommand::SetEqEnabled(v))).into_any_element()),
            &t,
        ),
        row(
            "Preset",
            None,
            Some(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(select_box("eq-preset", &eq.preset, presets, Some(160.), &t))
                    .child(
                        button("eq-reset", "Reset")
                            .ghost()
                            .small()
                            .disabled(flat)
                            .on_click(|_, _, cx| cmd(cx, PlayerCommand::SetEqPreset("Flat".into()))),
                    )
                    .into_any_element(),
            ),
            &t,
        ),
        div()
            .flex()
            .gap(px(10.))
            .pt(px(6.))
            .pb(px(14.))
            .child(scale)
            .child(div().flex_1().min_w_0().when(!enabled, |d| d.opacity(0.45)).child(labels).child(bands).child(freqs))
            .children(tracker)
            .into_any_element(),
    ]
}

fn playback_section(v: &mut SettingsView, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let st = playback(cx).read(cx).state.clone();
    let app = app_state(cx).read(cx);
    let balance = app.setting_f64("playback.balance", 0.) as f32;
    let fade = app.setting_f64("playback.fadePauseMs", 120.) as f32;
    let prev = app.setting_f64("playback.prevRestartSec", 3.) as u32;
    let devices = backend(cx).player.output_devices();
    let dev_label = devices.iter().find(|d| d.0 == st.output_device).map(|d| d.1.clone()).unwrap_or_else(|| "System default".into());
    let dev_items: Vec<MenuItem> = devices
        .into_iter()
        .map(|(id, label)| {
            let on = id == st.output_device;
            MenuItem::new(label, move |_, cx| cmd(cx, PlayerCommand::SetOutputDevice(id.clone()))).checked(on)
        })
        .collect();
    let drags = v.drags.clone();
    let me = cx.entity();
    let setd = move |k: &'static str, val: Option<f32>, cx: &mut App| {
        me.update(cx, |v, cx| {
            match val {
                Some(x) => v.drags.insert(k, x),
                None => v.drags.remove(k),
            };
            cx.notify();
        })
    };
    let (s1, s2, s3, s4, s5, s6, s7, s8) =
        (setd.clone(), setd.clone(), setd.clone(), setd.clone(), setd.clone(), setd.clone(), setd.clone(), setd);
    let b = drags.get("balance").copied().unwrap_or(balance);
    let bal_label =
        if b.abs() < 0.04 { "Centered".to_string() } else { format!("{}% {}", (b.abs() * 100.).round(), if b < 0. { "L" } else { "R" }) };
    let xf = drags.get("crossfade").copied().unwrap_or(st.crossfade_sec);
    let pre = drags.get("preamp").copied().unwrap_or(st.preamp_db);
    let fd = drags.get("fade").copied().unwrap_or(fade);
    let rg_desc = match st.rg_mode.as_str() {
        "off" => "Plays files as they are.",
        "track" => "Levels every song to the same loudness.",
        "album" => "Levels whole albums, keeping the differences between their songs.",
        _ => "Album gain when the queue plays an album in order, track gain otherwise.",
    };
    let prev_items: Vec<MenuItem> = [0u32, 2, 3, 5, 10]
        .into_iter()
        .map(|c| {
            MenuItem::new(if c == 0 { "Off".to_string() } else { format!("{c} s") }, move |_, cx| {
                app_state(cx).update(cx, |s, cx| s.set_setting("playback.prevRestartSec", c.into(), cx))
            })
            .checked(c == prev)
        })
        .collect();
    vec![
        section_head(Icon::Volume, "Playback", Some("Engine, output and sound. Changes apply instantly, even mid-song."), &t),
        card(
            Some("Output"),
            None,
            vec![
                row("Audio engine", Some("Valence’s own engine: every format ffmpeg can decode, sample-accurate gapless playback and crossfades.".into()), Some(div().flex().gap(px(8.)).child(pill("eng-gapless", "Gapless", true, &t)).into_any_element()), &t),
                row("Output device", Some("Valence can play to a different device than the rest of the system.".into()), Some(select_box("out-dev", &dev_label, dev_items, Some(280.), &t)), &t),
            ],
            &t,
        ),
        card(
            Some("Channels"),
            None,
            vec![
                toggle_row("playback.mono", false, "Mono", Some("Mix both channels into one, so nothing is missed with a single earbud or speaker."), cx),
                row(
                    "Balance",
                    Some("Shift the sound toward the left or right speaker. Double-click to center.".into()),
                    Some(slider_control(
                        "bal",
                        b + 1.,
                        2.,
                        bal_label,
                        move |x, _, cx| s1("balance", Some(((x - 1.) * 20.).round() / 20.), cx),
                        move |x, _, cx| {
                            let snap = ((x - 1.) * 20.).round() / 20.;
                            s2("balance", None, cx);
                            app_state(cx).update(cx, |s, cx| s.set_setting("playback.balance", (if snap.abs() < 0.04 { 0. } else { snap } as f64).into(), cx))
                        },
                        &t,
                    )),
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Transitions"),
            None,
            vec![
                row(
                    "Crossfade",
                    Some("Blend the end of one song into the next. Consecutive tracks from the same album always play gapless, and a repeated song never fades into itself.".into()),
                    Some(slider_control(
                        "xf",
                        xf,
                        12.,
                        if xf.round() == 0. { "Off".into() } else { format!("{} s", xf.round()) },
                        move |x, _, cx| s3("crossfade", Some(x.round()), cx),
                        move |x, _, cx| {
                            s4("crossfade", None, cx);
                            cmd(cx, PlayerCommand::SetCrossfade(x.round()))
                        },
                        &t,
                    )),
                    &t,
                ),
                row(
                    "Pause fade",
                    Some("Fade briefly on play, pause, stop and skip instead of cutting off.".into()),
                    Some(slider_control(
                        "fade",
                        fd,
                        500.,
                        if fd.round() == 0. { "Off".into() } else { format!("{} ms", (fd / 10.).round() * 10.) },
                        move |x, _, cx| s5("fade", Some((x / 10.).round() * 10.), cx),
                        move |x, _, cx| {
                            s6("fade", None, cx);
                            app_state(cx).update(cx, |s, cx| s.set_setting("playback.fadePauseMs", (((x / 10.).round() * 10.) as f64).into(), cx))
                        },
                        &t,
                    )),
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Queue"),
            None,
            vec![
                toggle_row("playback.autoplay", true, "Autoplay", Some("When the queue runs out, keep playing similar songs from your library."), cx),
                row(
                    "Previous restarts the song",
                    Some(if prev == 0 { "Previous always goes to the song before.".into() } else { format!("After {prev} seconds, Previous starts the song over instead of going back.") }),
                    Some(select_box("prev-restart", &if prev == 0 { "Off".to_string() } else { format!("{prev} s") }, prev_items, Some(100.), &t)),
                    &t,
                ),
            ],
            &t,
        ),
        card(Some("Sleep timer"), None, vec![toggle_row("playback.sleepFade", true, "Fade out", Some("Lower the volume over the last 20 seconds before a timed sleep timer pauses."), cx)], &t),
        card(
            Some("Volume leveling"),
            None,
            vec![
                row(
                    "ReplayGain",
                    Some(rg_desc.into()),
                    Some(
                        div()
                            .flex()
                            .gap(px(8.))
                            .children([("off", "Off"), ("track", "Track"), ("album", "Album"), ("auto", "Auto")].into_iter().map(|(m, label)| {
                                pill(SharedString::from(format!("rg-{m}")), label, st.rg_mode == m, &t).on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetRgMode(m.into())))
                            }))
                            .into_any_element(),
                    ),
                    &t,
                ),
                row(
                    "Preamp",
                    Some("Extra gain on top of ReplayGain. ReplayGain targets are quiet, so +3 to +6 dB often matches other apps.".into()),
                    Some(slider_control(
                        "preamp",
                        pre + 12.,
                        24.,
                        format!("{}{:.1} dB", if pre > 0. { "+" } else { "" }, pre),
                        move |x, _, cx| s7("preamp", Some(((x - 12.) * 2.).round() / 2.), cx),
                        move |x, _, cx| {
                            s8("preamp", None, cx);
                            cmd(cx, PlayerCommand::SetPreamp(((x - 12.) * 2.).round() / 2.))
                        },
                        &t,
                    )),
                    &t,
                ),
            ],
            &t,
        ),
        // Replaced by the equalizer card (playback_with_eq).
        div().into_any_element(),
        card(
            Some("Media keys"),
            None,
            vec![toggle_row(
                "playback.globalMediaKeys",
                false,
                "Always grab media keys",
                Some("Media keys normally reach Valence through the system's media controls. Turn this on only if they don't; other apps then stop receiving them."),
                cx,
            )],
            &t,
        ),
    ]
}

pub(super) fn playback_with_eq(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let mut out = playback_section(v, cx);
    let t = theme(cx);
    let eq = card(None, None, equalizer(window, cx), &t);
    // After "Volume leveling", as in the web build.
    let at = out.len().saturating_sub(2);
    out[at] = eq;
    out
}

fn appearance(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let app = app_state(cx).read(cx);
    let theme_id = app.setting_str("ui.theme", "dark");
    let accent_v = app.settings.get("ui.accent").cloned();
    let inputs = &cx.global::<crate::theme::ThemeState>().0;
    let art_mode = inputs.art_theme_setting();
    let user = inputs.user.clone();
    let zoom = app.setting_f64("ui.zoom", 1.);
    // Palette tiles.
    let mut defs = builtin_themes();
    defs.extend(user.themes.iter().cloned());
    let tiles = div().flex().flex_wrap().gap(px(12.)).py(px(8.)).children(defs.into_iter().map(|d| {
        let on = d.id == theme_id;
        let id = d.id.clone();
        let pv = d.preview.unwrap_or(["#212121", "#181818", "#323232", "#fff"]);
        let c = |s: &str| Rgb::hex(s).map(|c| c.hsla()).unwrap_or(t.panel);
        div()
            .id(SharedString::from(format!("pal-{}", d.id)))
            .w(px(114.))
            .p(px(6.))
            .rounded(px(t.r_md))
            .border_2()
            .border_color(if on { t.accent } else { gpui::transparent_black() })
            .when(on, |d| d.bg(t.surface_2))
            .cursor_pointer()
            .hover(|s| s.bg(t.surface_2))
            .child(
                div()
                    .h(px(66.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.border)
                    .overflow_hidden()
                    .flex()
                    .bg(c(pv[0]))
                    .child(div().w(px(28.)).h_full().bg(c(pv[0])))
                    .child(
                        div().flex_1().h_full().bg(c(pv[1])).p(px(6.)).child(
                            div()
                                .h(px(36.))
                                .rounded(px(3.))
                                .bg(c(pv[2]))
                                .p(px(6.))
                                .child(div().w(px(32.)).h(px(3.)).rounded(px(2.)).bg(c(pv[3])).opacity(0.8)),
                        ),
                    ),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(truncated(d.name.clone())),
            )
            .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.theme", id.clone().into(), cx)))
    }));
    // Accent swatches.
    let cur_hex = crate::theme::accent_hex(accent_v.as_ref()).to_string();
    let follow = matches!(accent_v.as_ref(), Some(Value::String(s)) if s == "art");
    let swatches = div().flex().items_center().gap(px(10.)).children(ACCENTS.iter().map(|a| {
        let on = !follow && a.hex.eq_ignore_ascii_case(&cur_hex);
        let id = a.id;
        let col = Rgb::hex(a.hex).map(|c| c.hsla()).unwrap_or(t.accent);
        div()
            .id(SharedString::from(format!("acc-{}", a.id)))
            .size(px(36.))
            .rounded_full()
            .border_2()
            .border_color(if on { t.fg } else { gpui::transparent_black() })
            .p(px(3.))
            .cursor_pointer()
            .tooltip(tooltip(format!("{} — {}", a.name, a.note)))
            .child(div().size_full().rounded_full().bg(col))
            .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.accent", id.into(), cx)))
    }));
    // Album art colours: off / accent / full.
    let art_tiles = div().flex().gap(px(12.)).pb(px(12.)).children(
        [
            (ArtTheme::Off, "off", "Off", "Your accent color everywhere."),
            (ArtTheme::Accent, "accent", "Accent", "The accent follows the album that's playing."),
            (ArtTheme::Full, "full", "Whole window", "The window takes on the album's color."),
        ]
        .into_iter()
        .map(|(m, val, title, desc)| {
            let on = art_mode == m;
            div()
                .id(SharedString::from(format!("art-{val}")))
                .flex_1()
                .p(px(12.))
                .rounded(px(t.r_md))
                .border_1()
                .border_color(if on { t.accent } else { t.border })
                .cursor_pointer()
                .hover(|s| s.bg(t.surface_2))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                .child(div().mt(px(3.)).text_size(px(12.)).text_color(t.fg_2).child(desc))
                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.artTheme", val.into(), cx)))
        }),
    );
    const ZOOMS: [f64; 9] = [0.75, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.4, 1.5];
    let zi = ZOOMS.iter().position(|z| *z >= zoom - 0.001).unwrap_or(3);
    let zoom_ctl =
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(button("zoom-out", "").ghost().small().icon(Icon::ZoomOut).disabled(zi == 0).on_click(move |_, _, cx| {
                app_state(cx).update(cx, |s, cx| s.set_setting("ui.zoom", ZOOMS[zi.saturating_sub(1)].into(), cx))
            }))
            .child(div().w(px(44.)).text_center().child(format!("{}%", (zoom * 100.).round())))
            .child(button("zoom-in", "").ghost().small().icon(Icon::ZoomIn).disabled(zi + 1 >= ZOOMS.len()).on_click(move |_, _, cx| {
                app_state(cx).update(cx, |s, cx| s.set_setting("ui.zoom", ZOOMS[(zi + 1).min(ZOOMS.len() - 1)].into(), cx))
            }))
            .child(
                button("zoom-reset", "Reset")
                    .ghost()
                    .small()
                    .on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.zoom", 1.0.into(), cx))),
            );
    let mut user_rows: Vec<AnyElement> = vec![note(
        &format!(
            "JSON files in {} show up as palettes above. The native build applies tokens, light and dark; the css field has no native equivalent and is ignored.",
            user.dir.display()
        ),
        &t,
    )];
    for th in &user.themes {
        let ignored = th.css.is_some();
        user_rows.push(row(
            &th.name,
            Some(format!("{}{}", th.file.clone().unwrap_or_default(), if ignored { " · css ignored" } else { "" })),
            None,
            &t,
        ));
    }
    for (file, err) in &user.errors {
        user_rows.push(div().py(px(8.)).text_size(px(12.5)).text_color(t.danger).child(format!("{file}: {err}")).into_any_element());
    }
    vec![
        section_head(Icon::Sparkle, "Appearance", Some("Make Valence feel like yours. Everything applies right away."), &t),
        card(Some("Palette"), None, vec![tiles.into_any_element()], &t),
        card(
            Some("Color"),
            None,
            vec![
                row("Accent", Some("Play buttons, sliders, selections and highlights.".into()), Some(swatches.into_any_element()), &t),
                div()
                    .child(row("Album art colors", Some("Let the album that's playing color the app.".into()), None, &t))
                    .child(art_tiles)
                    .into_any_element(),
                toggle_row(
                    "ui.headerColors",
                    false,
                    "Colorful page headers",
                    Some("Album, artist and playlist pages fade in from their artwork's color."),
                    cx,
                ),
            ],
            &t,
        ),
        card(
            Some("Layout"),
            None,
            vec![
                row(
                    "Density",
                    Some("Compact fits more songs on screen.".into()),
                    Some(seg_setting("ui.density", "comfortable", &[("comfortable", "Comfortable"), ("compact", "Compact")], cx)),
                    &t,
                ),
                row(
                    "Text size",
                    None,
                    Some(seg_setting(
                        "ui.textSize",
                        "default",
                        &[("small", "Small"), ("default", "Default"), ("large", "Large"), ("larger", "Larger")],
                        cx,
                    )),
                    &t,
                ),
                row(
                    "Zoom",
                    Some("Scales the whole window. Ctrl + and Ctrl − work anywhere; Ctrl 0 resets.".into()),
                    Some(zoom_ctl.into_any_element()),
                    &t,
                ),
                row(
                    "Album art size in grids",
                    None,
                    Some(seg_setting("ui.tileSize", "medium", &[("small", "Small"), ("medium", "Medium"), ("large", "Large")], cx)),
                    &t,
                ),
                toggle_row("ui.songs.art", true, "Artwork in song lists", Some("Shows a small cover next to each song in Songs."), cx),
                row(
                    "Open Valence to",
                    None,
                    Some(select_setting(
                        "ui.startPage",
                        "last",
                        &[
                            ("last", "Where I left off"),
                            ("albums", "Albums"),
                            ("songs", "Songs"),
                            ("liked", "Favorites"),
                            ("playlists", "Playlists"),
                            ("nowplaying", "Now playing"),
                            ("queue", "Queue"),
                        ],
                        Some(200.),
                        cx,
                    )),
                    &t,
                ),
                row(
                    "Lyrics size",
                    None,
                    Some(seg_setting("ui.lyrics.size", "default", &[("small", "Small"), ("default", "Default"), ("large", "Large")], cx)),
                    &t,
                ),
                toggle_row(
                    "ui.panel.facts",
                    true,
                    "Track facts in the side panel",
                    Some("Album, year, genre, quality and plays under the cover."),
                    cx,
                ),
            ],
            &t,
        ),
        card(
            Some("Motion"),
            None,
            vec![row(
                "Animations",
                Some("Follow system respects your operating system's reduce-motion setting.".into()),
                Some(seg_setting("ui.motion", "system", &[("system", "Follow system"), ("on", "On"), ("off", "Off")], cx)),
                &t,
            )],
            &t,
        ),
        card(
            Some("Window"),
            None,
            vec![
                toggle_row(
                    "ui.closeToTray",
                    false,
                    "Close to tray",
                    Some("Closing the window keeps Valence playing in the system tray."),
                    cx,
                ),
                toggle_row(
                    "ui.mini.onTop",
                    true,
                    "Mini player stays on top",
                    Some("Keep the mini player (Ctrl+Alt+M) above other windows."),
                    cx,
                ),
            ],
            &t,
        ),
        card(
            Some("Your themes"),
            Some(
                button("theme-example", "Create example")
                    .ghost()
                    .small()
                    .on_click(|_, _, cx| {
                        state::lib_task(
                            cx,
                            |l| l.write_example_theme(),
                            |r, cx| match r {
                                Ok(p) => state::toast(cx, format!("Example theme written to {}", p.display()), ToastKind::Ok),
                                Err(e) => state::toast(cx, e.to_string(), ToastKind::Error),
                            },
                        )
                    })
                    .into_any_element(),
            ),
            user_rows,
            &t,
        ),
    ]
}

fn discord(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let id = text_setting(v, "discord.clientId", "Application ID", window, cx);
    vec![
        section_head(Icon::Link, "Discord", Some("Show what you're listening to on your Discord profile."), &t),
        card(
            None,
            None,
            vec![
                toggle_row(
                    "discord.enabled",
                    false,
                    "Share listening activity",
                    Some("Needs the Discord desktop app running on this computer."),
                    cx,
                ),
                stack_row(
                    "Application ID",
                    Some("Discord shows your activity under the name of a Discord application you own.".into()),
                    id,
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Setting up the application"),
            None,
            vec![note(
                "Create an application at discord.com/developers/applications, name it what you want your status to say (e.g. Valence), and paste its Application ID above.",
                &t,
            )],
            &t,
        ),
    ]
}

fn about(v: &mut SettingsView, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let fake = backend(cx).fake;
    let mut rows: Vec<AnyElement> = v.info.iter().map(|(k, val)| row(k, Some(val.clone()), None, &t)).collect();
    if rows.is_empty() {
        rows.push(row("Version", Some(format!("{} (native)", env!("CARGO_PKG_VERSION"))), None, &t));
    }
    if fake {
        rows.push(note("Running on generated data: the real library wasn't opened (set VALENCE_LIBRARY_ROOT and VALENCE_DATA_DIR in development builds).", &t));
    }
    vec![
        section_head(Icon::Info, "About", Some("Valence, the native build (GPUI)."), &t),
        card(Some("This device"), None, rows, &t),
        card(
            Some("Graphics"),
            None,
            vec![row(
                "Renderer",
                Some("GPUI on DirectX 11 (DirectComposition). Every view is drawn on the GPU; there is no web engine.".into()),
                None,
                &t,
            )],
            &t,
        ),
    ]
}

#[allow(dead_code)]
fn _unused(_: Rc<()>) {}
