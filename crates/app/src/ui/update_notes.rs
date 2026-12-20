//! The notes of the updates above the onboarding and the tabs: the new
//! version after an update, the offer, the installation and its error. The
//! note of the close reason "update necessary" of the relay gets the buttons
//! of the offer, and then the offer has no note of its own.

use companion_core::update::{AvailableUpdate, DOWNLOAD_PAGE_URL};
use gpui_kit::component::IconName;
use gpui_kit::{AnyElement, App, Entity, IntoElement as _};

use super::MainWindow;
use super::components::{ButtonKind, button, note, note_with_actions};
use crate::texts::{
    INSTALLATION_FAILED_TEXT, NoteTone, update_available_text, update_installation_text,
    updated_text,
};
use crate::updater::{Installation, Updater};

/// "Jetzt aktualisieren", or the download page when the program cannot
/// replace its file
fn update_button(updater: &Entity<Updater>, cx: &App) -> AnyElement {
    if updater.read(cx).can_install() {
        let updater = updater.clone();
        button(
            "install-update",
            None,
            "Jetzt aktualisieren",
            ButtonKind::Primary,
            cx,
        )
        .on_click(move |_, _, cx| updater.update(cx, |updater, cx| updater.install(cx)))
        .into_any_element()
    } else {
        button(
            "download-update",
            Some(IconName::ExternalLink),
            "Herunterladen",
            ButtonKind::Primary,
            cx,
        )
        .on_click(|_, _, cx| cx.open_url(DOWNLOAD_PAGE_URL))
        .into_any_element()
    }
}

fn release_notes_button(offer: &AvailableUpdate, cx: &App) -> AnyElement {
    let notes_url = offer.notes_url.to_string();
    button(
        "release-notes",
        Some(IconName::ExternalLink),
        "Was ist neu?",
        ButtonKind::Secondary,
        cx,
    )
    .on_click(move |_, _, cx| cx.open_url(&notes_url))
    .into_any_element()
}

fn download_page_button(cx: &App) -> AnyElement {
    button(
        "download-page",
        Some(IconName::ExternalLink),
        "Zur Download-Seite",
        ButtonKind::Secondary,
        cx,
    )
    .on_click(|_, _, cx| cx.open_url(DOWNLOAD_PAGE_URL))
    .into_any_element()
}

fn offer_buttons(updater: &Entity<Updater>, offer: &AvailableUpdate, cx: &App) -> Vec<AnyElement> {
    vec![update_button(updater, cx), release_notes_button(offer, cx)]
}

impl MainWindow {
    /// The note of the close reason "update necessary" shows the buttons of
    /// the offer
    fn is_offer_in_update_necessary_note(&self, cx: &App) -> bool {
        let companion = self.companion.read(cx);
        let updater = self.updater.read(cx);
        companion.is_set_up()
            && companion.is_update_necessary()
            && updater.offer().is_some()
            && updater.installation() == Installation::Idle
    }

    pub(super) fn render_update_notes(&self, cx: &App) -> Vec<AnyElement> {
        let updater = self.updater.read(cx);
        let mut notes = Vec::new();
        if updater.is_updated() {
            notes.push(note(NoteTone::Success, updated_text(), cx).into_any_element());
        }
        let Some(offer) = updater.offer() else {
            return notes;
        };
        let offer_note = match updater.installation() {
            Installation::Idle if self.is_offer_in_update_necessary_note(cx) => None,
            Installation::Idle => Some(note_with_actions(
                NoteTone::Info,
                update_available_text(offer.version),
                offer_buttons(&self.updater, offer, cx),
                cx,
            )),
            Installation::Running => Some(note(
                NoteTone::Info,
                update_installation_text(offer.version),
                cx,
            )),
            Installation::Failed => Some(note_with_actions(
                NoteTone::Error,
                INSTALLATION_FAILED_TEXT,
                vec![download_page_button(cx)],
                cx,
            )),
        };
        notes.extend(offer_note.map(|note| note.into_any_element()));
        notes
    }

    /// The note of the close reason "update necessary" with the buttons of
    /// the offer. Without an offer, the download page.
    pub(super) fn render_update_necessary_note(
        &self,
        tone: NoteTone,
        text: &'static str,
        cx: &App,
    ) -> AnyElement {
        let actions = match self.updater.read(cx).offer() {
            None => vec![download_page_button(cx)],
            Some(offer) if self.is_offer_in_update_necessary_note(cx) => {
                offer_buttons(&self.updater, offer, cx)
            }
            Some(_) => Vec::new(),
        };
        note_with_actions(tone, text, actions, cx).into_any_element()
    }
}
