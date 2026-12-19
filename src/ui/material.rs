use dioxus::{desktop::use_window, prelude::*};

use crate::app::{App, Page};
use crate::personalization::{MaterialMode, MaterialPalette};

use super::{AccountTrigger, Button, ButtonVariant, DownloadFloat, Icon, WindowControls};

#[component]
pub(super) fn Shell(app: App, page: Page) -> Element {
    let drag = use_window();

    rsx! {
        header {
            class: "material-topbar",
            onmousedown: move |event| {
                if event.client_coordinates().y < 56.0
                    && event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary)
                {
                    drag.drag();
                }
            },
            div { class: "material-topbar-leading",
                span { class: "brand-mark", aria_hidden: true }
                h1 { class: "material-page-title", "Light Craft Launcher" }
            }
            div { class: "header-actions",
                ModeToggle { app }
                DownloadFloat { app }
                AccountTrigger { app }
                WindowControls {}
            }
        }
        nav { class: "material-navigation-rail", aria_label: "主导航",
            for item in Page::ALL {
                MaterialNavigationItem { app, item, active: item == page }
            }
        }
    }
}

#[component]
fn ModeToggle(app: App) -> Element {
    let dark = app.preferences.read().material_mode == MaterialMode::Dark;
    let label = if dark {
        "切换到浅色界面"
    } else {
        "切换到深色界面"
    };
    let icon = if dark { "sun" } else { "moon" };
    rsx! {
        Button {
            variant: ButtonVariant::Plain,
            class: "material-mode-toggle",
            r#type: "button",
            aria_label: label,
            aria_pressed: dark,
            "data-tooltip": label,
            onmousedown: move |event: MouseEvent| event.stop_propagation(),
            onclick: move |_| {
                let mut settings = app.preferences.peek().clone();
                settings.material_mode = settings.material_mode.toggle();
                app.save(settings, false);
            },
            Icon { name: icon }
        }
    }
}

#[component]
fn MaterialNavigationItem(app: App, item: Page, active: bool) -> Element {
    rsx! {
        Button {
            variant: ButtonVariant::Plain,
            class: if active { "material-nav-item active" } else { "material-nav-item" },
            r#type: "button",
            aria_label: item.label(),
            aria_current: if active { "page" } else { "false" },
            onclick: move |_| app.navigate(item),
            span { class: "material-nav-indicator",
                Icon { name: item.icon() }
            }
            span { class: "material-nav-label", "{item.label()}" }
        }
    }
}

#[component]
pub(super) fn PaletteSetting(app: App) -> Element {
    let current = app.preferences.read().material_palette;
    rsx! {
        div { class: "settings-row material-palette-setting",
            div { class: "setting-copy",
                h2 { id: "material-palette-title", "配色方案" }
            }
            div { class: "material-palette-options", role: "group", aria_labelledby: "material-palette-title",
                for (palette, label) in MaterialPalette::ALL {
                    Button {
                        key: "{palette.value()}",
                        variant: ButtonVariant::Plain,
                        class: "material-palette-option",
                        r#type: "button",
                        "data-md3-palette": palette.value(),
                        aria_label: label,
                        aria_pressed: current == palette,
                        onclick: move |_| {
                            let mut settings = app.preferences.peek().clone();
                            if settings.material_palette != palette {
                                settings.material_palette = palette;
                                app.save(settings, false);
                            }
                        },
                        span { class: "material-palette-preview", aria_hidden: true,
                            if current == palette { Icon { name: "check" } }
                        }
                        span { "{label}" }
                    }
                }
            }
        }
    }
}
