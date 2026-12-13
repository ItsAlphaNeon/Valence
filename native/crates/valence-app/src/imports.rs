//! The import queue as the UI sees it: jobs, paused sources and the archive status, kept current
//! from the import service's events (the `import:*` broadcasts in the Electron build). Views
//! observe [`model`]; actions go straight to [`service`] on a background thread.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use gpui::{App, AppContext, Entity, Global};
use valence_import::archive::ArchiveStatus;
use valence_import::queue::{JobInfo, JobStatus, QueueEvent};
use valence_import::service::{ImportNotice, ImportService};

use crate::state::{self, ToastKind, backend};

#[derive(Default)]
pub struct Imports {
    /// Newest first (as the queue lists them).
    pub jobs: Vec<JobInfo>,
    /// Source → why it's paused.
    pub paused: BTreeMap<String, String>,
    pub archive: Option<ArchiveStatus>,
    /// Bumped when a report is saved (the Reports tab reloads).
    pub reports_rev: u64,
    /// A job list reload is on its way (coalesces bursts of changes)...
    reloading: bool,
    /// ...and another was asked for meanwhile.
    again: bool,
}

impl Imports {
    pub fn count(&self, s: JobStatus) -> usize {
        self.jobs.iter().filter(|j| j.status == s).count()
    }
}

struct Handle(Entity<Imports>);
impl Global for Handle {}

pub fn service(cx: &App) -> Option<Arc<ImportService>> {
    backend(cx).imports.clone()
}

pub fn model(cx: &App) -> Entity<Imports> {
    cx.global::<Handle>().0.clone()
}

fn reload(m: &Entity<Imports>, cx: &mut App) {
    let Some(svc) = service(cx) else { return };
    let busy = m.update(cx, |m, _| {
        m.again = m.reloading;
        std::mem::replace(&mut m.reloading, true)
    });
    if busy {
        return;
    }
    let m = m.clone();
    cx.spawn(async move |cx| {
        let (jobs, paused) = cx.background_spawn(async move { (svc.jobs(), svc.paused_sources()) }).await;
        let again = m.update(cx, |m, cx| {
            m.jobs = jobs;
            m.paused = paused;
            m.reloading = false;
            cx.notify();
            std::mem::take(&mut m.again)
        });
        if matches!(again, Ok(true)) {
            let _ = cx.update(|cx| reload(&m, cx));
        }
    })
    .detach();
}

pub fn init(cx: &mut App) {
    let m = cx.new(|_| Imports::default());
    cx.set_global(Handle(m.clone()));
    let Some(svc) = service(cx) else { return };
    reload(&m, cx);
    {
        let (m, svc) = (m.clone(), svc.clone());
        cx.spawn(async move |cx| {
            let s = cx.background_spawn(async move { svc.archive_status() }).await;
            let _ = m.update(cx, |m, cx| {
                m.archive = Some(s);
                cx.notify();
            });
        })
        .detach();
    }

    let mut rx = state::forward(svc.subscribe());
    let m2 = m.clone();
    cx.spawn(async move |cx| {
        while let Some(ev) = rx.next().await {
            let r = cx.update(|cx| match ev {
                QueueEvent::Job(job) => {
                    let job = *job;
                    // An import that just started waiting on duplicates asks right away.
                    let asks = crate::views::import::duplicates::review_of(&job).is_some().then(|| job.id.clone());
                    let known = m2.update(cx, |m, cx| match m.jobs.iter_mut().find(|j| j.id == job.id) {
                        Some(j) => {
                            let was_waiting = j.status == JobStatus::Review;
                            *j = job;
                            cx.notify();
                            Some(was_waiting)
                        }
                        None => None,
                    });
                    if let Some(id) = asks.filter(|_| known != Some(true))
                        && state::app_state(cx).read(cx).duplicates.is_none()
                    {
                        crate::views::import::duplicates::open(cx, Some(id));
                    }
                    let known = known.is_some();
                    if !known {
                        reload(&m2, cx);
                    }
                }
                QueueEvent::JobsChanged => reload(&m2, cx),
                QueueEvent::SourcesChanged(p) => m2.update(cx, |m, cx| {
                    m.paused = p;
                    cx.notify();
                }),
                QueueEvent::ReportAdded { .. } => m2.update(cx, |m, cx| {
                    m.reports_rev += 1;
                    cx.notify();
                }),
            });
            if r.is_err() {
                break;
            }
        }
    })
    .detach();

    let mut rx = state::forward(svc.subscribe_notices());
    cx.spawn(async move |cx| {
        while let Some(n) = rx.next().await {
            let r = cx.update(|cx| match n {
                ImportNotice::Archive(s) => m.update(cx, |m, cx| {
                    m.archive = Some(s);
                    cx.notify();
                }),
                ImportNotice::Problem(msg) => state::toast(cx, msg, ToastKind::Error),
            });
            if r.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Files, folders and zips → queued jobs, with a toast either way.
pub fn import_paths(cx: &mut App, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let Some(svc) = service(cx) else {
        state::toast(cx, "Importing needs the real library", ToastKind::Error);
        return;
    };
    cx.spawn(async move |cx| {
        let r = cx.background_spawn(async move { svc.import_paths(&paths) }).await;
        let _ = cx.update(|cx| match r {
            Ok(ids) if ids.is_empty() => state::toast(cx, "No music found to import", ToastKind::Info),
            Ok(ids) => {
                state::toast(cx, format!("Queued {}", crate::format::plural(ids.len() as u64, "import")), ToastKind::Ok);
            }
            Err(e) => state::toast(cx, format!("Couldn’t start the import: {e}"), ToastKind::Error),
        });
    })
    .detach();
}

/// Shows the native picker (folders or audio/zip files), then imports what was chosen.
pub fn choose_and_import(cx: &mut App, folders: bool) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: !folders,
        directories: folders,
        multiple: true,
        prompt: Some(if folders { "Import folder" } else { "Import files" }.into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await {
            let _ = cx.update(|cx| {
                import_paths(cx, paths.clone());
                state::navigate(cx, state::Route::Import { tab: Some(state::ImportTab::Queue), report: None });
            });
        }
    })
    .detach();
}

/// Runs a service call in the background and toasts `failure` when it errors.
pub fn run<T: Send + 'static>(
    cx: &mut App,
    failure: impl Into<String>,
    f: impl FnOnce(&ImportService) -> anyhow::Result<T> + Send + 'static,
    done: impl FnOnce(T, &mut App) + 'static,
) {
    let Some(svc) = service(cx) else { return };
    let failure = failure.into();
    cx.spawn(async move |cx| {
        let r = cx.background_spawn(async move { f(&svc) }).await;
        let _ = cx.update(|cx| match r {
            Ok(v) => done(v, cx),
            Err(e) => state::toast(cx, format!("{failure}: {e}"), ToastKind::Error),
        });
    })
    .detach();
}
