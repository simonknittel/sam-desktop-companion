//! The title bar of the windows: the program name, the state of the
//! connection to SAM in the main window, and the window buttons.
//!
//! - Windows: the bar replaces the title bar of the system
//!   (`appears_transparent`). The hit test of GPUI gives the areas of the bar
//!   (`WindowControlArea`) to Windows. Thus Windows itself moves the window
//!   and snaps it to the edges of the screen.
//! - Linux: the desktop draws the frame (server-side decorations, the default
//!   of GPUI), and the bar has no window buttons. A desktop without
//!   server-side decorations (for example GNOME on Wayland) gives client-side
//!   decorations. Then the bar also has the window buttons and moves the
//!   window, and the root of GPUI Kit draws the resize borders.
//!
//! The bar has no maximize button and does not maximize at a double click:
//! a maximize changes the width, and the owner changes only the height of
//! the main window (see `crate::fixed_width`).

use gpui_kit::base::{Button, GlobalState, h_flex};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName};
use gpui_kit::{
    App, BoxShadow, Decorations, Div, InteractiveElement as _, IntoElement, MouseButton,
    MouseMoveEvent, ParentElement as _, Pixels, RenderOnce, Stateful,
    StatefulInteractiveElement as _, Styled as _, TitlebarOptions, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px,
};

use super::components::heading;
use crate::companion::ConnectionState;
use crate::texts::connection_state_text;
use crate::theme::SamColors;

/// On Windows, the top 8 pixels are the resize border (the hit test of GPUI).
/// The remaining 32 pixels are the height of the title bar of Windows 11.
pub const TITLE_BAR_HEIGHT: Pixels = px(40.);

/// The width of the window buttons of Windows 11
const WINDOW_BUTTON_WIDTH: Pixels = px(46.);

/// The title bar options of each window with a [`TitleBar`]
pub fn titlebar_options() -> TitlebarOptions {
    TitlebarOptions {
        // For the taskbar and the window switcher of the system
        title: Some(crate::PROGRAM_NAME.into()),
        // Hides the title bar of Windows. Linux ignores it.
        appears_transparent: true,
        traffic_light_position: None,
    }
}

#[derive(Default, IntoElement)]
pub struct TitleBar {
    connection_state: Option<ConnectionState>,
}

impl TitleBar {
    /// None: no state, for example before the setup
    pub fn connection_state(mut self, connection_state: Option<ConnectionState>) -> Self {
        self.connection_state = connection_state;
        self
    }
}

impl RenderOnce for TitleBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let has_window_buttons = cfg!(target_os = "windows") || is_client_decorated;

        // The window buttons are not in the drag area: the hit test of GPUI
        // gives the first area that contains the pointer, and a parent adds
        // its area before its children
        h_flex()
            .flex_none()
            .h(TITLE_BAR_HEIGHT)
            .border_b_1()
            .border_color(SamColors::subtle_border())
            .child(drag_area(
                self.connection_state,
                is_client_decorated,
                window,
                cx,
            ))
            .when(has_window_buttons, |bar| {
                bar.child(window_buttons(window, cx))
            })
    }
}

fn drag_area(
    connection_state: Option<ConnectionState>,
    is_client_decorated: bool,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let area = h_flex()
        .id("title-bar-drag-area")
        .flex_1()
        .min_w_0()
        .h_full()
        // The program name on the left, the state of the connection on the
        // right, next to the window buttons
        .justify_between()
        .gap_4()
        .px_4()
        .window_control_area(WindowControlArea::Drag)
        // On Windows, the move loop of the system takes the release of the
        // press. A text selection would then follow the pointer.
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            GlobalState::suppress_text_selection(cx);
        });
    let area = if is_client_decorated {
        move_window_on_drag(area, window, cx)
    } else {
        area
    };

    area.child(heading(crate::PROGRAM_NAME, cx).flex_none())
        .when_some(connection_state, |area, state| {
            area.child(connection_indicator(state, cx))
        })
}

/// A colored dot and the short state
fn connection_indicator(state: ConnectionState, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let color = match state {
        ConnectionState::Connected => theme.success,
        ConnectionState::Connecting => theme.warning,
        ConnectionState::NotConnected => theme.danger,
    };
    h_flex()
        .flex_none()
        .gap_2()
        .items_center()
        .text_sm()
        .text_color(SamColors::secondary_text())
        .child(div().flex_none().size_2().rounded_full().bg(color))
        .child(connection_state_text(state))
}

/// The pressed state of the left mouse button on the drag area
#[derive(Default)]
struct DragPress {
    is_pressed: bool,
}

/// For client-side decorations on Linux. The move starts at the first motion
/// after the press.
fn move_window_on_drag(area: Stateful<Div>, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let press = window.use_keyed_state("title-bar-drag-press", cx, |_, _| DragPress::default());

    area.on_mouse_down(
        MouseButton::Left,
        window.listener_for(&press, |press, _, _, _| press.is_pressed = true),
    )
    .on_mouse_up(
        MouseButton::Left,
        window.listener_for(&press, |press, _, _, _| press.is_pressed = false),
    )
    .on_mouse_down_out(window.listener_for(&press, |press, _, _, _| press.is_pressed = false))
    .on_mouse_move(
        window.listener_for(&press, |press, event: &MouseMoveEvent, window, _| {
            if press.is_pressed && event.pressed_button == Some(MouseButton::Left) {
                window.start_window_move();
            }
            press.is_pressed = false;
        }),
    )
    .when(window.window_controls().window_menu, |area| {
        area.on_mouse_down(MouseButton::Right, |event, window, _| {
            window.show_window_menu(event.position);
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowButton {
    Minimize,
    Close,
}

impl WindowButton {
    fn id(self) -> &'static str {
        match self {
            Self::Minimize => "window-minimize",
            Self::Close => "window-close",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimieren",
            Self::Close => "Schließen",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::Close => IconName::WindowClose,
        }
    }

    fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Close => WindowControlArea::Close,
        }
    }

    fn run(self, window: &mut Window) {
        match self {
            Self::Minimize => window.minimize_window(),
            // Like the close button of the system: the observer of the
            // closed windows keeps the program in the tray
            Self::Close => window.remove_window(),
        }
    }
}

fn window_buttons(window: &Window, cx: &App) -> impl IntoElement {
    let can_minimize = window.is_minimizable() && window.window_controls().minimize;

    h_flex()
        .flex_none()
        .h_full()
        .when(can_minimize, |buttons| {
            buttons.child(window_button(WindowButton::Minimize, cx))
        })
        .child(window_button(WindowButton::Close, cx))
}

fn window_button(button: WindowButton, cx: &App) -> Button {
    let theme = cx.theme();
    let (hover_background, hover_text, active_background) = match button {
        WindowButton::Close => (
            theme.primary,
            theme.primary_foreground,
            theme.primary_active,
        ),
        WindowButton::Minimize => (
            SamColors::hover_background(),
            theme.foreground,
            SamColors::active_background(),
        ),
    };
    let ring = theme.ring;

    Button::new(button.id())
        .accessibility_label(button.label())
        .flex_none()
        .w(WINDOW_BUTTON_WIDTH)
        .h_full()
        .text_color(SamColors::secondary_text())
        .hover(move |style| style.bg(hover_background).text_color(hover_text))
        .active(move |style| style.bg(active_background).text_color(hover_text))
        // The focus ring of the other controls is outside of the control. The
        // edge of the window would cut it off.
        .focus_visible(move |style| {
            style.shadow(vec![
                BoxShadow::new(px(0.), px(0.), ring)
                    .spread_radius(px(2.))
                    .inset(),
            ])
        })
        .window_control_area(button.area())
        // Like the window buttons of the system, a press does not move the
        // focus
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |event, window, _| {
            // Windows runs a click of the pointer itself, after the hit test
            if cfg!(target_os = "windows") && !event.is_keyboard() {
                return;
            }
            button.run(window);
        })
        .child(Icon::new(button.icon()).size_4())
}
