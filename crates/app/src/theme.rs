//! The look of SAM: the colors of the theme of the app
//! (`apps/app/src/styles/globals.css` of SAM) as tokens of GPUI Kit, and
//! Roboto Mono for the headings, the buttons and the tabs.
//!
//! The root of each window draws the background of the pages of SAM
//! (`background-primary`, see `crate::ui::background`) over the token
//! `background`. This token is black, the edge of the gradient. The surfaces
//! have the semi-transparent colors of SAM, thus the background shows
//! through them:
//!
//! - `secondary.background`: `--background-color-secondary`
//! - `secondary.hover.background`: `--background-color-secondary-hover`
//! - `muted.background`: `--background-color-tertiary`
//! - The input fields: the border color at 30 % (GPUI Kit)
//! - The notes: the color of the tone at 10 % (`crate::ui::components`)
//!
//! The check boxes (`switch.background`, like `YesNoCheckbox` of SAM) and
//! the tooltips (`popover.background`) stay opaque, thus their content stays
//! readable on each part of the background.

use std::borrow::Cow;
use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeSet};
use gpui_kit::{App, Hsla, black, hsla, rgb, rgba};

const THEME_JSON: &str = include_str!("../assets/theme.json");

const ROBOTO_MONO_FONTS: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/RobotoMono-Regular.ttf"),
    include_bytes!("../assets/fonts/RobotoMono-Bold.ttf"),
];

/// The colors of SAM that the theme of GPUI Kit has no token for
pub struct SamColors;

impl SamColors {
    /// `brand-red-500` of the tabs of SAM
    pub fn tab() -> Hsla {
        rgb(0xb92222).into()
    }

    /// `brand-red-700`
    pub fn tab_border() -> Hsla {
        rgb(0x811818).into()
    }

    /// `brand-red-300`
    pub fn tab_hover() -> Hsla {
        rgb(0xcc4444).into()
    }

    /// `neutral-400`, the text of the values in the sharing popover
    pub fn secondary_text() -> Hsla {
        rgb(0xa3a3a3).into()
    }

    /// `white/60`, the labels of the fields
    pub fn label_text() -> Hsla {
        rgba(0xffffff99).into()
    }

    /// `white/10`, the borders inside a section
    pub fn subtle_border() -> Hsla {
        rgba(0xffffff1a).into()
    }

    /// `white/5`, the hover state of the minimize button of the title bar
    pub fn hover_background() -> Hsla {
        rgba(0xffffff0d).into()
    }

    /// `white/10`, the active state of the minimize button of the title bar
    pub fn active_background() -> Hsla {
        rgba(0xffffff1a).into()
    }

    /// `white/5`, the header of a collapsible part
    pub fn collapsible_background() -> Hsla {
        rgba(0xffffff0d).into()
    }

    /// `white/10`, the hover and the focus state of the header of a
    /// collapsible part
    pub fn collapsible_hover_background() -> Hsla {
        rgba(0xffffff1a).into()
    }

    /// `white/15`, the active state of the header of a collapsible part
    pub fn collapsible_active_background() -> Hsla {
        rgba(0xffffff26).into()
    }

    /// `white/5`, the borders of a collapsible part
    pub fn collapsible_border() -> Hsla {
        rgba(0xffffff0d).into()
    }

    /// The center of the radial gradient of `background-primary`:
    /// `hsl(0 69% 10%)`
    pub fn background_gradient_center() -> Hsla {
        hsla(0., 0.69, 0.1, 1.)
    }

    /// The edge of the radial gradient of `background-primary`: black
    pub fn background_gradient_edge() -> Hsla {
        black()
    }

    /// The dots of `background-primary`: `hsla(0, 0%, 100%, 0.03)`
    pub fn background_dot() -> Hsla {
        hsla(0., 0., 1., 0.03)
    }
}

/// Call it after `gpui_kit::init`
pub fn apply(cx: &mut App) {
    if let Err(error) = cx.text_system().add_fonts(
        ROBOTO_MONO_FONTS
            .iter()
            .map(|font| Cow::Borrowed(*font))
            .collect(),
    ) {
        tracing::warn!(%error, "the fonts did not load");
    }

    let theme = match serde_json::from_str::<ThemeSet>(THEME_JSON) {
        Ok(theme_set) => theme_set.themes.into_iter().next(),
        Err(error) => {
            tracing::warn!(%error, "the theme is not valid");
            None
        }
    };
    if let Some(theme) = theme {
        let theme = Rc::new(theme);
        Theme::update(cx, |current| current.apply_config(&theme));
    }
}
