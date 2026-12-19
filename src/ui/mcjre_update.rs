use dioxus::prelude::*;

use crate::app::App;

use super::{
    Icon, ResourceDownloadProgress,
    controls::{Button, ButtonVariant, Form, Label, Modal, Progress, Switch},
};

#[component]
pub(super) fn McjreUpdateSetting(app: App) -> Element {
    let state = app.mcjre.read();
    let pending = state
        .releases
        .iter()
        .filter(|release| release.update_available)
        .count()
        + usize::from(state.agent_update.is_some());
    let status = if state.updating {
        "正在安装 MCJRE…".to_owned()
    } else if state.checking {
        "正在检查更新…".to_owned()
    } else if pending > 0 {
        format!("发现 {pending} 项更新")
    } else if state.error.is_some() {
        "无法检查更新".to_owned()
    } else if state.releases.iter().any(|release| release.installed) {
        "已安装版本均为最新".to_owned()
    } else {
        "尚未安装 MCJRE 运行时".to_owned()
    };

    rsx! {
        div { class: "settings-row",
            div { class: "setting-copy",
                h2 { "MCJRE 更新" }
                p { id: "mcjre-update-status", role: "status",
                    "data-tooltip": state.error.clone(), "{status}"
                }
            }
            Button { r#type: "button", "aria-describedby": "mcjre-update-status",
                disabled: state.checking || state.updating,
                onclick: move |_| app.check_mcjre_updates(true),
                if state.checking { span { class: "spinner" } }
                else { Icon { name: "refresh" } }
                if pending > 0 { "查看更新" } else { "检查更新" }
            }
        }
        div { class: "settings-row",
            div { class: "setting-copy",
                Label { r#for: "mcjre-beta", "接收 MCJRE 测试版更新" }
                p { id: "mcjre-beta-help", "适用于 Java 下载和更新，关闭后不会降级已安装的版本。" }
            }
            Switch { id: "mcjre-beta", aria_describedby: "mcjre-beta-help",
                checked: app.preferences.read().mcjre_beta,
                disabled: state.checking || state.updating || state.show_prompt,
                on_change: move |enabled| app.set_mcjre_beta(enabled),
            }
        }
    }
}

#[component]
pub(super) fn McjreUpdateModal(app: App) -> Element {
    let state = app.mcjre.read();
    let pending = state
        .releases
        .iter()
        .any(|release| release.update_available)
        || state.agent_update.is_some();
    if !state.show_prompt || (!pending && !state.updating) {
        return rsx! {};
    }
    rsx! { McjreUpdatePrompt { app } }
}

#[component]
fn McjreUpdatePrompt(app: App) -> Element {
    use_effect(move || app.record_mcjre_prompt());
    let state = app.mcjre.read();
    let updates = state
        .releases
        .iter()
        .filter(|release| release.update_available);
    let busy = state.updating || state.checking;
    let java_download = if state.updating {
        app.file_downloads
            .read()
            .iter()
            .find(|job| job.java_major.is_some())
            .map(|job| job.progress)
    } else {
        None
    };

    rsx! {
        Modal { id: "mcjre-update-dialog", title_id: "mcjre-update-title",
            description_id: "mcjre-update-summary", on_cancel: move |_| app.dismiss_mcjre_update(),
            Form { onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if !busy { app.update_mcjre(); }
                },
                header { h2 { id: "mcjre-update-title",
                    if state.updating { "正在更新 MCJRE" } else { "MCJRE 有可用更新" }
                } }
                p { class: "resource-install-help", id: "mcjre-update-summary",
                    if state.updating { "正在下载并替换已安装的版本。" }
                    else { "是否更新并替换已安装的版本？" }
                }
                ul { class: "mcjre-update-list",
                    for release in updates {
                        li { key: "java-{release.major}",
                            strong { "Java {release.major}" }
                            span {
                                "{release.version}"
                                if let Some(revision) = &release.revision { " · {revision}" }
                                if release.beta { " · 测试版" }
                            }
                        }
                    }
                    if let Some(agent) = &state.agent_update {
                        li { key: "vanilla-agent-{agent.available}",
                            strong { "原版优化包" }
                            span { "{agent.installed} → {agent.available}" }
                        }
                    }
                }
                if let Some(progress) = java_download {
                    ResourceDownloadProgress { progress, install_label: "Java 更新进度" }
                } else if state.updating {
                    Progress { label: "MCJRE 更新进度", done: 0, total: 0, announce: true, "正在安装更新…" }
                } else if let Some(error) = &state.error {
                    p { class: "resource-install-help", role: "alert", "{error}" }
                }
                footer {
                    Button { r#type: "button",
                        onmounted: move |event: MountedEvent| async move { let _ = event.set_focus(true).await; },
                        onclick: move |_| app.dismiss_mcjre_update(),
                        if state.updating { "后台安装" } else { "稍后" }
                    }
                    Button { r#type: "submit", variant: ButtonVariant::Primary, disabled: busy,
                        Icon { name: "download" } "立即更新" }
                }
            }
        }
    }
}
