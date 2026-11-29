//! The rule of the uploads of the states (see `minimumUploadIntervalMilliseconds`
//! and `maximumUploadIntervalMilliseconds` of `catalog.ts`): for each
//! capability, a changed value goes up at most once in the minimum interval,
//! and the newest value goes up at least once in the maximum interval, also
//! without a change. Thus a consumer can tell a value without a change from a
//! stale value. A value that did not go up is replaced by the next newer
//! value, and a value that went up is never sent again.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::protocol::{
    ConnectorId, ObservedStateValue, SharedDefinitions, StateCapabilityId, StateValue,
    StateValuesContent,
};

/// The newest value of a capability that did not go up
struct WaitingValue {
    connector_id: ConnectorId,
    connector_version: u32,
    value: ObservedStateValue,
    observed_at: Instant,
}

struct Slot {
    minimum_interval: Duration,
    maximum_interval: Duration,
    waiting: Option<WaitingValue>,
    /// None before the first upload, and after `forget_sent_values()`
    last_sent_value: Option<StateValue>,
    last_sent_at: Option<Instant>,
}

impl Slot {
    /// None without a waiting value
    fn due_at(&self) -> Option<Instant> {
        let waiting = self.waiting.as_ref()?;
        let Some(last_sent_at) = self.last_sent_at else {
            return Some(waiting.observed_at);
        };
        let is_changed = self.last_sent_value.as_ref() != Some(&waiting.value.value);
        let interval = if is_changed {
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
                .map(|&capability_id| Slot {
                    minimum_interval: Duration::from_millis(
                        definitions
                            .capability(capability_id.capability_id())
                            .minimum_upload_interval_milliseconds,
                    ),
                    maximum_interval: Duration::from_millis(
                        definitions.maximum_state_upload_interval_milliseconds(capability_id),
                    ),
                    waiting: None,
                    last_sent_value: None,
                    last_sent_at: None,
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

    /// Takes the due values that `can_send` accepts, one content for each
    /// connector, and counts them as sent
    pub(crate) fn take_due(
        &mut self,
        now: Instant,
        can_send: impl Fn(ConnectorId, u32, StateCapabilityId) -> bool,
    ) -> Vec<StateValuesContent> {
        let mut contents: BTreeMap<(ConnectorId, u32), Vec<ObservedStateValue>> = BTreeMap::new();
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
            contents
                .entry((waiting.connector_id, waiting.connector_version))
                .or_default()
                .push(waiting.value);
        }

        contents
            .into_iter()
            .map(
                |((connector_id, connector_version), values)| StateValuesContent {
                    connector_id,
                    connector_version,
                    values,
                },
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{IsoDateTime, ShipStatusValue, WalletBalanceValue};

    fn wallet_balance(balance: i64) -> StateValuesContent {
        content(StateValue::WalletBalance(WalletBalanceValue { balance }))
    }

    fn content(value: StateValue) -> StateValuesContent {
        StateValuesContent {
            connector_id: ConnectorId::Grpc,
            connector_version: 1,
            values: vec![ObservedStateValue {
                value,
                capability_version: 1,
                observed_at: IsoDateTime::parse("2026-11-29T09:52:10.250Z").unwrap(),
                game_environment: Some("LIVE".to_owned()),
                game_build: None,
            }],
        }
    }

    fn any_capability(_: ConnectorId, _: u32, _: StateCapabilityId) -> bool {
        true
    }

    /// The balances that go up
    fn sent_balances(schedule: &mut StateSchedule, now: Instant) -> Vec<i64> {
        schedule
            .take_due(now, any_capability)
            .into_iter()
            .flat_map(|content| content.values)
            .filter_map(|value| match value.value {
                StateValue::WalletBalance(value) => Some(value.balance),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sends_a_change_at_most_each_2_seconds_and_a_value_at_least_each_15_seconds() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);

        schedule.observe(wallet_balance(100), start);
        assert_eq!(sent_balances(&mut schedule, start), [100]);

        // A change waits for the minimum interval. The newest value replaces
        // the waiting value.
        schedule.observe(wallet_balance(90), at(500));
        schedule.observe(wallet_balance(80), at(1_000));
        assert_eq!(schedule.next_due_at(any_capability), Some(at(2_000)));
        assert_eq!(sent_balances(&mut schedule, at(1_999)), Vec::<i64>::new());
        assert_eq!(sent_balances(&mut schedule, at(2_000)), [80]);

        // Without a change, the value goes up again after the maximum interval
        schedule.observe(wallet_balance(80), at(16_000));
        assert_eq!(schedule.next_due_at(any_capability), Some(at(17_000)));
        assert_eq!(sent_balances(&mut schedule, at(16_999)), Vec::<i64>::new());
        assert_eq!(sent_balances(&mut schedule, at(17_000)), [80]);

        // Without a new value, nothing goes up again
        assert_eq!(schedule.next_due_at(any_capability), None);
        assert_eq!(sent_balances(&mut schedule, at(60_000)), Vec::<i64>::new());

        // After a new connection, the next value goes up also without a
        // change
        schedule.forget_sent_values();
        schedule.observe(wallet_balance(80), at(60_000));
        assert_eq!(sent_balances(&mut schedule, at(60_000)), [80]);
    }

    #[test]
    fn sends_the_due_values_of_the_capabilities_in_one_content() {
        let definitions = SharedDefinitions::load().unwrap();
        let mut schedule = StateSchedule::new(&definitions);
        let now = Instant::now();

        schedule.observe(wallet_balance(100), now);
        schedule.observe(
            content(StateValue::ShipStatus(ShipStatusValue { vehicle: None })),
            now,
        );
        let contents = schedule.take_due(now, any_capability);
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0].values.len(), 2);
    }
}
