use dioxus::prelude::*;
use std::time::Duration;

use crate::app::StartupAnimation;

const STYLES: &str = include_str!("../assets/splash/splash.css");
const ANIMATION: &str = include_str!("../assets/splash/animation.js");
const WORDMARK_FONT: &[u8] = include_bytes!("../assets/splash/MinecraftTen-VGORe.ttf");

#[component]
pub fn Splash(ready: bool, animation: StartupAnimation, on_done: EventHandler<()>) -> Element {
    let mut intro_finished = use_signal(|| false);
    let mut fallback = use_signal(|| false);
    let exiting = ready && fallback();
    let waiting = intro_finished() && !ready;
    rsx! {
        style { {STYLES} }
        div {
            id: "lcl-splash",
            class: if exiting { "lcl-splash-exiting" } else { "" },
            "data-animation": animation.value(),
            "data-ready": ready,
            "data-waiting": waiting,
            role: "status",
            aria_label: "正在加载 Light Craft Launcher",
            onmounted: move |_| async move {
                let mut animation = document::eval(ANIMATION);
                let played = animation.send(WORDMARK_FONT).is_ok()
                    && matches!(tokio::time::timeout(Duration::from_secs(8), animation.recv::<bool>()).await, Ok(Ok(true)));
                intro_finished.set(true);
                if played && matches!(animation.join::<bool>().await, Ok(true)) {
                    on_done.call(());
                } else {
                    fallback.set(true);
                }
            },
            onanimationend: move |event| {
                if event.animation_name() == "lcl-splash-exit" {
                    on_done.call(());
                }
            },
            canvas { aria_hidden: "true" }
            p { class: "lcl-splash-status", "aria-hidden": !waiting,
                span { class: "lcl-splash-spinner", "aria-hidden": true }
                "启动器数据准备中..."
            }
        }
    }
}
