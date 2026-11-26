//! The upload of older entries (decision 27): a date range, the count of
//! the runtime, and the confirmation of the owner (`OlderEntriesUpload`,
//! `OlderEntriesUploadForm` and `OlderEntriesRequest` of the sharing popover)

use std::collections::BTreeSet;

use chrono::{Local, NaiveDate};
use companion_core::channel::ChannelStatus;
use companion_core::runtime::{
    OlderEntriesState, RuntimeSnapshot, RuntimeStatus, window_of_local_days,
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement as _, Styled as _, Window, div,
};

use super::components::{ButtonKind, button, collapsible, note, secondary_text};
use super::{MainWindow, Part};
use crate::older_entries::{DateRangeError, date_presets, format_day, parse_date_range};
use crate::texts::{
    NOT_RUNNING_TEXT, NoteTone, RELAY_NOT_AVAILABLE_TEXT, entry_count_text, format_count,
    older_entries_error_text,
};
use crate::theme::SamColors;

/// The oldest versions of the types that are on
fn types_that_are_on(snapshot: &RuntimeSnapshot) -> BTreeSet<String> {
    snapshot
        .log_entry_types
        .iter()
        .flat_map(|category| &category.types)
        .filter(|rule| rule.is_on)
        .map(|rule| rule.oldest_type.clone())
        .collect()
}

fn date_range_error_text(error: DateRangeError) -> &'static str {
    match error {
        DateRangeError::Empty => "Gib mindestens ein Datum ein oder wähle einen Zeitraum.",
        DateRangeError::NotValid => "Ein Datum ist ungültig.",
        DateRangeError::LastDayBeforeFirstDay => "Das Datum „Bis“ liegt vor dem Datum „Von“.",
    }
}

impl MainWindow {
    pub(super) fn render_older_entries_part(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_open = self.is_open(Part::OlderEntries);
        let toggle = self.toggle_listener(Part::OlderEntries, cx);
        let content = if is_open {
            self.render_older_entries_content(snapshot, cx)
        } else {
            Vec::new()
        };
        collapsible(
            "older-entries",
            "Ältere Game Logs hochladen",
            None,
            is_open,
            toggle,
            || content,
            cx,
        )
        .into_any_element()
    }

    fn render_older_entries_content(
        &mut self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if snapshot.status == RuntimeStatus::Stopped {
            return vec![note(NoteTone::Info, NOT_RUNNING_TEXT, cx).into_any_element()];
        }
        // The runtime refuses the request after the end of the channel: no
        // relay, or a refused token
        if snapshot.channel.status == ChannelStatus::Ended {
            return vec![note(NoteTone::Error, RELAY_NOT_AVAILABLE_TEXT, cx).into_any_element()];
        }

        let today = Local::now().date_naive();
        let oldest_log_day = snapshot
            .oldest_session_start
            .map(|start| start.with_timezone(&Local).date_naive());
        let presets = date_presets(today, oldest_log_day);

        let mut content = vec![
            secondary_text(
                "Wähle den Zeitraum, dessen Einträge du nachträglich hochladen möchtest.",
            )
            .into_any_element(),
            div()
                .grid()
                .grid_cols(3)
                .gap_2()
                .children(presets.into_iter().enumerate().map(|(index, preset)| {
                    let (first_day, last_day) = (preset.first_day, preset.last_day);
                    button(
                        ("preset", index),
                        None,
                        &preset.label,
                        ButtonKind::Secondary,
                        cx,
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.apply_preset(first_day, last_day, window, cx);
                    }))
                }))
                .into_any_element(),
            h_flex()
                .gap_4()
                .child(date_field("Von", Input::new(&self.first_day_input)))
                .child(date_field("Bis", Input::new(&self.last_day_input)))
                .into_any_element(),
            h_flex()
                .justify_end()
                .child(
                    button(
                        "count-older-entries",
                        Some(IconName::Search),
                        "Einträge zählen",
                        ButtonKind::Secondary,
                        cx,
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.count_older_entries(cx))),
                )
                .into_any_element(),
        ];
        if let Some(error) = self.date_range_error {
            content
                .push(note(NoteTone::Error, date_range_error_text(error), cx).into_any_element());
        }
        content.extend(self.render_request_state(snapshot, cx));
        content
    }

    fn render_request_state(
        &self,
        snapshot: &RuntimeSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let entity = self.companion.clone();
        let cancel_button = move |cx: &App| {
            let entity = entity.clone();
            button(
                "cancel-older-entries",
                None,
                "Abbrechen",
                ButtonKind::Muted,
                cx,
            )
            .on_click(move |_, _, cx| {
                entity.update(cx, |companion, _| companion.cancel_older_entries());
            })
            .into_any_element()
        };
        let status_row = |text: String, actions: Vec<AnyElement>| {
            h_flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(SamColors::subtle_border())
                .child(secondary_text(text))
                .child(h_flex().gap_2().children(actions))
                .into_any_element()
        };

        match &snapshot.older_entries {
            OlderEntriesState::Idle => Vec::new(),
            OlderEntriesState::Counting { .. } => vec![status_row(
                "Einträge werden gezählt …".to_owned(),
                vec![cancel_button(cx)],
            )],
            OlderEntriesState::WaitingForConfirmation {
                request_id,
                entry_count,
                ..
            } => {
                let types_now = types_that_are_on(snapshot);
                let has_new_types = self
                    .counted_types
                    .as_ref()
                    .is_some_and(|counted| types_now.iter().any(|kind| !counted.contains(kind)));
                let mut elements = Vec::new();
                if has_new_types {
                    elements.push(
                        note(
                            NoteTone::Info,
                            "Du hast weitere Typen ausgewählt. Zähle die Einträge neu, damit sie dabei sind.",
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if *entry_count > 0 {
                    let request_id = *request_id;
                    let entity = self.companion.clone();
                    elements.push(status_row(
                        format!("Anzahl: {}", format_count(*entry_count as u64)),
                        vec![
                            cancel_button(cx),
                            button(
                                "confirm-older-entries",
                                None,
                                "Hochladen",
                                ButtonKind::Primary,
                                cx,
                            )
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |companion, _| {
                                    companion.confirm_older_entries(request_id);
                                });
                            })
                            .into_any_element(),
                        ],
                    ));
                } else if !has_new_types {
                    let text = if types_now.is_empty() {
                        "Du hast noch keine Typen ausgewählt. Wähle oben aus, was hochgeladen werden soll."
                    } else {
                        "In diesem Zeitraum gibt es keine weiteren Einträge zum Hochladen."
                    };
                    elements.push(status_row(text.to_owned(), Vec::new()));
                }
                elements
            }
            OlderEntriesState::Uploading {
                entry_count,
                uploaded_count,
                ..
            } => vec![status_row(
                format!(
                    "{} von {} hochgeladen …",
                    format_count(*uploaded_count as u64),
                    format_count(*entry_count as u64)
                ),
                vec![cancel_button(cx)],
            )],
            OlderEntriesState::Done {
                entry_count,
                uploaded_count,
                ..
            } => {
                let (tone, text) = match uploaded_count {
                    0 => (NoteTone::Error, "Es wurde nichts hochgeladen.".to_owned()),
                    uploaded if uploaded == entry_count => (
                        NoteTone::Success,
                        format!("{} hochgeladen.", entry_count_text(*uploaded as u64)),
                    ),
                    uploaded => (
                        NoteTone::Info,
                        format!(
                            "{} von {} hochgeladen.",
                            format_count(*uploaded as u64),
                            entry_count_text(*entry_count as u64)
                        ),
                    ),
                };
                vec![note(tone, text, cx).into_any_element()]
            }
            OlderEntriesState::Failed { error, .. } => {
                vec![note(NoteTone::Error, older_entries_error_text(*error), cx).into_any_element()]
            }
        }
    }

    fn apply_preset(
        &mut self,
        first_day: NaiveDate,
        last_day: NaiveDate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.first_day_input.update(cx, |input, cx| {
            input.set_value(format_day(first_day), window, cx);
        });
        self.last_day_input.update(cx, |input, cx| {
            input.set_value(format_day(last_day), window, cx);
        });
        self.count_older_entries(cx);
    }

    pub(super) fn count_older_entries(&mut self, cx: &mut Context<Self>) {
        let first_day = self.first_day_input.read(cx).value();
        let last_day = self.last_day_input.read(cx).value();
        let window = parse_date_range(&first_day, &last_day).and_then(|(first, last)| {
            window_of_local_days(first, last, &Local).ok_or(DateRangeError::NotValid)
        });
        match window {
            Ok(window) => {
                self.date_range_error = None;
                let snapshot = self.companion.read(cx).snapshot().cloned();
                self.counted_types = snapshot.as_ref().map(types_that_are_on);
                self.companion.update(cx, |companion, _| {
                    companion.prepare_older_entries(window);
                });
            }
            Err(error) => self.date_range_error = Some(error),
        }
        cx.notify();
    }
}

fn date_field(label: &str, input: Input) -> impl IntoElement {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(SamColors::label_text())
                .child(label.to_owned()),
        )
        .child(input)
}
