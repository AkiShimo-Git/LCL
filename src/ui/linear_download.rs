use super::{App, Button, ButtonVariant, Icon, PageTabs, ResourceKind};
use dioxus::prelude::*;

fn view_icon(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Game => "cube",
        ResourceKind::Mod => "settings",
        ResourceKind::Modpack => "layers",
        ResourceKind::DataPack => "file",
        ResourceKind::ResourcePack => "grid",
        ResourceKind::Shader => "monitor",
    }
}

#[component]
pub(super) fn Heading(app: App) -> Element {
    let active = (app.resource_kind)();
    let game = active == ResourceKind::Game;
    rsx! {
        header { class: "linear-download-views",
            h1 { "下载中心" }
            PageTabs { label: "下载分类",
                for kind in ResourceKind::ALL {
                    Button {
                        key: "{kind.label()}", variant: ButtonVariant::Plain, class: "page-tab",
                        r#type: "button", aria_pressed: active == kind,
                        onclick: move |_| app.switch_resource(kind),
                        Icon { name: view_icon(kind) } "{kind.label()}"
                    }
                }
            }
            span { class: "linear-download-source",
                if game { "Mojang · Java Edition" } else { "Modrinth" }
            }
        }
        div { class: "linear-download-columns", aria_hidden: true,
            if game {
                span { "发布日期" }
            } else {
                span { "兼容性" }
                span { "下载量" }
                span { "最近更新" }
            }
        }
    }
}
