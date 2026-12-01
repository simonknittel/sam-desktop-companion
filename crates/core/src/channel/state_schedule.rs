//! The rule of the uploads of the states (see `minimumUploadIntervalMilliseconds`
//! and `maximumUploadIntervalMilliseconds` of `catalog.ts`): for each
//! capability, a changed value goes up at most once in the minimum interval,
//! and the newest value goes up at least once in the maximum interval, also
//! without a change. Thus a consumer can tell a value without a change from a
//! stale value. A value that did not go up is replaced by the next newer
//! value.
//!
//! A value whose `ack` the channel got (accepted, or refused for good) never
//! goes up again. A value that the relay service refused with a temporary
//! error, or did not answer before the end of the connection, goes up again
//! as soon as the minimum interval permits, when no newer value of its
//! capability replaced it. The relay service ignores a value whose
//! observation is not newer than the observation that it stored, thus a
//! value that it stored without an `ack` changes nothing.
//!
//! A consumer shows a value as current from the time of its arrival at the
//! relay service. Thus a value with an old observation does not go up:
//!
//! - A value without a change goes up only when its observation is younger
//!   than the minimum interval. While the game sends frames, each frame
//!   gives a new observation. A value that the frames do not contain any
//!   more thus becomes stale at the consumers, also a value of the frames
//!   that the connector ignores because they stay the same.
//! - No value goes up when its observation is older than the stale time of
//!   its capability: the relay service would also move its time to the stale
//!   limit, and the history would get a wrong time.
//!
//! The next newer value of the connector replaces such a value.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::protocol::{
    ConnectorId, MessageId, ObservedStateValue, SharedDefinitions, StateCapabilityId, StateValue,
    StateValuesContent,
};

/// The newest value of a capability that did not go up
struct WaitingValue {
    connector_id: ConnectorId,
    connector_version: u32,
    value: ObservedStateValue,
    observed_at: Instant,
}

/// The last value of a capability that went up, until the relay service
/// answers its message
struct UnansweredValue {
    message_id: MessageId,
    value: WaitingValue,
}

struct Slot {
    minimum_interval: Duration,
    maximum_interval: Duration,
    stale_after: Duration,
    waiting: Option<WaitingValue>,
    unanswered: Option<UnansweredValue>,
    /// None before the first upload, after `forget_sent_values()`, and after
    /// a value that goes up again
    last_sent_value: Option<StateValue>,
    last_sent_at: Option<Instant>,
}

impl Slot {
    /// The next value goes up as soon as the minimum interval permits: a
    /// newer waiting value, else the unanswered value
    fn send_again(&mut self, unanswered: UnansweredValue) {
        self.last_sent_value = None;
        self.waiting.get_or_insert(unanswered.value);
    }

    fn is_changed(&self, waiting: &WaitingValue) -> bool {
        self.last_sent_value.as_ref() != Some(&waiting.value.value)
    }

    /// None without a waiting value
    fn due_at(&self) -> Option<Instant> {
        let waiting = self.waiting.as_ref()?;
        let Some(last_sent_at) = self.last_sent_at else {
            return Some(waiting.observed_at);
        };
        let interval = if self.is_changed(waiting) {
            self.minimum_interval
        } else {
            self.maximum_interval
        };
        Some(last_sent_at + interval)
    }
}

pub(crate) struct StateSchedule {
    slots: Vec<Slot>,
}

impl StateSchedule {
    pub(crate) fn new(definitions: &SharedDefinitions) -> Self {
        Self {
            slots: StateCapabilityId::ALL
                .iter()
                .map(|&capability_id| {
                    let limits = definitions.state_limits(capability_id);
                    Slot {
                        minimum_interval: Duration::from_millis(
                            definitions
                                .capability(capability_id.capability_id())
                                .minimum_upload_interval_milliseconds,
                        ),
                        maximum_interval: Duration::from_millis(
                            limits.maximum_upload_interval_milliseconds,
                        ),
                        stale_after: Duration::from_millis(limits.stale_after_milliseconds),
                        waiting: None,
                        unanswered: None,
                        last_sent_value: None,
                        last_sent_at: None,
                    }
                })
                .collect(),
        }
    }

    fn slot(&mut self, capability_id: StateCapabilityId) -> Option<&mut Slot> {
        self.slots.get_mut(capability_id.index())
    }

    /// Each value replaces the waiting value of its capability
    pub(crate) fn observe(&mut self, content: StateValuesContent, now: Instant) {
        let StateValuesContent {
            connector_id,
            connector_version,
            values,
        } = content;
        for value in values {
            if let Some(slot) = self.slot(value.value.capability_id()) {
                slot.waiting = Some(WaitingValue {
                    connector_id,
                    connector_version,
                    value,
                    observed_at: now,
                });
            }
        }
    }

    /// Removes the waiting values for which `is_removed` is true
    pub(crate) fn remove_waiting(
        &mut self,
        is_removed: impl Fn(ConnectorId, u32, StateCapabilityId) -> bool,
    ) {
        for (slot, &capability_id) in self.slots.iter_mut().zip(StateCapabilityId::ALL) {
            if slot.waiting.as_ref().is_some_and(|waiting| {
                is_removed(
                    waiting.connector_id,
                    waiting.connector_version,
                    capability_id,
                )
            }) {
                slot.waiting = None;
            }
        }
    }

    /// After the start of a connection: the next value of each capability
    /// goes up as soon as the minimum interval permits, also without a change
    pub(crate) fn forget_sent_values(&mut self) {
        for slot in &mut self.slots {
            slot.last_sent_value = None;
        }
    }

    /// The earliest time of a waiting value that `can_send` accepts
    pub(crate) fn next_due_at(
        &self,
        can_send: impl Fn(ConnectorId, u32, StateCapabilityId) -> bool,
    ) -> Option<Instant> {
        self.slots
            .iter()
            .zip(StateCapabilityId::ALL)
            .filter(|(slot, capability_id)| {
                slot.waiting.as_ref().is_some_and(|waiting| {
                    can_send(
                        waiting.connector_id,
                        waiting.connector_version,
                        **capability_id,
                    )
                })
            })
            .filter_map(|(slot, _)| slot.due_at())
            .min()
    }

    /// Removes the waiting values whose observation is too old (see the
    /// module documentation)
    fn remove_old_values(&mut self, now: Instant) {
        for (slot, &capability_id) in self.slots.iter_mut().zip(StateCapabilityId::ALL) {
            let Some(waiting) = &slot.waiting else {
                continue;
            };
            let age = now.saturating_duration_since(waiting.observed_at);
            let is_stale = age > slot.stale_after;
            let is_old_without_change = !slot.is_changed(waiting) && age >= slot.minimum_interval;
            if is_stale {
                tracing::info!(
                    capability_id = capability_id.as_str(),
                    "the channel drops a state value that is older than its stale time"
                );
            }
            if is_stale || is_old_without_change {
                slot.waiting = None;
            }
        }
    }

    /// Takes the due values that `can_send` accepts, one message for each
    /// connector, and counts them as sent. Give each content to the relay
    /// service with its message id, and each answer to `settle()` or
    /// `send_again()`. A value with an old observation does not go up.
    pub(crate) fn take_due(
        &mut self,
        now: Instant,
        can_send: impl Fn(ConnectorId, u32, StateCapabilityId) -> bool,
    ) -> Vec<(MessageId, StateValuesContent)> {
        self.remove_old_values(now);
        let mut contents: BTreeMap<(ConnectorId, u32), (MessageId, Vec<ObservedStateValue>)> =
            BTreeMap::new();
        for (slot, &capability_id) in self.slots.iter_mut().zip(StateCapabilityId::ALL) {
            let is_due = slot.due_at().is_some_and(|due_at| due_at <= now);
            let is_sendable = slot.waiting.as_ref().is_some_and(|waiting| {
                can_send(
                    waiting.connector_id,
                    waiting.connector_version,
                    capability_id,
                )
            });
            if !is_due || !is_sendable {
                continue;
            }
            let Some(waiting) = slot.waiting.take() else {
                continue;
            };

            slot.last_sent_value = Some(waiting.value.value.clone());
            slot.last_sent_at = Some(now);
            let (message_id, values) = contents
                .entry((waiting.connector_id, waiting.connector_version))
                .or_insert_with(|| (MessageId::generate(), Vec::new()));
            values.push(waiting.value.clone());
            slot.unanswered = Some(UnansweredValue {
                message_id: message_id.clone(),
                value: waiting,
            });
        }

        contents
            .into_iter()
            .map(
                |((connector_id, connector_version), (message_id, values))| {
                    (
                        message_id,
                        StateValuesContent {
                            connector_id,
                            connector_version,
                            values,
                        },
                    )
                },
            )
            .collect()
    }

    /// The relay service accepted the message, or refused it for good
    pub(crate) fn settle(&mut self, message_id: &MessageId) {
        self.end_wait(Some(message_id), false);
    }

    /// The relay service refused the message with a temporary error. A value
    /// whose capability went up again after the message does not go up
    /// again: the answer of the newer message counts.
    pub(crate) fn send_again(&mut self, message_id: &MessageId) {
        self.end_wait(Some(message_id), true);
    }

    /// At the end of a connection: the relay service did not answer the
    /// messages
    pub(crate) fn send_unanswered_again(&mut self) {
        self.end_wait(None, true);
    }

    /// Ends the wait for the answer of the message, or of all messages for
    /// None
    fn end_wait(&mut self, message_id: Option<&MessageId>, sends_again: bool) {
        for slot in &mut self.slots {
            let unanswered = slot.unanswered.take_if(|unanswered| {
                message_id.is_none_or(|message_id| unanswered.message_id == *message_id)
            });
            if let Some(unanswered) = unanswered
                && sends_again
            {
                slot.send_again(unanswered);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{IsoDateTime, ShipStatusValue, WalletBalanceValue};

    fn wallet_balance(definitions: &SharedDefinitions, balance: i64) -> StateValuesContent {
        content(
            definitions,
            StateValue::WalletBalance(WalletBalanceValue { balance }),
        )
    }

    /// With the versions of the catalog
    fn content(definitions: &SharedDefinitions, value: StateValue) -> StateValuesContent {
        let capability_version = definitions
            .capability(value.capability_id().capability_id())
            .version;
        StateValuesContent {
            connector_id: ConnectorId::Grpc,
            connector_version: definitions.connector(ConnectorId::Grpc).version,
            values: vec![ObservedStateValue {
                value,
                capability_version,
                observed_at: IsoDateTime::parse("2026-11-29T09:52:10.250Z").unwrap(),
                game_environment: Some("LIVE".to_owned()),
                game_build: None,
            }],
        }
    }

    fn any_capability(_: ConnectorId, _: u32, _: StateCapabilityId) -> bool {
        true
    }

    /// The balances that go up, with the id of their message
    fn take_balances(schedule: &mut StateSchedule, now: Instant) -> Vec<(MessageId, i64)> {
        schedule
            .take_due(now, any_capability)
            .into_iter()
            .flat_map(|(message_id, content)| {
                content
                    .values
                    .into_iter()
                    .filter_map(move |value| match value.value {
                        StateValue::WalletBalance(value) => {
                            Some((message_id.clone(), value.balance))
                        }
                        _ => None,
                    })
            })
            .collect()
    }

    /// The balances that go up. The relay service accepts them.
    fn sent_balances(schedule: &mut StateSchedule, now: Instant) -> Vec<i64> {
        take_balances(schedule, now)
            .into_iter()
            .map(|(message_id, balance)| {
                schedule.settle(&message_id);
                balance
            })
            .collect()
    }

    /// The id of the message of the only balance that goes up
    fn take_balance(schedule: &mut StateSchedule, now: Instant, balance: i64) -> MessageId {
        let mut balances = take_balances(schedule, now);
        assert_eq!(
            balances
                .iter()
                .map(|(_, balance)| *balance)
                .collect::<Vec<_>>(),
            [balance]
        );
        balances.remove(0).0
    }

    #[test]
    fn sends_a_change_at_most_each_2_seconds_and_a_value_at_least_each_15_seconds() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);

        schedule.observe(wallet_balance(&definitions, 100), start);
        assert_eq!(sent_balances(&mut schedule, start), [100]);

        // A change waits for the minimum interval. The newest value replaces
        // the waiting value.
        schedule.observe(wallet_balance(&definitions, 90), at(500));
        schedule.observe(wallet_balance(&definitions, 80), at(1_000));
        assert_eq!(schedule.next_due_at(any_capability), Some(at(2_000)));
        assert_eq!(sent_balances(&mut schedule, at(1_999)), Vec::<i64>::new());
        assert_eq!(sent_balances(&mut schedule, at(2_000)), [80]);

        // Without a change, the value goes up again after the maximum interval
        schedule.observe(wallet_balance(&definitions, 80), at(16_000));
        assert_eq!(schedule.next_due_at(any_capability), Some(at(17_000)));
        assert_eq!(sent_balances(&mut schedule, at(16_999)), Vec::<i64>::new());
        assert_eq!(sent_balances(&mut schedule, at(17_000)), [80]);

        // Without a new value, nothing goes up again
        assert_eq!(schedule.next_due_at(any_capability), None);
        assert_eq!(sent_balances(&mut schedule, at(60_000)), Vec::<i64>::new());

        // After a new connection, the next value goes up also without a
        // change
        schedule.forget_sent_values();
        schedule.observe(wallet_balance(&definitions, 80), at(60_000));
        assert_eq!(sent_balances(&mut schedule, at(60_000)), [80]);
    }

    #[test]
    fn sends_a_value_again_after_a_temporary_refusal_only_without_a_newer_upload() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);

        // The refused value goes up again after the minimum interval, also
        // without a change
        schedule.observe(wallet_balance(&definitions, 100), start);
        let refused = take_balance(&mut schedule, start, 100);
        schedule.send_again(&refused);
        assert_eq!(schedule.next_due_at(any_capability), Some(at(2_000)));
        let refused = take_balance(&mut schedule, at(2_000), 100);

        // A newer value replaces the refused value
        schedule.observe(wallet_balance(&definitions, 90), at(3_000));
        schedule.send_again(&refused);
        let older = take_balance(&mut schedule, at(4_000), 90);

        // The refusal of a message after a newer upload of its capability
        schedule.observe(wallet_balance(&definitions, 80), at(6_000));
        let newer = take_balance(&mut schedule, at(6_000), 80);
        schedule.send_again(&older);
        assert_eq!(schedule.next_due_at(any_capability), None);

        // A refusal for good
        schedule.settle(&newer);
        schedule.send_unanswered_again();
        assert_eq!(schedule.next_due_at(any_capability), None);

        // No answer before the end of the connection
        schedule.observe(wallet_balance(&definitions, 70), at(8_000));
        take_balance(&mut schedule, at(8_000), 70);
        schedule.send_unanswered_again();
        assert_eq!(sent_balances(&mut schedule, at(10_000)), [70]);
    }

    #[test]
    fn drops_a_value_that_is_older_than_the_stale_time() {
        let definitions = SharedDefinitions::load().unwrap();
        let stale_after = definitions
            .state_limits(StateCapabilityId::WalletBalance)
            .stale_after_milliseconds;
        let mut schedule = StateSchedule::new(&definitions);
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);

        // A changed value waits, for example for the `ack` of an `announce`
        schedule.observe(wallet_balance(&definitions, 100), start);
        assert_eq!(sent_balances(&mut schedule, start), [100]);
        schedule.observe(wallet_balance(&definitions, 90), at(1_000));
        assert_eq!(
            sent_balances(&mut schedule, at(1_000 + stale_after + 1)),
            Vec::<i64>::new()
        );
        assert_eq!(schedule.next_due_at(any_capability), None);

        // A value without an answer, and a long reconnect
        schedule.observe(wallet_balance(&definitions, 90), at(40_000));
        take_balance(&mut schedule, at(40_000), 90);
        schedule.send_unanswered_again();
        assert_eq!(
            sent_balances(&mut schedule, at(40_000 + stale_after + 1)),
            Vec::<i64>::new()
        );

        // A newer value of the game goes up normally
        schedule.observe(wallet_balance(&definitions, 90), at(80_000));
        assert_eq!(sent_balances(&mut schedule, at(80_000)), [90]);
    }

    /// After 100 milliseconds, the frames of the game do not contain the
    /// capability any more, or the connector gives no values because the
    /// frames stay the same (the main menu of the game)
    #[test]
    fn sends_a_value_without_a_change_only_with_a_recent_observation() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);

        schedule.observe(wallet_balance(&definitions, 100), start);
        assert_eq!(sent_balances(&mut schedule, start), [100]);
        schedule.observe(wallet_balance(&definitions, 100), at(100));
        assert_eq!(schedule.next_due_at(any_capability), Some(at(15_000)));
        assert_eq!(sent_balances(&mut schedule, at(15_000)), Vec::<i64>::new());
        assert_eq!(schedule.next_due_at(any_capability), None);

        // The frames contain the capability again. Each frame gives a new
        // observation, thus the value without a change goes up at the
        // maximum interval.
        schedule.observe(wallet_balance(&definitions, 100), at(30_000));
        assert_eq!(sent_balances(&mut schedule, at(30_000)), [100]);
        schedule.observe(wallet_balance(&definitions, 100), at(44_950));
        assert_eq!(sent_balances(&mut schedule, at(45_000)), [100]);
    }

    #[test]
    fn sends_the_due_values_of_the_capabilities_in_one_content() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let now = Instant::now();

        schedule.observe(wallet_balance(&definitions, 100), now);
        schedule.observe(
            content(
                &definitions,
                StateValue::ShipStatus(ShipStatusValue { vehicle: None }),
            ),
            now,
        );
        let messages = schedule.take_due(now, any_capability);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].1.values.len(), 2);
    }
}
