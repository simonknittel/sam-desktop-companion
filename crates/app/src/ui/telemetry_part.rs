//! The part "Einstellungen" of the gRPC tab: the telemetry of each
//! environment folder, and the dialog that turns it on or off after the
//! confirmation of the owner

use std::path::PathBuf;

use companion_core::grpc::{GrpcConnection, UserConfigurationState};
use companion_core::runtime::{
    GrpcConnectorSnapshot, GrpcEnvironment, UserConfigurationRequestId, UserConfigurationWrite,
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::dialog::Dialog;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
};

use super::components::{ButtonKind, button, collapsible, note, secondary_text, status_indicator};
use super::{MainWindow, Part};
use crate::companion::UserConfigurationRequestState;
use crate::texts::NoteTone;

/// The telemetry of one environment folder
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TelemetryState {
    /// The connector is connected to the game of the environment folder
    Connected,
    /// `USER.cfg` turns the gRPC server and the telemetry on, but the
    /// connector is not connected to the game of the environment folder
    NotConnected,
    /// `USER.cfg` is missing, cannot be read, or does not turn the telemetry
    /// on
    Off,
}

impl TelemetryState {
    /// A file that turns the telemetry off shows `Off` at once, also while
    /// the game still sends until its next start. A game that sends has the
    /// telemetry on, also with a file that the program cannot read.
    fn of(environment: &GrpcEnvironment) -> Self {
        let user_configuration = &environment.user_configuration;
        if user_configuration.is_telemetry_on() {
            if environment.is_connected {
                Self::Connected
            } else {
                Self::NotConnected
            }
        } else if environment.is_connected
            && *user_configuration == UserConfigurationState::NotReadable
        {
            Self::Connected
        } else {
            Self::Off
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Connected => "Verbunden",
            Self::NotConnected => "Nicht verbunden",
            Self::Off => "Deaktiviert",
        }
    }
}

/// The dialog of "Telemetrie aktivieren" or "Telemetrie deaktivieren" for
/// one environment folder
#[derive(Clone, Debug)]
pub(super) struct TelemetryChange {
    environment_name: String,
    environment_folder: PathBuf,
    /// True for "Telemetrie aktivieren"
    is_on: bool,
    stage: TelemetryChangeStage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TelemetryChangeStage {
    WaitingForConfirmation,
    Writing(UserConfigurationRequestId),
    /// The owner can confirm again
    Failed,
    NotChangeable,
}

impl TelemetryChange {
    fn title(&self) -> SharedString {
        let action = if self.is_on {
            "aktivieren"
        } else {
            "deaktivieren"
        };
        format!("Telemetrie für {} {action}?", self.environment_name).into()
    }

    fn confirm_label(&self) -> &'static str {
        if self.is_on {
            "Aktivieren"
        } else {
            "Deaktivieren"
        }
    }

    fn error_text(&self) -> Option<&'static str> {
        match self.stage {
            TelemetryChangeStage::Failed => Some("Das hat nicht geklappt. Versuche es erneut."),
            TelemetryChangeStage::NotChangeable => {
                Some("Diese Datei kann der SAM Desktop Companion nicht ändern. Ändere sie selbst.")
            }
            TelemetryChangeStage::WaitingForConfirmation | TelemetryChangeStage::Writing(_) => None,
        }
    }
}

impl MainWindow {
    /// The telemetry of each environment folder. The header shows the
    /// connection to the game.
    pub(super) fn render_grpc_settings_part(
        &self,
        grpc: &GrpcConnectorSnapshot,
        cx: &Context<Self>,
    ) -> AnyElement {
        let summary = (grpc.connection == GrpcConnection::Connected)
            .then(|| status_indicator(cx.theme().success, "Verbunden").into_any_element());
        let toggle = self.toggle_listener(Part::GrpcSettings, cx);
        let is_open = self.is_open(Part::GrpcSettings);
        let content = if !is_open {
            Vec::new()
        } else if grpc.environments.is_empty() {
            vec![
                note(
                    NoteTone::Info,
                    "Im Star-Citizen-Ordner wurde kein Spiel gefunden.",
                    cx,
                )
                .into_any_element(),
            ]
        } else {
            vec![
                secondary_text(
                    "Zeigt für jedes Environment, ob die Telemetrie an ist und ob sich der SAM Desktop Companion mit dem Spiel verbinden konnte.",
                )
                .into_any_element(),
                self.render_environment_rows(&grpc.environments, cx),
            ]
        };
        collapsible(
            "grpc-settings",
            "Einstellungen",
            summary,
            is_open,
            toggle,
            || content,
            cx,
        )
        .id("grpc-settings-part")
        .anchor_scroll(self.part_anchor(Part::GrpcSettings))
        .into_any_element()
    }

    /// Two columns: the names, as wide as the longest name (for example
    /// TECH-PREVIEW), and the states with their buttons. Each cell has the
    /// height of a button, thus the cells of a row stay on one line.
    fn render_environment_rows(
        &self,
        environments: &[GrpcEnvironment],
        cx: &Context<Self>,
    ) -> AnyElement {
        let names = environments.iter().map(|environment| {
            div()
                .flex()
                .h_8()
                .items_center()
                .whitespace_nowrap()
                .text_color(cx.theme().muted_foreground)
                .child(environment.name.clone())
        });
        h_flex()
            .items_start()
            .gap_3()
            .text_sm()
            .child(v_flex().flex_none().gap_3().children(names))
            .child(
                v_flex().flex_1().min_w_0().gap_3().children(
                    environments
                        .iter()
                        .map(|environment| self.render_environment_state(environment, cx)),
                ),
            )
            .into_any_element()
    }

    /// The state of the telemetry of the environment folder, and its button
    fn render_environment_state(
        &self,
        environment: &GrpcEnvironment,
        cx: &Context<Self>,
    ) -> AnyElement {
        let state = TelemetryState::of(environment);
        let theme = cx.theme();
        let color = match state {
            TelemetryState::Connected => theme.success,
            TelemetryState::NotConnected => theme.warning,
            TelemetryState::Off => theme.muted_foreground,
        };
        let is_on = state != TelemetryState::Off;
        let (label, kind) = if is_on {
            ("Telemetrie deaktivieren", ButtonKind::Muted)
        } else {
            ("Telemetrie aktivieren", ButtonKind::Primary)
        };
        let change = TelemetryChange {
            environment_name: environment.name.clone(),
            environment_folder: environment.folder.clone(),
            is_on: !is_on,
            stage: TelemetryChangeStage::WaitingForConfirmation,
        };
        let id = ElementId::from(SharedString::from(format!(
            "telemetry-{}",
            environment.name
        )));

        h_flex()
            .h_8()
            .gap_2()
            .items_center()
            .justify_between()
            .child(status_indicator(color, state.text()))
            .child(button(id, None, label, kind, cx).on_click(cx.listener(
                move |view, _, window, cx| {
                    view.open_telemetry_dialog(change.clone(), window, cx);
                },
            )))
            .into_any_element()
    }

    fn open_telemetry_dialog(
        &mut self,
        change: TelemetryChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.telemetry_change = Some(change);
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, cx| telemetry_dialog(dialog, &view, cx));
        cx.notify();
    }

    fn confirm_telemetry_change(&mut self, cx: &mut Context<Self>) {
        let Some(change) = &mut self.telemetry_change else {
            return;
        };
        if matches!(change.stage, TelemetryChangeStage::Writing(_)) {
            return;
        }
        let request_id = self.companion.update(cx, |companion, _| {
            companion.set_grpc_server(change.environment_folder.clone(), change.is_on)
        });
        change.stage = match request_id {
            Some(request_id) => TelemetryChangeStage::Writing(request_id),
            None => TelemetryChangeStage::Failed,
        };
        cx.notify();
    }

    /// At each change of the companion: a successful write closes the
    /// dialog, and the row shows the new state. A stop of the runtime
    /// before the result is an error.
    pub(super) fn handle_telemetry_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(TelemetryChange {
            stage: TelemetryChangeStage::Writing(request_id),
            ..
        }) = self.telemetry_change
        else {
            return;
        };

        let stage = match self
            .companion
            .read(cx)
            .user_configuration_request_state(request_id)
        {
            UserConfigurationRequestState::Waiting => return,
            UserConfigurationRequestState::Done(UserConfigurationWrite::Done) => {
                self.telemetry_change = None;
                window.close_dialog(cx);
                return;
            }
            UserConfigurationRequestState::Done(UserConfigurationWrite::NotChangeable) => {
                TelemetryChangeStage::NotChangeable
            }
            UserConfigurationRequestState::Done(UserConfigurationWrite::Failed)
            | UserConfigurationRequestState::Lost => TelemetryChangeStage::Failed,
        };
        if let Some(change) = &mut self.telemetry_change {
            change.stage = stage;
        }
    }
}

/// The builder of the dialog. It runs at each render of the window, thus it
/// shows the newest stage of the change.
fn telemetry_dialog(dialog: Dialog, view: &WeakEntity<MainWindow>, cx: &mut App) -> Dialog {
    let Some(change) = view
        .upgrade()
        .and_then(|view| view.read(cx).telemetry_change.clone())
    else {
        return dialog;
    };
    let is_writing = matches!(change.stage, TelemetryChangeStage::Writing(_));
    let (cancel_view, confirm_view, ok_view, close_view) =
        (view.clone(), view.clone(), view.clone(), view.clone());

    let cancel = button("telemetry-cancel", None, "Abbrechen", ButtonKind::Muted, cx).on_click(
        move |_, window, cx| {
            window.close_dialog(cx);
            end_telemetry_change(&cancel_view, cx);
        },
    );
    let confirm = button(
        "telemetry-confirm",
        None,
        change.confirm_label(),
        ButtonKind::Primary,
        cx,
    )
    .disabled(is_writing)
    .on_click(move |_, _, cx| confirm_telemetry_change(&confirm_view, cx));

    dialog
        .close_button(false)
        .title(change.title())
        .child(
            v_flex()
                .gap_3()
                .child(secondary_text(
                    "Die Änderung wirkt erst nach einem Neustart von Star Citizen.",
                ))
                .children(
                    change
                        .error_text()
                        .map(|text| note(NoteTone::Error, text, cx)),
                ),
        )
        .footer(h_flex().justify_end().gap_2().child(cancel).child(confirm))
        // The key Enter. The dialog stays open until the result.
        .on_ok(move |_, _, cx| {
            confirm_telemetry_change(&ok_view, cx);
            false
        })
        // The key Escape and a click next to the dialog
        .on_close(move |_, _, cx| end_telemetry_change(&close_view, cx))
}

fn confirm_telemetry_change(view: &WeakEntity<MainWindow>, cx: &mut App) {
    let _ = view.update(cx, |view, cx| view.confirm_telemetry_change(cx));
}

fn end_telemetry_change(view: &WeakEntity<MainWindow>, cx: &mut App) {
    let _ = view.update(cx, |view, cx| {
        view.telemetry_change = None;
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    use companion_core::grpc::{GrpcServerLines, PortLine, SwitchLine};

    use super::*;

    fn environment(
        user_configuration: UserConfigurationState,
        is_connected: bool,
    ) -> GrpcEnvironment {
        GrpcEnvironment {
            name: "LIVE".to_owned(),
            folder: PathBuf::from("StarCitizen/LIVE"),
            user_configuration,
            is_connected,
        }
    }

    #[test]
    fn the_row_shows_the_telemetry_of_the_file_and_the_connection() {
        let on_lines = GrpcServerLines {
            server_enabled: SwitchLine::On,
            port: PortLine::Valid(2942),
            telemetry_enabled: SwitchLine::On,
        };
        let on = UserConfigurationState::Read(on_lines);
        let off = UserConfigurationState::Read(GrpcServerLines {
            server_enabled: SwitchLine::Off,
            port: PortLine::Valid(2942),
            telemetry_enabled: SwitchLine::Off,
        });
        let state = |user_configuration, is_connected| {
            TelemetryState::of(&environment(user_configuration, is_connected))
        };

        assert_eq!(state(on, true), TelemetryState::Connected);
        assert_eq!(state(on, false), TelemetryState::NotConnected);
        // The game takes the default port, like the connector
        for port in [PortLine::Missing, PortLine::NotValid] {
            let without_port = UserConfigurationState::Read(GrpcServerLines { port, ..on_lines });
            assert_eq!(state(without_port, true), TelemetryState::Connected);
            assert_eq!(state(without_port, false), TelemetryState::NotConnected);
        }
        assert_eq!(state(off, false), TelemetryState::Off);
        assert_eq!(
            state(UserConfigurationState::Missing, false),
            TelemetryState::Off
        );
        assert_eq!(
            state(UserConfigurationState::NotReadable, false),
            TelemetryState::Off
        );
        // Turned off while the game still sends
        assert_eq!(state(off, true), TelemetryState::Off);
        assert_eq!(
            state(UserConfigurationState::NotReadable, true),
            TelemetryState::Connected
        );
    }
}
