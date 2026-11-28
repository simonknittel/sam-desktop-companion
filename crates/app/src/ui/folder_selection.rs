//! The change of the Star Citizen folder, in the tab "Einstellungen", in the
//! tab "Game Logs" and in the onboarding

use gpui_kit::base::Button;
use gpui_kit::component::IconName;
use gpui_kit::{AnyElement, App, IntoElement as _};

use super::MainWindow;
use super::components::{ButtonKind, button, note};
use crate::texts::{NoteTone, folder_selection_problem_text};

impl MainWindow {
    /// Opens the folder dialog
    pub(super) fn render_change_folder_button(&self, cx: &App) -> Button {
        let entity = self.companion.clone();
        button(
            "change-installation-folder",
            Some(IconName::FolderOpen),
            "Ordner ändern",
            ButtonKind::Muted,
            cx,
        )
        .on_click(move |_, _, cx| {
            entity.update(cx, |companion, cx| companion.select_installation_folder(cx));
        })
    }

    /// Why the last selection did not change the folder
    pub(super) fn render_folder_selection_note(&self, cx: &App) -> Option<AnyElement> {
        self.companion
            .read(cx)
            .folder_selection_problem()
            .map(|problem| {
                note(NoteTone::Error, folder_selection_problem_text(problem), cx).into_any_element()
            })
    }
}
