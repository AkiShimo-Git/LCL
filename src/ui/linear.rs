use super::{
    AccountTrigger, App, Button, ButtonVariant, CommandBar, DownloadFloat, Icon, IconButton,
    InstanceKey, LibrarySource, Page, WindowControls, game, instance_title,
};
use dioxus::{desktop::use_window, prelude::*};

#[component]
pub(super) fn Shell(app: App, page: Page) -> Element {
    let window = use_window();
    rsx! {
        header { class: "topbar linear-titlebar",
            onmousedown: move |event| {
                if event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary) {
                    window.drag();
                }
            },
            div { class: "brand",
                span { class: "brand-mark", aria_hidden: true }
                span { "Light Craft Launcher" }
            }
            div { class: "linear-history",
                IconButton { icon: "chevron-left", label: "后退", disabled: !app.can_go_back(),
                    onmousedown: |e: MouseEvent| e.stop_propagation(), onclick: move |_| { app.go_back(); } }
                IconButton { icon: "chevron-right", label: "前进", disabled: !app.can_go_forward(),
                    onmousedown: |e: MouseEvent| e.stop_propagation(), onclick: move |_| { app.go_forward(); } }
                span { class: "linear-location", Icon { name: page.icon() } "{page.label()}" }
            }
            div { class: "header-actions",
                DownloadFloat { app }
                WindowControls {}
            }
        }
        aside { class: "linear-sidebar",
            CommandBar { app, compact: true }
            nav { aria_label: "主导航",
                for (title, items) in [
                    ("工作区", [Page::Home, Page::Library, Page::Download]),
                    ("启动器", [Page::Accounts, Page::Settings, Page::More]),
                ] {
                    div { class: "linear-nav-group", key: "{title}",
                        h2 { "{title}" }
                        for item in items {
                            Button { key: "{item.icon()}", variant: ButtonVariant::Plain,
                                class: if item == page { "nav-button active" } else { "nav-button" },
                                aria_current: if item == page { "page" } else { "false" },
                                aria_label: item.label(), "data-tooltip": item.label(),
                                onclick: move |_| app.navigate(item),
                                Icon { name: item.icon() } span { "{item.label()}" }
                            }
                        }
                    }
                }
            }
            AccountTrigger { app }
        }
    }
}

pub(super) fn instances(
    app: App,
    source: Option<&LibrarySource>,
    versions: &[game::Instance],
    selected: Option<&str>,
) -> Element {
    rsx! {
        section { class: "linear-instances", aria_label: "快速选择实例",
            header {
                h2 { "已安装" } span { "{versions.len()}" }
                Button { variant: ButtonVariant::Plain, onclick: move |_| app.navigate(Page::Library),
                    "管理实例" Icon { name: "chevron-right" }
                }
            }
            if versions.is_empty() {
                p { class: "catalog-message", "当前目录没有已安装的游戏实例。" }
            } else if let Some(source) = source {
                for version in versions {
                    {
                        let key = InstanceKey { source: source.clone(), id: version.id.clone() };
                        let title = version.name.clone().unwrap_or_else(|| format!("Minecraft {}", version.game_version));
                        let favorite = app.preferences.read().is_favorite(&key);
                        let active = selected == Some(version.id.as_str());
                        rsx! {
                            Button { key: "{version.id}", class: "linear-instance", variant: ButtonVariant::Plain,
                                aria_pressed: active, "data-tooltip": instance_title(version),
                                onclick: move |_| app.select(key.clone()),
                                span { class: "linear-instance-state", aria_hidden: true, if active { Icon { name: "check" } } }
                                strong { "{title}" }
                                if favorite { Icon { name: "heart" } }
                                span { class: "linear-instance-loader", "{version.loader.label()}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
