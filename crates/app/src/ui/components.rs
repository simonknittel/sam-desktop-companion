//! The controls of the sharing popover of SAM (`Button2`, `YesNoCheckbox`,
//! `Note`, `SharingPopoverSubsection`, `SharingPopoverCollapsible`) on the
//! unstyled controls of GPUI Base. Each control has a hover, a focus and an
//! active state.

use std::ops::Range;

use gpui_kit::base::{Button, Link, Switch, Tab, box_shadow, h_flex, v_flex};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName};
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, InteractiveText, IntoElement, ParentElement as _, Rems, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, StyledText, UnderlineStyle, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use crate::texts::NoteTone;
use crate::theme::SamColors;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The next step: filled with the interaction color
    Primary,
    /// An outline in the interaction color
    Secondary,
    /// An outline in the muted color, for an action that is not the next step
    Muted,
}

/// The focus ring of each control: a ring outside its border
fn focus_ring<Element: Styled>(style: Element, cx: &App) -> Element {
    style.shadow(vec![box_shadow(
        px(0.),
        px(0.),
        px(0.),
        px(2.),
        cx.theme().ring,
    )])
}

/// Like `Button2` of SAM: monospace in uppercase letters. Give it a click
/// handler.
pub fn button(
    id: impl Into<ElementId>,
    icon: Option<IconName>,
    label: &str,
    kind: ButtonKind,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let (color, hover, active) = match kind {
        ButtonKind::Primary | ButtonKind::Secondary => {
            (theme.primary, theme.primary_hover, theme.primary_active)
        }
        ButtonKind::Muted => (
            theme.muted_foreground,
            theme.primary_hover,
            theme.primary_active,
        ),
    };
    let label = label.to_uppercase();

    Button::new(id)
        .flex_none()
        .gap_1()
        .h_8()
        .px_2()
        .rounded(theme.radius)
        .font_family(theme.mono_font_family.clone())
        .text_sm()
        .cursor_pointer()
        .map(|button| match kind {
            ButtonKind::Primary => button
                .bg(color)
                .text_color(theme.primary_foreground)
                .hover(|style| style.bg(hover))
                .active(|style| style.bg(active)),
            ButtonKind::Secondary | ButtonKind::Muted => button
                .border_1()
                .border_color(color)
                .text_color(color)
                .hover(|style| style.border_color(hover).text_color(hover))
                .active(|style| style.border_color(active).text_color(active)),
        })
        .focus_visible(|style| focus_ring(style, cx))
        .styles(|styles| styles.disabled(|style| style.opacity(0.5).cursor_default()))
        .when_some(icon, |button, icon| button.child(Icon::new(icon).size_3()))
        .child(label)
}

/// One tab in the look of the tabs of SAM: the tabs of a row share their
/// borders, and the row has rounded ends. `index` is the position of the tab
/// in a row of `count` tabs.
pub fn tab(
    id: impl Into<ElementId>,
    label: &str,
    is_selected: bool,
    index: usize,
    count: usize,
    cx: &App,
) -> Tab {
    Tab::new(id)
        .selected(is_selected)
        .set_position(index + 1, count)
        .flex()
        .items_center()
        .h_8()
        .px_3()
        .border_1()
        .border_color(SamColors::tab_border())
        .font_family(cx.theme().mono_font_family.clone())
        .text_sm()
        .cursor_pointer()
        .map(|tab| {
            if index == 0 {
                tab.rounded_l(px(4.))
            } else {
                tab.border_l_0()
            }
        })
        .when(index + 1 == count, |tab| tab.rounded_r(px(4.)))
        .focus_visible(|style| focus_ring(style, cx))
        .map(|tab| {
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
        })
        .child(label.to_uppercase())
}

/// A row with a label and the check box of `YesNoCheckbox` of SAM: the
/// label is a part of the control
pub fn switch_row(
    id: impl Into<ElementId>,
    label: SharedString,
    is_on: bool,
    is_partly_on: bool,
    cx: &App,
) -> Switch {
    let id = id.into();
    let group = SharedString::from(format!("{id}"));
    let theme = cx.theme();
    let check_color = theme.success;

    let mark = if is_on {
        Icon::new(IconName::Check)
            .size_6()
            .text_color(check_color)
            .into_any_element()
    } else if is_partly_on {
        Icon::new(IconName::Minus)
            .size_4()
            .text_color(check_color)
            .into_any_element()
    } else {
        // The check shows the next state under the pointer and the focus
        div()
            .invisible()
            .group_hover(group.clone(), |style| style.visible())
            .child(
                Icon::new(IconName::Check)
                    .size_6()
                    .text_color(check_color.opacity(0.5)),
            )
            .into_any_element()
    };

    Switch::new(id.clone())
        .checked(is_on)
        .accessibility_label(label.clone())
        .group(group)
        .flex()
        .items_center()
        .gap_2()
        .w_full()
        .min_w_0()
        .rounded(theme.radius)
        .text_sm()
        .cursor_pointer()
        .hover(|style| style.text_color(gpui_kit::white()))
        .active(|style| style.text_color(SamColors::secondary_text()))
        .focus_visible(|style| focus_ring(style, cx))
        .child(truncated_text(ElementId::from((id, "label")), label))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size_8()
                .rounded(theme.radius)
                .bg(theme.switch)
                .child(mark),
        )
}

/// One line with an ellipsis. The tooltip shows the full text.
pub fn truncated_text(id: impl Into<ElementId>, text: SharedString) -> impl IntoElement {
    let tooltip_text = text.clone();
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .truncate()
        .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
        .child(text)
}

/// Like `Note` of SAM: a colored top border and a light background. `text`
/// is a text or a [`LinkedText`].
pub fn note(tone: NoteTone, text: impl IntoElement, cx: &App) -> Div {
    note_with_actions(tone, text, Vec::new(), cx)
}

/// Also the height of the icon of a note, thus the icon is in the center of
/// the first line
const NOTE_LINE_HEIGHT: Rems = rems(1.4375);

/// A [`note`] with a row of buttons below the text
pub fn note_with_actions(
    tone: NoteTone,
    text: impl IntoElement,
    actions: Vec<AnyElement>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (color, icon) = match tone {
        NoteTone::Info => (theme.info, IconName::Info),
        NoteTone::Success => (theme.success, IconName::CircleCheck),
        NoteTone::Warning => (theme.warning, IconName::TriangleAlert),
        NoteTone::Error => (theme.danger, IconName::CircleAlert),
    };
    h_flex()
        .items_start()
        .gap_2()
        .px_4()
        .py_3()
        .rounded(theme.radius_lg)
        .border_t_2()
        .border_color(color)
        .bg(color.opacity(0.1))
        .text_sm()
        .child(
            h_flex()
                .flex_none()
                .items_center()
                .h(NOTE_LINE_HEIGHT)
                .child(Icon::new(icon).size_4().text_color(color)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .child(div().line_height(NOTE_LINE_HEIGHT).child(text))
                .when(!actions.is_empty(), |content| {
                    content.child(h_flex().flex_wrap().gap_2().children(actions))
                }),
        )
}

/// A link like the links of SAM (`prose`), which can also take the focus.
/// Give it a listener with `on_activate`.
pub fn link(id: impl Into<ElementId>, label: &str, cx: &App) -> Link {
    let theme = cx.theme();
    let hover = theme.primary_hover;
    Link::new(id)
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.primary)
        .cursor_pointer()
        .hover(move |style| style.text_color(hover).underline())
        .focus_visible(|style| focus_ring(style, cx))
        .child(label.to_owned())
}

type LinkListener = Box<dyn Fn(usize, &mut Window, &mut App)>;

/// A text with links, like the links of SAM (`prose`): the interaction
/// color, and the lighter interaction color with an underline under the
/// pointer. The links have no focus and no active state, because the text
/// of GPUI cannot take the focus. Each link leads to a control that can.
#[derive(IntoElement)]
pub struct LinkedText {
    id: ElementId,
    text: String,
    /// The byte ranges of the links in `text`
    links: Vec<Range<usize>>,
    on_click: Option<LinkListener>,
}

impl LinkedText {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            text: String::new(),
            links: Vec::new(),
            on_click: None,
        }
    }

    pub fn text(mut self, text: &str) -> Self {
        self.text.push_str(text);
        self
    }

    pub fn link(mut self, text: &str) -> Self {
        let start = self.text.len();
        self.text.push_str(text);
        self.links.push(start..self.text.len());
        self
    }

    /// The listener gets the index of the link, in the order of the calls
    /// of [`Self::link`]
    pub fn on_click(mut self, listener: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for LinkedText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered_link =
            window.use_keyed_state((self.id.clone(), "hovered-link"), cx, |_, _| None::<usize>);
        let hovered_index = *hovered_link.read(cx);
        let theme = cx.theme();
        let highlights: Vec<(Range<usize>, HighlightStyle)> = self
            .links
            .iter()
            .enumerate()
            .map(|(index, range)| {
                let is_hovered = hovered_index == Some(index);
                let style = HighlightStyle {
                    color: Some(if is_hovered {
                        theme.primary_hover
                    } else {
                        theme.primary
                    }),
                    underline: is_hovered.then_some(UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    }),
                    ..HighlightStyle::default()
                };
                (range.clone(), style)
            })
            .collect();

        let set_hovered_link = move |link: Option<usize>, cx: &mut App| {
            hovered_link.update(cx, |hovered_index, cx| {
                if *hovered_index != link {
                    *hovered_index = link;
                    cx.notify();
                }
            });
        };
        let leave = set_hovered_link.clone();
        let links = self.links.clone();
        let mut text = InteractiveText::new(
            self.id.clone(),
            StyledText::new(self.text).with_highlights(highlights),
        )
        .on_hover(move |character, _, _, cx| {
            let link = character
                .and_then(|character| links.iter().position(|link| link.contains(&character)));
            set_hovered_link(link, cx);
        });
        if let Some(on_click) = self.on_click {
            text = text.on_click(self.links, on_click);
        }

        // The text tells no end of the hover when the pointer leaves it
        div()
            .id((self.id, "hover-area"))
            .on_hover(move |is_hovered, _, cx| {
                if !is_hovered {
                    leave(None, cx);
                }
            })
            .child(text)
    }
}

/// A colored dot and a short state, for example "Verbunden"
pub fn status_indicator(color: Hsla, text: &'static str) -> Div {
    h_flex()
        .flex_none()
        .gap_2()
        .items_center()
        .text_sm()
        .text_color(SamColors::secondary_text())
        .child(div().flex_none().size_2().rounded_full().bg(color))
        .child(text)
}

/// A heading in uppercase monospace letters
pub fn heading(text: &str, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .font_weight(FontWeight::BOLD)
        .child(text.to_uppercase())
}

/// Like `SharingPopoverSubsection`: a heading with an action, and a border
/// above each section after the first one
pub fn section(title: &str, action: Option<AnyElement>, is_first: bool, cx: &App) -> Div {
    v_flex()
        .gap_3()
        .when(!is_first, |section| {
            section
                .border_t_1()
                .border_color(SamColors::subtle_border())
                .pt_4()
        })
        .child(
            h_flex()
                .min_h_8()
                .items_center()
                .justify_between()
                .gap_2()
                .child(heading(title, cx))
                .children(action),
        )
}

/// A row of a definition list: the term in the muted color, then the value
pub fn definition_row(term: &str, value: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .items_center()
        .min_w_0()
        .text_sm()
        .child(
            div()
                .flex_none()
                .w(px(112.))
                .text_color(cx.theme().muted_foreground)
                .child(term.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(SamColors::secondary_text())
                .child(value),
        )
}

/// A text in the color of the values of the sharing popover
pub fn secondary_text(text: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .text_color(SamColors::secondary_text())
        .child(StyledText::new(text.into()))
}

/// A short summary in the header of a [`collapsible`], for example
/// "3 von 5 ausgewählt"
pub fn summary_text(id: impl Into<ElementId>, text: String) -> AnyElement {
    truncated_text(id, text.into()).into_any_element()
}

/// Like `SharingPopoverCollapsible`: a part that the owner can close. The
/// header is a button with the summary on its right side, for example
/// [`summary_text`]. `content` runs only for an open part.
pub fn collapsible(
    id: impl Into<ElementId>,
    title: &str,
    summary: Option<AnyElement>,
    is_expanded: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    content: impl FnOnce() -> Vec<AnyElement>,
    cx: &App,
) -> Div {
    let id = id.into();
    let theme = cx.theme();
    let chevron = if is_expanded {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };

    let header = Button::new(id.clone())
        .w_full()
        .justify_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        // The content continues below the header
        .when(is_expanded, |header| header.rounded_b_none())
        .text_sm()
        .cursor_pointer()
        .bg(SamColors::collapsible_background())
        .hover(|style| style.bg(SamColors::collapsible_hover_background()))
        .active(|style| style.bg(SamColors::collapsible_active_background()))
        .focus_visible(|style| style.bg(SamColors::collapsible_hover_background()))
        .on_click(on_toggle)
        .child(div().flex_none().child(title.to_owned()))
        .child(
            div()
                .ml_auto()
                .flex()
                .min_w_0()
                .text_color(theme.muted_foreground)
                .children(summary),
        )
        .child(
            Icon::new(chevron)
                .size_4()
                .text_color(theme.muted_foreground),
        );

    div()
        .rounded(theme.radius)
        .border_1()
        .border_color(SamColors::collapsible_border())
        .child(header)
        .when(is_expanded, |container| {
            container.child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .border_t_1()
                    .border_color(SamColors::collapsible_border())
                    .children(content()),
            )
        })
}
