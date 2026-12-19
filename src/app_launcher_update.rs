use super::App;
use crate::launcher_update::{self, Release};
use dioxus::{core::spawn_forever, prelude::*};

#[derive(Default)]
pub(crate) enum LauncherUpdate {
    #[default]
    Idle,
    Checking,
    Current,
    Available {
        release: Release,
        prompt: bool,
    },
    Installing {
        done: u64,
        total: u64,
    },
    Failed(String),
}

impl LauncherUpdate {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Installing { .. })
    }

    pub fn show_prompt(&self) -> bool {
        matches!(
            self,
            Self::Available { prompt: true, .. } | Self::Installing { .. }
        )
    }
}

impl App {
    pub(crate) fn show_launcher_update_prompt(mut self, visible: bool) {
        if let LauncherUpdate::Available { prompt, .. } = &mut *self.launcher_update.write() {
            *prompt = visible;
        }
    }

    pub(crate) fn set_launcher_updates(mut self, automatic: bool, snapshots: bool) {
        if self.launcher_update.peek().busy() {
            return;
        }
        let mut settings = self.preferences.peek().clone();
        settings.launcher_auto_update = automatic;
        settings.launcher_snapshots = snapshots;
        if self.save(settings, false) {
            self.launcher_update.set(LauncherUpdate::Idle);
            if automatic {
                self.check_launcher_updates();
            }
        }
    }

    pub(crate) fn check_launcher_updates(mut self) {
        if self.launcher_update.peek().busy() {
            return;
        }
        let snapshots = self.preferences.peek().launcher_snapshots;
        self.launcher_update.set(LauncherUpdate::Checking);
        spawn_forever(async move {
            let state = match launcher_update::check(snapshots).await {
                Ok(Some(release)) => LauncherUpdate::Available {
                    release,
                    prompt: true,
                },
                Ok(None) => LauncherUpdate::Current,
                Err(error) => LauncherUpdate::Failed(format!("{error:#}")),
            };
            self.launcher_update.set(state);
        });
    }

    pub(crate) fn can_restart_launcher(self) -> bool {
        self.sessions.read().is_empty()
            && self.download.read().is_none()
            && self.file_downloads.read().is_empty()
            && self.resource_downloads.read().is_empty()
            && self.local_resource_writes.read().is_empty()
            && !self.mcjre.read().updating
            && !*self.signing_in.read()
            && self.background_status.read().is_none()
            && self.converter_request.read().is_none()
    }

    #[cfg(windows)]
    pub(crate) fn install_launcher_update(mut self) {
        if !self.can_restart_launcher() {
            return;
        }
        let release = match &*self.launcher_update.peek() {
            LauncherUpdate::Available { release, .. } => release.clone(),
            _ => return,
        };
        let cache = self.paths.peek().cache.clone();
        let window = dioxus::desktop::window();
        self.launcher_update
            .set(LauncherUpdate::Installing { done: 0, total: 0 });
        spawn_forever(async move {
            let result = launcher_update::download(&cache, &release, |done, total| {
                self.launcher_update.set(LauncherUpdate::Installing {
                    done,
                    total: total.unwrap_or(0),
                });
            })
            .await
            .and_then(|update| {
                anyhow::ensure!(
                    self.can_restart_launcher(),
                    "请等待游戏和后台任务结束后再更新"
                );
                update.restart()
            });
            match result {
                Ok(()) => window.close(),
                Err(error) => {
                    let detail = format!("{error:#}");
                    self.launcher_update
                        .set(LauncherUpdate::Failed(detail.clone()));
                    self.notify("启动器更新失败", detail, true);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::app::Preferences;

    #[test]
    fn update_preferences_default_safely_and_round_trip() {
        let mut prefs: Preferences = toml::from_str("").unwrap();
        assert!(prefs.launcher_auto_update);
        assert!(!prefs.launcher_snapshots && !prefs.mcjre_beta);
        prefs.launcher_auto_update = false;
        prefs.launcher_snapshots = true;
        prefs.mcjre_beta = true;
        let restored: Preferences = toml::from_str(&toml::to_string(&prefs).unwrap()).unwrap();
        assert!(!restored.launcher_auto_update);
        assert!(restored.launcher_snapshots && restored.mcjre_beta);
    }
}
