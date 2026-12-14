//! Fluent builders for declarative native FilmCraft UI trees.

use filmcraft_extension_api::{CueReviewItem, SelectOption, StatusTone, TabItem, UiNode};

pub fn column(children: Vec<UiNode>) -> UiNode {
    UiNode::Column { children }
}

pub fn row(children: Vec<UiNode>) -> UiNode {
    UiNode::Row { children }
}

pub fn group(title: impl Into<String>, children: Vec<UiNode>) -> UiNode {
    UiNode::Group { title: title.into(), collapsible: false, open: true, children }
}

pub fn collapsible_group(title: impl Into<String>, open: bool, children: Vec<UiNode>) -> UiNode {
    UiNode::Group { title: title.into(), collapsible: true, open, children }
}

pub fn tabs(id: impl Into<String>, active: usize, items: Vec<(&str, &str)>, children: Vec<UiNode>) -> UiNode {
    UiNode::Tabs {
        id: id.into(),
        active,
        tabs: items.into_iter().map(|(tid, label)| TabItem { id: tid.into(), label: label.into() }).collect(),
        children,
    }
}

pub fn heading(t: impl Into<String>) -> UiNode {
    UiNode::Heading { text: t.into() }
}

pub fn text(t: impl Into<String>) -> UiNode {
    UiNode::Text { text: t.into(), muted: false, monospace: false }
}

pub fn muted(t: impl Into<String>) -> UiNode {
    UiNode::Text { text: t.into(), muted: true, monospace: false }
}

pub fn divider() -> UiNode {
    UiNode::Divider
}

pub fn banner(tone: StatusTone, title: impl Into<String>) -> UiNode {
    UiNode::StatusBanner { tone, title: title.into(), detail: String::new() }
}

pub fn badge(tone: StatusTone, t: impl Into<String>) -> UiNode {
    UiNode::Badge { text: t.into(), tone }
}

pub fn button(id: impl Into<String>, label: impl Into<String>, enabled: bool) -> UiNode {
    UiNode::Button { id: id.into(), label: label.into(), primary: false, enabled, tooltip: None }
}

pub fn primary_button(id: impl Into<String>, label: impl Into<String>, enabled: bool) -> UiNode {
    UiNode::Button { id: id.into(), label: label.into(), primary: true, enabled, tooltip: None }
}

pub fn checkbox(id: impl Into<String>, label: impl Into<String>, checked: bool) -> UiNode {
    UiNode::Checkbox { id: id.into(), label: label.into(), checked, enabled: true }
}

pub fn select(id: impl Into<String>, label: impl Into<String>, value: impl Into<String>, options: Vec<SelectOption>) -> UiNode {
    UiNode::Select { id: id.into(), label: label.into(), value: value.into(), options, enabled: true }
}

pub fn text_input(id: impl Into<String>, label: impl Into<String>, value: impl Into<String>, placeholder: impl Into<String>) -> UiNode {
    UiNode::TextInput { id: id.into(), label: label.into(), value: value.into(), placeholder: placeholder.into(), multiline: false, enabled: true }
}

pub fn multiline_input(id: impl Into<String>, label: impl Into<String>, value: impl Into<String>, placeholder: impl Into<String>) -> UiNode {
    UiNode::TextInput { id: id.into(), label: label.into(), value: value.into(), placeholder: placeholder.into(), multiline: true, enabled: true }
}

pub fn number_input(id: impl Into<String>, label: impl Into<String>, value: f64, min: f64, max: f64, step: f64) -> UiNode {
    UiNode::NumberInput { id: id.into(), label: label.into(), value, min, max, step, decimals: 1, unit: String::new(), enabled: true }
}

pub fn slider(id: impl Into<String>, label: impl Into<String>, value: f64, min: f64, max: f64, suffix: impl Into<String>) -> UiNode {
    UiNode::Slider { id: id.into(), label: label.into(), value, min, max, step: 0.0, unit: suffix.into(), enabled: true }
}

pub fn color_picker(id: impl Into<String>, label: impl Into<String>, rgba: [u8; 4]) -> UiNode {
    UiNode::ColorPicker { id: id.into(), label: label.into(), rgba, enabled: true }
}

pub fn progress(fraction: f32, label: impl Into<String>) -> UiNode {
    UiNode::ProgressBar { fraction, label: label.into(), indeterminate: false }
}

pub fn cue_review_list(id: impl Into<String>, cues: Vec<CueReviewItem>, selected_index: Option<usize>, editable: bool) -> UiNode {
    UiNode::CueReviewList { id: id.into(), cues, selected_index, editable }
}

pub fn log_view(id: impl Into<String>, lines: Vec<String>) -> UiNode {
    UiNode::LogView { id: id.into(), lines }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_extension_api::UiTree;

    #[test]
    fn builds_and_roundtrips_ui_tree() {
        let tree = UiTree::new(vec![
            heading("Caption Gen"),
            banner(StatusTone::Neutral, "Ready"),
            tabs(
                "tabs",
                0,
                vec![("gen", "Generate"), ("rev", "Review")],
                vec![
                    select("lang", "Language", "hinglish", vec![SelectOption::new("hinglish", "Hinglish")]),
                    slider("size", "Font Size", 42.0, 14.0, 96.0, " px"),
                    color_picker("hl", "Highlight", [255, 224, 64, 255]),
                    primary_button("go", "Generate Captions", true),
                ],
            ),
            cue_review_list(
                "cues",
                vec![CueReviewItem { index: 0, start_seconds: 1.0, end_seconds: 2.5, text: "Hello".into(), speaker: None }],
                Some(0),
                true,
            ),
            log_view("logs", vec!["ok".into()]),
        ]);
        let json = serde_json::to_string(&tree).unwrap();
        let parsed: UiTree = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.root.len(), 5);
    }
}
