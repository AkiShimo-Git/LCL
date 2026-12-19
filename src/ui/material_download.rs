use dioxus::prelude::*;

use super::{App, Button, ButtonVariant, Icon, ResourceKind};

#[component]
pub(super) fn Heading(app: App) -> Element {
    let active = (app.resource_kind)();
    rsx! {
        header { class: "material-download-heading",
            h1 { "下载中心" }
            span { class: "material-download-source",
                if active == ResourceKind::Game { "Minecraft Java Edition" } else { "Modrinth" }
            }
        }
        nav { class: "material-download-categories", aria_label: "下载分类",
            for kind in ResourceKind::ALL {
                Button {
                    key: "{kind.label()}",
                    variant: ButtonVariant::Plain,
                    class: "material-download-category",
                    r#type: "button",
                    aria_pressed: active == kind,
                    onclick: move |_| app.switch_resource(kind),
                    Icon { name: match kind {
                        ResourceKind::Game => "cube",
                        ResourceKind::Mod => "settings",
                        ResourceKind::Modpack => "layers",
                        ResourceKind::DataPack => "file",
                        ResourceKind::ResourcePack => "grid",
                        ResourceKind::Shader => "monitor",
                    } }
                    span { "{kind.label()}" }
                }
            }
        }
    }
}
