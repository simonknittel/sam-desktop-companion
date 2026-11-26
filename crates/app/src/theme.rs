//! The look of SAM: the colors of the theme of the app
//! (`apps/app/src/styles/globals.css` of SAM) as tokens of GPUI Kit, and
//! Roboto Mono for the headings, the buttons and the tabs

use std::borrow::Cow;
use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeSet};
use gpui_kit::{App, Hsla, rgb, rgba};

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

    /// `neutral-600`, the dot of a stopped runtime
    pub fn inactive_dot() -> Hsla {
        rgb(0x525252).into()
    }

    /// `white/10`, the borders inside a section
    pub fn subtle_border() -> Hsla {
        rgba(0xffffff1a).into()
    }

    /// `white/5`, the hover state of a collapsible part
    pub fn hover_background() -> Hsla {
        rgba(0xffffff0d).into()
    }

    /// `white/10`, the active state of a collapsible part
    pub fn active_background() -> Hsla {
        rgba(0xffffff1a).into()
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
