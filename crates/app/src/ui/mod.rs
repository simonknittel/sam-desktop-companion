//! The windows of the program. The main window has the layout of the
//! sharing popover of SAM (`components/sharing-popover/` of the Remote
//! Control Program in the app of SAM).

mod account;
mod components;
mod connector_tabs;
mod folder_selection;
mod message_window;
mod older_entries_part;
mod onboarding;
mod settings_tab;
mod status_notes;
mod title_bar;

use std::collections::{BTreeSet, HashSet};

use gpui_kit::base::{Tab, Tabs, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, WindowBounds, div, point, px, size,
};

pub use message_window::open_message_window;
pub use title_bar::titlebar_options;

use companion_core::settings::WindowPlacement;

use crate::companion::Companion;
use crate::older_entries::{DATE_PLACEHOLDER, DateRangeError};
use crate::theme::SamColors;
use title_bar::TitleBar;

/// The width of the sharing popover of SAM (42rem), thus the settings have the
/// same layout. The owner changes only the height of the main window.
pub const WINDOW_WIDTH: f32 = 672.;
pub const WINDOW_HEIGHT: f32 = 760.;
pub const WINDOW_MIN_HEIGHT: f32 = 360.;

/// The stored placement of the main window. None when the title bar would
/// not be on a connected display, for example after the removal of a
/// monitor: then the window opens in the center.
pub fn restored_window_bounds(placement: WindowPlacement, cx: &App) -> Option<WindowBounds> {
    let bounds = Bounds {
        origin: point(px(placement.x as f32), px(placement.y as f32)),
        size: size(
            px(WINDOW_WIDTH),
            px((placement.height as f32).max(WINDOW_MIN_HEIGHT)),
        ),
    };
    let title_bar_center = point(
        bounds.origin.x + px(WINDOW_WIDTH / 2.),
        bounds.origin.y + title_bar::TITLE_BAR_HEIGHT / 2.,
    );
    cx.displays()
        .iter()
        .any(|display| display.bounds().contains(&title_bar_center))
        .then_some(WindowBounds::Windowed(bounds))
}

/// In logical pixels, like the bounds of GPUI
fn window_placement(window: &Window) -> WindowPlacement {
    let bounds = window.window_bounds().get_bounds();
    WindowPlacement {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        height: f32::from(bounds.size.height).round() as u32,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainTab {
    Connectors,
    Settings,
}

impl MainTab {
    const ALL: [Self; 2] = [Self::Connectors, Self::Settings];

    fn label(self) -> &'static str {
        match self {
            Self::Connectors => "Connectors",
            Self::Settings => "Einstellungen",
        }
    }
}

/// The sub-tabs of the tab "Connectors": one for each connector, like the
/// sub-tabs of the runtimes in the sharing popover of SAM
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectorTab {
    GameLogs,
    Grpc,
}

impl ConnectorTab {
    const ALL: [Self; 2] = [Self::GameLogs, Self::Grpc];

    fn label(self) -> &'static str {
        match self {
            Self::GameLogs => "Game Logs",
            Self::Grpc => "gRPC",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Guide,
    Types,
    OlderEntries,
}

pub struct MainWindow {
    companion: Entity<Companion>,
    tab: MainTab,
    connector_tab: ConnectorTab,
    /// The parts that the owner opened. Each part is closed until the owner
    /// opens it, like in the sharing popover.
    open_parts: HashSet<Part>,
    first_day_input: Entity<InputState>,
    last_day_input: Entity<InputState>,
    date_range_error: Option<DateRangeError>,
    /// The types (oldest versions) that were on at the start of the last
    /// count of the older entries
    counted_types: Option<BTreeSet<String>>,
    has_tray: bool,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(
        companion: Entity<Companion>,
        has_tray: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first_day_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(DATE_PLACEHOLDER));
        let last_day_input = cx.new(|cx| InputState::new(window, cx).placeholder(DATE_PLACEHOLDER));

        let mut subscriptions = vec![
            cx.observe(&companion, |_, _, cx| cx.notify()),
            cx.observe_window_bounds(window, |view, window, cx| {
                let placement = window_placement(window);
                view.companion.update(cx, |companion, _| {
                    companion.remember_window_placement(placement);
                });
            }),
        ];
        for input in [&first_day_input, &last_day_input] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |view, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => {
                        view.date_range_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => view.count_older_entries(cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            ));
        }

        Self {
            companion,
            tab: MainTab::Connectors,
            connector_tab: ConnectorTab::GameLogs,
            open_parts: HashSet::new(),
            first_day_input,
            last_day_input,
            date_range_error: None,
            counted_types: None,
            has_tray,
            _subscriptions: subscriptions,
        }
    }

    /// For a URL of the scheme or a click on a notification
    pub fn show_settings(&mut self, cx: &mut Context<Self>) {
        self.tab = MainTab::Settings;
        cx.notify();
    }

    fn is_open(&self, part: Part) -> bool {
        self.open_parts.contains(&part)
    }

    fn toggle_listener(
        &self,
        part: Part,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |view, _, _, cx| {
            if !view.open_parts.remove(&part) {
                view.open_parts.insert(part);
            }
            cx.notify();
        })
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mono_font = theme.mono_font_family.clone();
        let ring = theme.ring;

        Tabs::new("main-tabs")
            .flex()
            .children(MainTab::ALL.into_iter().enumerate().map(|(index, tab)| {
                styled_tab(
                    ("main-tab", index),
                    tab.label(),
                    self.tab == tab,
                    (index, MainTab::ALL.len()),
                    &mono_font,
                    ring,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.tab = tab;
                    cx.notify();
                }))
            }))
    }

    pub(super) fn render_connector_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mono_font = theme.mono_font_family.clone();
        let ring = theme.ring;

        Tabs::new("connector-tabs")
            .flex()
            .children(
                ConnectorTab::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        styled_tab(
                            ("connector-tab", index),
                            tab.label(),
                            self.connector_tab == tab,
                            (index, ConnectorTab::ALL.len()),
                            &mono_font,
                            ring,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.connector_tab = tab;
                            cx.notify();
                        }))
                    }),
            )
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let companion = self.companion.read(cx);
        if !companion.is_login_ready() {
            return components::secondary_text("Wird geladen …").into_any_element();
        }
        if !companion.is_set_up() {
            return self.render_onboarding(cx);
        }

        let tab_content = match self.tab {
            MainTab::Connectors => self.render_connectors_tab(cx),
            MainTab::Settings => self.render_settings_tab(cx),
        };
        v_flex()
            .gap_4()
            .children(self.render_status_notes(cx))
            .child(self.render_tabs(cx))
            .child(tab_content)
            .into_any_element()
    }
}

/// One tab in the look of the tabs of SAM. `position` is the index of the
/// tab and the count of the tabs of its list.
fn styled_tab(
    id: (&'static str, usize),
    label: &str,
    is_selected: bool,
    position: (usize, usize),
    mono_font: &SharedString,
    ring: gpui_kit::Hsla,
) -> Tab {
    let (index, count) = position;
    Tab::new(id)
        .selected(is_selected)
        .set_position(index + 1, count)
        .flex()
        .items_center()
        .h_8()
        .px_3()
        .border_1()
        .border_color(SamColors::tab_border())
        .font_family(mono_font.clone())
        .text_sm()
        .cursor_pointer()
        .when_first(index == 0)
        .when_last(index + 1 == count)
        .map_selection(is_selected, ring)
        .child(label.to_uppercase())
}

/// The look of the tabs of SAM: one bordered row with rounded ends
trait TabStyle: Sized {
    fn when_first(self, is_first: bool) -> Self;
    fn when_last(self, is_last: bool) -> Self;
    fn map_selection(self, is_selected: bool, ring: gpui_kit::Hsla) -> Self;
}

impl TabStyle for Tab {
    fn when_first(self, is_first: bool) -> Self {
        if is_first {
            self.rounded_l(px(4.))
        } else {
            self.border_l_0()
        }
    }

    fn when_last(self, is_last: bool) -> Self {
        if is_last {
            self.rounded_r(px(4.))
        } else {
            self
        }
    }

    fn map_selection(self, is_selected: bool, ring: gpui_kit::Hsla) -> Self {
        let tab = self.focus_visible(move |style| {
            style.shadow(vec![gpui_kit::base::box_shadow(
                px(0.),
                px(0.),
                px(0.),
                px(2.),
                ring,
            )])
        });
        if is_selected {
            tab.bg(SamColors::tab()).text_color(gpui_kit::white())
        } else {
            tab.text_color(SamColors::tab())
                .hover(|style| {
                    style
                        .border_color(SamColors::tab_hover())
                        .text_color(SamColors::tab_hover())
                })
                .active(|style| style.text_color(SamColors::tab_border()))
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(cx);
        let connection_state = self.companion.read(cx).connection_state();

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(TitleBar::default().connection_state(connection_state))
            .child(
                div()
                    .id("main-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(div().p_4().child(content)),
            )
    }
}
