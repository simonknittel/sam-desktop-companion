//! The tab "Connectors": one sub-tab for each connector. The sub-tab "Game
//! Logs" has the parts of the sub-tab "Browser" of the sharing popover
//! (`LogFileConnectorControl`, `LogFileConnectorGuide`,
//! `LogEntryTypeSettings`).

use companion_core::runtime::{
    GrpcConnectorSnapshot, InstallationFolderState, LogEntryTypeCategory, RuntimeSnapshot,
    RuntimeStatus,
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Context, ElementId, FontWeight, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};

use super::components::{LinkedText, note, secondary_text, summary_text, switch_row};
use super::{ConnectorTab, MainWindow, Part};
use crate::companion::Companion;
use crate::texts::{NoteTone, grpc_connection_problem_text, log_entry_type_count_text};
use crate::theme::SamColors;

/// `text` is a text or a [`LinkedText`]
fn guide_topic(title: &str, text: impl IntoElement) -> AnyElement {
    v_flex()
        .gap_1()
        .text_sm()
        .child(div().font_weight(FontWeight::BOLD).child(title.to_owned()))
        .child(div().text_color(SamColors::secondary_text()).child(text))
        .into_any_element()
}

impl MainWindow {
    /// The topics of the guide of the game logs tab. Their links show a part
    /// of the tab. `has_older_entries`: the tab shows the part of the older
    /// entries.
    fn game_logs_guide_topics(
        &self,
        has_older_entries: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        /// The parts of the links, in the order of the links
        const UPLOAD_LINKED_PARTS: [Part; 2] = [Part::Types, Part::OlderEntries];

        let upload = LinkedText::new("game-logs-guide-upload")
            .text("Es werden nur Einträge der Typen hochgeladen, die du unter ")
            .link("Typen hochladen")
            .text(" auswählst. Ältere Einträge kannst du unter ");
        let upload = if has_older_entries {
            upload.link("Ältere Game Logs hochladen")
        } else {
            upload.text("„Ältere Game Logs hochladen“")
        };
        let view = cx.weak_entity();
        let upload = upload
            .text(" nachträglich hochladen.")
            .on_click(move |index, window, cx| {
                if let Some(&part) = UPLOAD_LINKED_PARTS.get(index) {
                    let _ = view.update(cx, |view, cx| view.show_part(part, window, cx));
                }
            });

        vec![
            guide_topic(
                "Ordner",
                "Der Connector liest den Star-Citizen-Ordner, zum Beispiel …\\Roberts Space Industries\\StarCitizen, mit allen Environments darin, zum Beispiel LIVE und PTU. In jedem Environment liegen die Datei Game.log und der Ordner logbackups.",
            ),
            guide_topic("Upload", upload),
        ]
    }

    /// The topics of the guide of the tab of Game Telemetry. Their links
    /// show a part of the tab.
    fn grpc_guide_topics(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let show_part = |part: Part| {
            let view = cx.weak_entity();
            move |_: usize, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| view.show_part(part, window, cx));
            }
        };
        vec![
            guide_topic(
                "Verbindung",
                LinkedText::new("grpc-guide-connection")
                    .text("Die Game Telemetry ist in Star Citizen standardmäßig deaktiviert. Unter ")
                    .link("Verbindung")
                    .text(" steht, wie du sie aktivierst und die Passphrase des Spiels einfügst.")
                    .on_click(show_part(Part::GrpcSettings)),
            ),
            guide_topic(
                "Upload",
                LinkedText::new("grpc-guide-upload")
                    .text("Live-Daten werden nur hochgeladen, wenn du sie unter ")
                    .link("Daten hochladen")
                    .text(" einschaltest.")
                    .on_click(show_part(Part::GrpcUpload)),
            ),
            guide_topic(
                "Aktionen",
                LinkedText::new("grpc-guide-actions")
                    .text("Aktionen aus SAM führt der SAM Desktop Companion nur aus, wenn du sie unter ")
                    .link("Aktionen")
                    .text(" erlaubst.")
                    .on_click(show_part(Part::GrpcActions)),
            ),
        ]
    }

    pub(super) fn render_connectors_tab(&self, cx: &Context<Self>) -> AnyElement {
        let content = match self.companion.read(cx).snapshot() {
            None => secondary_text("Wird vorbereitet …").into_any_element(),
            Some(snapshot) => match self.connector_tab {
                ConnectorTab::Grpc => self.render_grpc_tab(&snapshot.grpc, cx),
                ConnectorTab::GameLogs => self.render_game_logs_tab(snapshot, cx),
            },
        };
        v_flex()
            .gap_4()
            .child(self.render_tab_bar(
                "connector-tabs",
                &ConnectorTab::ALL,
                self.connector_tab,
                ConnectorTab::label,
                |view, tab, cx| {
                    view.connector_tab = tab;
                    view.check_shown_tab(cx);
                },
                cx,
            ))
            .child(content)
            .into_any_element()
    }

    fn render_grpc_tab(&self, grpc: &GrpcConnectorSnapshot, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .gap_3()
            .child(secondary_text(
                "Dieser Connector liest Live-Daten über die Game Telemetry von Star Citizen und lädt sie hoch, wenn du das erlaubst.",
            ))
            .child(self.render_part(
                Part::GrpcGuide,
                "Anleitung",
                None,
                || self.grpc_guide_topics(cx),
                cx,
            ))
            .children(
                grpc_connection_problem_text(grpc.connection)
                    .map(|text| note(NoteTone::Error, text, cx)),
            )
            .child(self.render_grpc_settings_part(grpc, cx))
            .child(self.render_grpc_upload_part(grpc, cx))
            .child(self.render_grpc_actions_part(grpc, cx))
            .into_any_element()
    }

    fn render_grpc_upload_part(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let summary = if grpc.is_upload_on { "An" } else { "Aus" };
        self.render_part(
            Part::GrpcUpload,
            "Daten hochladen",
            Some(summary_text("grpc-upload-summary", summary.to_owned())),
            || {
                let entity = self.companion.clone();
                vec![
                    secondary_text(
                        "Lädt alles hoch, was das Spiel über die Game Telemetry sendet, zum Beispiel Gesundheit, Schiff und Kontostand.",
                    )
                    .into_any_element(),
                    switch_row(
                        "grpc-upload-switch",
                        "Live-Daten hochladen".into(),
                        grpc.is_upload_on,
                        false,
                        cx,
                    )
                    .on_change(move |is_on, _, _, cx| {
                        entity.update(cx, |companion, _| companion.set_grpc_upload(is_on));
                    })
                    .into_any_element(),
                ]
            },
            cx,
        )
    }

    fn render_game_logs_tab(&self, snapshot: &RuntimeSnapshot, cx: &Context<Self>) -> AnyElement {
        // Only the log files of the selected folder have entries to upload
        let has_older_entries = snapshot.installation_folder.path().is_some();
        v_flex()
            .gap_3()
            .when(snapshot.status == RuntimeStatus::Starting, |tab| {
                tab.child(secondary_text("Logs werden gelesen …"))
            })
            .child(secondary_text(
                "Dieser Connector liest die Log-Dateien von Star Citizen und lädt daraus neue Einträge der ausgewählten Typen hoch.",
            ))
            .child(self.render_part(
                Part::GameLogsGuide,
                "Anleitung",
                None,
                || self.game_logs_guide_topics(has_older_entries, cx),
                cx,
            ))
            .children(self.render_folder_note(snapshot, cx))
            .child(self.render_types_part(snapshot, cx))
            .when(has_older_entries, |tab| {
                tab.child(self.render_older_entries_part(snapshot, cx))
            })
            .into_any_element()
    }

    fn render_types_part(&self, snapshot: &RuntimeSnapshot, cx: &Context<Self>) -> AnyElement {
        let summary = format!(
            "{} ausgewählt",
            log_entry_type_count_text(&snapshot.log_entry_types)
        );
        self.render_part(
            Part::Types,
            "Typen hochladen",
            Some(summary_text("types-summary", summary)),
            || {
                vec![
                    secondary_text("Wähle, welche Einträge du hochladen möchtest.")
                        .into_any_element(),
                    type_columns(&snapshot.log_entry_types, &self.companion, cx),
                ]
            },
            cx,
        )
    }

    /// A problem of the Star Citizen folder, or no log files yet. A link
    /// leads to the folder in the tab "Einstellungen".
    fn render_folder_note(
        &self,
        snapshot: &RuntimeSnapshot,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let text = LinkedText::new("folder-note");
        let (tone, text) = match &snapshot.installation_folder {
            InstallationFolderState::NotReadable { .. } => (
                NoteTone::Warning,
                text.text("Der Star-Citizen-Ordner kann nicht gelesen werden. Prüfe, ob es ihn noch gibt, oder wähle in den ")
                    .link("Einstellungen")
                    .text(" einen anderen Ordner aus."),
            ),
            InstallationFolderState::Readable {
                environment_folders,
                ..
            } if environment_folders.is_empty() => (
                NoteTone::Warning,
                text.text("Im Star-Citizen-Ordner gibt es kein Environment mehr, zum Beispiel LIVE. Wähle den Ordner in den ")
                    .link("Einstellungen")
                    .text(" neu aus."),
            ),
            InstallationFolderState::Readable {
                log_file_count: 0, ..
            } => (
                NoteTone::Info,
                text.text("Es gibt noch keine Log-Dateien. Star Citizen schreibt sie, sobald du das Spiel startest."),
            ),
            InstallationFolderState::Readable { .. } | InstallationFolderState::NotSelected => {
                return None;
            }
        };
        let view = cx.weak_entity();
        let text = text.on_click(move |_, _, cx| {
            let _ = view.update(cx, |view, cx| view.show_settings(cx));
        });
        Some(note(tone, text, cx).into_any_element())
    }
}

/// Two columns, like `sm:columns-2` of the sharing popover. A category does
/// not break between the columns.
fn type_columns(
    categories: &[LogEntryTypeCategory],
    companion: &gpui_kit::Entity<Companion>,
    cx: &App,
) -> AnyElement {
    // The title, the row "Alle" and one row for each type
    let row_count = |category: &LogEntryTypeCategory| category.types.len() + 2;
    let shown_categories: Vec<&LogEntryTypeCategory> = categories
        .iter()
        .filter(|category| !category.types.is_empty())
        .collect();
    let total_rows: usize = shown_categories
        .iter()
        .map(|category| row_count(category))
        .sum();
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut left_rows = 0;
    for category in shown_categories {
        let element = category_settings(category, companion, cx);
        if left_rows * 2 < total_rows {
            left_rows += row_count(category);
            left.push(element);
        } else {
            right.push(element);
        }
    }
    h_flex()
        .items_start()
        .gap_8()
        .child(v_flex().flex_1().min_w_0().gap_4().children(left))
        .child(v_flex().flex_1().min_w_0().gap_4().children(right))
        .into_any_element()
}

fn category_settings(
    category: &LogEntryTypeCategory,
    companion: &gpui_kit::Entity<Companion>,
    cx: &App,
) -> AnyElement {
    let on_count = category.types.iter().filter(|rule| rule.is_on).count();
    let all_types: Vec<String> = category
        .types
        .iter()
        .map(|rule| rule.entry_type.clone())
        .collect();
    let is_all_on = on_count == category.types.len();

    let all_entity = companion.clone();
    let all_row = switch_row(
        ElementId::from(SharedString::from(format!("category-{}", category.id))),
        "Alle".into(),
        is_all_on,
        on_count > 0 && !is_all_on,
        cx,
    )
    .on_change(move |is_on, _, _, cx| {
        all_entity.update(cx, |companion, _| {
            companion.set_log_entry_types(all_types.clone(), is_on);
        });
    });

    v_flex()
        .gap_1()
        .child(
            div()
                .mb_1()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(category.title.to_uppercase()),
        )
        .child(all_row)
        .children(category.types.iter().map(|rule| {
            let entity = companion.clone();
            let entry_type = rule.entry_type.clone();
            switch_row(
                ElementId::from(SharedString::from(format!("type-{}", rule.entry_type))),
                rule.title.clone().into(),
                rule.is_on,
                false,
                cx,
            )
            .on_change(move |is_on, _, _, cx| {
                entity.update(cx, |companion, _| {
                    companion.set_log_entry_types(vec![entry_type.clone()], is_on);
                });
            })
        }))
        .into_any_element()
}
