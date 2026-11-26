// A release build on Windows opens no console window next to the program
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui_kit::component::label::Label;
use gpui_kit::*;

const PROGRAM_NAME: &str = "SAM Desktop Companion";

/// The width of the sharing popover of SAM (42rem), thus the settings have the
/// same layout
const WINDOW_WIDTH: f32 = 672.;
const WINDOW_HEIGHT: f32 = 720.;

struct MainWindow;

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(Label::new(PROGRAM_NAME))
    }
}

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                cx,
            )),
            titlebar: Some(TitlebarOptions {
                title: Some(PROGRAM_NAME.into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| MainWindow)) {
            eprintln!("The window did not open: {error:#}");
            cx.quit();
        }
    });
}
