//! The tab "Runtime": the state, start and stop, the connection to SAM and
//! the start with the operating system (`BrowserRuntimeControl` of the
//! sharing popover)

use companion_core::runtime::{RuntimeProblem, RuntimeSnapshot, RuntimeStatus};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{ActiveTheme as _, IconName};
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _,
};

use super::MainWindow;
use super::components::{
    ButtonKind, button, definition_row, note, secondary_text, section, switch_row,
};
use crate::companion::{Companion, PreparationProblem};
use crate::texts::{
    ACCESS_DENIED_TEXT, NoteTone, close_reason_note, connection_text, entry_count_text,
    runtime_problem_text, runtime_status_text, shown_close_reason, upload_summary_text,
};
use crate::theme::SamColors;

fn preparation_problem_text(problem: PreparationProblem) -> &'static str {
    match problem {
        PreparationProblem::NotReachable => {
            "SAM ist gerade nicht erreichbar. Der Desktop Companion versucht es gleich erneut."
        }
        PreparationProblem::AccessDenied => ACCESS_DENIED_TEXT,
        PreparationProblem::NotStarted => {
            "Die Runtime konnte nicht gestartet werden. Starte den SAM Desktop Companion neu."
        }
    }
}

fn status_dot(status: RuntimeStatus, cx: &App) -> impl IntoElement {
    let color = match status {
        RuntimeStatus::Reading => cx.theme().success,
        RuntimeStatus::Starting | RuntimeStatus::Stopped => SamColors::inactive_dot(),
    };
    div().flex_none().size_2().rounded_full().bg(color)
}

impl MainWindow {
    pub(super) fn render_runtime_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let account = self.render_account_section(cx);
        let companion = self.companion.read(cx);
        v_flex()
            .gap_4()
            .child(self.render_runtime_section(companion, cx))
            .child(self.render_settings_section(companion, cx))
            .child(account)
            .into_any_element()
    }

    fn render_run_button(&self, companion: &Companion, cx: &App) -> Option<AnyElement> {
        let is_running = companion.is_runtime_running();
        if !is_running && !companion.can_start() {
            return None;
        }
        let entity = self.companion.clone();
        let (icon, label, kind) = if is_running {
            (IconName::Square, "Stoppen", ButtonKind::Muted)
        } else {
            (IconName::Play, "Starten", ButtonKind::Primary)
        };
        Some(
            button("run", Some(icon), label, kind, cx)
                .on_click(move |_, _, cx| {
                    entity.update(cx, |companion, cx| companion.toggle_runtime(cx));
                })
                .into_any_element(),
        )
    }

    fn render_runtime_section(&self, companion: &Companion, cx: &App) -> impl IntoElement {
        let action = self.render_run_button(companion, cx);
        let section = section("Runtime", action, true, cx);

        let Some(snapshot) = companion.snapshot() else {
            return section.child(match companion.preparation_problem() {
                Some(problem) => {
                    note(NoteTone::Error, preparation_problem_text(problem), cx).into_any_element()
                }
                None => secondary_text("Wird vorbereitet …").into_any_element(),
            });
        };

        section
            .child(
                v_flex()
                    .gap_1()
                    .child(definition_row(
                        "Status",
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(status_dot(snapshot.status, cx))
                            .child(runtime_status_text(snapshot.status)),
                        cx,
                    ))
                    .child(definition_row(
                        "Verbindung",
                        connection_text(&snapshot.channel, snapshot.status),
                        cx,
                    ))
                    .child(definition_row(
                        "Hochgeladen",
                        upload_summary_text(&snapshot.uploads),
                        cx,
                    ))
                    .when(snapshot.channel.queued_entry_count > 0, |rows| {
                        rows.child(definition_row(
                            "Wartend",
                            entry_count_text(snapshot.channel.queued_entry_count as u64),
                            cx,
                        ))
                    }),
            )
            .children(self.render_runtime_notes(companion, snapshot, cx))
    }

    fn render_runtime_notes(
        &self,
        companion: &Companion,
        snapshot: &RuntimeSnapshot,
        cx: &App,
    ) -> Vec<AnyElement> {
        let mut notes = Vec::new();
        if let Some(reason) = shown_close_reason(&snapshot.channel) {
            let (tone, text) = close_reason_note(reason);
            notes.push(note(tone, text, cx).into_any_element());
        }
        // The connector shows the next step for a missing folder
        if let Some(problem) = snapshot
            .problem
            .filter(|problem| *problem != RuntimeProblem::NoInstallationFolder)
        {
            notes.push(note(NoteTone::Error, runtime_problem_text(problem), cx).into_any_element());
        }
        if !companion.can_start() {
            notes.push(
                note(
                    NoteTone::Info,
                    "Wähle unter „Connectors“ › „Game Logs“ den Star-Citizen-Ordner aus, um die Runtime zu starten.",
                    cx,
                )
                .into_any_element(),
            );
        }
        if companion.is_settings_save_failed() {
            notes.push(
                note(
                    NoteTone::Error,
                    "Die Einstellungen des SAM Desktop Companions konnten nicht gespeichert werden.",
                    cx,
                )
                .into_any_element(),
            );
        }
        notes
    }

    fn render_settings_section(&self, companion: &Companion, cx: &App) -> impl IntoElement {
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

        section("Einstellungen", None, false, cx)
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
