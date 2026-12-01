//! The tab "Connectors": one part for each connector, like the sub-tab
//! "Browser" of the sharing popover (`LogFileConnectorControl`,
//! `LogFileConnectorGuide`, `LogEntryTypeSettings`)

use std::path::PathBuf;

use companion_core::grpc::{GrpcConnection, UserConfigurationState};
use companion_core::runtime::{
    GrpcConnectorSnapshot, GrpcEnvironment, InstallationFolderState, LogEntryTypeCategory,
    RuntimeSnapshot, RuntimeStatus,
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
    NoteTone, folder_text, grpc_connection_note, grpc_connection_text, log_entry_type_count_text,
    not_readable_user_configuration_note, state_capability_count_text, user_configuration_text,
    user_configuration_write_note,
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
            "Der Connector liest den Star-Citizen-Ordner, zum Beispiel …\\Roberts Space Industries\\StarCitizen, mit allen Environments darin, zum Beispiel LIVE und PTU. In jedem Environment liegen die Datei Game.log und der Ordner logbackups.",
        ),
        guide_topic(
            "Upload",
            "Deine Log-Dateien selbst werden nie hochgeladen, sondern nur Einträge der Typen, die du unter „Typen auswählen“ auswählst.",
        ),
        guide_topic(
            "Ältere Einträge",
            "Automatisch hochgeladen werden nur neue Einträge ab dem Start des SAM Desktop Companions, solange er läuft. Ohne Verbindung zu SAM warten sie, bis die Verbindung wieder besteht. Was du erlebst, während er nicht läuft, bleibt auf deinem Computer. Ältere Einträge kannst du unter „Ältere Game Logs hochladen“ nachträglich hochladen.",
        ),
    ]
}

fn grpc_guide_topics() -> Vec<AnyElement> {
    vec![
        guide_topic(
            "Schnittstelle",
            "Star Citizen öffnet die gRPC-Schnittstelle nur mit drei Zeilen in der Datei USER.cfg im Ordner des Environments, zum Beispiel …\\StarCitizen\\LIVE\\USER.cfg. Unter „USER.cfg“ siehst du für jedes Environment, ob sie da sind. „Telemetrie aktivieren“ legt eine Kopie der Datei an und trägt die fehlenden Zeilen ein. Ein gültiger eigener Port bleibt, sonst gilt Port 2942. Starte das Spiel danach neu.",
        ),
        guide_topic(
            "Environment",
            "Vor jedem Versuch nimmt der Connector das Environment, dessen Game.log sich zuletzt geändert hat, und den Port aus dessen USER.cfg. Die Werte bekommen den Namen des Environments, zum Beispiel LIVE, und den Build aus der Datei build_manifest.id.",
        ),
        guide_topic(
            "Verbindung",
            "Nach dem Start des SAM Desktop Companions und nach dem Ende einer Verbindung versucht der Connector es dreimal kurz hintereinander, danach alle 5 Minuten. „Jetzt verbinden“ versucht es sofort.",
        ),
        guide_topic(
            "Upload",
            "Hochgeladen werden nur die Daten, die du unter „Daten auswählen“ auswählst, bei einer Änderung höchstens alle 2 Sekunden. Die Namen deines Schiffs und deines Sitzes werden so hochgeladen, wie das Spiel sie liefert, also mit den Kennungen, die das Spiel an sie hängt.",
        ),
    ]
}

impl MainWindow {
    pub(super) fn render_connectors_tab(&self, cx: &Context<Self>) -> AnyElement {
        let content = match self.connector_tab {
            ConnectorTab::GameLogs => self.render_game_logs_tab(cx),
            ConnectorTab::Grpc => self.render_grpc_tab(cx),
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
        let mut content = vec![
            secondary_text(
                "Dieser Connector liest Live-Daten über die gRPC-Schnittstelle von Star Citizen und lädt daraus die ausgewählten Daten hoch.",
            )
            .into_any_element(),
            collapsible(
                "grpc-guide",
                "Anleitung",
                None,
                self.is_open(Part::GrpcGuide),
                toggle_guide,
                grpc_guide_topics,
                cx,
            )
            .into_any_element(),
            self.render_grpc_connection_row(grpc, cx),
        ];
        if let Some((tone, text)) = grpc_connection_note(grpc.connection) {
            content.push(note(tone, text, cx).into_any_element());
        }
        content.extend(self.render_user_configuration_rows(grpc, cx));
        content.push(self.render_grpc_capabilities_part(grpc, cx));
        v_flex().gap_3().children(content).into_any_element()
    }

    /// The connection with the game, and "Jetzt verbinden" while the game is
    /// not found
    fn render_grpc_connection_row(&self, grpc: &GrpcConnectorSnapshot, cx: &App) -> AnyElement {
        let mut row = h_flex().gap_2().items_center().justify_between().child(
            div().flex_1().min_w_0().child(definition_row(
                "Verbindung",
                truncated_text("grpc-connection", grpc_connection_text(grpc).into()),
                cx,
            )),
        );
        if grpc.connection == GrpcConnection::GameNotFound {
            let entity = self.companion.clone();
            row = row.child(
                button(
                    "connect-to-game-now",
                    Some(IconName::RefreshCw),
                    "Jetzt verbinden",
                    ButtonKind::Secondary,
                    cx,
                )
                .on_click(move |_, _, cx| entity.read(cx).connect_to_game_now()),
            );
        }
        row.into_any_element()
    }

    /// One row for each environment folder: the server of `USER.cfg`, or
    /// the missing lines with "Telemetrie aktivieren"
    fn render_user_configuration_rows(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &App,
    ) -> Vec<AnyElement> {
        let mut content = vec![
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("USER.cfg")
                .into_any_element(),
        ];
        if grpc.environments.is_empty() {
            content.push(
                note(
                    NoteTone::Info,
                    "Der Connector findet kein Environment im Star-Citizen-Ordner (siehe „Game Logs“). Er verbindet sich deshalb mit Port 2942, und die Werte haben kein Environment und keinen Build.",
                    cx,
                )
                .into_any_element(),
            );
            return content;
        }

        for environment in &grpc.environments {
            content.push(self.render_user_configuration_row(environment, cx));
            if environment.user_configuration == UserConfigurationState::NotReadable {
                content.push(
                    note(
                        NoteTone::Warning,
                        not_readable_user_configuration_note(),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            if let Some(write) = &environment.write {
                let (tone, text) = user_configuration_write_note(write);
                content.push(note(tone, text, cx).into_any_element());
            }
        }
        content
    }

    fn render_user_configuration_row(&self, environment: &GrpcEnvironment, cx: &App) -> AnyElement {
        let state = &environment.user_configuration;
        let id = ElementId::from(SharedString::from(format!(
            "user-configuration-{}",
            environment.name
        )));
        let mut row = h_flex().gap_2().items_center().justify_between().child(
            div().flex_1().min_w_0().child(definition_row(
                &environment.name,
                truncated_text(
                    ElementId::from((id.clone(), "state")),
                    user_configuration_text(state).into(),
                ),
                cx,
            )),
        );
        // The program does not write a file that it cannot read
        if *state != UserConfigurationState::NotReadable && !state.missing_lines().is_empty() {
            let entity = self.companion.clone();
            let folder = environment.folder.clone();
            row = row.child(
                button(
                    ElementId::from((id, "enable")),
                    Some(IconName::FileText),
                    "Telemetrie aktivieren",
                    ButtonKind::Primary,
                    cx,
                )
                .on_click(move |_, _, cx| {
                    entity.read(cx).enable_grpc_server(folder.clone());
                }),
            );
        }
        row.into_any_element()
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
            "Daten auswählen",
            Some(summary.into()),
            is_open,
            toggle,
            || content,
            cx,
        )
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
            "Typen auswählen",
            Some(summary.into()),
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
