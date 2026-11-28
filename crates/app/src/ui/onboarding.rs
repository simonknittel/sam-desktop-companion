//! The onboarding: the window shows it instead of the tabs until the owner
//! is signed in and selected the Star Citizen folder. Each step that is not
//! done is open. Thus after a sign-out, only the step "Anmelden" is open.

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName};
use gpui_kit::{
    AnyElement, App, Div, ElementId, IntoElement, ParentElement as _, SharedString, Styled as _,
    div, prelude::FluentBuilder as _, px,
};

use super::MainWindow;
use super::components::{ButtonKind, button, heading, note, secondary_text, truncated_text};
use crate::companion::Companion;
use crate::texts::{INSTALLATION_FOLDER_HINT_TEXT, NoteTone, folder_selection_problem_text};
use crate::theme::SamColors;

/// Narrower than the window, thus the lines of the texts stay short
const ONBOARDING_WIDTH: f32 = 520.;

enum StepState {
    /// The result of the step, for example the selected folder
    Done(SharedString),
    Open(AnyElement),
}

impl MainWindow {
    pub(super) fn render_onboarding(&self, cx: &App) -> AnyElement {
        let companion = self.companion.read(cx);
        let login = if companion.is_signed_in() {
            StepState::Done(signed_in_text(companion).into())
        } else {
            StepState::Open(self.render_login(cx).into_any_element())
        };
        let folder = match companion.installation_folder() {
            Some(folder) => StepState::Done(folder.display().to_string().into()),
            None => StepState::Open(self.render_folder_step(companion, cx).into_any_element()),
        };

        v_flex()
            .gap_4()
            .max_w(px(ONBOARDING_WIDTH))
            .child(heading("Einrichten", cx))
            .child(secondary_text(
                "Richte den SAM Desktop Companion in zwei Schritten ein.",
            ))
            .child(step(1, "Anmelden", login, cx))
            .child(step(2, "Star-Citizen-Ordner wählen", folder, cx))
            .into_any_element()
    }

    fn render_folder_step(&self, companion: &Companion, cx: &App) -> impl IntoElement {
        let entity = self.companion.clone();
        v_flex()
            .gap_3()
            .child(secondary_text(INSTALLATION_FOLDER_HINT_TEXT))
            .child(
                h_flex().child(
                    button(
                        "select-installation-folder",
                        Some(IconName::FolderOpen),
                        "Ordner wählen",
                        ButtonKind::Primary,
                        cx,
                    )
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |companion, cx| companion.select_installation_folder(cx));
                    }),
                ),
            )
            .children(
                companion.folder_selection_problem().map(|problem| {
                    note(NoteTone::Error, folder_selection_problem_text(problem), cx)
                }),
            )
    }
}

fn signed_in_text(companion: &Companion) -> String {
    match companion.identity() {
        Some(identity) => format!("Angemeldet als {}", identity.handle),
        None => "Angemeldet".to_owned(),
    }
}

/// A step in a frame: the number or the check mark of a done step, the title,
/// and the content of an open step or the result of a done step
fn step(number: usize, title: &str, state: StepState, cx: &App) -> Div {
    let theme = cx.theme();
    let marker = match &state {
        StepState::Done(_) => Icon::new(IconName::CircleCheck)
            .size_5()
            .text_color(theme.success)
            .into_any_element(),
        StepState::Open(_) => div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_5()
            .rounded_full()
            .border_1()
            .border_color(theme.primary)
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .text_color(theme.primary)
            .child(number.to_string())
            .into_any_element(),
    };

    v_flex()
        .gap_3()
        .p_4()
        .rounded(theme.radius)
        .border_1()
        .border_color(SamColors::subtle_border())
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(marker)
                .child(heading(title, cx)),
        )
        .map(|frame| match state {
            StepState::Done(result) => frame.child(
                div()
                    .flex()
                    .text_sm()
                    .text_color(SamColors::secondary_text())
                    .child(truncated_text(
                        ElementId::from(("onboarding-step-result", number)),
                        result,
                    )),
            ),
            StepState::Open(content) => frame.child(content),
        })
}
