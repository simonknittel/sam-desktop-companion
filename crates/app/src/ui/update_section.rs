//! The section "Updates" of the tab "Einstellungen": the version of the
//! program, the button "Nach Updates suchen" and the result of the last
//! check

use gpui_kit::component::IconName;
use gpui_kit::{AnyElement, App, IntoElement, ParentElement as _};

use super::MainWindow;
use super::components::{ButtonKind, button, definition_row, secondary_text, section};
use crate::texts::{check_result_text, update_available_text};
use crate::updater::{CheckReason, Installation};

impl MainWindow {
    pub(super) fn render_update_section(&self, cx: &App) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let entity = self.updater.clone();
        let check_button = updater.looks_for_updates().then(|| {
            button(
                "check-for-updates",
                Some(IconName::RefreshCw),
                "Nach Updates suchen",
                ButtonKind::Muted,
                cx,
            )
            .disabled(updater.is_checking() || updater.installation() == Installation::Running)
            .on_click(move |_, _, cx| {
                entity.update(cx, |updater, cx| updater.check(CheckReason::Owner, cx));
            })
            .into_any_element()
        });

        let state: Option<AnyElement> = if !updater.looks_for_updates() {
            Some(secondary_text("Diese Version sucht nicht nach Updates.").into_any_element())
        } else if updater.is_checking() {
            Some(secondary_text("Suche nach Updates …").into_any_element())
        } else if let Some(offer) = updater.offer() {
            Some(secondary_text(update_available_text(offer.version)).into_any_element())
        } else {
            updater
                .check_result()
                .map(|result| secondary_text(check_result_text(result)).into_any_element())
        };

        section("Updates", check_button, false, cx)
            .child(definition_row("Version", env!("CARGO_PKG_VERSION"), cx))
            .children(state)
    }
}
