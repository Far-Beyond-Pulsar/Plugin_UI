//! The rows of the Issues panels: what the validators found, with its repairs,
//! as [`ui_asset_editor::issue`] draws them.

use gpui::*;
use ui_common::chrome;

use crate::model::{Issue, Severity};

/// How the editor draws a finding of this severity.
fn drawn_as(severity: Severity) -> chrome::Severity {
    match severity {
        Severity::Info => chrome::Severity::Info,
        Severity::Warning => chrome::Severity::Warning,
        Severity::Error => chrome::Severity::Error,
    }
}

/// One validation finding, with a button for each way to repair it.
/// `on_fix` is called with the chosen repair.
pub fn issue_row<F: Clone + 'static>(
    id: impl Into<SharedString>,
    issue: &Issue<F>,
    fixes: Vec<(String, F)>,
    on_fix: impl Fn(F, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let subject = match &issue.subject_text {
        Some(text) => crate::editor::state::said(text),
        None => issue.subject.clone(),
    };
    ui_asset_editor::issue::issue_row(
        id,
        drawn_as(issue.severity),
        subject,
        crate::editor::state::said(&issue.text),
        fixes,
        on_fix,
        cx,
    )
}
