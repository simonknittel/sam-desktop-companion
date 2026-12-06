//! The link "Lizenzen" at the end of the tab "Einstellungen": it opens the
//! notices of the third-party licenses in the browser

use gpui_kit::base::v_flex;
use gpui_kit::{App, IntoElement, ParentElement as _, Styled as _, prelude::FluentBuilder as _};

use super::MainWindow;
use super::components::{link, note};
use crate::texts::NoteTone;
use crate::theme::SamColors;

impl MainWindow {
    pub(super) fn render_licenses_part(&self, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        let is_failed = self.companion.read(cx).is_third_party_licenses_failed();

        v_flex()
            .items_start()
            .gap_3()
            .border_t_1()
            .border_color(SamColors::subtle_border())
            .pt_4()
            .child(
                link("third-party-licenses", "Lizenzen", cx).on_activate(move |_, _, cx| {
                    entity.update(cx, |companion, cx| companion.open_third_party_licenses(cx));
                }),
            )
            .when(is_failed, |part| {
                part.child(note(
                    NoteTone::Error,
                    "Die Lizenzen konnten nicht geöffnet werden.",
                    cx,
                ))
            })
    }
}
