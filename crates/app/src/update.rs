//! Software updates, in electron-updater's steps: check, download (the
//! signature checked as it arrives), stage next to the installed app, then
//! install at the next restart or quit. The work is in core's `update`
//! module; this keeps the state the menu item, the settings, the update
//! dialog and the chat list's banner show.
//!
//! With "Check for updates automatically" on, the app checks shortly after
//! it starts and every few hours, and downloads what it finds. "Check for
//! Updates…" checks at once.

use std::{sync::Arc, time::Duration};

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use work_chat_core::update::{Installed, Release, Staged, UpdateConfig};

use crate::runtime;

/// The version this copy is.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// When the first automatic check runs: after startup has settled.
const FIRST_CHECK: Duration = Duration::from_secs(20);
/// Between automatic checks.
const CHECK_EVERY: Duration = Duration::from_hours(4);

#[derive(Clone)]
pub enum Phase {
    /// This build gets no updates (a development build).
    Off,
    /// Not checked yet.
    Idle,
    Checking,
    UpToDate,
    /// A newer release this copy can't install itself; `why` says so.
    Available {
        release: Release,
        why: String,
    },
    Downloading {
        release: Release,
        received: u64,
        total: u64,
    },
    /// Staged: installs at the next restart or quit.
    Ready {
        release: Release,
    },
    Failed(String),
}

pub struct Updater {
    config: Option<UpdateConfig>,
    installed: Result<Installed, work_chat_core::update::CannotUpdate>,
    phase: Phase,
    /// The update waiting to go in. Taken when it does, so it goes in once.
    staged: Option<Arc<Staged>>,
    last_checked: Option<chrono::DateTime<chrono::Local>>,
    task: Option<Task<()>>,
    _schedule: Task<()>,
}

struct GlobalUpdater(Entity<Updater>);

impl Global for GlobalUpdater {}

pub fn init(cx: &mut App) {
    let config = UpdateConfig::built_in(VERSION);
    let installed = Installed::locate();
    if config.is_some()
        && let Ok(installed) = &installed
    {
        let installed = installed.clone();
        cx.background_executor().spawn(async move { installed.clean_up() }).detach();
    }
    let updater = cx.new(|cx| Updater {
        phase: if config.is_some() { Phase::Idle } else { Phase::Off },
        config,
        installed,
        staged: None,
        last_checked: None,
        task: None,
        _schedule: cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_CHECK).await;
            loop {
                let checked = this.update(cx, |this: &mut Updater, cx| {
                    if crate::settings::get(cx).check_for_updates {
                        this.check(cx);
                    }
                });
                if checked.is_err() {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        }),
    });
    // Quitting with an update staged installs it, for the next start.
    let weak = updater.downgrade();
    cx.on_app_quit(move |cx| {
        let staged = weak.update(cx, |this, _| this.staged.take()).ok().flatten();
        async move {
            if let Some(staged) = staged
                && let Err(error) = staged.apply()
            {
                tracing::warn!("installing the update at quit failed: {error:#}");
            }
        }
    })
    .detach();
    cx.set_global(GlobalUpdater(updater));
}

pub fn updater(cx: &App) -> Entity<Updater> {
    cx.global::<GlobalUpdater>().0.clone()
}

impl Updater {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Look for a newer release, then download it. Does nothing while a
    /// check or a download is under way.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.clone() else { return };
        if matches!(self.phase, Phase::Checking | Phase::Downloading { .. }) {
            return;
        }
        // While one is staged, look quietly for a newer one.
        if !matches!(self.phase, Phase::Ready { .. }) {
            self.phase = Phase::Checking;
        }
        cx.notify();
        self.task = Some(runtime::run(cx, async move { config.check().await }, |this, result, cx| {
            this.last_checked = Some(chrono::Local::now());
            this.task = None;
            match result {
                Ok(release) => this.found(release, cx),
                Err(error) => {
                    tracing::warn!("checking for updates failed: {error:#}");
                    if !matches!(this.phase, Phase::Ready { .. }) {
                        this.phase = Phase::Failed(t!("update-check-failed", error = plain(&error)));
                    }
                }
            }
            cx.notify();
        }));
    }

    fn found(&mut self, release: Option<Release>, cx: &mut Context<Self>) {
        let Some(release) = release else {
            if !matches!(self.phase, Phase::Ready { .. }) {
                self.phase = Phase::UpToDate;
            }
            return;
        };
        if let Phase::Ready { release: ready } = &self.phase
            && ready.version >= release.version
        {
            return;
        }
        let installed = match (&self.installed, release.has_download()) {
            (_, false) => {
                let why = t!("update-no-download");
                self.phase = Phase::Available { release, why };
                return;
            }
            (Err(why), _) => {
                self.phase = Phase::Available { release, why: crate::summary::cannot_update(why) };
                return;
            }
            (Ok(installed), true) => installed.clone(),
        };
        self.download(release, installed, cx);
    }

    fn download(&mut self, release: Release, installed: Installed, cx: &mut Context<Self>) {
        let Some(config) = self.config.clone() else { return };
        tracing::info!("downloading update {}", release.version);
        let total = release.size().unwrap_or(0);
        self.phase = Phase::Downloading { release: release.clone(), received: 0, total };
        let (progress, mut seen) = tokio::sync::watch::channel((0u64, total));
        let (to_fetch, to_stage) = (release.clone(), release.clone());
        let work = async move {
            let downloaded = config.download(&to_fetch, move |done, total| {
                progress.send_replace((done, total));
            });
            let downloaded = downloaded.await?;
            // Unpacking and the macOS signature check block: off tokio's workers.
            tokio::task::spawn_blocking(move || installed.stage(downloaded)).await?
        };
        let finished = runtime::run(cx, work, move |this: &mut Self, result, cx| {
            this.task = None;
            match result {
                Ok(staged) => {
                    tracing::info!("update {} is ready", staged.version());
                    this.staged = Some(Arc::new(staged));
                    this.phase = Phase::Ready { release: to_stage };
                }
                Err(error) => {
                    tracing::warn!("the update failed: {error:#}");
                    this.phase = Phase::Failed(t!("update-failed", error = plain(&error)));
                }
            }
            cx.notify();
        });
        // Progress, a few times a second, until the download is done.
        let progress = cx.spawn(async move |this, cx| {
            while seen.changed().await.is_ok() {
                let (received, total) = *seen.borrow_and_update();
                let alive = this.update(cx, |this, cx| {
                    if let Phase::Downloading { received: shown, total: shown_total, .. } = &mut this.phase {
                        (*shown, *shown_total) = (received, total);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(150)).await;
            }
        });
        self.task = Some(cx.spawn(async move |_, _| {
            futures_util::future::join(finished, progress).await;
        }));
    }

    /// Install the staged update and start it, then quit.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(staged) = self.staged.take() else { return };
        tracing::info!(target: work_chat_core::activity::TARGET, "restart into update {}", staged.version());
        let result = staged.apply().and_then(|()| staged.installed().relaunch());
        match result {
            Ok(()) => cx.quit(),
            Err(error) => {
                tracing::warn!("restarting into the update failed: {error:#}");
                self.phase = Phase::Failed(t!("update-failed", error = plain(&error)));
                cx.notify();
            }
        }
    }

    /// The release's page: its notes, and its files to download by hand.
    pub fn page(&self) -> Option<url::Url> {
        let page = match &self.phase {
            Phase::Available { release, .. } | Phase::Downloading { release, .. } | Phase::Ready { release } => {
                release.page.clone()
            }
            _ => None,
        };
        page.or_else(|| self.config.as_ref().and_then(|c| c.releases_page().cloned()))
    }

    /// One line on where updates stand, for the settings.
    pub fn status(&self) -> String {
        let checked = self.last_checked.map(|at| at.format("%H:%M").to_string());
        match &self.phase {
            Phase::Off => t!("update-status-off"),
            Phase::Idle => t!("update-status-idle"),
            Phase::Checking => t!("update-checking"),
            Phase::UpToDate => match checked {
                Some(at) => t!("update-status-up-to-date-at", time = at),
                None => t!("update-status-up-to-date"),
            },
            Phase::Available { release, .. } => t!("update-status-available", version = release.version.to_string()),
            Phase::Downloading { release, received, total } => t!(
                "update-status-downloading",
                version = release.version.to_string(),
                percent = percent(*received, *total)
            ),
            Phase::Ready { release } => t!("update-status-ready", version = release.version.to_string()),
            Phase::Failed(_) => t!("update-status-failed"),
        }
    }
}

pub fn percent(received: u64, total: u64) -> u64 {
    (received * 100).checked_div(total).unwrap_or(0).min(100)
}

/// An error's last cause, which says what went wrong without the chain of
/// what was being done.
fn plain(error: &anyhow::Error) -> String {
    let outer = error.to_string();
    let root = error.root_cause().to_string();
    if root == outer { outer } else { format!("{outer} ({root})") }
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_in_whole_percent() {
        assert_eq!(super::percent(0, 0), 0);
        assert_eq!(super::percent(50, 200), 25);
        assert_eq!(super::percent(300, 200), 100);
    }
}
