//! The times of the channel client

use std::time::Duration;

use crate::protocol::{RelayLimits, RuntimeLimits, SharedDefinitions};

/// The longest wait for the `ack` of the last frame blocks, before the channel
/// closes its connection. It is shorter than the time that the program waits
/// for the runtime at a quit (`QUIT_TIMEOUT` of `companion.rs`).
pub(super) const LAST_GRPC_BLOCKS_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) fn token_request_timeout(runtime_limits: &RuntimeLimits) -> Duration {
    Duration::from_millis(runtime_limits.token_request_timeout_milliseconds)
}

/// From the start of the connection to the `welcome`
pub(super) fn handshake_timeout(relay_limits: &RelayLimits) -> Duration {
    Duration::from_millis(relay_limits.handshake_timeout_milliseconds)
}

pub(super) fn heartbeat_interval(relay_limits: &RelayLimits) -> Duration {
    Duration::from_millis(relay_limits.heartbeat_interval_milliseconds)
}

/// For each write of a message to the socket. A write that takes longer is
/// from a dead connection: two heartbeat intervals.
pub(super) fn write_timeout(relay_limits: &RelayLimits) -> Duration {
    heartbeat_interval(relay_limits).saturating_mul(2)
}

/// The times of the channel client that a test can make shorter. `new()`
/// gives the times of the protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelTimings {
    /// After the request of the last accepted token
    pub token_renewal_interval: Duration,
    pub token_lifetime: Duration,
    /// The relay service closes the connection this time after the expiry of
    /// the last accepted token
    pub token_renewal_grace: Duration,
    /// Before the next attempt after a failed token renewal, a refused
    /// `announce`, or a message that the relay service refused with a
    /// temporary error
    pub retry_delay: Duration,
    /// The upper limit of the delay before the first new attempt to connect
    pub first_reconnect_delay: Duration,
    /// The upper limit doubles with each failed attempt up to this delay
    pub maximum_reconnect_delay: Duration,
    /// For each page of a request for the keys, from the request (or the
    /// answer of the page before) to the answer, also while the channel
    /// waits for the rate or for a reconnect
    pub key_page_timeout: Duration,
    /// The length of a frame block of the gRPC connector
    pub grpc_history_block_duration: Duration,
    /// The frames of the gRPC connector wait this time for a connection
    pub grpc_buffer_duration: Duration,
}

impl ChannelTimings {
    pub fn new(definitions: &SharedDefinitions) -> Self {
        let relay_limits = definitions.relay_limits();
        let runtime_limits = definitions.runtime_limits();
        Self {
            token_renewal_interval: Duration::from_millis(
                relay_limits.token_renewal_interval_milliseconds,
            ),
            token_lifetime: Duration::from_millis(
                relay_limits.connection_token_lifetime_milliseconds,
            ),
            token_renewal_grace: Duration::from_millis(
                relay_limits.token_renewal_grace_milliseconds,
            ),
            retry_delay: Duration::from_millis(runtime_limits.retry_delay_milliseconds),
            first_reconnect_delay: Duration::from_millis(
                runtime_limits.first_reconnect_delay_milliseconds,
            ),
            maximum_reconnect_delay: Duration::from_millis(
                runtime_limits.maximum_reconnect_delay_milliseconds,
            ),
            key_page_timeout: Duration::from_millis(
                runtime_limits.own_entry_keys_timeout_milliseconds,
            ),
            grpc_history_block_duration: Duration::from_millis(
                definitions.grpc_frame_limits().history_block_milliseconds,
            ),
            grpc_buffer_duration: Duration::from_millis(
                definitions.grpc_frame_limits().buffer_milliseconds,
            ),
        }
    }

    /// Exponential backoff with "equal jitter", as
    /// `getReconnectDelayMilliseconds` of the browser runtime: the upper limit
    /// doubles with each failed attempt in sequence, and the delay is a
    /// random value from the half of the upper limit to the upper limit. Thus
    /// the runtimes do not all connect at the same time after a restart of
    /// the relay service.
    ///
    /// `failed_attempt_count` starts at 1.
    pub(crate) fn reconnect_delay(&self, failed_attempt_count: u32) -> Duration {
        let doublings = failed_attempt_count.saturating_sub(1).min(u32::BITS - 1);
        let upper_limit = self
            .first_reconnect_delay
            .saturating_mul(2_u32.saturating_pow(doublings))
            .min(self.maximum_reconnect_delay);

        let half_milliseconds = u64::try_from(upper_limit.as_millis() / 2).unwrap_or(u64::MAX);
        Duration::from_millis(
            half_milliseconds.saturating_add(fastrand::u64(0..=half_milliseconds)),
        )
    }
}
