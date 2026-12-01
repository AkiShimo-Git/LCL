use dioxus::prelude::*;

use super::{Button, ButtonVariant, control_class};
use crate::ui::Icon;

#[component]
pub(in crate::ui) fn Select(
    class: Option<String>,
    summary: Option<String>,
    children: Element,
    onchange: EventHandler<FormEvent>,
    #[props(extends = GlobalAttributes, extends = select)] attributes: Vec<Attribute>,
) -> Element {
    rsx! {
        select {
            class: control_class("button secondary download-select", class),
            onchange, ..attributes,
            if let Some(summary) = summary {
                Button { variant: ButtonVariant::Plain, r#type: "button",
                    span { class: "picker-summary", "{summary}" }
                }
            }
            {children}
        }
    }
}

#[component]
pub(in crate::ui) fn SelectOption(
    children: Element,
    #[props(extends = GlobalAttributes, extends = option)] attributes: Vec<Attribute>,
) -> Element {
    rsx! { option { ..attributes, {children} } }
}

#[component]
pub(in crate::ui) fn PickerTrigger(
    label: &'static str,
    popup_id: &'static str,
    expanded: bool,
    id: Option<String>,
    labelledby: Option<String>,
    class: Option<String>,
    #[props(default)] variant: ButtonVariant,
    tooltip: Option<String>,
    onmousedown: Option<EventHandler<MouseEvent>>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    rsx! {
        Button {
            variant, class: control_class("picker-trigger", class), r#type: "button",
            id, aria_label: label, aria_labelledby: labelledby, aria_expanded: expanded,
            aria_controls: popup_id, "data-tooltip": tooltip, onmousedown, onclick,
            {children}
            span { class: "picker-indicator", aria_hidden: true, Icon { name: "chevron-down" } }
        }
    }
}

#[component]
pub(in crate::ui) fn PickerMenu(
    id: &'static str,
    label: &'static str,
    class: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        div { id, class: control_class("picker-menu", class), role: "group", aria_label: label, {children} }
    }
}

#[component]
pub(in crate::ui) fn PickerItem(
    class: Option<String>,
    selected: Option<bool>,
    #[props(default)] disabled: bool,
    tooltip: Option<String>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    rsx! {
        Button {
            variant: ButtonVariant::Plain,
            class: control_class("picker-item", class), r#type: "button",
            aria_pressed: selected, disabled, "data-tooltip": tooltip, onclick,
            {children}
        }
    }
}
