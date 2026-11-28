//! The tab "Connectors": one part for each connector, like the sub-tab
//! "Browser" of the sharing popover (`LogFileConnectorControl`,
//! `LogFileConnectorGuide`, `LogEntryTypeSettings`)

use std::path::PathBuf;

use companion_core::runtime::{
    InstallationFolderState, LogEntryTypeCategory, RuntimeSnapshot, RuntimeStatus,
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{ActiveTheme as _, IconName};
use gpui_kit::{
    AnyElement, App, Context, ElementId, FontWeight, IntoElement, ParentElement as _, SharedString,
    Styled as _, div,
};

use super::components::{
    ButtonKind, button, collapsible, definition_row, note, secondary_text, switch_row,
    truncated_text,
};
use super::{ConnectorTab, MainWindow, Part};
use crate::companion::Companion;
use crate::texts::{
    NoteTone, channel_folders_text, folder_selection_problem_text, folder_text,
    log_entry_type_count_text,
};

fn guide_topic(title: &str, text: &str) -> AnyElement {
    v_flex()
        .gap_1()
        .text_sm()
        .child(div().font_weight(FontWeight::BOLD).child(title.to_owned()))
        .child(secondary_text(text.to_owned()))
        .into_any_element()
}

fn guide_topics() -> Vec<AnyElement> {
    vec![
        guide_topic(
            "Ordner",
            "Der Connector liest den Star-Citizen-Ordner, zum Beispiel …\\Roberts Space Industries\\StarCitizen, mit allen Kanälen darin, zum Beispiel LIVE und PTU. In jedem Kanal liegen die Datei Game.log und der Ordner logbackups.",
        ),
        guide_topic(
            "Auswertung",
            "Die Runtime liest auch die Logs der letzten 7 Tage. Hochgeladen werden sie dabei nicht. Danach liest sie jede neue Zeile, solange der Desktop Companion läuft.",
        ),
        guide_topic(
            "Upload",
            "Deine Log-Dateien selbst werden nie hochgeladen, sondern nur Einträge der Typen, die du unter „Typen auswählen“ auswählst. Am Anfang ist keiner ausgewählt. IP-Adressen werden vor dem Hochladen entfernt.",
        ),
        guide_topic(
            "Ältere Einträge",
            "Automatisch hochgeladen werden nur neue Einträge, solange die Runtime läuft. Was du ohne laufende Runtime erlebst, bleibt auf deinem Computer. Ältere Einträge kannst du unter „Ältere Game Logs hochladen“ nachträglich hochladen.",
        ),
    ]
}

impl MainWindow {
    pub(super) fn render_connectors_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.connector_tab {
            ConnectorTab::GameLogs => self.render_game_logs_tab(cx),
            ConnectorTab::Grpc => self.render_grpc_tab(),
        };
        v_flex()
            .gap_4()
            .child(self.render_connector_tabs(cx))
            .child(content)
            .into_any_element()
    }

    fn render_game_logs_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(snapshot) = self.companion.read(cx).snapshot().cloned() else {
            return secondary_text("Wird vorbereitet …").into_any_element();
        };

        let mut content = self.render_game_logs_content(&snapshot, cx);
        if snapshot.status == RuntimeStatus::Starting {
            content.insert(
                0,
                secondary_text("Logs werden gelesen …").into_any_element(),
            );
        }
        v_flex().gap_3().children(content).into_any_element()
    }

    fn render_grpc_tab(&self) -> AnyElement {
        secondary_text(
            "Dieser Connector liest später Live-Daten über die gRPC-Schnittstelle des Spiels. Er kommt bald.",
        )
        .into_any_element()
    }

    fn render_game_logs_content(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let folder_selection_problem = self.companion.read(cx).folder_selection_problem();
        let toggle_guide = self.toggle_listener(Part::Guide, cx);
        let mut content = vec![
            secondary_text(
                "Dieser Connector liest die Log-Dateien von Star Citizen und lädt daraus neue Einträge der ausgewählten Typen hoch.",
            )
            .into_any_element(),
            collapsible(
                "guide",
                "Anleitung",
                None,
                self.is_open(Part::Guide),
                toggle_guide,
                guide_topics,
                cx,
            )
            .into_any_element(),
            self.render_folder_row(snapshot, cx).into_any_element(),
        ];
        content.extend(folder_notes(snapshot, cx));
        content.extend(folder_selection_problem.map(|problem| {
            note(NoteTone::Error, folder_selection_problem_text(problem), cx).into_any_element()
        }));
        content.push(self.render_types_part(snapshot, cx).into_any_element());

        // Only the log files of the selected folder have entries to upload
        if snapshot.installation_folder.path().is_some() {
            content.push(self.render_older_entries_part(snapshot, cx));
        }
        content
    }

    fn render_folder_row(&self, snapshot: &RuntimeSnapshot, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        let folder = &snapshot.installation_folder;
        let (label, kind) = match folder {
            InstallationFolderState::NotSelected => ("Ordner wählen", ButtonKind::Primary),
            InstallationFolderState::Readable { .. }
            | InstallationFolderState::NotReadable { .. } => ("Ordner ändern", ButtonKind::Muted),
        };
        let channel_folders = match folder {
            InstallationFolderState::Readable {
                channel_folders, ..
            } => channel_folders_text(channel_folders),
            InstallationFolderState::NotSelected | InstallationFolderState::NotReadable { .. } => {
                channel_folders_text(&[])
            }
        };
        h_flex()
            .gap_2()
            .items_center()
            .justify_between()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(definition_row(
                        "Ordner",
                        truncated_text(
                            "folder-path",
                            folder_text(folder.path().map(PathBuf::as_path)).into(),
                        ),
                        cx,
                    ))
                    .child(definition_row(
                        "Kanäle",
                        truncated_text("channel-folders", channel_folders.into()),
                        cx,
                    )),
            )
            .child(
                button("select-folder", Some(IconName::FolderOpen), label, kind, cx).on_click(
                    move |_, _, cx| {
                        entity.update(cx, |companion, cx| {
                            companion.select_installation_folder(cx);
                        });
                    },
                ),
            )
    }

    fn render_types_part(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = format!(
            "{} ausgewählt",
            log_entry_type_count_text(&snapshot.log_entry_types)
        );
        let toggle = self.toggle_listener(Part::Types, cx);
        let is_open = self.is_open(Part::Types);
        let columns = if is_open {
            type_columns(&snapshot.log_entry_types, &self.companion, cx)
        } else {
            Vec::new()
        };
        collapsible(
            "types",
            "Typen auswählen",
            Some(summary.into()),
            is_open,
            toggle,
            || columns,
            cx,
        )
        .into_any_element()
    }
}

fn folder_notes(snapshot: &RuntimeSnapshot, cx: &App) -> Option<AnyElement> {
    let (tone, text) = match &snapshot.installation_folder {
        InstallationFolderState::NotReadable { .. } => (
            NoteTone::Warning,
            "Der Star-Citizen-Ordner kann nicht gelesen werden. Prüfe, ob es ihn noch gibt, oder wähle einen anderen Ordner.",
        ),
        InstallationFolderState::Readable {
            channel_folders, ..
        } if channel_folders.is_empty() => (
            NoteTone::Warning,
            "Im Star-Citizen-Ordner gibt es keinen Kanal mehr, zum Beispiel LIVE. Wähle den Ordner neu.",
        ),
        InstallationFolderState::Readable {
            log_file_count: 0, ..
        } => (
            NoteTone::Info,
            "Es gibt noch keine Log-Dateien. Star Citizen schreibt sie, sobald du das Spiel startest.",
        ),
        InstallationFolderState::Readable { .. } | InstallationFolderState::NotSelected => {
            return None;
        }
    };
    Some(note(tone, text, cx).into_any_element())
}

/// Two columns, like `sm:columns-2` of the sharing popover. A category does
/// not break between the columns.
fn type_columns(
    categories: &[LogEntryTypeCategory],
    companion: &gpui_kit::Entity<Companion>,
    cx: &App,
) -> Vec<AnyElement> {
    let total_rows: usize = categories
        .iter()
        .map(|category| category.types.len() + 2)
        .sum();
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut left_rows = 0;
    for category in categories
        .iter()
        .filter(|category| !category.types.is_empty())
    {
        let element = category_settings(category, companion, cx);
        if left_rows * 2 < total_rows {
            left_rows += category.types.len() + 2;
            left.push(element);
        } else {
            right.push(element);
        }
    }
    vec![
        h_flex()
            .items_start()
            .gap_8()
            .child(v_flex().flex_1().min_w_0().gap_4().children(left))
            .child(v_flex().flex_1().min_w_0().gap_4().children(right))
            .into_any_element(),
    ]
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
