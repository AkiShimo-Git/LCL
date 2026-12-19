use dioxus::prelude::*;

use super::{App, Button, ButtonVariant, Icon, Page, ResourceKind, SearchInput};

#[component]
pub(super) fn CommandBar(mut app: App, #[props(default)] compact: bool) -> Element {
    rsx! {
        Button { variant: ButtonVariant::Plain, class: "command-trigger", r#type: "button",
            aria_haspopup: "dialog", aria_controls: "launcher-commands",
            "aria-keyshortcuts": "Control+k Meta+k",
            onmousedown: |event: MouseEvent| event.stop_propagation(),
            onclick: move |_| {
                app.account_open.set(false);
                document::eval("document.getElementById('launcher-commands')?.showModal()");
            },
            Icon { name: "search" }
            if compact { "搜索" kbd { "Ctrl K" } } else { "搜索页面与下载分类" }
        }
        dialog { id: "launcher-commands", class: "command-menu", aria_label: "快速导航",
            onmousedown: |event| event.stop_propagation(),
            onmounted: move |_| { document::eval(include_str!("../../assets/command-bar.js")); },
            SearchInput { placeholder: "搜索页面与下载分类", "aria-label": "快速导航" }
            div { class: "command-options",
                for page in Page::ALL.into_iter().chain([Page::Accounts]) {
                    Button { key: "{page.icon()}", variant: ButtonVariant::Plain, class: "picker-item",
                        onclick: move |_| app.navigate(page),
                        Icon { name: page.icon() } "{page.label()}"
                    }
                }
                for kind in ResourceKind::ALL {
                    Button { key: "{kind.label()}", variant: ButtonVariant::Plain, class: "picker-item",
                        onclick: move |_| app.switch_resource(kind),
                        Icon { name: "download" } "{kind.label()}" small { "下载中心" }
                    }
                }
                p { class: "catalog-message", role: "status", hidden: true, "没有匹配的结果" }
            }
        }
    }
}
