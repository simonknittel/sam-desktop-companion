//! The tab "Connectors": one part for each connector, like the sub-tab
//! "Browser" of the sharing popover (`LogFileConnectorControl`,
//! `LogFileConnectorGuide`, `LogEntryTypeSettings`)

use companion_core::runtime::{
    LogEntryTypeCategory, LogFolderState, RuntimeSnapshot, RuntimeStatus,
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
use super::{MainWindow, Part};
use crate::companion::Companion;
use crate::texts::{NoteTone, folder_text, log_entry_type_count_text};

fn has_type_on(snapshot: &RuntimeSnapshot) -> bool {
    snapshot
        .log_entry_types
        .iter()
        .flat_map(|category| &category.types)
        .any(|rule| rule.is_on)
}

/// The owner must do something in the settings of the connector
fn needs_owner(snapshot: &RuntimeSnapshot) -> bool {
    !matches!(snapshot.log_folder, LogFolderState::Readable { .. }) || !has_type_on(snapshot)
}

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
            "Wähle den Ordner der Spielversion, zum Beispiel …\\Roberts Space Industries\\StarCitizen\\LIVE. Darin liegen die Datei Game.log und der Ordner logbackups.",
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
        let Some(snapshot) = self.companion.read(cx).snapshot().cloned() else {
            return secondary_text("Wird vorbereitet …").into_any_element();
        };

        // Open while the connector needs the owner. It does not close by
        // itself: the owner who does the next step is in the middle of it.
        let is_needed = needs_owner(&snapshot);
        if is_needed && !self.did_game_logs_need_owner {
            self.open_parts.insert(Part::GameLogs);
            // Without a type that is on, the list is the next step
            if !has_type_on(&snapshot) {
                self.open_parts.insert(Part::Types);
            }
        }
        self.did_game_logs_need_owner = is_needed;

        let game_logs = self.render_game_logs_part(&snapshot, cx);
        let grpc = collapsible(
            "grpc",
            "gRPC",
            Some("Kommt bald".into()),
            self.is_open(Part::Grpc),
            self.toggle_listener(Part::Grpc, cx),
            || {
                vec![
                    secondary_text(
                        "Dieser Connector liest später Live-Daten über die gRPC-Schnittstelle des Spiels. Er kommt bald.",
                    )
                    .into_any_element(),
                ]
            },
            cx,
        );

        v_flex()
            .gap_3()
            .child(game_logs)
            .child(grpc)
            .into_any_element()
    }

    fn render_game_logs_part(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_expanded = self.is_open(Part::GameLogs);
        let folder = folder_text(&snapshot.log_folder);
        let type_count = log_entry_type_count_text(&snapshot.log_entry_types);
        let summary = if snapshot.status == RuntimeStatus::Starting {
            "Logs werden gelesen …".to_owned()
        } else {
            format!("{folder}, {type_count} Typen")
        };

        let toggle = self.toggle_listener(Part::GameLogs, cx);
        let content = if is_expanded {
            self.render_game_logs_content(snapshot, cx)
        } else {
            Vec::new()
        };
        collapsible(
            "game-logs",
            "Game Logs",
            (!is_expanded || snapshot.status == RuntimeStatus::Starting).then(|| summary.into()),
            is_expanded,
            toggle,
            || content,
            cx,
        )
        .into_any_element()
    }

    fn render_game_logs_content(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_folder_dialog_failed = self.companion.read(cx).is_folder_dialog_failed();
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
        content.extend(folder_notes(snapshot, is_folder_dialog_failed, cx));
        content.push(self.render_types_part(snapshot, cx).into_any_element());

        // Only the log files of the selected folder have entries to upload
        if snapshot.log_folder.path().is_some() {
            content.push(self.render_older_entries_part(snapshot, cx));
        }
        content
    }

    fn render_folder_row(&self, snapshot: &RuntimeSnapshot, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        let (label, kind) = match snapshot.log_folder {
            LogFolderState::NotSelected => ("Ordner wählen", ButtonKind::Primary),
            LogFolderState::Readable { .. } | LogFolderState::NotReadable { .. } => {
                ("Ordner ändern", ButtonKind::Muted)
            }
        };
        h_flex()
            .gap_2()
            .items_center()
            .justify_between()
            .child(div().flex_1().min_w_0().child(definition_row(
                "Ordner",
                truncated_text("folder-path", folder_text(&snapshot.log_folder).into()),
                cx,
            )))
            .child(
                button("select-folder", Some(IconName::FolderOpen), label, kind, cx).on_click(
                    move |_, _, cx| {
                        entity.update(cx, |companion, cx| companion.select_log_folder(cx));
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

fn folder_notes(
    snapshot: &RuntimeSnapshot,
    is_folder_dialog_failed: bool,
    cx: &App,
) -> Vec<AnyElement> {
    let mut notes = Vec::new();
    match &snapshot.log_folder {
        LogFolderState::NotReadable { .. } => notes.push(
            note(
                NoteTone::Warning,
                "Der Ordner kann nicht gelesen werden. Prüfe, ob es ihn noch gibt, oder wähle einen anderen Ordner.",
                cx,
            )
            .into_any_element(),
        ),
        LogFolderState::Readable {
            log_file_count: 0, ..
        } => notes.push(
            note(
                NoteTone::Info,
                "In diesem Ordner gibt es keine Log-Dateien. Wähle den Ordner der Spielversion, zum Beispiel …\\StarCitizen\\LIVE.",
                cx,
            )
            .into_any_element(),
        ),
        LogFolderState::Readable { .. } | LogFolderState::NotSelected => {}
    }
    if is_folder_dialog_failed {
        notes.push(
            note(
                NoteTone::Error,
                "Der Dialog zur Auswahl des Ordners konnte nicht geöffnet werden.",
                cx,
            )
            .into_any_element(),
        );
    }
    notes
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
