//! The tab "Connectors": one part for each connector, like the sub-tab
//! "Browser" of the sharing popover (`LogFileConnectorControl`,
//! `LogFileConnectorGuide`, `LogEntryTypeSettings`)

use std::path::PathBuf;

use companion_core::runtime::{
    GrpcConnectorSnapshot, InstallationFolderState, LogEntryTypeCategory, RuntimeSnapshot,
    RuntimeStatus,
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use super::components::{
    LinkedText, collapsible, definition_row, note, secondary_text, summary_text, switch_row,
    truncated_text,
};
use super::{ConnectorTab, MainWindow, Part};
use crate::companion::Companion;
use crate::texts::{
    NoteTone, folder_text, grpc_connection_problem_text, log_entry_type_count_text,
    state_capability_count_text,
};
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

fn guide_topics() -> Vec<AnyElement> {
    vec![
        guide_topic(
            "Ordner",
            "Der Connector liest den Star-Citizen-Ordner, zum Beispiel …\\Roberts Space Industries\\StarCitizen, mit allen Environments darin, zum Beispiel LIVE und PTU. In jedem Environment liegen die Datei Game.log und der Ordner logbackups.",
        ),
        guide_topic(
            "Upload",
            "Deine Log-Dateien selbst werden nie hochgeladen, sondern nur Einträge der Typen, die du unter „Typen hochladen“ auswählst.",
        ),
        guide_topic(
            "Ältere Einträge",
            "Automatisch hochgeladen werden nur neue Einträge ab dem Start des SAM Desktop Companions, solange er läuft. Ohne Verbindung zu SAM warten sie, bis die Verbindung wieder besteht. Was du erlebst, während er nicht läuft, bleibt auf deinem Computer. Ältere Einträge kannst du unter „Ältere Game Logs hochladen“ nachträglich hochladen.",
        ),
    ]
}

impl MainWindow {
    /// The topics of the guide of the gRPC tab. Their links show a part of
    /// the tab.
    fn grpc_guide_topics(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let show_part = |part: Part| {
            let view = cx.weak_entity();
            move |_: usize, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| view.show_part(part, window, cx));
            }
        };
        vec![
            guide_topic(
                "Schnittstelle",
                LinkedText::new("grpc-guide-interface")
                    .text("Die Schnittstelle ist standardmäßig deaktiviert. Wechsel in die ")
                    .link("Einstellungen")
                    .text(" und wähle „Telemetrie aktivieren“, um sie zu aktivieren. Im Anschluss musst du Star Citizen neu starten.")
                    .on_click(show_part(Part::GrpcSettings)),
            ),
            guide_topic(
                "Upload",
                LinkedText::new("grpc-guide-upload")
                    .text("Hochgeladen werden nur die Daten, die du unter ")
                    .link("Daten hochladen")
                    .text(" auswählst.")
                    .on_click(show_part(Part::GrpcCapabilities)),
            ),
        ]
    }

    pub(super) fn render_connectors_tab(&self, cx: &Context<Self>) -> AnyElement {
        let content = match self.connector_tab {
            ConnectorTab::Grpc => self.render_grpc_tab(cx),
            ConnectorTab::GameLogs => self.render_game_logs_tab(cx),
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
                    view.check_shown_user_configurations(cx);
                },
                cx,
            ))
            .child(content)
            .into_any_element()
    }

    fn render_game_logs_tab(&self, cx: &Context<Self>) -> AnyElement {
        let Some(snapshot) = self.companion.read(cx).snapshot() else {
            return secondary_text("Wird vorbereitet …").into_any_element();
        };

        let mut content = self.render_game_logs_content(snapshot, cx);
        if snapshot.status == RuntimeStatus::Starting {
            content.insert(
                0,
                secondary_text("Logs werden gelesen …").into_any_element(),
            );
        }
        v_flex().gap_3().children(content).into_any_element()
    }

    fn render_grpc_tab(&self, cx: &Context<Self>) -> AnyElement {
        let Some(snapshot) = self.companion.read(cx).snapshot() else {
            return secondary_text("Wird vorbereitet …").into_any_element();
        };
        let grpc = &snapshot.grpc;

        let toggle_guide = self.toggle_listener(Part::GrpcGuide, cx);
        let is_guide_open = self.is_open(Part::GrpcGuide);
        let guide_topics = if is_guide_open {
            self.grpc_guide_topics(cx)
        } else {
            Vec::new()
        };
        let mut content = vec![
            secondary_text(
                "Dieser Connector liest Live-Daten über die gRPC-Schnittstelle von Star Citizen und lädt daraus die ausgewählten Daten hoch.",
            )
            .into_any_element(),
            collapsible(
                "grpc-guide",
                "Anleitung",
                None,
                is_guide_open,
                toggle_guide,
                || guide_topics,
                cx,
            )
            .into_any_element(),
        ];
        if let Some(text) = grpc_connection_problem_text(grpc.connection) {
            content.push(note(NoteTone::Error, text, cx).into_any_element());
        }
        content.push(self.render_grpc_settings_part(grpc, cx));
        content.push(self.render_grpc_capabilities_part(grpc, cx));
        v_flex().gap_3().children(content).into_any_element()
    }

    fn render_grpc_capabilities_part(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let summary = format!(
            "{} ausgewählt",
            state_capability_count_text(&grpc.capabilities)
        );
        let toggle = self.toggle_listener(Part::GrpcCapabilities, cx);
        let is_open = self.is_open(Part::GrpcCapabilities);
        let content = if is_open {
            let mut content = vec![
                secondary_text("Wähle, welche Daten du hochladen möchtest.").into_any_element(),
            ];
            content.extend(grpc.capabilities.iter().map(|rule| {
                let entity = self.companion.clone();
                let capability_id = rule.capability_id;
                switch_row(
                    ElementId::from(SharedString::from(format!(
                        "capability-{}",
                        capability_id.as_str()
                    ))),
                    rule.title.clone().into(),
                    rule.is_on,
                    false,
                    cx,
                )
                .on_change(move |is_on, _, _, cx| {
                    entity.update(cx, |companion, _| {
                        companion.set_state_capability(capability_id, is_on);
                    });
                })
                .into_any_element()
            }));
            content
        } else {
            Vec::new()
        };
        collapsible(
            "grpc-capabilities",
            "Daten hochladen",
            Some(summary_text("grpc-capabilities-summary", summary)),
            is_open,
            toggle,
            || content,
            cx,
        )
        .id("grpc-capabilities-part")
        .anchor_scroll(self.part_anchor(Part::GrpcCapabilities))
        .into_any_element()
    }

    fn render_game_logs_content(
        &self,
        snapshot: &RuntimeSnapshot,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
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
        content.extend(folder_note(snapshot, cx));
        content.extend(self.render_folder_selection_note(cx));
        content.push(self.render_types_part(snapshot, cx).into_any_element());

        // Only the log files of the selected folder have entries to upload
        if snapshot.installation_folder.path().is_some() {
            content.push(self.render_older_entries_part(snapshot, cx));
        }
        content
    }

    /// The folder that the runtime reads
    fn render_folder_row(&self, snapshot: &RuntimeSnapshot, cx: &App) -> impl IntoElement {
        let path = snapshot.installation_folder.path().map(PathBuf::as_path);
        h_flex()
            .gap_2()
            .items_center()
            .justify_between()
            .child(div().flex_1().min_w_0().child(definition_row(
                "Ordner",
                truncated_text("folder-path", folder_text(path).into()),
                cx,
            )))
            .child(self.render_change_folder_button(cx))
    }

    fn render_types_part(&self, snapshot: &RuntimeSnapshot, cx: &Context<Self>) -> AnyElement {
        let summary = format!(
            "{} ausgewählt",
            log_entry_type_count_text(&snapshot.log_entry_types)
        );
        let toggle = self.toggle_listener(Part::Types, cx);
        let is_open = self.is_open(Part::Types);
        let content = if is_open {
            vec![
                secondary_text("Wähle, welche Einträge du hochladen möchtest.").into_any_element(),
                type_columns(&snapshot.log_entry_types, &self.companion, cx),
            ]
        } else {
            Vec::new()
        };
        collapsible(
            "types",
            "Typen hochladen",
            Some(summary_text("types-summary", summary)),
            is_open,
            toggle,
            || content,
            cx,
        )
        .into_any_element()
    }
}

fn folder_note(snapshot: &RuntimeSnapshot, cx: &App) -> Option<AnyElement> {
    let (tone, text) = match &snapshot.installation_folder {
        InstallationFolderState::NotReadable { .. } => (
            NoteTone::Warning,
            "Der Star-Citizen-Ordner kann nicht gelesen werden. Prüfe, ob es ihn noch gibt, oder wähle einen anderen Ordner.",
        ),
        InstallationFolderState::Readable {
            environment_folders,
            ..
        } if environment_folders.is_empty() => (
            NoteTone::Warning,
            "Im Star-Citizen-Ordner gibt es kein Environment mehr, zum Beispiel LIVE. Wähle den Ordner neu.",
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
