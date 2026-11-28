//! The notes about the state of the program above the tabs, thus each tab
//! shows them: a problem of the preparation of the runtime, the reason of a
//! close or a refusal of the relay, a problem of the runtime, and settings
//! that were not saved

use companion_core::runtime::RuntimeProblem;
use gpui_kit::{AnyElement, App, IntoElement as _};

use super::MainWindow;
use super::components::note;
use crate::texts::{
    NoteTone, SETTINGS_NOT_SAVED_TEXT, close_reason_note, preparation_problem_text,
    runtime_problem_text, shown_close_reason,
};

impl MainWindow {
    pub(super) fn render_status_notes(&self, cx: &App) -> Vec<AnyElement> {
        let companion = self.companion.read(cx);
        let mut notes = Vec::new();
        if let Some(problem) = companion.preparation_problem() {
            notes.push(
                note(NoteTone::Error, preparation_problem_text(problem), cx).into_any_element(),
            );
        }
        if let Some(snapshot) = companion.snapshot() {
            if let Some(reason) = shown_close_reason(&snapshot.channel) {
                let (tone, text) = close_reason_note(reason);
                notes.push(note(tone, text, cx).into_any_element());
            }
            // The onboarding asks for a missing folder
            if let Some(problem) = snapshot
                .problem
                .filter(|problem| *problem != RuntimeProblem::NoInstallationFolder)
            {
                notes.push(
                    note(NoteTone::Error, runtime_problem_text(problem), cx).into_any_element(),
                );
            }
        }
        if companion.is_settings_save_failed() {
            notes.push(note(NoteTone::Error, SETTINGS_NOT_SAVED_TEXT, cx).into_any_element());
        }
        notes
    }
}
