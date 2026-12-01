use dioxus::prelude::*;

use super::{
    Icon,
    controls::{Button, ButtonVariant, Modal},
};
use crate::{
    app::{App, LaunchModRepair},
    launch_diagnostics::Recovery,
};

#[component]
pub(super) fn LaunchFailureModal(app: App) -> Element {
    let mut launch_failure = app.launch_failure;
    let mut restore_check_focus = use_signal(|| false);
    let Some(failure) = launch_failure() else {
        return rsx! {};
    };
    let can_reinstall = app.can_reinstall_launch_mods(&failure);
    let repair = failure.repair;
    let show_repair = repair.is_some();
    let busy = matches!(
        repair,
        Some(LaunchModRepair::Checking(_) | LaunchModRepair::Applying(_))
    );
    let instance_name = app
        .describe(&failure.instance)
        .and_then(|instance| instance.name)
        .unwrap_or_else(|| {
            crate::game::Instance::from_legacy_id(&failure.instance.id)
                .map_or_else(|| failure.instance.id.clone(), |instance| instance.id)
        });
    let recovery = failure.diagnosis.recovery;
    let (action, action_icon) = match recovery {
        Recovery::Retry => ("重新启动", "refresh"),
        Recovery::Java => ("打开 Java 设置", "settings"),
        Recovery::Memory => ("打开内存设置", "settings"),
        Recovery::Repair => ("修复实例", "refresh"),
        Recovery::Mods => ("管理实例模组", "layers"),
        Recovery::Account => ("打开账号中心", "user"),
        Recovery::Directory if app.launch_failure_directory(&failure.instance).is_some() => {
            ("打开实例目录", "folder")
        }
        Recovery::Directory => ("管理实例目录", "folder"),
        Recovery::Log if failure.log.is_some() => ("打开启动日志", "file"),
        Recovery::Log => ("打开日志工具", "file"),
    };
    let primary_log = if recovery == Recovery::Log {
        failure.log.clone()
    } else {
        None
    };
    let secondary_log = failure.log.filter(|_| recovery != Recovery::Log);
    let instance = failure.instance;
    let retry_instance = instance.clone();
    let trash_instance = instance.clone();
    let diagnosis = failure.diagnosis;
    let close_repair = move |_| {
        let mut restore_check_focus = restore_check_focus;
        restore_check_focus.set(true);
        app.close_launch_mod_repair();
    };

    rsx! {
        style { {include_str!("../../assets/launch-failure.css")} }
        Modal { id: "launch-failure-dialog",
            class: if show_repair { "launch-failure-dialog launch-failure-with-repair" } else { "launch-failure-dialog" },
            title_id: "launch-failure-title", description_id: "launch-failure-summary",
            on_cancel: move |_| {
                if !busy {
                    if show_repair {
                        close_repair(());
                    } else {
                        launch_failure.set(None);
                    }
                }
            },
            div { class: "launch-failure-layout",
                section { class: "launch-failure-panel launch-failure-main", aria_labelledby: "launch-failure-title",
                    header { class: "launch-failure-header",
                        div { class: "launch-failure-identity",
                            span { class: "launch-failure-status", Icon { name: "info" } }
                            div {
                                h2 { id: "launch-failure-title", "游戏启动失败" }
                                p { "{instance_name}" }
                            }
                        }
                        Button { r#type: "button", variant: ButtonVariant::Icon, aria_label: "关闭启动诊断",
                            disabled: busy, onclick: move |_| launch_failure.set(None), Icon { name: "close" } }
                    }
                    div { class: "launch-failure-body",
                        section { class: "launch-failure-cause", aria_labelledby: "launch-failure-cause",
                            h3 { id: "launch-failure-cause", {diagnosis.title} }
                            p { id: "launch-failure-summary", {diagnosis.summary} }
                        }
                        if !diagnosis.steps.is_empty() {
                            section { class: "launch-failure-steps", aria_labelledby: "launch-failure-steps",
                                h3 { id: "launch-failure-steps", "建议操作" }
                                ol { for &step in diagnosis.steps { li { {step} } } }
                            }
                        }
                        if let Some(evidence) = diagnosis.evidence {
                            section { class: "launch-failure-evidence", aria_labelledby: "launch-failure-evidence",
                                h3 { id: "launch-failure-evidence", "错误摘要" }
                                pre { "{evidence}" }
                            }
                        }
                    }
                    footer {
                        if let Some(log) = secondary_log {
                            Button { r#type: "button", onclick: move |_| app.open_path(log.clone(), false),
                                Icon { name: "file" } "打开启动日志" }
                        }
                        Button { r#type: "button",
                            variant: if can_reinstall { ButtonVariant::Secondary } else { ButtonVariant::Primary },
                            disabled: busy, onclick: move |_| {
                                if let Some(log) = primary_log.clone() {
                                    app.open_path(log, false);
                                } else {
                                    app.recover_launch_failure(recovery, instance.clone());
                                }
                            }, Icon { name: action_icon } {action} }
                        if can_reinstall && !show_repair {
                            Button { id: "launch-mod-repair-check", r#type: "button", variant: ButtonVariant::Primary,
                                onmounted: move |_| async move {
                                    if restore_check_focus() {
                                        restore_check_focus.set(false);
                                        let _ = document::eval("document.getElementById('launch-mod-repair-check')?.focus();").await;
                                    }
                                },
                                onclick: move |_| app.check_launch_mod_dependencies(),
                                Icon { name: "layers" } "检查模组依赖" }
                        }
                    }
                }
                if let Some(repair) = repair {
                    LaunchModRepairPanel { app, repair, instance_name,
                        on_close: close_repair,
                        on_restart: move |_| app.recover_launch_failure(Recovery::Retry, retry_instance.clone()),
                        on_open_trash: move |_| app.open_launch_mod_trash(trash_instance.clone()) }
                }
            }
        }
    }
}

#[component]
fn LaunchModRepairPanel(
    app: App,
    repair: LaunchModRepair,
    instance_name: String,
    on_close: EventHandler<()>,
    on_restart: EventHandler<()>,
    on_open_trash: EventHandler<()>,
) -> Element {
    let busy = matches!(
        repair,
        LaunchModRepair::Checking(_) | LaunchModRepair::Applying(_)
    );
    rsx! {
        section { class: "launch-failure-panel launch-mod-repair", aria_labelledby: "launch-mod-repair-title",
            header { class: "launch-failure-header",
                div { class: "launch-failure-identity",
                    span { class: "launch-failure-status", Icon { name: "layers" } }
                    div {
                        h2 { id: "launch-mod-repair-title", tabindex: "-1",
                            onmounted: move |_| async {
                                let _ = document::eval("document.getElementById('launch-mod-repair-title')?.focus();").await;
                            },
                            "模组依赖检查"
                        }
                        p { "{instance_name}" }
                    }
                }
                Button { r#type: "button", variant: ButtonVariant::Icon, aria_label: "关闭模组依赖检查",
                    disabled: busy, onclick: move |_| on_close.call(()), Icon { name: "close" } }
            }
            div { class: "launch-failure-body", aria_live: "polite",
                match &repair {
                    LaunchModRepair::Checking(message) | LaunchModRepair::Applying(message) => rsx! {
                        div { role: "status",
                            h3 { class: "launch-mod-repair-busy",
                                span { class: "spinner", aria_hidden: "true" }
                                if matches!(repair, LaunchModRepair::Checking(_)) { "正在检查依赖关系" } else { "正在下载并替换" }
                            }
                            p { "{message}" }
                        }
                    },
                    LaunchModRepair::Ready(plan) => rsx! {
                        section { aria_labelledby: "launch-mod-plan-title",
                            h3 { id: "launch-mod-plan-title", "替换方案" }
                            ul { class: "launch-mod-changes",
                                for change in plan.changes() {
                                    li { key: "{change.id}",
                                        strong { "{change.id}" }
                                        div { class: "launch-mod-version-change",
                                            span { class: "launch-mod-old-version", "{change.old_version}" }
                                            span { "→" }
                                            span { class: "launch-mod-new-version", "{change.new_version}" }
                                        }
                                    }
                                }
                            }
                        }
                        if !plan.findings().is_empty() {
                            section { aria_labelledby: "launch-mod-findings-title",
                                h3 { id: "launch-mod-findings-title", "检查结果" }
                                ul { class: "launch-mod-findings",
                                    for finding in plan.findings() {
                                        li { key: "{finding}", "{finding}" }
                                    }
                                }
                            }
                        }
                    },
                    LaunchModRepair::Succeeded { changes, .. } => rsx! {
                        section { class: "launch-mod-result launch-mod-result-success", aria_labelledby: "launch-mod-result-title",
                            h3 { id: "launch-mod-result-title", Icon { name: "check" } "兼容模组已安装" }
                            ul { for change in changes { li { "{change}" } } }
                        }
                    },
                    LaunchModRepair::Failed(message) => rsx! {
                        section { class: "launch-mod-result launch-mod-result-error", aria_labelledby: "launch-mod-result-title",
                            h3 { id: "launch-mod-result-title", Icon { name: "info" } "模组修复失败" }
                            p { "{message}" }
                        }
                    },
                }
            }
            match repair {
                LaunchModRepair::Ready(_) => rsx! {
                    footer {
                        span { class: "launch-mod-trash-note", Icon { name: "trash" } "旧文件将移入回收站" }
                        Button { r#type: "button", variant: ButtonVariant::Primary,
                            onclick: move |_| app.apply_launch_mod_repair(), Icon { name: "download" } "确认下载并替换" }
                    }
                },
                LaunchModRepair::Succeeded { .. } => rsx! {
                    footer {
                        Button { r#type: "button", onclick: move |_| on_open_trash.call(()),
                            Icon { name: "trash" } "打开模组回收站" }
                        Button { r#type: "button", variant: ButtonVariant::Primary,
                            onclick: move |_| on_restart.call(()), Icon { name: "refresh" } "重新启动" }
                    }
                },
                LaunchModRepair::Failed(_) => rsx! {
                    footer {
                        Button { r#type: "button", onclick: move |_| on_close.call(()), "关闭" }
                        Button { r#type: "button", variant: ButtonVariant::Primary,
                            onclick: move |_| app.check_launch_mod_dependencies(), Icon { name: "refresh" } "重新检查" }
                    }
                },
                _ => rsx! {},
            }
        }
    }
}
