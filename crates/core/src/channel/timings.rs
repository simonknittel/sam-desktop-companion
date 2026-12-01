//! The times of the channel client

use std::time::Duration;

use crate::protocol::RelayLimits;

/// `CHANNEL_CLIENT_LIMITS` of the browser runtime
/// (`packages/remote-control-program-runtime/src/channel/channelLimits.ts` of
/// SAM). The shared definitions do not contain these values.
mod browser_runtime {
    use std::time::Duration;

    /// The same time as the token request of the wiki editor
    pub const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

    /// From the renewal (60 seconds after the token) to the end of the grace
    /// time (150 seconds after the token), this gives 9 attempts, and the
    /// client stays below `maximum_errors_per_minute` of the relay service
    pub const RETRY_DELAY: Duration = Duration::from_secs(10);

    pub const FIRST_RECONNECT_DELAY: Duration = Duration::from_secs(1);

    /// After 5 failed attempts in sequence (31 seconds)
    pub const MAXIMUM_RECONNECT_DELAY: Duration = Duration::from_secs(30);

    /// `ownEntryKeysTimeoutMilliseconds`: the interval of the requests, one
    /// query of the database, and a reconnect after a short loss of the
    /// connection (the first delay, the token request and the handshake)
    pub const KEY_PAGE_TIMEOUT: Duration = Duration::from_secs(30);
}

/// `CONTROL_MESSAGE_RATES.announce` of the relay service
/// (`apps/relay/src/relayConnection.ts` of SAM) for each connection. The
/// shared definitions do not contain these values. The relay service counts
/// each refused `announce` as an error.
mod relay_service {
    use std::time::Duration;

    pub const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(1);

    pub const ANNOUNCE_BURST_SIZE: u32 = 5;
}

/// The times of the channel client. `new()` gives the times of the protocol.
/// A test can make them shorter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelTimings {
    /// From the start of the connection to the `welcome`
    pub handshake_timeout: Duration,
    pub heartbeat_interval: Duration,
    /// After the request of the last accepted token
    pub token_renewal_interval: Duration,
    pub token_lifetime: Duration,
    /// The relay service closes the connection this time after the expiry of
    /// the last accepted token
    pub token_renewal_grace: Duration,
    pub token_request_timeout: Duration,
    /// Before the next attempt after a failed token renewal, a refused
    /// `announce`, or a message that the relay service refused with a
    /// temporary error
    pub retry_delay: Duration,
    /// The upper limit of the delay before the first new attempt to connect
    pub first_reconnect_delay: Duration,
    /// The upper limit doubles with each failed attempt up to this delay
    pub maximum_reconnect_delay: Duration,
    /// For each write of a message to the socket. A write that takes longer
    /// is from a dead connection: two heartbeat intervals.
    pub write_timeout: Duration,
    /// For each page of a request for the keys, from the request (or the
    /// answer of the page before) to the answer, also while the channel
    /// waits for the rate or for a reconnect
    pub key_page_timeout: Duration,
    /// The rate of the `announce` messages of one connection: one in each
    /// interval, with a burst
    pub announce_interval: Duration,
    pub announce_burst_size: u32,
}

impl ChannelTimings {
    pub fn new(relay_limits: &RelayLimits) -> Self {
        let heartbeat_interval =
            Duration::from_millis(relay_limits.heartbeat_interval_milliseconds);
        Self {
            handshake_timeout: Duration::from_millis(relay_limits.handshake_timeout_milliseconds),
            heartbeat_interval,
            token_renewal_interval: Duration::from_millis(
                relay_limits.token_renewal_interval_milliseconds,
            ),
            token_lifetime: Duration::from_millis(
                relay_limits.connection_token_lifetime_milliseconds,
            ),
            token_renewal_grace: Duration::from_millis(
                relay_limits.token_renewal_grace_milliseconds,
            ),
            token_request_timeout: browser_runtime::TOKEN_REQUEST_TIMEOUT,
            retry_delay: browser_runtime::RETRY_DELAY,
            first_reconnect_delay: browser_runtime::FIRST_RECONNECT_DELAY,
            maximum_reconnect_delay: browser_runtime::MAXIMUM_RECONNECT_DELAY,
            write_timeout: heartbeat_interval.saturating_mul(2),
            key_page_timeout: browser_runtime::KEY_PAGE_TIMEOUT,
            announce_interval: relay_service::ANNOUNCE_INTERVAL,
            announce_burst_size: relay_service::ANNOUNCE_BURST_SIZE,
        }
    }

    /// `failed_attempt_count` starts at 1. See [`reconnect_delay`].
    pub(crate) fn reconnect_delay(&self, failed_attempt_count: u32) -> Duration {
        reconnect_delay(
            self.first_reconnect_delay,
            self.maximum_reconnect_delay,
            failed_attempt_count,
        )
    }
}

/// Exponential backoff with "equal jitter", as `getReconnectDelayMilliseconds`
/// of the browser runtime: the upper limit doubles with each failed attempt
/// in sequence, and the delay is a random value from the half of the upper
/// limit to the upper limit. Thus the runtimes do not all connect at the
/// same time after a restart of the relay service.
///
/// `failed_attempt_count` starts at 1.
pub(crate) fn reconnect_delay(
    first_delay: Duration,
    maximum_delay: Duration,
    failed_attempt_count: u32,
) -> Duration {
    let doublings = failed_attempt_count.saturating_sub(1).min(u32::BITS - 1);
    let upper_limit = first_delay
        .saturating_mul(2_u32.saturating_pow(doublings))
        .min(maximum_delay);

    let half_milliseconds = u64::try_from(upper_limit.as_millis() / 2).unwrap_or(u64::MAX);
    Duration::from_millis(half_milliseconds.saturating_add(fastrand::u64(0..=half_milliseconds)))
}
