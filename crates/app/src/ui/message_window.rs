//! A short message before the program ends, for example at a second start

use gpui_kit::base::v_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, AppContext as _, Context, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, WindowBounds, WindowOptions, px, size,
};

use super::background::sam_background;
use super::components::{ButtonKind, button, heading, secondary_text};
use super::title_bar::{TITLE_BAR_HEIGHT, TitleBar, titlebar_options};

const MESSAGE_WINDOW_WIDTH: f32 = 440.;
/// Without the title bar
const MESSAGE_HEIGHT: f32 = 200.;

struct MessageWindow {
    title: SharedString,
    text: SharedString,
}

impl Render for MessageWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(sam_background())
            .child(TitleBar::default())
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .p_4()
                    .child(heading(&self.title, cx))
                    .child(secondary_text(self.text.clone()))
                    .child(
                        button("close", None, "Schließen", ButtonKind::Primary, cx)
                            .on_click(|_, _, cx| cx.quit()),
                    ),
            )
    }
}

/// The program ends when the owner closes the window
pub fn open_message_window(title: &str, text: &str, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            size(
                px(MESSAGE_WINDOW_WIDTH),
                px(MESSAGE_HEIGHT) + TITLE_BAR_HEIGHT,
            ),
            cx,
        )),
        titlebar: Some(titlebar_options()),
        is_resizable: false,
        app_id: Some(crate::APP_ID.to_owned()),
        ..Default::default()
    };
    let title = SharedString::from(title.to_owned());
    let text = SharedString::from(text.to_owned());
    if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(|_| MessageWindow { title, text })
    }) {
        tracing::error!(%error, "the message window did not open");
        cx.quit();
    }
}
