//! The Settings sections (ports of `views/settings/sections/*.tsx`).

use crate::ui::spinner;

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use serde_json::Value;
use valence_core::{model::TrackTags, shared::path_template};

use super::*;
use crate::ui::truncated;
use crate::{
    backend::{EQ_PRESETS, PlayerCommand},
    format,
    sources::Src,
    state::{ToastKind, backend, cmd, playback},
    theme::{ACCENTS, ArtTheme, Rgb, builtin_themes},
    ui::{mouse_tracker, tooltip},
};

pub fn render(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    match v.section {
        "library" => library(v, window, cx),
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

fn library(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let editor = template_editor(v, window, cx);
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
                            .on_click(|_, _, cx| state::lib_task(cx, |l| l.rescan(false), state::rescan_done))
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
                                state::toast(cx, "Re-reading every file\u{2026}", ToastKind::Info);
                                state::lib_task(cx, |l| l.rescan(true), state::rescan_done)
                            })
                            .into_any_element(),
                    ),
                    &t,
                ),
            ],
            &t,
        ),
        card(Some("Organization"), None, vec![editor], &t),
    ]
}

/// Sample tracks the template preview renders.
fn template_samples() -> [(TrackTags, &'static str); 2] {
    let s = |v: &str| Some(v.to_string());
    [
        (
            TrackTags {
                title: s("Harder, Better, Faster, Stronger"),
                artist: s("Daft Punk"),
                albumartist: s("Daft Punk"),
                album: s("Discovery"),
                date: s("2001-03-12"),
                tracknumber: Some(4),
                discnumber: Some(1),
                genre: s("Electronic"),
                ..Default::default()
            },
            "mp3",
        ),
        (
            TrackTags {
                title: s("Midnight City"),
                artist: s("M83"),
                albumartist: s("M83"),
                album: s("Hurry Up, We\u{2019}re Dreaming"),
                tracknumber: Some(2),
                discnumber: Some(1),
                genre: s("Synth-pop"),
                ..Default::default()
            },
            "mp3",
        ),
    ]
}

/// Settings › Library › File naming (port of `TemplateEditor`): the template, a live preview or
/// what's wrong with it, and the tokens it can use.
fn template_editor(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> AnyElement {
    let t = theme(cx);
    let input = v.input(TEMPLATE_KEY, path_template::DEFAULT_TEMPLATE, window, cx);
    let focused = text_input::is_focused(&input, window, cx);
    let text = text_input::value(&input, cx);
    let saved = saved_text(TEMPLATE_KEY, cx);
    let error = path_template::template_error(&text);
    let mono = |s: String| div().font_family(crate::ui::MONO).child(s);
    let changed = saved != path_template::DEFAULT_TEMPLATE || text.trim() != saved;
    let reset = changed.then(|| {
        let input = input.clone();
        button("template-default", "Default").ghost().small().icon(Icon::Undo).title("Restore the default template").on_click(
            move |_, window, cx| {
                text_input::set_value(&input, path_template::DEFAULT_TEMPLATE, window, cx);
                if saved_text(TEMPLATE_KEY, cx) != path_template::DEFAULT_TEMPLATE {
                    app_state(cx).update(cx, |s, cx| {
                        s.set_setting(TEMPLATE_KEY, Value::String(path_template::DEFAULT_TEMPLATE.into()), cx);
                        s.toast("Path template reset to default", ToastKind::Ok, None, cx);
                    });
                }
            },
        )
    });
    let field = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w_0().font_family(crate::ui::MONO).child(text_input::boxed(&input, focused, None, &t)))
        .children(reset);
    let message = |icon: Icon, color: gpui::Hsla, body: AnyElement| {
        div().flex().items_center().gap(px(6.)).text_size(px(12.5)).text_color(color).child(ic(icon, 13., color)).child(body)
    };
    let below = match &error {
        Some(e) => message(Icon::Warning, t.danger, e.clone().into_any_element()).into_any_element(),
        None => {
            let mut col = div().flex().flex_col().gap(px(3.)).text_size(px(12.5));
            for (tags, ext) in template_samples() {
                let ex = format!("{}.{ext}", path_template::render_rel_stem(&text, &tags));
                col = col.child(div().flex().gap(px(6.)).child(div().text_color(t.fg_3).child("e.g.")).child(mono(ex)));
            }
            if !text.contains("{title}") {
                col = col.child(message(
                    Icon::Warning,
                    t.warn,
                    div().child("Without {title}, tracks of one album would share a name and get numbered suffixes.").into_any_element(),
                ));
            }
            col.into_any_element()
        }
    };
    let mut tokens = div().flex().flex_wrap().gap(px(6.));
    for (token, desc) in path_template::TEMPLATE_TOKENS {
        tokens = tokens.child(
            div()
                .id(SharedString::from(format!("tok-{token}")))
                .px(px(8.))
                .py(px(2.))
                .rounded_full()
                .border_1()
                .border_color(t.border)
                .text_size(px(12.))
                .text_color(t.fg_2)
                .font_family(crate::ui::MONO)
                .child(format!("{{{token}}}"))
                .tooltip(tooltip(*desc)),
        );
    }
    let hint = div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(t.fg_3)
        .child("Default:")
        .child(mono(path_template::DEFAULT_TEMPLATE.into()))
        .child("\u{2014} folders are laid out as Artist / Album (Year) / Title.");
    stack_row(
        "File naming",
        Some(
            "Where new imports are filed inside the library. {token} inserts a tag; [ \u{2026} ] is dropped when a token inside it is \
             empty; / starts a folder. Applies to new imports and tag edits \u{2014} existing files aren\u{2019}t moved."
                .into(),
        ),
        div().flex().flex_col().gap(px(10.)).child(field).child(below).child(tokens).child(hint).into_any_element(),
        &t,
    )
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
                            .on_click(|_, _, cx| choose_archive_dir(cx))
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

/// Folder picker → the archive moves pending masters there and imports use it from now on.
fn choose_archive_dir(cx: &mut App) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose where lossless masters are kept (not synced)".into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let Some(dir) = paths.into_iter().next() else { return };
        let _ = cx.update(|cx| {
            if crate::imports::service(cx).is_none() {
                state::toast(cx, "Choosing the archive folder needs the real library", ToastKind::Info);
                return;
            }
            let shown = dir.to_string_lossy().into_owned();
            crate::imports::run(
                cx,
                "Couldn’t use that folder",
                move |svc| Ok(svc.set_archive_dir(dir)),
                move |_, cx| {
                    app_state(cx).update(cx, |s, cx| {
                        s.settings.insert("archive.dir".into(), Value::String(shown.clone()));
                        cx.notify();
                    });
                    state::toast(cx, format!("Lossless masters now go to {shown}"), ToastKind::Ok);
                },
            );
        });
    })
    .detach();
}

fn inbox(cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let inbox = crate::imports::service(cx).map(|s| s.inbox_info().dir).or_else(|| std::env::var("VALENCE_INBOX").ok());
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
                "Files, folders and zips are imported once they stop changing, then the originals move to the Imported folder inside the Inbox. Follow them in Import.",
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

/// "Downloads are paused: …" with Resume, when the import pipeline paused this source.
fn paused_notice(src: Src, cx: &App) -> Option<AnyElement> {
    let t = theme(cx);
    let reason = crate::sources::paused(src, cx)?;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .my(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(t.warn.opacity(0.12))
            .text_size(px(12.5))
            .text_color(t.warn)
            .child(ic(Icon::Warning, 14., t.warn))
            .child(div().flex_1().min_w_0().child(format!("Downloads are paused: {reason}")))
            .child(
                button(SharedString::from(format!("resume-{}", src.key())), "Resume")
                    .small()
                    .on_click(move |_, _, cx| crate::sources::resume(cx, src)),
            )
            .into_any_element(),
    )
}

struct Account {
    mark: &'static str,
    name: &'static str,
    /// None while the status is loading.
    logged_in: Option<bool>,
    detail: Option<String>,
    busy: bool,
    login: fn(&mut App),
    logout: fn(&mut App),
}

fn account_card(a: Account, extra: Vec<AnyElement>, cx: &App) -> AnyElement {
    let t = theme(cx);
    let status: AnyElement = match a.logged_in {
        None => div().text_color(t.fg_3).child("Checking…").into_any_element(),
        Some(on) => {
            let dot = div().size(px(7.)).rounded_full().bg(if on { t.ok } else { t.fg_3 });
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot)
                .child(if on { "Signed in" } else { "Not signed in" })
                .when_some(a.detail.filter(|d| on && !d.is_empty()), |d, x| d.child(div().text_color(t.fg_3).child(format!("· {x}"))))
                .into_any_element()
        }
    };
    let id = SharedString::from(format!("acct-{}", a.name));
    let action: AnyElement = if a.busy {
        spinner(16., &t).into_any_element()
    } else if a.logged_in == Some(true) {
        let f = a.logout;
        button(id, "Log Out").on_click(move |_, _, cx| f(cx)).into_any_element()
    } else {
        let f = a.login;
        button(id, "Log In…").primary().disabled(a.logged_in.is_none()).on_click(move |_, _, cx| f(cx)).into_any_element()
    };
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
                .child(a.mark),
        )
        .child(
            div()
                .flex_1()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(a.name))
                .child(div().text_size(px(12.5)).text_color(t.fg_2).child(status)),
        )
        .child(action);
    let mut rows = vec![head.into_any_element()];
    rows.extend(extra);
    card(None, None, rows, &t)
}

fn card_note(text: &str, t: &Theme) -> AnyElement {
    div().pt(px(10.)).pb(px(6.)).text_size(px(12.5)).text_color(t.fg_2).child(text.to_string()).into_any_element()
}

fn accounts(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = theme(cx);
    let id = text_setting(v, "tidal.clientId", "Built-in", window, cx);
    let secret = text_setting(v, "tidal.clientSecret", "Built-in", window, cx);
    let have = crate::sources::service(cx).is_some();
    let (tidal, bandcamp) = {
        let m = crate::sources::model(cx).read(cx);
        let tidal = Account {
            mark: "T",
            name: "TIDAL",
            logged_in: if have {
                m.tidal.status.as_ref().map(|s| s.logged_in).or(m.tidal.error.as_ref().map(|_| false))
            } else {
                Some(false)
            },
            detail: m.tidal.status.as_ref().map(|s| {
                [s.country_code.clone(), s.user_id.as_ref().map(|u| format!("user {u}"))]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ")
            }),
            busy: m.tidal.logging_in,
            login: crate::sources::tidal_login,
            logout: crate::sources::tidal_logout,
        };
        let bandcamp = Account {
            mark: "b",
            name: "Bandcamp",
            logged_in: if have {
                m.bandcamp.status.as_ref().map(|s| s.logged_in).or(m.bandcamp.error.as_ref().map(|_| false))
            } else {
                Some(false)
            },
            detail: m.bandcamp.status.as_ref().and_then(|s| s.username.clone().or(s.fan_id.map(|f| format!("fan {f}")))),
            busy: m.bandcamp.logging_in,
            login: crate::sources::bandcamp_login,
            logout: crate::sources::bandcamp_logout,
        };
        (tidal, bandcamp)
    };
    let mut tidal_rows = vec![card_note(
        "Browse your TIDAL favorites and download albums in lossless quality. Logging in opens TIDAL’s own sign-in page in a separate window.",
        &t,
    )];
    tidal_rows.extend(paused_notice(Src::Tidal, cx));
    tidal_rows.push(
        div()
            .pt(px(12.))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Advanced"))
            .child(card_note(
                "TIDAL occasionally retires the app credentials Valence signs in with. If logins start failing, paste a newer client ID and secret here; leave both empty to use the built-in pair. Log out and back in after changing them.",
                &t,
            ))
            .into_any_element(),
    );
    tidal_rows.push(stack_row("Client ID", None, id, &t));
    tidal_rows.push(stack_row("Client secret", None, secret, &t));
    let mut bc_rows = vec![card_note(
        "See your Bandcamp purchases and download the ones missing from your library. Valence downloads FLAC and files it like any other import.",
        &t,
    )];
    bc_rows.extend(paused_notice(Src::Bandcamp, cx));
    let mut out = vec![section_head(
        Icon::User,
        "Accounts",
        Some("Sign-ins stay on this computer — they aren’t synced to your other devices with the library."),
        &t,
    )];
    if !have {
        out.push(note("Signing in needs the real library; this build is running without the source services.", &t));
    }
    out.push(account_card(tidal, tidal_rows, cx));
    out.push(account_card(bandcamp, bc_rows, cx));
    out
}

fn siivagunner(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    use valence_sources::youtube::service::{AUTOSYNC_KEY, PLAYLIST_KEY};
    let t = theme(cx);
    v.ensure_seasons(cx);
    let url = text_setting(v, PLAYLIST_KEY, "https://www.youtube.com/playlist?list=…", window, cx);
    let status = crate::sources::model(cx).read(cx).youtube.clone();
    let syncing = crate::sources::youtube_syncing(cx);
    let has_url = status.as_ref().and_then(|s| s.playlist_url.as_ref()).is_some();
    let last = match status.as_ref().and_then(|s| s.last_sync) {
        Some(ts) => format!(
            "Last synced {}{}",
            format::relative_time(Some(ts as i64)),
            status.as_ref().and_then(|s| s.summary.as_ref()).map(|s| format!(" · {s}")).unwrap_or_default()
        ),
        None => "Not synced yet".into(),
    };
    let mut yt = vec![
        stack_row(
            "Playlist link",
            Some("A public playlist of SiIvaGunner uploads. Videos from other channels in it are skipped.".into()),
            url,
            &t,
        ),
        toggle_row(
            AUTOSYNC_KEY,
            true,
            "Sync automatically",
            Some("On startup and every 6 hours, on this computer. New uploads in the playlist download on their own."),
            cx,
        ),
        row(
            "Sync now",
            Some(last),
            Some(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("yt-show", "Show Playlist")
                            .small()
                            .ghost()
                            .on_click(|_, _, cx| state::navigate(cx, Route::Hqrip { tab: Some("youtube".into()) })),
                    )
                    .child(
                        button("yt-sync", if syncing { "Syncing…" } else { "Sync Now" })
                            .icon(Icon::Refresh)
                            .disabled(!has_url || syncing)
                            .on_click(|_, _, cx| crate::sources::youtube_sync(cx)),
                    )
                    .into_any_element(),
            ),
            &t,
        ),
    ];
    if let Some(e) = status.as_ref().and_then(|s| s.error.clone()) {
        yt.push(
            div()
                .my(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.warn.opacity(0.12))
                .text_color(t.warn)
                .text_size(px(12.5))
                .child(e)
                .into_any_element(),
        );
    }
    yt.extend(paused_notice(Src::Youtube, cx));
    vec![
        section_head(
            Icon::Star,
            "SiIvaGunner",
            Some(
                "High Quality Rips live in their own section of the library. Rip albums come from the official highquality.rip and SGFR mirrors (Get Rips); single rips come from your YouTube playlist and are filed into one album per channel season.",
            ),
            &t,
        ),
        card(Some("YouTube playlist"), None, yt, &t),
        seasons_card(v, window, cx),
    ]
}

fn seasons_card(v: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) -> AnyElement {
    let t = theme(cx);
    let dirty = v.season_draft.is_some();
    let busy = v.seasons_busy;
    let aside: Option<AnyElement> = if dirty {
        Some(
            div()
                .flex()
                .gap(px(8.))
                .child(button("seasons-discard", "Discard").small().ghost().disabled(busy).on_click(cx.listener(|v, _, w, cx| {
                    v.season_draft = None;
                    // Put the fields back to the saved values; drop the ones for unsaved new rows.
                    let saved: Vec<_> = v.seasons.iter().flatten().map(|s| s.season.clone()).collect();
                    v.season_inputs.retain(|k, _| saved.iter().any(|s| &s.key == k));
                    for s in &saved {
                        if let Some((n, d)) = v.season_inputs.get(&s.key) {
                            text_input::set_value(n, &s.name, w, cx);
                            text_input::set_value(d, &s.start, w, cx);
                        }
                    }
                    v.season_draft = None;
                    cx.notify()
                })))
                .child(
                    button("seasons-save", if busy { "Saving…" } else { "Save Changes" })
                        .small()
                        .primary()
                        .disabled(busy)
                        .on_click(cx.listener(|v, _, _, cx| save_seasons(v, cx))),
                )
                .into_any_element(),
        )
    } else if busy {
        Some(spinner(14., &t).into_any_element())
    } else {
        None
    };
    let mut rows = vec![card_note(
        "A YouTube rip goes into the latest season that started on or before its upload date. Covers apply right away; name and date changes apply when you save.",
        &t,
    )];
    if crate::sources::service(cx).is_none() {
        rows.push(note("The season table needs the real library.", &t));
        return card(Some("Seasons"), aside, rows, &t);
    }
    if v.seasons.is_none() {
        rows.push(div().py(px(12.)).child(spinner(18., &t)).into_any_element());
        return card(Some("Seasons"), aside, rows, &t);
    }
    let defs = v.season_rows();
    for def in &defs {
        let meta = v.seasons.iter().flatten().find(|s| s.season.key == def.key).cloned();
        let (name, start) = v.season_fields(def, window, cx);
        let cover = meta.as_ref().and_then(|m| v.season_cover(&def.key, &m.cover));
        let (fname, fstart) = (text_input::is_focused(&name, window, cx), text_input::is_focused(&start, window, cx));
        let key = def.key.clone();
        let mut actions = div().flex().gap(px(6.)).w(px(150.)).justify_end();
        if meta.is_some() {
            let k = key.clone();
            actions = actions.child(
                button(SharedString::from(format!("season-cover-{key}")), "Cover…")
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |_, _, _, cx| pick_season_cover(k.clone(), cx))),
            );
        }
        if meta.as_ref().is_some_and(|m| m.custom_cover) {
            let k = key.clone();
            actions = actions.child(
                button(SharedString::from(format!("season-reset-{key}")), "Reset")
                    .small()
                    .ghost()
                    .disabled(busy)
                    .on_click(cx.listener(move |v, _, _, cx| set_season_cover(v, k.clone(), None, cx))),
            );
        }
        if meta.is_none() {
            let k = key.clone();
            actions = actions.child(button(SharedString::from(format!("season-rm-{key}")), "Remove").small().ghost().on_click(
                cx.listener(move |v, _, _, cx| {
                    let rows: Vec<_> = v.season_rows().into_iter().filter(|r| r.key != k).collect();
                    v.season_inputs.remove(&k);
                    v.season_draft = Some(rows);
                    cx.notify()
                }),
            ));
        }
        rows.push(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(8.))
                .child(match cover {
                    Some(img) => gpui::img(img).size(px(36.)).rounded(px(4.)).into_any_element(),
                    None => div().size(px(36.)).rounded(px(4.)).bg(t.surface_2).into_any_element(),
                })
                .child(div().flex_1().min_w_0().child(text_input::boxed(&name, fname, None, &t)))
                .child(div().w(px(130.)).child(text_input::boxed(&start, fstart, None, &t)))
                .child(
                    div()
                        .w(px(64.))
                        .text_right()
                        .text_size(px(12.5))
                        .text_color(t.fg_3)
                        .child(meta.as_ref().map(|m| format::plural(m.tracks as u64, "rip")).unwrap_or_else(|| "new".into())),
                )
                .child(actions)
                .into_any_element(),
        );
    }
    rows.push(
        div()
            .py(px(10.))
            .child(button("season-add", "Add Season").small().icon(Icon::Plus).on_click(cx.listener(|v, _, _, cx| {
                let mut rows = v.season_rows();
                let n = rows.len() + 1;
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                rows.push(valence_sources::youtube::SeasonDef { key: format!("s{now:x}"), name: format!("Season {n}"), start: today() });
                v.season_draft = Some(rows);
                cx.notify()
            })))
            .into_any_element(),
    );
    card(Some("Seasons"), aside, rows, &t)
}

/// Today as YYYY-MM-DD (UTC).
fn today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0) as i64;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && s.split('-').all(|p| p.chars().all(|c| c.is_ascii_digit()))
        && matches!(s[5..7].parse::<u8>(), Ok(1..=12))
        && matches!(s[8..10].parse::<u8>(), Ok(1..=31))
}

fn save_seasons(v: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let Some(draft) = v.season_draft.clone() else { return };
    if let Some(bad) = draft.iter().find(|s| s.name.trim().is_empty() || !valid_date(s.start.trim())) {
        let what = if bad.name.trim().is_empty() {
            "Every season needs a name".to_string()
        } else {
            format!("“{}” isn’t a date (YYYY-MM-DD)", bad.start)
        };
        state::toast(cx, what, ToastKind::Error);
        return;
    }
    let defs: Vec<_> = draft
        .into_iter()
        .map(|s| valence_sources::youtube::SeasonDef { key: s.key, name: s.name.trim().to_string(), start: s.start.trim().to_string() })
        .collect();
    v.seasons_busy = true;
    cx.notify();
    let me = cx.entity().downgrade();
    crate::sources::call(
        cx,
        move |s| s.youtube.set_seasons(&defs),
        move |r, cx| {
            let _ = me.update(cx, |v, cx| {
                v.seasons_busy = false;
                if let Ok(info) = &r {
                    v.seasons = Some(info.clone());
                    v.season_draft = None;
                }
                cx.notify()
            });
            match r {
                Ok(_) => state::toast(cx, "Seasons saved · rips re-filed where their season changed", ToastKind::Ok),
                Err(e) => state::toast(cx, e.message, ToastKind::Error),
            }
        },
    );
}

fn pick_season_cover(key: String, cx: &mut Context<SettingsView>) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose a season cover".into()),
    });
    cx.spawn(async move |this, cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let data = cx.background_spawn(async move { std::fs::read(&path) }).await;
        let _ = this.update(cx, |v, cx| match data {
            Ok(bytes) => set_season_cover(v, key, Some(bytes), cx),
            Err(e) => state::toast(cx, format!("Couldn’t read that image: {e}"), ToastKind::Error),
        });
    })
    .detach();
}

fn set_season_cover(v: &mut SettingsView, key: String, data: Option<Vec<u8>>, cx: &mut Context<SettingsView>) {
    v.seasons_busy = true;
    cx.notify();
    let set = data.is_some();
    let me = cx.entity().downgrade();
    crate::sources::call(
        cx,
        move |s| s.youtube.set_season_cover(&key, data.as_deref()),
        move |r, cx| {
            let _ = me.update(cx, |v, cx| {
                v.seasons_busy = false;
                if let Ok(info) = &r {
                    v.seasons = Some(info.clone());
                }
                cx.notify()
            });
            match r {
                Ok(_) => state::toast(
                    cx,
                    if set { "Cover set · embedded into every rip of that season" } else { "Back to the placeholder cover" },
                    ToastKind::Ok,
                ),
                Err(e) => state::toast(cx, e.message, ToastKind::Error),
            }
        },
    );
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
        let pv = d.preview.unwrap_or(["#1d2027", "#16181d", "#2a2d35", "#ede6d8"]);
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
                    Some("Leave blank to show \"Listening to Valence\". To show a different name, paste the ID of a Discord application you own.".into()),
                    id,
                    &t,
                ),
            ],
            &t,
        ),
        card(
            Some("Using your own application"),
            None,
            vec![note(
                "Optional. Create an application at discord.com/developers/applications, name it what you want your status to say, and paste its Application ID above.",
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
        rows.push(row("Version", Some(format!("{} (native)", crate::VERSION)), None, &t));
    }
    if fake {
        rows.push(note("Running on generated data: the real library wasn't opened (set VALENCE_LIBRARY_ROOT and VALENCE_DATA_DIR in development builds).", &t));
    }
    vec![
        section_head(Icon::Info, "About", Some("Valence, the native build (GPUI)."), &t),
        card(Some("This device"), None, rows, &t),
        updates_card(cx),
        card(
            Some("Graphics"),
            None,
            vec![row(
                "Renderer",
                Some(format!(
                    "GPUI on {}. Every view is drawn on the GPU; there is no web engine.",
                    if cfg!(windows) {
                        "DirectX 11 (DirectComposition)"
                    } else if cfg!(target_os = "macos") {
                        "Metal"
                    } else {
                        "Vulkan"
                    }
                )),
                None,
                &t,
            )],
            &t,
        ),
    ]
}

/// Settings › About › Updates: what the updater is doing, the one action that fits, and the
/// automatic-updates switch.
fn updates_card(cx: &mut Context<SettingsView>) -> AnyElement {
    use crate::updater::{self, Status};
    let t = theme(cx);
    let u = updater::model(cx).read(cx);
    let desc = updater::describe(u).to_string();
    let can = u.install.can_self_update();
    let action = match u.status.clone() {
        Status::Off | Status::Installing => None,
        Status::Checking => Some(button("upd-check", "Checking\u{2026}").disabled(true)),
        Status::Downloading { .. } => Some(button("upd-dl", "Downloading\u{2026}").disabled(true)),
        Status::Ready { .. } => {
            Some(button("upd-install", "Restart to Update").primary().icon(Icon::Refresh).on_click(|_, _, cx| updater::install(cx)))
        }
        Status::Available(r) if can => {
            Some(button("upd-get", "Download").primary().on_click(move |_, _, cx| updater::download(cx, r.clone())))
        }
        Status::Available(r) => Some(button("upd-page", "Open Release Page").on_click(move |_, _, _| updater::open_page(&r.page))),
        _ => Some(button("upd-check", "Check Now").on_click(|_, _, cx| updater::check(cx, true))),
    };
    let off = matches!(u.status, Status::Off);
    let mut rows = vec![row(&format!("Valence {}", u.current), Some(desc), action.map(|b| b.into_any_element()), &t)];
    if !off {
        rows.push(toggle_row(
            updater::AUTO_KEY,
            true,
            "Update automatically",
            Some(if can {
                "Checks the Nightly release every few hours and downloads new builds in the background. They're installed when you choose Restart to Update."
            } else {
                "Checks the Nightly release every few hours and tells you when there's a new build."
            }),
            cx,
        ));
    }
    card(Some("Updates"), None, rows, &t)
}
