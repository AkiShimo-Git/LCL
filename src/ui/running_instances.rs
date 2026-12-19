use dioxus::prelude::*;

use crate::{
    app::{App, InstanceKey, InstanceSession, InstanceSessionState, Page},
    game_session::{SessionCommand, SessionControl},
};

use super::{Button, ButtonVariant, ConfirmDialog, Icon, Progress};

#[component]
pub(super) fn QuickLaunchAction(app: App, selected: Option<InstanceKey>) -> Element {
    if let Some(instance) = selected {
        let sessions = app.sessions.read();
        let label = match sessions.iter().find(|session| session.key == instance) {
            Some(session) => match session.state {
                InstanceSessionState::Starting(_) => "启动中",
                InstanceSessionState::Running { frozen: true, .. } => "已冻结",
                InstanceSessionState::Running { frozen: false, .. } => "运行中",
            },
            None => "启动游戏",
        };
        let disabled = app.launch_blocked(&instance);
        return rsx! {
            Button { variant: ButtonVariant::Primary, disabled,
                onclick: move |_| app.launch(instance.clone()),
                Icon { name: "play" }
                "{label}"
            }
        };
    }

    let downloading = app.download.read().is_some();
    rsx! {
        Button { variant: ButtonVariant::Primary, onclick: move |_| {
            if app.download.peek().is_some() { app.show_active_download(); }
            else { app.navigate(Page::Download); }
        },
            Icon { name: "download" }
            if downloading { "查看下载" } else { "安装游戏" }
        }
    }
}

#[component]
pub(super) fn RunningInstances(app: App) -> Element {
    let mut hovered = use_signal(|| false);
    let mut focused = use_signal(|| false);
    let mut terminate = use_signal(|| None::<SessionControl>);
    let sessions = app.sessions.read();
    let (running, starting): (Vec<_>, Vec<_>) = sessions
        .iter()
        .rev()
        .partition(|session| matches!(session.state, InstanceSessionState::Running { .. }));
    let count = running.len();
    let frozen = running
        .iter()
        .filter(|session| {
            matches!(
                session.state,
                InstanceSessionState::Running { frozen: true, .. }
            )
        })
        .count();
    let mut summary = format!("当前共有{count}个实例在运行");
    if frozen > 0 {
        summary.push_str(&format!("，其中{frozen}个已冻结"));
    }
    let target = running
        .iter()
        .copied()
        .find(|session| terminate.read().as_ref() == Some(&session.control));
    let expanded = !starting.is_empty() || (!running.is_empty() && (hovered() || focused()));

    rsx! {
        section {
            class: "running-instances",
            aria_label: "在运行实例",
            "data-expanded": expanded,
            "data-running": count > 0,
            onpointerenter: move |_| hovered.set(true),
            onpointerleave: move |_| hovered.set(false),
            onfocusin: move |_| focused.set(true),
            onfocusout: move |_| focused.set(false),
            if sessions.is_empty() {
                div { class: "running-instances-summary", "{summary}" }
            } else {
                Button {
                    r#type: "button",
                    class: "running-instances-summary",
                    aria_controls: "running-instance-details",
                    aria_expanded: expanded,
                    onclick: move |_| focused.toggle(),
                    span { "{summary}" }
                    Icon { name: "chevron-down" }
                }
            }
            div { class: "running-instances-clip", aria_hidden: !expanded,
                inert: (!expanded).then_some(""),
                ul { id: "running-instance-details", class: "running-instances-list",
                    for session in starting.into_iter().chain(running) {
                        RunningInstanceRow { key: "{session.key:?}", session: session.clone(),
                            on_terminate: move |control| terminate.set(Some(control)),
                        }
                    }
                }
            }
        }
        if let Some(session) = target {
            ConfirmDialog {
                id: "terminate-instance-dialog", title_id: "terminate-instance-title",
                description_id: "terminate-instance-warning", title: "终止实例进程",
                description: "确定要强制终止《{session.name}》吗？未保存的游戏进度可能会丢失。",
                confirm_label: "终止进程",
                on_cancel: move |_| terminate.set(None),
                on_confirm: move |_| {
                    if let Some(control) = terminate.write().take() {
                        control.request(SessionCommand::Terminate);
                    }
                },
            }
        }
    }
}

#[component]
fn RunningInstanceRow(
    session: InstanceSession,
    on_terminate: EventHandler<SessionControl>,
) -> Element {
    let control = session.control;
    let stop = control.clone();
    rsx! {
        li { class: "running-instance-row",
            div { class: "running-instance-identity",
                strong { "{session.name}" }
                span { "{session.username}" }
            }
            p { class: "running-instance-memory", "已分配 {session.memory_mb} MB 内存" }
            match &session.state {
                InstanceSessionState::Starting(progress) => rsx! {
                    div { class: "running-instance-controls",
                        Progress { done: progress.done as u64, total: progress.total as u64, label: "实例启动进度",
                            announce: true,
                            "{progress.stage}"
                        }
                        Button { r#type: "button", class: "instance-stop",
                            onclick: move |_| control.request(SessionCommand::CancelLaunch),
                            Icon { name: "close" } "中断启动"
                        }
                    }
                },
                InstanceSessionState::Running { activity, frozen } => {
                    let (action, icon, label) = if *frozen {
                        (SessionCommand::Resume, "play", "恢复")
                    } else {
                        (SessionCommand::Freeze, "pause", "冻结")
                    };
                    rsx! {
                        div { class: "running-instance-controls",
                            p { class: "running-instance-activity",
                                if *frozen { span { "已冻结 · " } }
                                "{activity.summary()}"
                            }
                            if cfg!(windows) {
                                Button { r#type: "button", onclick: move |_| control.request(action),
                                    Icon { name: icon } "{label}"
                                }
                            }
                            Button { r#type: "button", class: "instance-stop",
                                onclick: move |_| on_terminate.call(stop.clone()),
                                Icon { name: "stop" } "终止"
                            }
                        }
                    }
                },
            }
        }
    }
}
