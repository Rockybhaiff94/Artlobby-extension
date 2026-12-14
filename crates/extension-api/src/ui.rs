//! Declarative native UI schema rendered by FilmCraft using its own theme and widgets.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusTone {
    #[default]
    Neutral,
    Good,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

impl SelectOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self { value: value.into(), label: label.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabItem {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueReviewItem {
    pub index: usize,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CueItemAction {
    Select,
    Seek,
    Split,
    MergeNext,
    Delete,
    Regenerate,
}

/// Complete declarative UI tree for an extension panel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTree {
    pub root: Vec<UiNode>,
}

impl UiTree {
    pub fn new(root: Vec<UiNode>) -> Self {
        Self { root }
    }
}

/// Declarative widget nodes rendered natively by FilmCraft's UI layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiNode {
    Column {
        children: Vec<UiNode>,
    },
    Row {
        children: Vec<UiNode>,
    },
    Group {
        title: String,
        #[serde(default)]
        collapsible: bool,
        #[serde(default = "default_true")]
        open: bool,
        children: Vec<UiNode>,
    },
    Tabs {
        id: String,
        active: usize,
        tabs: Vec<TabItem>,
        children: Vec<UiNode>,
    },
    Heading {
        text: String,
    },
    Text {
        text: String,
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        monospace: bool,
    },
    Divider,
    StatusBanner {
        tone: StatusTone,
        title: String,
        #[serde(default)]
        detail: String,
    },
    Badge {
        text: String,
        tone: StatusTone,
    },
    Button {
        id: String,
        label: String,
        #[serde(default)]
        primary: bool,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tooltip: Option<String>,
    },
    Checkbox {
        id: String,
        label: String,
        checked: bool,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Select {
        id: String,
        label: String,
        value: String,
        options: Vec<SelectOption>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    TextInput {
        id: String,
        label: String,
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        multiline: bool,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    NumberInput {
        id: String,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        #[serde(default = "default_decimals")]
        decimals: usize,
        #[serde(default)]
        unit: String,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Slider {
        id: String,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        #[serde(default)]
        unit: String,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    ColorPicker {
        id: String,
        label: String,
        rgba: [u8; 4],
        #[serde(default = "default_true")]
        enabled: bool,
    },
    ProgressBar {
        fraction: f32,
        label: String,
        #[serde(default)]
        indeterminate: bool,
    },
    CueReviewList {
        id: String,
        cues: Vec<CueReviewItem>,
        #[serde(default)]
        selected_index: Option<usize>,
        #[serde(default = "default_true")]
        editable: bool,
    },
    LogView {
        id: String,
        lines: Vec<String>,
    },
}

fn default_true() -> bool {
    true
}

fn default_decimals() -> usize {
    1
}

/// Interactive event sent from FilmCraft's UI to the extension when a user interacts with its panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiEvent {
    ButtonClicked {
        id: String,
    },
    ValueChanged {
        id: String,
        value: Value,
    },
    TabSelected {
        id: String,
        index: usize,
    },
    CueTextEdited {
        id: String,
        index: usize,
        text: String,
    },
    CueTimingEdited {
        id: String,
        index: usize,
        start_seconds: f64,
        end_seconds: f64,
    },
    CueAction {
        id: String,
        index: usize,
        action: CueItemAction,
    },
}
