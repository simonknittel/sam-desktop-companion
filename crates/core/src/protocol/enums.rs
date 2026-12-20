//! The enums of the protocol and of the catalog, with the values of the
//! TypeScript enums of SAM. A test compares them with the shared definitions.

use std::fmt;

/// The functions of each protocol enum that the shared definitions use
pub(crate) trait ProtocolEnum: Copy + Eq + 'static {
    const ALL: &'static [Self];

    fn as_str(self) -> &'static str;

    /// The position in `ALL`
    fn index(self) -> usize;

    fn from_protocol_value(value: &str) -> Option<Self>;
}

macro_rules! protocol_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident = $value:literal,)+
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize,
        )]
        pub enum $name {
            $($(#[$variant_meta])* #[serde(rename = $value)] $variant,)+
        }

        impl $name {
            /// All values in the order of the declaration
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value,)+
                }
            }

            /// None for a value that the protocol does not have
            pub fn from_protocol_value(value: &str) -> Option<Self> {
                match value {
                    $($value => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl ProtocolEnum for $name {
            const ALL: &'static [Self] = Self::ALL;

            fn as_str(self) -> &'static str {
                Self::as_str(self)
            }

            fn index(self) -> usize {
                self as usize
            }

            fn from_protocol_value(value: &str) -> Option<Self> {
                Self::from_protocol_value(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

protocol_enum! {
    /// The text messages from a runtime to the relay service. The frames of
    /// the gRPC connector go up in binary messages (`binary_messages.rs`).
    pub enum UpMessageType {
        Hello = "hello",
        Announce = "announce",
        Heartbeat = "heartbeat",
        TokenRenewal = "token_renewal",
        FeedEntries = "feed_entries",
        FeedEntryKeysRequest = "feed_entry_keys_request",
        /// Protocol 6: the result of an `action_request`
        ActionResult = "action_result",
    }
}

protocol_enum! {
    /// The messages from the relay service to a runtime
    pub enum DownMessageType {
        Welcome = "welcome",
        Refusal = "refusal",
        Acknowledgement = "ack",
        Close = "close",
        FeedEntryKeys = "feed_entry_keys",
        /// Protocol 6: a request to apply a game action
        ActionRequest = "action_request",
        /// Protocol 8: turns the live lane of the gRPC connector on or off
        LiveLane = "live_lane",
    }
}

protocol_enum! {
    /// Why the relay service refuses a `hello` or closes a connection. The
    /// shared definitions give the close code of each reason and tell if the
    /// runtime connects again.
    pub enum RelayCloseReason {
        /// The token is missing or expired, or the renewal did not come within
        /// the grace time
        TokenNotValid = "token_not_valid",
        /// The protocol version of the runtime is older than the minimum version
        UpdateNecessary = "update_necessary",
        /// The protocol version of the runtime is newer than the relay service knows
        ProtocolVersionTooNew = "protocol_version_too_new",
        /// The relay service stops, for example for a new release
        RelayServiceRestart = "relay_service_restart",
        /// The runtime made too many errors in one minute
        TooManyErrors = "too_many_errors",
        /// The owner has the maximum number of runtimes online
        TooManyRuntimes = "too_many_runtimes",
        /// The user is banned, or has no permission or no citizen any more
        AccessDenied = "access_denied",
        /// The switch of the full Remote Control Program is off
        ProgramTurnedOff = "program_turned_off",
        /// A new connection with the same runtime id replaced this connection
        Replaced = "replaced",
        /// No `heartbeat` within the lease of the presence
        HeartbeatMissing = "heartbeat_missing",
    }
}

protocol_enum! {
    /// Why the relay service refused a message
    pub enum AcknowledgementErrorCode {
        /// The content does not match the schema of its type, or the type is
        /// newer than the protocol version of the connection. Do not send again.
        MessageNotValid = "message_not_valid",
        /// The runtime did not announce the connector or the capability of the
        /// batch. Send again after the `announce`.
        CapabilityNotAnnounced = "capability_not_announced",
        /// Above the rate of the message type. Send again after the interval.
        RateLimitExceeded = "rate_limit_exceeded",
        /// An entry does not match its pattern, contains an IP address or has
        /// no valid time. Do not send again.
        EntriesNotValid = "entries_not_valid",
        /// The relay service could not verify the token of a `token_renewal`.
        /// Send again with a new token.
        TokenNotValid = "token_not_valid",
        /// A temporary error of the relay service. Send again.
        InternalError = "internal_error",
    }
}

protocol_enum! {
    /// The kinds of the runtimes (`runtime_kinds` of the catalog)
    pub enum RuntimeKind {
        Browser = "browser",
        DesktopCompanion = "desktop_companion",
    }
}

protocol_enum! {
    pub enum ConnectorId {
        LogFile = "log_file",
        /// The gRPC interface of the game client
        Grpc = "grpc",
    }
}

protocol_enum! {
    /// The capabilities of the catalog
    pub enum CapabilityId {
        LogEntries = "log_entries",
        PlayerStatus = "player_status",
        WalletBalance = "wallet_balance",
        Location = "location",
        GameSession = "game_session",
        /// The actions of the game that the gRPC connector applies
        GameActions = "game_actions",
    }
}

protocol_enum! {
    /// The results of an action request that a runtime sends. The relay
    /// service also has the result `unavailable`, which no runtime sends.
    pub enum ActionResult {
        /// The connector applied the action
        Applied = "applied",
        /// The local access layer refused the request, for example because
        /// the owner did not permit the actions
        Refused = "refused",
        /// The time to live ended before the runtime could apply the action
        Expired = "expired",
        /// The connector tried to apply the action, but the game client did
        /// not accept it, or the runtime could not reach the game
        Failed = "failed",
    }
}
