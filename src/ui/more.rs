use base64::{Engine as _, engine::general_purpose::STANDARD};
use dioxus::prelude::*;

use super::{
    Icon,
    controls::{Button, ButtonVariant, Form, Label, PageHeading, PageTab, PageTabs, TextInput},
};
use crate::{
    app::{App, MorePage},
    game,
};

const QQ_GROUP_URL: &str = "https://qm.qq.com/q/9zZDCedjt6";
const GITHUB_URL: &str = "https://github.com/AkiShimo-Git/LCL";
const AUTHOR_GITHUB_URL: &str = "https://github.com/AkibaCat";

impl MorePage {
    fn label(self) -> &'static str {
        match self {
            Self::Tools => "工具",
            Self::About => "关于与鸣谢",
        }
    }
}

#[component]
pub(super) fn More(app: App) -> Element {
    let current = (app.more_page)();
    let subtitle = match current {
        MorePage::Tools => "文件下载、游戏实例目录与启动日志。",
        MorePage::About => "查看启动器版本、运行信息、作者和致谢项目。",
    };
    rsx! {
        style { {include_str!("../../assets/more.css")} }
        PageHeading { title: "更多", subtitle, class: "page-heading-with-tabs",
            PageTabs { label: "更多页面",
                for page in [MorePage::Tools, MorePage::About] {
                    PageTab { key: "{page.label()}", label: page.label(), selected: current == page,
                        onclick: move |_| app.show_more(page) }
                }
            }
        }
        match current {
            MorePage::Tools => rsx! { MoreTools { app } },
            MorePage::About => rsx! {
                div { class: "more-content more-about-page",
                    About { app }
                    Author { app }
                    Credits { app }
                }
            },
        }
    }
}

#[component]
fn MoreTools(app: App) -> Element {
    let root = app.paths.read().game.clone();
    let log = (app.last_log)();
    rsx! {
        section { class: "panel rows more-content", aria_label: "工具",
            FileDownloadTool { app }
            article { class: "row",
                div { class: "tile-icon", Icon { name: "folder" } }
                div { class: "row-text",
                    h2 { "游戏实例目录" }
                    p { "查看默认目录中的版本、游戏文件与存档。" }
                }
                Button { onclick: move |_| app.open_path(game::versions_dir(&root), true), "打开目录" }
            }
            article { class: "row",
                div { class: "tile-icon", Icon { name: "file" } }
                div { class: "row-text",
                    h2 { "最近一次启动日志" }
                    p { if log.is_some() { "查看游戏进程的输出。" } else { "启动游戏后即可查看。" } }
                }
                Button { disabled: log.is_none(),
                    onclick: move |_| {
                        if let Some(path) = log.clone() {
                            app.open_path(path, false);
                        }
                    },
                    "查看日志"
                }
            }
        }
    }
}

#[component]
fn FileDownloadTool(app: App) -> Element {
    let mut url = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let custom = app.preferences.read().file_download_directory.clone();
    let directory = custom
        .clone()
        .unwrap_or_else(|| app.paths.read().cache.join("Downloads"));
    let directory_label = directory.display().to_string();
    let window = dioxus::desktop::use_window();
    rsx! {
        Form { class: "file-download-tool", aria_label: "文件下载",
            onsubmit: move |event: FormEvent| {
                event.prevent_default();
                match app.download_file(&url()) {
                    Ok(()) => { url.set(String::new()); error.set(None); }
                    Err(detail) => error.set(Some(detail.to_string())),
                }
            },
            div { class: "file-download-heading",
                div { class: "tile-icon", Icon { name: "download" } }
                Label { r#for: "file-download-url", "文件下载" }
            }
            div { class: "file-download-input",
                TextInput { id: "file-download-url", value: "{url}", placeholder: "粘贴 HTTP 或 HTTPS 文件链接",
                    "spellcheck": "false",
                    aria_invalid: error().is_some(),
                    aria_describedby: error().is_some().then_some("file-download-error"),
                    oninput: move |event: FormEvent| { url.set(event.value()); error.set(None); },
                }
                Button { r#type: "submit", variant: ButtonVariant::Primary, disabled: url().trim().is_empty(),
                    Icon { name: "download" } "下载"
                }
            }
            if let Some(detail) = error() {
                p { class: "file-download-error", id: "file-download-error", role: "alert", "{detail}" }
            }
            div { class: "file-download-directory",
                span { class: "file-download-path", "data-tooltip": "{directory_label}", "{directory_label}" }
                Button { r#type: "button", variant: ButtonVariant::Icon,
                    aria_label: "打开下载目录", "data-tooltip": "打开下载目录",
                    onclick: { let directory = directory.clone(); move |_| app.open_path(directory.clone(), true) },
                    Icon { name: "folder" }
                }
                if custom.is_some() {
                    Button { r#type: "button", onclick: move |_| {
                            let mut settings = app.preferences.peek().clone();
                            settings.file_download_directory = None;
                            app.save(settings, false);
                        }, "恢复默认目录"
                    }
                }
                Button { r#type: "button", onclick: move |_| {
                        let window = window.clone();
                        let directory = directory.clone();
                        async move {
                            let mut dialog = rfd::AsyncFileDialog::new()
                                .set_title("选择文件下载目录").set_parent(&window.window);
                            if directory.is_dir() { dialog = dialog.set_directory(&directory); }
                            if let Some(folder) = dialog.pick_folder().await {
                                let mut settings = app.preferences.peek().clone();
                                settings.file_download_directory = Some(folder.path().to_owned());
                                app.save(settings, false);
                            }
                        }
                    }, "选择目录"
                }
            }
        }
    }
}

#[component]
fn About(app: App) -> Element {
    let directory = app.paths.read().data.clone();
    let target = std::env::consts::ARCH;
    let logo = STANDARD.encode(include_bytes!("../../assets/lcl-about-logo.svg"));
    rsx! {
        section { class: "panel more-about", aria_labelledby: "more-about-name",
            header { class: "more-about-brand",
                div { class: "more-brand-icon",
                    img { src: "data:image/svg+xml;base64,{logo}", alt: "" }
                }
                div {
                    h2 { id: "more-about-name", "Light Craft Launcher" }
                    p { "Minecraft Java 版启动器" }
                }
                div { class: "more-about-links",
                    AboutLink { app, label: "加入 QQ 群", url: QQ_GROUP_URL, icon: include_bytes!("../../assets/credits/qq.svg") }
                    AboutLink { app, label: "打开 GitHub 仓库", url: GITHUB_URL, icon: include_bytes!("../../assets/credits/github.svg") }
                }
            }
            div { class: "more-about-details",
                dl {
                    div { dt { "启动器版本" } dd { {crate::launcher_update::CURRENT_ID} } }
                    div { dt { "运行平台" } dd { "Windows · {target}" } }
                }
                Button { r#type: "button", onclick: move |_| app.open_path(directory.clone(), false),
                    Icon { name: "folder" } "打开启动器数据目录"
                }
            }
        }
    }
}

#[component]
fn AboutLink(app: App, label: &'static str, url: &'static str, icon: &'static [u8]) -> Element {
    let svg = STANDARD.encode(icon);
    rsx! {
        Button { r#type: "button", variant: ButtonVariant::Icon, class: "more-about-link",
            "aria-label": label, "data-tooltip": label, onclick: move |_| app.open_url(url.to_owned()),
            span { class: "more-about-link-icon", aria_hidden: true,
                style: "--about-link-icon: url(data:image/svg+xml;base64,{svg})" }
        }
    }
}

#[component]
fn Author(app: App) -> Element {
    let avatar = use_hook(|| STANDARD.encode(include_bytes!("../../assets/credits/akibacat.webp")));
    rsx! {
        section { class: "more-credits-section", aria_labelledby: "more-author-title",
            h2 { id: "more-author-title", "启动器作者" }
            div { class: "panel more-author",
                div { class: "row",
                    img { class: "more-author-avatar", src: "data:image/webp;base64,{avatar}", alt: "" }
                    div { class: "row-text", h3 { "AkibaCat" } }
                    AboutLink { app, label: "打开 AkibaCat 的 GitHub 主页", url: AUTHOR_GITHUB_URL,
                        icon: include_bytes!("../../assets/credits/github.svg") }
                }
            }
        }
    }
}

#[derive(PartialEq)]
struct Credit {
    name: &'static str,
    contribution: &'static str,
    icon: &'static [u8],
    url: &'static str,
}

const CREDITS: &[Credit] = &[
    Credit {
        name: "Plain Craft Launcher (PCL)",
        contribution: "游戏实例和资源管理的交互参考。",
        icon: include_bytes!("../../assets/credits/pcl.webp"),
        url: "https://github.com/Meloong-Git/PCL",
    },
    Credit {
        name: "CCBlueX LiquidLauncher",
        contribution: "Microsoft 账号登录流程的实现参考。",
        icon: include_bytes!("../../assets/credits/liquidlauncher.webp"),
        url: "https://github.com/CCBlueX/LiquidLauncher",
    },
    Credit {
        name: "Dioxus",
        contribution: "桌面界面与交互组件框架。",
        icon: include_bytes!("../../assets/credits/dioxus.webp"),
        url: "https://github.com/DioxusLabs/dioxus",
    },
    Credit {
        name: "minecraft-auth",
        contribution: "提供 Microsoft 账号与 Minecraft Java 版认证库。",
        icon: include_bytes!("../../assets/credits/minecraft-auth.webp"),
        url: "https://github.com/CCBlueX/minecraft-auth-rs",
    },
    Credit {
        name: "Modrinth",
        contribution: "为下载中心提供资源搜索和版本信息。",
        icon: include_bytes!("../../assets/credits/modrinth.webp"),
        url: "https://modrinth.com/",
    },
    Credit {
        name: "BMCLAPI",
        contribution: "提供游戏文件的下载镜像。",
        icon: include_bytes!("../../assets/credits/bmclapi.webp"),
        url: "https://bmclapidoc.bangbang93.com/",
    },
    Credit {
        name: "MC百科",
        contribution: "提供模组资料查询入口。",
        icon: include_bytes!("../../assets/credits/mcmod.webp"),
        url: "https://www.mcmod.cn/",
    },
];

#[component]
fn Credits(app: App) -> Element {
    rsx! {
        section { class: "more-credits-section", aria_labelledby: "more-credits-title",
            h2 { id: "more-credits-title", "鸣谢" }
            ul { class: "more-credits",
                for credit in CREDITS {
                    CreditItem { key: "{credit.name}", app, credit }
                }
            }
        }
    }
}

#[component]
fn CreditItem(app: App, credit: &'static Credit) -> Element {
    let image = use_hook(|| STANDARD.encode(credit.icon));
    rsx! {
        li {
            Button { r#type: "button", variant: ButtonVariant::Plain, class: "panel more-credit",
                onclick: move |_| app.open_url(credit.url.to_owned()),
                img { class: "more-credit-icon", src: "data:image/webp;base64,{image}", alt: "" }
                span { class: "more-credit-copy",
                    strong { "{credit.name}" }
                    small { "{credit.contribution}" }
                }
                Icon { name: "external" }
            }
        }
    }
}
