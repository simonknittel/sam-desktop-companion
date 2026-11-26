//! The windows of the program. The main window has the layout of the
//! sharing popover of SAM (`components/sharing-popover/` of the Remote
//! Control Program in the app of SAM).

mod account_tab;
mod components;
mod connectors_tab;
mod message_window;
mod older_entries_part;
mod runtime_tab;

use std::collections::BTreeSet;

use gpui_kit::base::{Tab, Tabs, h_flex, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, px,
};

pub use message_window::open_message_window;

use crate::companion::Companion;
use crate::older_entries::{DATE_PLACEHOLDER, DateRangeError};
use crate::theme::SamColors;

/// The width of the sharing popover of SAM (42rem), thus the settings have the
/// same layout
pub const WINDOW_WIDTH: f32 = 672.;
pub const WINDOW_HEIGHT: f32 = 760.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainTab {
    Runtime,
    Connectors,
    Account,
}

impl MainTab {
    const ALL: [Self; 3] = [Self::Runtime, Self::Connectors, Self::Account];

    fn label(self) -> &'static str {
        match self {
            Self::Runtime => "Runtime",
            Self::Connectors => "Connectors",
            Self::Account => "Konto",
        }
    }
}

/// The parts that the owner opened. The parts of the next steps open by
/// themselves, like in the sharing popover.
#[derive(Clone, Copy, Debug, Default)]
struct OpenParts {
    game_logs: bool,
    guide: bool,
    types: bool,
    older_entries: bool,
    grpc: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    GameLogs,
    Guide,
    Types,
    OlderEntries,
    Grpc,
}

pub struct MainWindow {
    companion: Entity<Companion>,
    tab: MainTab,
    open_parts: OpenParts,
    /// The connector needed the owner at the last render
    did_game_logs_need_owner: bool,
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

        let mut subscriptions = vec![cx.observe(&companion, |_, _, cx| cx.notify())];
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
            tab: MainTab::Runtime,
            open_parts: OpenParts::default(),
            did_game_logs_need_owner: false,
            first_day_input,
            last_day_input,
            date_range_error: None,
            counted_types: None,
            has_tray,
            _subscriptions: subscriptions,
        }
    }

    fn is_open(&self, part: Part) -> bool {
        match part {
            Part::GameLogs => self.open_parts.game_logs,
            Part::Guide => self.open_parts.guide,
            Part::Types => self.open_parts.types,
            Part::OlderEntries => self.open_parts.older_entries,
            Part::Grpc => self.open_parts.grpc,
        }
    }

    fn set_open(&mut self, part: Part, is_open: bool) {
        let open = match part {
            Part::GameLogs => &mut self.open_parts.game_logs,
            Part::Guide => &mut self.open_parts.guide,
            Part::Types => &mut self.open_parts.types,
            Part::OlderEntries => &mut self.open_parts.older_entries,
            Part::Grpc => &mut self.open_parts.grpc,
        };
        *open = is_open;
    }

    fn toggle_listener(
        &self,
        part: Part,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |view, _, _, cx| {
            let is_open = view.is_open(part);
            view.set_open(part, !is_open);
            cx.notify();
        })
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mono_font = theme.mono_font_family.clone();
        let ring = theme.ring;
        let last_index = MainTab::ALL.len() - 1;

        Tabs::new("main-tabs")
            .flex()
            .children(MainTab::ALL.into_iter().enumerate().map(|(index, tab)| {
                let is_selected = self.tab == tab;
                Tab::new(("main-tab", index))
                    .selected(is_selected)
                    .set_position(index + 1, MainTab::ALL.len())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.tab = tab;
                        cx.notify();
                    }))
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
                    .when_last(index == last_index)
                    .map_selection(is_selected, ring)
                    .child(tab.label().to_uppercase())
            }))
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let companion = self.companion.read(cx);
        if !companion.is_login_ready() {
            return components::secondary_text("Wird geladen …").into_any_element();
        }
        if !companion.is_signed_in() {
            return self.render_login(cx).into_any_element();
        }

        let tab_content = match self.tab {
            MainTab::Runtime => self.render_runtime_tab(cx),
            MainTab::Connectors => self.render_connectors_tab(cx),
            MainTab::Account => self.render_account_tab(cx),
        };
        v_flex()
            .gap_4()
            .child(self.render_tabs(cx))
            .child(tab_content)
            .into_any_element()
    }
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
        let address = self.companion.read(cx).address().to_string();

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(SamColors::subtle_border())
                    .child(components::heading(crate::PROGRAM_NAME, cx))
                    .child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(components::truncated_text("address", address.into())),
                    ),
            )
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
