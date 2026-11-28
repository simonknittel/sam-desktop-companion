//! The tab "Einstellungen": the installation folder of Star Citizen, the
//! start with the operating system and the run in the tray

use gpui_kit::base::v_flex;
use gpui_kit::component::IconName;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _,
};

use super::MainWindow;
use super::components::{
    ButtonKind, button, note, secondary_text, section, switch_row, truncated_text,
};
use crate::companion::Companion;
use crate::texts::{
    INSTALLATION_FOLDER_HINT_TEXT, NoteTone, SETTINGS_NOT_SAVED_TEXT,
    folder_selection_problem_text, folder_text,
};
use crate::theme::SamColors;

impl MainWindow {
    pub(super) fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let companion = self.companion.read(cx);
        v_flex()
            .gap_4()
            .child(self.render_folder_section(companion, cx))
            .child(self.render_system_section(companion, cx))
            .when(companion.is_settings_save_failed(), |tab| {
                tab.child(note(NoteTone::Error, SETTINGS_NOT_SAVED_TEXT, cx))
            })
            .into_any_element()
    }

    fn render_folder_section(&self, companion: &Companion, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        let change = button(
            "change-installation-folder",
            Some(IconName::FolderOpen),
            "Ordner ändern",
            ButtonKind::Muted,
            cx,
        )
        .on_click(move |_, _, cx| {
            entity.update(cx, |companion, cx| companion.select_installation_folder(cx));
        })
        .into_any_element();

        section("Star-Citizen-Ordner", Some(change), true, cx)
            .child(
                div()
                    .flex()
                    .text_sm()
                    .text_color(SamColors::secondary_text())
                    .child(truncated_text(
                        "installation-folder",
                        folder_text(companion.installation_folder()).into(),
                    )),
            )
            .child(secondary_text(INSTALLATION_FOLDER_HINT_TEXT))
            .children(
                companion.folder_selection_problem().map(|problem| {
                    note(NoteTone::Error, folder_selection_problem_text(problem), cx)
                }),
            )
    }

    fn render_system_section(&self, companion: &Companion, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        let tray_entity = self.companion.clone();
        let starts_with_system = companion.starts_with_system();
        let keeps_running_in_tray = companion.keeps_running_in_tray();
        let tray_hint = match (self.has_tray, keeps_running_in_tray) {
            (true, true) => {
                "Wenn du dieses Fenster schließt, läuft der SAM Desktop Companion im Infobereich der Taskleiste weiter. Über sein Symbol dort öffnest du das Fenster wieder oder beendest den SAM Desktop Companion."
            }
            (true, false) => {
                "Wenn du dieses Fenster schließt, beendet sich der SAM Desktop Companion."
            }
            (false, _) => {
                "Dieses System zeigt kein Symbol im Infobereich der Taskleiste. Wenn du dieses Fenster schließt, beendet sich der SAM Desktop Companion."
            }
        };

        section("System", None, false, cx)
            .child(
                switch_row(
                    "starts-with-system",
                    "Mit dem System starten".into(),
                    starts_with_system,
                    false,
                    cx,
                )
                .on_change(move |is_on, _, _, cx| {
                    entity.update(cx, |companion, cx| {
                        companion.set_starts_with_system(is_on, cx);
                    });
                }),
            )
            .when(self.has_tray, |section| {
                section.child(
                    switch_row(
                        "keeps-running-in-tray",
                        "Beim Schließen im Infobereich weiterlaufen".into(),
                        keeps_running_in_tray,
                        false,
                        cx,
                    )
                    .on_change(move |is_on, _, _, cx| {
                        tray_entity.update(cx, |companion, cx| {
                            companion.set_keeps_running_in_tray(is_on, cx);
                        });
                    }),
                )
            })
            .when(companion.is_autostart_failed(), |section| {
                section.child(note(
                    NoteTone::Error,
                    "Der Start mit dem System konnte nicht eingerichtet werden.",
                    cx,
                ))
            })
            .child(secondary_text(tray_hint))
    }
}
