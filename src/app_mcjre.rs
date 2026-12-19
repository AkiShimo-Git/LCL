use super::{App, Notice, TransferProgress};
use crate::game::{self, McjreRelease};
use dioxus::{core::spawn_forever, prelude::*};
use futures_util::future::join;

#[derive(Clone, PartialEq)]
pub(crate) struct McjreAgentUpdate {
    pub installed: String,
    pub available: String,
}

#[derive(Default)]
pub(crate) struct McjreState {
    pub releases: Vec<McjreRelease>,
    pub agent_update: Option<McjreAgentUpdate>,
    pub checking: bool,
    pub error: Option<String>,
    pub show_prompt: bool,
    pub updating: bool,
}

impl McjreState {
    fn should_prompt(&self, interactive: bool, seen: &[String]) -> bool {
        self.pending_keys()
            .any(|key| interactive || !seen.contains(&key))
    }

    fn pending_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.releases
            .iter()
            .filter(|release| release.update_available)
            .map(|release| {
                format!(
                    "java:{}:{}:{}",
                    release.major,
                    release.version,
                    release.revision.as_deref().unwrap_or_default(),
                )
            })
            .chain(
                self.agent_update
                    .iter()
                    .map(|agent| format!("agent:{}", agent.available)),
            )
    }
}

impl App {
    pub(super) fn refresh_installed_mcjre(mut self) {
        let data = self.paths.peek().data.clone();
        for release in &mut self.mcjre.write().releases {
            game::refresh_mcjre_installation(&data, release);
        }
    }

    pub(crate) fn check_mcjre_updates(self, interactive: bool) {
        self.refresh_mcjre(Some(interactive));
    }

    pub(crate) fn set_mcjre_beta(mut self, enabled: bool) {
        let state = self.mcjre.peek();
        if state.checking || state.updating || state.show_prompt {
            return;
        }
        drop(state);
        let mut settings = self.preferences.peek().clone();
        if settings.mcjre_beta == enabled {
            return;
        }
        settings.mcjre_beta = enabled;
        if self.save(settings, false) {
            self.mcjre.write().releases.clear();
            self.check_mcjre_updates(true);
        }
    }

    fn refresh_mcjre(mut self, prompt: Option<bool>) {
        let mut state = self.mcjre.write();
        if state.checking || state.updating || state.show_prompt {
            return;
        }
        state.checking = true;
        state.error = None;
        drop(state);
        let data = self.paths.peek().data.clone();
        let beta = self.preferences.peek().mcjre_beta;
        spawn_forever(async move {
            let (runtimes, agent) =
                join(game::mcjre_catalog(&data, beta), game::mcjre_agent_update(&data)).await;
            let mut state = self.mcjre.write();
            let mut errors = Vec::new();
            match runtimes {
                Ok(releases) => state.releases = releases,
                Err(error) => errors.push(format!("Java 运行时：{error:#}")),
            }
            match agent {
                Ok(update) => {
                    state.agent_update = update.map(|(installed, available)| McjreAgentUpdate {
                        installed,
                        available,
                    });
                }
                Err(error) => errors.push(format!("原版优化包：{error:#}")),
            }
            state.error = (!errors.is_empty()).then(|| errors.join("\n"));
            state.checking = false;
            if let Some(interactive) = prompt {
                let preferences = self.preferences.peek();
                state.show_prompt =
                    state.should_prompt(interactive, &preferences.seen_mcjre_releases);
            }
        });
    }

    pub(crate) fn record_mcjre_prompt(self) {
        let state = self.mcjre.peek();
        if !state.show_prompt || state.updating {
            return;
        }
        let mut preferences = self.preferences.peek().clone();
        let seen = &mut preferences.seen_mcjre_releases;
        let previous = seen.len();
        for key in state.pending_keys() {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        if previous != seen.len() {
            self.save(preferences, false);
        }
    }

    pub(crate) fn dismiss_mcjre_update(mut self) {
        self.record_mcjre_prompt();
        self.mcjre.write().show_prompt = false;
    }

    pub(crate) fn update_mcjre(self) {
        self.record_mcjre_prompt();
        let state = self.mcjre.peek();
        let releases = state
            .releases
            .iter()
            .filter(|release| release.update_available)
            .cloned()
            .collect();
        let agent = state
            .agent_update
            .as_ref()
            .map(|update| update.available.clone());
        drop(state);
        self.install_mcjre(releases, agent);
    }

    pub(crate) fn download_java(self, major: u32) {
        let release = self
            .mcjre
            .peek()
            .releases
            .iter()
            .find(|release| release.major == major)
            .cloned();
        if let Some(release) = release {
            self.install_mcjre(vec![release], None);
        }
    }

    fn install_mcjre(mut self, releases: Vec<McjreRelease>, agent: Option<String>) {
        if (releases.is_empty() && agent.is_none())
            || self.mcjre.peek().updating
            || self.mcjre.peek().checking
        {
            return;
        }
        {
            let mut state = self.mcjre.write();
            state.updating = true;
            state.error = None;
        }
        let data = self.paths.peek().data.clone();
        spawn_forever(async move {
            let mut errors = Vec::new();
            let mut installed = Vec::new();
            for release in releases {
                let major = release.major;
                let label = format!("Java {major}");
                if self.sessions.peek().iter().any(|session| {
                    session.java.as_deref().is_some_and(|java| game::uses_mcjre_runtime(&data, major, java))
                }) {
                    errors.push(format!("{label} 正由游戏使用，退出对应实例后可更新。"));
                    continue;
                }
                let (id, mut progress) = self.queue_file_download(
                    label.clone(),
                    Some(major),
                    TransferProgress {
                        stage: Some("准备下载"),
                        ..TransferProgress::default()
                    },
                );
                let result =
                    game::download_mcjre(&data, &release, move |status| {
                        let update = TransferProgress {
                            stage: Some(status.stage),
                            done: status.done as u64,
                            total: status.total as u64,
                        };
                        if *progress.peek() != update {
                            progress.set(update);
                        }
                    })
                    .await;
                self.file_downloads.write().retain(|job| job.id != id);
                progress.manually_drop();
                match result {
                    Ok(_) => {
                        if let Some(release) = self
                            .mcjre
                            .write()
                            .releases
                            .iter_mut()
                            .find(|release| release.major == major)
                        {
                            release.installed = true;
                            release.update_available = false;
                        }
                        installed.push(label);
                    }
                    Err(error) => errors.push(format!("{label}：{error:#}")),
                }
            }
            if let Some(version) = agent {
                let label = format!("原版优化包 {version}");
                let (id, progress) = self.queue_file_download(
                    label.clone(),
                    None,
                    TransferProgress {
                        stage: Some("下载并校验"),
                        ..TransferProgress::default()
                    },
                );
                let result = game::install_mcjre_agent(&data, &version).await;
                self.file_downloads.write().retain(|job| job.id != id);
                progress.manually_drop();
                match result {
                    Ok(()) => {
                        self.mcjre.write().agent_update = None;
                        installed.push(label);
                    }
                    Err(error) => errors.push(format!("{label}：{error:#}")),
                }
            }
            {
                let mut state = self.mcjre.write();
                state.updating = false;
                state.show_prompt = false;
            }
            if !installed.is_empty() {
                let configured = self.preferences.peek().java_path.clone();
                self.find_java(configured);
                self.notify_download(Notice::new("MCJRE 安装完成", installed.join("、"), false));
            }
            if !errors.is_empty() {
                self.notify_download(Notice::new("MCJRE 安装失败", errors.join("\n"), true));
            }
            self.refresh_mcjre(None);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Preferences;

    #[test]
    fn dismissed_release_stays_available_and_only_new_versions_prompt_again() {
        let mut state = McjreState {
            agent_update: Some(McjreAgentUpdate {
                installed: "1.2.1".into(),
                available: "1.3.3".into(),
            }),
            ..Default::default()
        };
        let mut settings = Preferences::default();
        assert!(state.should_prompt(false, &settings.seen_mcjre_releases));
        settings.seen_mcjre_releases.extend(state.pending_keys());
        let saved: Preferences = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert!(!state.should_prompt(false, &saved.seen_mcjre_releases));
        assert!(state.should_prompt(true, &saved.seen_mcjre_releases));
        state.agent_update.as_mut().unwrap().available = "1.3.4".into();
        assert!(state.should_prompt(false, &saved.seen_mcjre_releases));
    }
}
