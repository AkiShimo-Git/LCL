use super::{
    Icon,
    controls::{Button, ButtonVariant, Form, Label, Modal, Progress, Switch},
    mcjre_update::McjreUpdateSetting,
};
use crate::{
    app::{App, LauncherUpdate},
    launcher_update::CURRENT_ID,
};
use dioxus::prelude::*;

#[component]
pub(super) fn LauncherSettings(app: App) -> Element {
    let settings = app.preferences.read();
    let automatic = settings.launcher_auto_update;
    let snapshots = settings.launcher_snapshots;
    let update = app.launcher_update.read();
    let status = match &*update {
        LauncherUpdate::Idle => format!("当前版本 {CURRENT_ID}"),
        LauncherUpdate::Checking => "正在检查更新…".to_owned(),
        LauncherUpdate::Current => format!("当前版本 {CURRENT_ID} · 暂无新版本"),
        LauncherUpdate::Available { release, .. } => format!("{CURRENT_ID} → {}", release.id),
        LauncherUpdate::Installing { .. } => "正在安装更新…".to_owned(),
        LauncherUpdate::Failed(error) => format!("更新失败：{error}"),
    };
    let available = matches!(*update, LauncherUpdate::Available { .. });
    rsx! {
        section { class: "panel settings", aria_label: "启动器设置",
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { "启动器更新" }
                    p { id: "launcher-update-status", role: "status", "data-tooltip": "{status}", "{status}" }
                }
                Button { r#type: "button", "aria-describedby": "launcher-update-status", disabled: update.busy(),
                    onclick: move |_| {
                        if available {
                            app.show_launcher_update_prompt(true);
                        } else {
                            app.check_launcher_updates();
                        }
                    },
                    if update.busy() { span { class: "spinner" } } else { Icon { name: "refresh" } }
                    if available { "查看更新" } else { "检查更新" }
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    Label { r#for: "launcher-auto-update", "启动器自动更新" }
                    p { id: "launcher-auto-help", "启动时检查更新，确认后下载并重启。" }
                }
                Switch { id: "launcher-auto-update", aria_describedby: "launcher-auto-help",
                    checked: automatic, disabled: update.busy(),
                    on_change: move |enabled| app.set_launcher_updates(enabled, snapshots) }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    Label { r#for: "launcher-snapshots", "接收启动器快照版更新" }
                    p { id: "launcher-snapshots-help", "快照版包含测试中的功能，可能不稳定。" }
                }
                Switch { id: "launcher-snapshots", aria_describedby: "launcher-snapshots-help",
                    checked: snapshots, disabled: update.busy(),
                    on_change: move |enabled| app.set_launcher_updates(automatic, enabled) }
            }
            McjreUpdateSetting { app }
        }
    }
}

#[component]
pub(super) fn LauncherUpdateModal(app: App) -> Element {
    let update = app.launcher_update.read();
    let ready = app.can_restart_launcher();
    rsx! {
        Modal { id: "launcher-update", title_id: "launcher-update-title", description_id: "launcher-update-summary",
            on_cancel: move |_| app.show_launcher_update_prompt(false),
            Form { onsubmit: move |event: FormEvent| {
                event.prevent_default();
                #[cfg(windows)]
                app.install_launcher_update();
            },
                header { h2 { id: "launcher-update-title", "启动器更新" } }
                match &*update {
                    LauncherUpdate::Available { release, .. } => rsx! {
                        p { class: "resource-install-help", id: "launcher-update-summary",
                            "{CURRENT_ID} → {release.id} · "
                            if release.snapshot { "快照版" } else { "正式版" }
                            " · {release.time.format(\"%Y-%m-%d\")}"
                        }
                        p { class: "resource-install-help",
                            if ready { "更新完成后，启动器将自动重启。" }
                            else { "请先退出游戏，并等待后台任务完成。" }
                        }
                        footer {
                            Button { r#type: "button", onclick: move |_| app.show_launcher_update_prompt(false), "稍后" }
                            Button { r#type: "submit", variant: ButtonVariant::Primary, disabled: !ready || !cfg!(windows),
                                Icon { name: "download" } "更新并重启" }
                        }
                    },
                    LauncherUpdate::Installing { done, total } => rsx! {
                        p { class: "resource-install-help", id: "launcher-update-summary", "正在下载并校验启动器…" }
                        Progress { label: "启动器更新进度", done: *done, total: *total, announce: true,
                            if *total > 0 { "{done * 100 / total}%" }
                        }
                    },
                    _ => rsx! {},
                }
            }
        }
    }
}
