use super::{
    AccountTrigger, App, Button, ButtonVariant, CommandBar, DismissLayer, DownloadFloat, Page,
    SegmentOption, SegmentedControl, WindowControls,
};
use crate::personalization::{BackgroundSlot, WinUiMode, media};
use dioxus::{desktop::use_window, prelude::*};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Pane {
    #[default]
    Expanded,
    Collapsed,
    Compact,
    Overlay,
}

impl Pane {
    fn toggled(self) -> Self {
        match self {
            Self::Expanded => Self::Collapsed,
            Self::Collapsed => Self::Expanded,
            Self::Compact => Self::Overlay,
            Self::Overlay => Self::Compact,
        }
    }
}

#[component]
pub(super) fn Shell(mut app: App, page: Page, mut pane: Signal<Pane>) -> Element {
    let window = use_window();
    let expanded = matches!(pane(), Pane::Expanded | Pane::Overlay);
    let overlay = pane() == Pane::Overlay;
    let toggle_label = if expanded {
        "收起导航"
    } else {
        "展开导航"
    };
    rsx! {
        header { class: "topbar winui-titlebar",
            onmousedown: move |event| {
                if event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary) {
                    window.drag();
                }
            },
            div { class: "winui-title-start",
                Button { variant: ButtonVariant::Icon, class: "winui-back", r#type: "button",
                    disabled: !app.can_go_back(), aria_label: "返回", "data-tooltip": "返回",
                    onmousedown: |event: MouseEvent| event.stop_propagation(),
                    onclick: move |_| { app.go_back(); },
                    span { class: "winui-symbol", aria_hidden: true, "\u{e72b}" }
                }
                Button { variant: ButtonVariant::Icon, id: "winui-pane-toggle", r#type: "button",
                    aria_label: toggle_label, "data-tooltip": toggle_label,
                    aria_expanded: expanded, aria_controls: "winui-navigation",
                    onmousedown: |event: MouseEvent| event.stop_propagation(),
                    onclick: move |_| {
                        app.account_open.set(false);
                        let next = pane().toggled();
                        pane.set(next);
                    },
                    span { class: "winui-symbol", aria_hidden: true, "\u{e700}" }
                }
                div { class: "brand",
                    span { class: "brand-mark", aria_hidden: true }
                    "Light Craft Launcher"
                }
            }
            CommandBar { app }
            div { class: "header-actions",
                DownloadFloat { app }
                AccountTrigger { app }
                WindowControls {}
            }
        }
        if overlay {
            DismissLayer { class: "winui-dismiss", on_dismiss: move |_| pane.set(Pane::Compact) }
        }
        nav { id: "winui-navigation", class: "winui-pane", aria_label: "主导航",
            "data-expanded": expanded, "data-overlay": overlay,
            for (item, glyph) in [
                (Page::Home, "\u{e80f}"), (Page::Library, "\u{e71d}"),
                (Page::Download, "\u{e896}"), (Page::More, "\u{e74c}"),
                (Page::Accounts, "\u{e77b}"), (Page::Settings, "\u{e713}"),
            ] {
                Button { key: "{item.icon()}", variant: ButtonVariant::Plain, r#type: "button",
                    class: if item == page { "nav-button active" } else { "nav-button" },
                    aria_current: if item == page { "page" } else { "false" },
                    aria_label: item.label(), "data-tooltip": (!expanded).then(|| item.label()),
                    "data-page": item.icon(),
                    onclick: move |_| {
                        if overlay { pane.set(Pane::Compact); }
                        app.navigate(item);
                    },
                    span { class: "winui-symbol", aria_hidden: true, "{glyph}" }
                    if expanded { span { "{item.label()}" } }
                }
            }
        }
    }
}

#[component]
pub(super) fn LaunchBackground(mut app: App) -> Element {
    let backgrounds = app.backgrounds.read();
    rsx! {
        if let Some(image) = backgrounds.get(BackgroundSlot::WinUi) {
            img { class: "winui-wallpaper", alt: "", src: "{image.url}",
                onerror: move |_| app.backgrounds.write().set(BackgroundSlot::WinUi, None),
            }
        } else {
            StarryNight {}
        }
    }
}

#[component]
fn StarryNight() -> Element {
    let mut ready = use_signal(|| false);
    rsx! {
        div { class: "winui-starry", aria_hidden: true, inert: "",
            img { alt: "", src: media::local_url(media::STARRY_POSTER) }
            video {
                src: media::local_url(media::STARRY_VIDEO), preload: "none",
                muted: true, r#loop: true, playsinline: true, tabindex: "-1",
                "disablepictureinpicture": "", hidden: !ready(),
                onplaying: move |_| ready.set(true),
                onerror: move |_| ready.set(false),
            }
        }
    }
}

#[component]
pub(super) fn ColorMode(app: App) -> Element {
    let current = app.preferences.read().winui_mode;
    rsx! {
        div { class: "settings-row",
            div { class: "setting-copy", h2 { id: "winui-color-title", "颜色模式" } }
            SegmentedControl { aria_labelledby: "winui-color-title",
                for (mode, label) in [(WinUiMode::System, "跟随系统"), (WinUiMode::Light, "浅色"), (WinUiMode::Dark, "深色")] {
                    SegmentOption { key: "{mode.value()}", label, name: "winui-mode", value: mode.value(),
                        checked: current == mode,
                        onchange: move |_| {
                            let mut settings = app.preferences.peek().clone();
                            settings.winui_mode = mode;
                            app.save(settings, false);
                        },
                    }
                }
            }
        }
    }
}
