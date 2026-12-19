use super::{App, Button, ButtonVariant, PageHeading, PageTabs, ResourceKind};
use dioxus::prelude::*;

fn category_icon(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Game => "\u{e7fc}",
        ResourceKind::Mod => "\u{ea86}",
        ResourceKind::Modpack => "\u{e7b8}",
        ResourceKind::DataPack => "\u{e81e}",
        ResourceKind::ResourcePack => "\u{e7c5}",
        ResourceKind::Shader => "\u{e793}",
    }
}

#[component]
pub(super) fn Heading(app: App) -> Element {
    let active = (app.resource_kind)();
    rsx! {
        PageHeading { title: "下载中心", class: "winui-download-heading" }
        PageTabs { label: "下载分类", class: "winui-download-nav",
            for (source, game) in [("Mojang", true), ("Modrinth", false)] {
                div { key: "{source}", role: "group", aria_label: source,
                    h2 { "{source}" }
                    for kind in ResourceKind::ALL.into_iter().filter(|kind| (*kind == ResourceKind::Game) == game) {
                        Button { key: "{kind.label()}", variant: ButtonVariant::Plain,
                            class: "page-tab", r#type: "button", aria_pressed: active == kind,
                            onclick: move |_| app.switch_resource(kind),
                            span { class: "winui-symbol", aria_hidden: true, "data-glyph": category_icon(kind) }
                            "{kind.label()}"
                        }
                    }
                }
            }
        }
    }
}
