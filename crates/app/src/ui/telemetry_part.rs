//! The parts "Verbindung" and "Aktionen" of the tab of Game Telemetry: the
//! state of the connection to the game, the field of the passphrase, and
//! the switch of the actions of SAM

use companion_core::grpc::GrpcConnection;
use companion_core::runtime::GrpcConnectorSnapshot;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::Input;
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window, div};

use super::components::{
    ButtonKind, button, note, secondary_text, status_indicator, summary_text, switch_row,
};
use super::{MainWindow, Part};
use crate::companion::PassphraseStorage;
use crate::texts::{NoteTone, passphrase_error_text};

/// The connection to the game, in the header of the part "Verbindung"
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionSummary {
    Connected,
    PassphraseMissing,
    PassphraseWrong,
    GameWithoutPassphrase,
    NotConnected,
}

impl ConnectionSummary {
    /// While the program reads the stored passphrase, the runtime has no
    /// passphrase yet: that is not a missing passphrase
    fn of(connection: GrpcConnection, is_passphrase_loading: bool) -> Self {
        match connection {
            GrpcConnection::Connected => Self::Connected,
            GrpcConnection::PassphraseMissing if !is_passphrase_loading => Self::PassphraseMissing,
            GrpcConnection::PassphraseWrong => Self::PassphraseWrong,
            GrpcConnection::GameWithoutPassphrase => Self::GameWithoutPassphrase,
            GrpcConnection::PassphraseMissing
            | GrpcConnection::Stopped
            | GrpcConnection::Connecting
            | GrpcConnection::GameNotFound
            | GrpcConnection::MessageNotValid
            | GrpcConnection::Failed => Self::NotConnected,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Connected => "Verbunden",
            Self::PassphraseMissing => "Passphrase fehlt",
            Self::PassphraseWrong => "Passphrase falsch",
            Self::GameWithoutPassphrase => "Passphrase fehlt im Spiel",
            Self::NotConnected => "Nicht verbunden",
        }
    }
}

impl MainWindow {
    /// The state of the connection, the instruction for the settings of the
    /// game, and the field of the passphrase
    pub(super) fn render_grpc_settings_part(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let companion = self.companion.read(cx);
        let storage = companion.passphrase_storage();
        let has_passphrase = companion.has_game_telemetry_passphrase();
        let summary = ConnectionSummary::of(grpc.connection, storage == PassphraseStorage::Loading);
        let theme = cx.theme();
        let color = match summary {
            ConnectionSummary::Connected => theme.success,
            ConnectionSummary::PassphraseMissing | ConnectionSummary::GameWithoutPassphrase => {
                theme.warning
            }
            ConnectionSummary::PassphraseWrong => theme.danger,
            ConnectionSummary::NotConnected => theme.muted_foreground,
        };

        self.render_part(
            Part::GrpcSettings,
            "Verbindung",
            Some(status_indicator(color, summary.text()).into_any_element()),
            || {
                let mut content = vec![
                    secondary_text(
                        "Stelle in Star Citizen unter „Options“ › „Comms, FOIP, VR & Head Tracking“ ganz unten „Game Telemetry“ auf „Yes“. Ein Klick auf „Game Telemetry Passphrase“ kopiert die Passphrase. Füge sie hier ein und speichere sie.",
                    )
                    .into_any_element(),
                    self.render_passphrase_field(cx),
                ];
                content.extend(self.render_passphrase_state(
                    summary,
                    storage,
                    has_passphrase,
                    cx,
                ));
                content
            },
            cx,
        )
    }

    fn render_passphrase_field(&self, cx: &Context<Self>) -> AnyElement {
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.passphrase_input)),
            )
            .child(
                button(
                    "save-passphrase",
                    None,
                    "Speichern",
                    ButtonKind::Primary,
                    cx,
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    view.save_passphrase(window, cx);
                })),
            )
            .into_any_element()
    }

    /// One line: an error of the field, a refusal of the game, or where the
    /// passphrase is
    fn render_passphrase_state(
        &self,
        summary: ConnectionSummary,
        storage: PassphraseStorage,
        has_passphrase: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(error) = self.passphrase_error {
            return Some(
                note(NoteTone::Error, passphrase_error_text(error), cx).into_any_element(),
            );
        }
        if summary == ConnectionSummary::PassphraseWrong {
            return Some(
                note(
                    NoteTone::Error,
                    "Star Citizen hat die Passphrase abgelehnt. Kopiere sie erneut aus den Einstellungen des Spiels und speichere sie hier.",
                    cx,
                )
                .into_any_element(),
            );
        }
        if summary == ConnectionSummary::GameWithoutPassphrase {
            return Some(
                note(
                    NoteTone::Warning,
                    "Star Citizen hat noch keine Passphrase für Game Telemetry. Prüfe in den Einstellungen des Spiels, ob „Game Telemetry“ auf „Yes“ steht.",
                    cx,
                )
                .into_any_element(),
            );
        }
        if !has_passphrase {
            return None;
        }
        Some(match storage {
            PassphraseStorage::MemoryOnly => note(
                NoteTone::Warning,
                "Die Passphrase konnte nicht dauerhaft gespeichert werden. Sie gilt nur, bis du den SAM Desktop Companion beendest.",
                cx,
            )
            .into_any_element(),
            PassphraseStorage::Saving => secondary_text("Wird gespeichert …").into_any_element(),
            PassphraseStorage::Loading | PassphraseStorage::Stored => {
                status_indicator(cx.theme().success, "Passphrase gespeichert").into_any_element()
            }
        })
    }

    /// The field empties after a valid passphrase, thus the passphrase does
    /// not stay in the window
    pub(super) fn save_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.passphrase_input.read(cx).value();
        let result = self.companion.update(cx, |companion, cx| {
            companion.save_game_telemetry_passphrase(&text, cx)
        });
        match result {
            Ok(()) => {
                self.passphrase_error = None;
                self.passphrase_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            Err(error) => self.passphrase_error = Some(error),
        }
        cx.notify();
    }

    /// The switch "Aktionen aus SAM erlauben"
    pub(super) fn render_grpc_actions_part(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let summary = if grpc.are_actions_on { "An" } else { "Aus" };
        self.render_part(
            Part::GrpcActions,
            "Aktionen",
            Some(summary_text("grpc-actions-summary", summary.to_owned())),
            || {
                let entity = self.companion.clone();
                vec![
                    v_flex()
                        .gap_1()
                        .child(secondary_text(
                            "Damit können du und alle, denen du in SAM Zugriff gibst, Aktionen in deinem Spiel auslösen.",
                        ))
                        .child(secondary_text(
                            "In Star Citizen muss dafür auch „Game Telemetry Actions“ auf „Yes“ stehen.",
                        ))
                        .into_any_element(),
                    switch_row(
                        "grpc-actions-switch",
                        "Aktionen aus SAM erlauben".into(),
                        grpc.are_actions_on,
                        false,
                        cx,
                    )
                    .on_change(move |is_on, _, _, cx| {
                        entity.update(cx, |companion, _| companion.set_game_actions(is_on));
                    })
                    .into_any_element(),
                ]
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_passphrase_shows_only_after_the_read_of_the_credential_store() {
        assert_eq!(
            ConnectionSummary::of(GrpcConnection::PassphraseMissing, true),
            ConnectionSummary::NotConnected
        );
        assert_eq!(
            ConnectionSummary::of(GrpcConnection::PassphraseMissing, false),
            ConnectionSummary::PassphraseMissing
        );
        assert_eq!(
            ConnectionSummary::of(GrpcConnection::PassphraseWrong, true),
            ConnectionSummary::PassphraseWrong
        );
        assert_eq!(
            ConnectionSummary::of(GrpcConnection::GameNotFound, false),
            ConnectionSummary::NotConnected
        );
        assert_eq!(
            ConnectionSummary::of(GrpcConnection::Connected, false),
            ConnectionSummary::Connected
        );
    }
}
