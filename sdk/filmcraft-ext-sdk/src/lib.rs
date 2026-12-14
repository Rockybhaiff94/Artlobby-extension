//! Official Developer SDK for FilmCraft third-party extensions.
//!
//! Implement [`Extension`] and call [`serve_stdio`] from your extension binary's `main()`.

pub mod runtime;
pub mod ui;

pub use filmcraft_extension_api as api;
pub use runtime::{Extension, HostContext, SdkError, SdkResult, serve_stdio};
pub use ui::{
    badge, banner, button, checkbox, collapsible_group, color_picker, column, cue_review_list,
    divider, group, heading, log_view, multiline_input, muted, number_input, primary_button,
    progress, row, select, slider, tabs, text, text_input,
};
