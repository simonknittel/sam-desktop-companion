//! The section "Konto" of the tab "Status", and the login before the sign-in

use companion_core::login::LoginStatus;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::IconName;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, prelude::FluentBuilder as _,
};

use super::MainWindow;
use super::components::{
    ButtonKind, button, definition_row, heading, note, secondary_text, section, truncated_text,
};
use crate::companion::{Companion, LoginAttempt};
use crate::texts::{
    NoteTone, SESSION_ENDED_TEXT, credential_store_problem_text, log_out_error_text,
    login_error_text,
};

fn credential_store_notes(companion: &Companion, cx: &App) -> Option<AnyElement> {
    companion
        .login_state()
        .credential_store_problem
        .map(|problem| {
            note(
                NoteTone::Warning,
                credential_store_problem_text(problem),
                cx,
            )
            .into_any_element()
        })
}

impl MainWindow {
    pub(super) fn render_account_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let companion = self.companion.read(cx);
        let handle: SharedString = companion
            .identity()
            .map_or_else(
                || "Wird geladen …".to_owned(),
                |identity| identity.handle.clone(),
            )
            .into();
        let entity = self.companion.clone();
        let log_out = button("log-out", None, "Abmelden", ButtonKind::Muted, cx)
            .disabled(companion.is_logging_out())
            .on_click(move |_, _, cx| {
                entity.update(cx, |companion, cx| companion.log_out(cx));
            })
            .into_any_element();

        section("Konto", Some(log_out), false, cx)
            .child(
                v_flex()
                    .gap_1()
                    .child(definition_row(
                        "Handle",
                        truncated_text("handle", handle),
                        cx,
                    ))
                    .child(definition_row(
                        "SAM",
                        truncated_text("sam-address", companion.address().to_string().into()),
                        cx,
                    )),
            )
            .children(credential_store_notes(companion, cx))
            .into_any_element()
    }

    /// Before the sign-in, the window shows only the login
    pub(super) fn render_login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let companion = self.companion.read(cx);
        let entity = self.companion.clone();

        let action = match companion.login_attempt() {
            Some(attempt) => render_waiting_login(attempt, &entity, cx),
            None => h_flex()
                .child(
                    button("log-in", None, "Anmelden", ButtonKind::Primary, cx).on_click(
                        move |_, _, cx| {
                            entity.update(cx, |companion, cx| companion.log_in(cx));
                        },
                    ),
                )
                .into_any_element(),
        };

        v_flex()
            .gap_4()
            .max_w(gpui_kit::px(520.))
            .child(heading("Anmelden", cx))
            .child(secondary_text(
                "Melde dich mit deinem Account von SAM an. Dein Browser öffnet SAM, und dort erlaubst du dem Desktop Companion den Zugriff.",
            ))
            .when(
                companion.login_state().status == LoginStatus::SessionEnded,
                |login| login.child(note(NoteTone::Warning, SESSION_ENDED_TEXT, cx)),
            )
            .child(action)
            .when_some(companion.login_error(), |login, error| {
                login.child(note(NoteTone::Error, login_error_text(error), cx))
            })
            .when_some(companion.log_out_error(), |login, error| {
                login.child(note(NoteTone::Warning, log_out_error_text(error), cx))
            })
            .children(credential_store_notes(companion, cx))
    }
}

/// The browser shows the consent page of SAM. Without a browser, the owner
/// opens the link by hand.
fn render_waiting_login(
    attempt: &LoginAttempt,
    companion: &gpui_kit::Entity<Companion>,
    cx: &App,
) -> AnyElement {
    let cancel_entity = companion.clone();
    let cancel = button("cancel-log-in", None, "Abbrechen", ButtonKind::Muted, cx).on_click(
        move |_, _, cx| {
            cancel_entity.update(cx, |companion, cx| companion.cancel_log_in(cx));
        },
    );

    let link = attempt
        .authorize_url
        .clone()
        .filter(|_| !attempt.is_browser_started)
        .map(|url| {
            let open_url = url.clone();
            let copied_url = url.clone();
            v_flex()
                .gap_2()
                .child(note(
                    NoteTone::Warning,
                    "Der Browser konnte nicht geöffnet werden. Öffne diesen Link in deinem Browser:",
                    cx,
                ))
                .child(
                    div()
                        .text_sm()
                        .child(truncated_text("authorize-url", url.into())),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            button(
                                "open-authorize-url",
                                Some(IconName::ExternalLink),
                                "Link öffnen",
                                ButtonKind::Secondary,
                                cx,
                            )
                            .on_click(move |_, _, cx| cx.open_url(&open_url)),
                        )
                        .child(
                            button(
                                "copy-authorize-url",
                                Some(IconName::Copy),
                                "Link kopieren",
                                ButtonKind::Secondary,
                                cx,
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copied_url.clone(),
                                ));
                            }),
                        ),
                )
        });

    v_flex()
        .gap_3()
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(secondary_text("Warte auf deine Bestätigung im Browser …"))
                .child(cancel),
        )
        .children(link)
        .into_any_element()
}
