//! The windows of the program. The main window has the layout of the
//! sharing popover of SAM (`components/sharing-popover/` of the Remote
//! Control Program in the app of SAM).

mod account;
mod background;
mod components;
mod connector_tabs;
mod folder_selection;
mod licenses_part;
mod message_window;
mod older_entries_part;
mod onboarding;
mod settings_tab;
mod status_notes;
mod telemetry_part;
mod title_bar;
mod update_notes;
mod update_section;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use companion_core::grpc::PassphraseNotValidError;

use gpui_kit::base::{Tabs, v_flex};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollAnchor, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowBounds, div, point,
    px, size,
};

pub use message_window::open_message_window;
pub use title_bar::titlebar_options;

use companion_core::settings::WindowPlacement;

use crate::companion::Companion;
use crate::older_entries::{DATE_PLACEHOLDER, DateRangeError};
use crate::tray;
use crate::updater::Updater;
use background::sam_background;
use title_bar::TitleBar;

/// The width of the sharing popover of SAM (42rem), thus the settings have the
/// same layout. The owner changes only the height of the main window.
pub const WINDOW_WIDTH: f32 = 672.;
pub const WINDOW_HEIGHT: f32 = 760.;
pub const WINDOW_MIN_HEIGHT: f32 = 360.;

/// The stored placement of the main window. None when the title bar would
/// not be on the visible part of a connected display, for example after the
/// removal of a monitor: then the window opens in the center. The height
/// ends at the bottom of the visible part, for example after a change to a
/// smaller display.
pub fn restored_window_bounds(placement: WindowPlacement, cx: &App) -> Option<WindowBounds> {
    if !is_real_placement(placement) {
        return None;
    }
    let origin = point(px(placement.x as f32), px(placement.y as f32));
    let title_bar_center = point(
        origin.x + px(WINDOW_WIDTH / 2.),
        origin.y + title_bar::TITLE_BAR_HEIGHT / 2.,
    );
    let visible_bounds = cx
        .displays()
        .iter()
        .map(|display| display.visible_bounds())
        .find(|bounds| bounds.contains(&title_bar_center))?;
    let visible_height = f32::from(visible_bounds.bottom() - origin.y);
    let height = (placement.height as f32)
        .min(visible_height)
        .max(WINDOW_MIN_HEIGHT);
    Some(WindowBounds::Windowed(Bounds {
        origin,
        size: size(px(WINDOW_WIDTH), px(height)),
    }))
}

/// In logical pixels, like the bounds of GPUI. None for bounds that the
/// window never really has, see [`is_real_placement`].
fn window_placement(window: &Window) -> Option<WindowPlacement> {
    let bounds = window.window_bounds().get_bounds();
    let placement = WindowPlacement {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        height: f32::from(bounds.size.height).round() as u32,
    };
    is_real_placement(placement).then_some(placement)
}

/// The window is never lower than its minimum height. On Windows, GPUI gives
/// lower bounds while the window is not placed yet (the first bounds event:
/// only the offset of the border, with the height 0) and while it closes.
fn is_real_placement(placement: WindowPlacement) -> bool {
    placement.height as f32 >= WINDOW_MIN_HEIGHT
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
    Grpc,
    GameLogs,
}

impl ConnectorTab {
    /// The gRPC connector is the main feature of the program
    const ALL: [Self; 2] = [Self::Grpc, Self::GameLogs];

    /// The labels of the connectors of the sharing popover
    fn label(self) -> &'static str {
        match self {
            Self::Grpc => "Game Telemetry",
            Self::GameLogs => "Game Logs",
        }
    }
}

/// The parts that a link of a guide shows
const LINKED_PARTS: [Part; 5] = [
    Part::Types,
    Part::OlderEntries,
    Part::GrpcSettings,
    Part::GrpcUpload,
    Part::GrpcActions,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    GameLogsGuide,
    Types,
    OlderEntries,
    GrpcGuide,
    GrpcSettings,
    GrpcUpload,
    GrpcActions,
}

impl Part {
    fn id(self) -> &'static str {
        match self {
            Self::GameLogsGuide => "guide",
            Self::Types => "types",
            Self::OlderEntries => "older-entries",
            Self::GrpcGuide => "grpc-guide",
            Self::GrpcSettings => "grpc-settings",
            Self::GrpcUpload => "grpc-upload",
            Self::GrpcActions => "grpc-actions",
        }
    }
}

pub struct MainWindow {
    companion: Entity<Companion>,
    updater: Entity<Updater>,
    tab: MainTab,
    connector_tab: ConnectorTab,
    /// The parts that the owner opened. Each part is closed until the owner
    /// opens it, like in the sharing popover.
    open_parts: HashSet<Part>,
    /// The scroll position of the content below the title bar
    scroll_handle: ScrollHandle,
    /// The position of each part of `LINKED_PARTS` in the content
    part_anchors: HashMap<Part, ScrollAnchor>,
    first_day_input: Entity<InputState>,
    last_day_input: Entity<InputState>,
    date_range_error: Option<DateRangeError>,
    /// The types (oldest versions) that were on at the start of the last
    /// count of the older entries
    counted_types: Option<BTreeSet<String>>,
    /// The passphrase of Game Telemetry until the owner saves it
    passphrase_input: Entity<InputState>,
    /// The text of the field is not a valid passphrase. Until the next
    /// change of the text.
    passphrase_error: Option<PassphraseNotValidError>,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(
        companion: Entity<Companion>,
        updater: Entity<Updater>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first_day_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(DATE_PLACEHOLDER));
        let last_day_input = cx.new(|cx| InputState::new(window, cx).placeholder(DATE_PLACEHOLDER));
        let passphrase_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Passphrase einfügen")
        });

        let mut subscriptions = vec![
            cx.observe(&companion, |_, _, cx| cx.notify()),
            cx.observe(&updater, |_, _, cx| cx.notify()),
            cx.observe_window_bounds(window, |view, window, cx| {
                let Some(placement) = window_placement(window) else {
                    return;
                };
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
        subscriptions.push(cx.subscribe_in(
            &passphrase_input,
            window,
            |view, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    view.passphrase_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => view.save_passphrase(window, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            },
        ));

        let scroll_handle = ScrollHandle::new();
        let part_anchors = LINKED_PARTS
            .into_iter()
            .map(|part| (part, ScrollAnchor::for_handle(scroll_handle.clone())))
            .collect();

        Self {
            companion,
            updater,
            tab: MainTab::Connectors,
            connector_tab: ConnectorTab::Grpc,
            open_parts: HashSet::new(),
            scroll_handle,
            part_anchors,
            first_day_input,
            last_day_input,
            date_range_error: None,
            counted_types: None,
            passphrase_input,
            passphrase_error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Shows the tab "Einstellungen" from its top, where the Star Citizen
    /// folder is: for the settings URL (for example from a click on a
    /// notification) and for the links of the folder notes
    pub fn show_settings(&mut self, cx: &mut Context<Self>) {
        self.tab = MainTab::Settings;
        self.scroll_handle.set_offset(point(px(0.), px(0.)));
        self.check_shown_tab(cx);
        cx.notify();
    }

    /// Checks again the state of the shown tab that can change outside of
    /// the program: the tray for the tab "Einstellungen". At each change of
    /// the tab, and each time the window opens or shows again.
    pub fn check_shown_tab(&self, cx: &mut App) {
        match self.tab {
            MainTab::Connectors => {}
            MainTab::Settings => tray::check_host(Duration::ZERO, cx).detach(),
        }
    }

    /// Opens the part, and scrolls its top to the top of the content. Only
    /// for a part of `LINKED_PARTS` in the shown tab.
    fn show_part(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        self.open_parts.insert(part);
        if let Some(anchor) = self.part_anchors.get(&part) {
            anchor.scroll_to(window, cx);
        }
        cx.notify();
    }

    /// A part that the owner can open and close (see
    /// [`components::collapsible`]). `content` runs only for an open part. A
    /// part of `LINKED_PARTS` gets its anchor, thus [`Self::show_part`] can
    /// scroll to it.
    fn render_part(
        &self,
        part: Part,
        title: &str,
        summary: Option<AnyElement>,
        content: impl FnOnce() -> Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = part.id();
        components::collapsible(
            id,
            title,
            summary,
            self.open_parts.contains(&part),
            cx.listener(move |view, _, _, cx| {
                if !view.open_parts.remove(&part) {
                    view.open_parts.insert(part);
                }
                cx.notify();
            }),
            content,
            cx,
        )
        .id((ElementId::from(id), "part"))
        .anchor_scroll(self.part_anchors.get(&part).cloned())
        .into_any_element()
    }

    /// A row of tabs. `select` stores the tab that the owner clicked.
    fn render_tab_bar<Kind: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        tabs: &[Kind],
        selected: Kind,
        label: fn(Kind) -> &'static str,
        select: fn(&mut Self, Kind, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Tabs {
        Tabs::new(id)
            .flex()
            .children(tabs.iter().enumerate().map(|(index, &tab)| {
                components::tab(
                    (id, index),
                    label(tab),
                    tab == selected,
                    index,
                    tabs.len(),
                    cx,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    select(view, tab, cx);
                    cx.notify();
                }))
            }))
    }

    fn render_content(&self, cx: &Context<Self>) -> AnyElement {
        let update_notes = self.render_update_notes(cx);
        if !self.companion.read(cx).is_set_up() {
            return v_flex()
                .gap_4()
                .children(update_notes)
                .child(self.render_onboarding(cx))
                .into_any_element();
        }

        let tab_content = match self.tab {
            MainTab::Connectors => self.render_connectors_tab(cx),
            MainTab::Settings => self.render_settings_tab(cx),
        };
        v_flex()
            .gap_4()
            .children(update_notes)
            .children(self.render_status_notes(cx))
            .child(self.render_tab_bar(
                "main-tabs",
                &MainTab::ALL,
                self.tab,
                MainTab::label,
                |view, tab, cx| {
                    view.tab = tab;
                    view.check_shown_tab(cx);
                },
                cx,
            ))
            .child(tab_content)
            .into_any_element()
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(cx);

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(sam_background())
            .child(TitleBar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("main-content")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .child(div().p_4().child(content)),
                    )
                    .vertical_scrollbar(&self.scroll_handle),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_placement_with_the_minimum_height_is_real() {
        let placement = |height| WindowPlacement { x: 8, y: 4, height };
        // The first bounds event on Windows, before the window is placed
        assert!(!is_real_placement(placement(0)));
        assert!(!is_real_placement(placement(WINDOW_MIN_HEIGHT as u32 - 1)));
        assert!(is_real_placement(placement(WINDOW_MIN_HEIGHT as u32)));
        assert!(is_real_placement(placement(WINDOW_HEIGHT as u32)));
    }
}
