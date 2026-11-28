//! The channel client: the WebSocket client of the desktop companion for the
//! protocol of the relay service (see [`crate::protocol`]). It ports the
//! behavior of the channel client of the browser runtime
//! (`packages/remote-control-program-runtime/src/channel/` of SAM): the
//! handshake and the announcement, the heartbeats, the token renewal, the
//! upload of the feed entries until their `ack`, the rules to connect again,
//! and the switch of the program and the local access layer. It adds the
//! request for the keys of the own feed entries of protocol version 2.
//!
//! The channel runs in its own tokio task. The caller sends commands through
//! [`ChannelClient`], reads the state from a `watch` channel, and receives the
//! events of the uploads from an `mpsc` channel.

mod rate_limiter;
mod socket;
mod task;
mod timings;
mod upload_queue;

use std::future::Future;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, watch};

use crate::protocol::{
    AcknowledgementErrorCode, AnnounceContent, CapabilityId, ConnectionToken, FeedEntriesContent,
    FeedEntriesSource, FeedEntryKey, IsoDateTime, LogEntry, RelayCloseReason, RuntimeId,
    RuntimeKind, RuntimeVersion, SharedDefinitions,
};

pub use socket::RelayUrl;
pub use timings::ChannelTimings;

/// The protocol version of the desktop companion. Version 2 adds the request
/// for the keys of the own feed entries (decision 34). It is a part of this
/// program, not of the shared definitions: a newer relay service does not
/// change the messages that this program can read.
pub const CHANNEL_PROTOCOL_VERSION: u32 = 2;

/// The entries that wait for the upload or for their `ack`
/// (`maximumQueuedEntries` of the browser runtime): 100 full batches, which
/// the client sends in approximately 100 seconds
pub const MAXIMUM_QUEUED_ENTRIES: usize = 10_000;

/// The commands that wait for the channel task
const COMMAND_CAPACITY: usize = 64;

/// The answer of a [`ConnectionTokenSource`]
#[derive(Clone, Debug)]
pub struct ConnectionTokenGrant {
    pub token: ConnectionToken,
    pub relay_url: RelayUrl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConnectionTokenError {
    /// The app refused the token, for example without
    /// `remoteControlProgram;use`, without a citizen, or after a ban. The
    /// channel ends with `access_denied`.
    #[error("the app refused the connection token")]
    AccessDenied,
    /// The login ended, for example after a revocation of the OAuth grant.
    /// The owner must log in again. The channel ends.
    #[error("the login ended")]
    SessionEnded,
    /// The app has no relay service: the runtime works only on this machine.
    /// The channel ends.
    #[error("the app has no relay service")]
    NoRelay,
    /// For example a network error or a timeout. The channel tries again.
    #[error("the connection token is not available now")]
    Temporary,
}

/// Gives a new connection token and the URL of the relay service, for the
/// `hello` and for each renewal. The channel stops a request after
/// [`ChannelTimings::token_request_timeout`].
pub trait ConnectionTokenSource: Send + Sync + 'static {
    fn request_connection_token(
        &self,
    ) -> impl Future<Output = Result<ConnectionTokenGrant, ConnectionTokenError>> + Send;
}

/// The local access layer at the time of each send
pub trait PermittedEntries: Send + Sync + 'static {
    /// The entries of a batch that the local access layer permits now. The
    /// channel asks before each send (also before a resend after a reconnect)
    /// and after each change of the announcement, and removes the other
    /// entries.
    fn select_permitted_entries(
        &self,
        source: &FeedEntriesSource,
        entries: Vec<LogEntry>,
    ) -> Vec<LogEntry>;
}

pub struct ChannelConfiguration {
    pub definitions: Arc<SharedDefinitions>,
    pub runtime_id: RuntimeId,
    pub runtime_kind: RuntimeKind,
    pub runtime_version: RuntimeVersion,
    /// The first announcement. [`ChannelClient::update_announcement`]
    /// changes it.
    pub announcement: AnnounceContent,
    pub timings: ChannelTimings,
    /// None: the channel sends all entries of a capability that is on
    pub permitted_entries: Option<Arc<dyn PermittedEntries>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelStatus {
    /// `connect()` did not start the client, or `disconnect()` stopped it
    #[default]
    Idle,
    /// The client gets a token, opens the connection and waits for the
    /// `welcome`
    Connecting,
    /// The relay service sent the `welcome`
    Connected,
    /// The client waits for the delay before the next attempt
    WaitingForReconnect,
    /// The client does not connect again, for example after
    /// `update_necessary` (see `close_reason`). `connect()` starts a new
    /// attempt.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelCloseReason {
    /// The reason of a refusal or of a close of the relay service.
    /// `access_denied` also comes from a token that the app refused, and
    /// `token_not_valid` from a token renewal that did not succeed within the
    /// grace time.
    Relay(RelayCloseReason),
    /// The app has no relay service
    NoRelay,
    /// The login ended. The owner must log in again.
    SessionEnded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelState {
    pub status: ChannelStatus,
    /// The last reason of a refusal or a close since the last `welcome`. A
    /// close without a reason (for example a lost network connection) keeps
    /// the previous reason.
    pub close_reason: Option<ChannelCloseReason>,
    /// The entries that wait for the upload or for their `ack`
    pub queued_entry_count: usize,
}

impl ChannelState {
    /// The switch of the organization turned off the Remote Control Program.
    /// The channel removes all entries while the program is off. When the
    /// program is on again, the runtime reads live from that time (see
    /// `LocalAccessLayer::set_relay_state`).
    pub fn is_program_turned_off(&self) -> bool {
        self.close_reason
            == Some(ChannelCloseReason::Relay(
                RelayCloseReason::ProgramTurnedOff,
            ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelDropReason {
    /// The queue was full ([`MAXIMUM_QUEUED_ENTRIES`]), thus the client
    /// removed the oldest waiting entries
    QueueFull,
    /// One entry does not fit into one message
    MessageTooLarge,
    /// The switch of the organization turned off the Remote Control Program
    TurnedOff,
    /// The rule of the capability (or of the entry) is off
    LocalAccessLayer,
    /// The relay service refused the entries, and the protocol says: do not
    /// send again
    RefusedByRelay,
    /// `disconnect()` stopped the channel
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelEvent {
    EntriesAccepted {
        capability_id: CapabilityId,
        entry_count: usize,
        /// The entries that the relay service did not have before. None when
        /// the relay service did not tell.
        new_entry_count: Option<u32>,
    },
    EntriesDropped {
        capability_id: CapabilityId,
        entry_count: usize,
        reason: ChannelDropReason,
    },
    /// The relay service refused or closed the connection with
    /// `program_turned_off`. The `watch` channel of the state keeps only the
    /// newest state, thus a reconnect can replace the state with this reason
    /// before the caller reads it. This event always arrives.
    ProgramTurnedOff,
}

/// The events of the uploads. An unbounded channel, because the channel task
/// must not wait for the caller. The uploads bound the number of events.
pub type ChannelEvents = mpsc::UnboundedReceiver<ChannelEvent>;

/// A request for the keys of the own `log_entries` that the relay service
/// has, in a time window on the time of the observation
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedEntryKeysQuery {
    /// Inclusive. None: no limit.
    pub start: Option<IsoDateTime>,
    /// Exclusive. None: no limit.
    pub end: Option<IsoDateTime>,
    /// The channel stops after this number of pages (at least 1). The relay
    /// service removes the duplicates of the entries above it.
    pub maximum_page_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedEntryKeys {
    /// The keys of all pages, in ascending order on each page
    pub keys: Vec<FeedEntryKey>,
    /// False when the channel stopped at `maximum_page_count`
    pub is_complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FeedEntryKeysError {
    /// The protocol says: do not send again
    #[error("the relay service refused the request: {0}")]
    Refused(AcknowledgementErrorCode),
    /// `disconnect()` stopped the channel, or the channel is idle
    #[error("the channel is stopped")]
    Stopped,
    /// The channel does not connect again (see the state)
    #[error("the channel ended")]
    Ended,
    /// The switch of the organization turned off the Remote Control Program
    #[error("the Remote Control Program is turned off")]
    TurnedOff,
    /// The relay service did not answer a page in time
    /// ([`ChannelTimings::key_page_timeout`])
    #[error("the relay service did not answer in time")]
    TimedOut,
}

pub enum ChannelCommand {
    Connect,
    /// Closes the connection and removes all entries of the queue
    /// ([`ChannelDropReason::Stopped`]): the entries of a stopped runtime do
    /// not go up after its next start. A reconnect after a lost connection
    /// keeps the queue.
    Disconnect,
    /// After a change of the local access layer or of the connectors: the
    /// channel removes the waiting entries that the local access layer does
    /// not permit any more, and sends the announcement when it changed
    UpdateAnnouncement(AnnounceContent),
    /// Queues the entries. The channel sends them in batches when the relay
    /// service accepted an announcement that contains the connector and the
    /// capability, and keeps each batch until its `ack`.
    SendFeedEntries(FeedEntriesContent),
    /// The channel requests the pages one after the other at the rate of
    /// the relay service, also across a reconnect. Each page has its own
    /// time limit ([`ChannelTimings::key_page_timeout`]).
    RequestFeedEntryKeys {
        query: FeedEntryKeysQuery,
        answer: oneshot::Sender<Result<FeedEntryKeys, FeedEntryKeysError>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChannelSpawnError {
    #[error("the channel needs a tokio runtime")]
    NoRuntime,
}

/// The channel task does not run any more
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the channel task does not run")]
pub struct ChannelStoppedError;

/// The handle of the channel task. The task stops when the last copy of the
/// handle is dropped.
#[derive(Clone)]
pub struct ChannelClient {
    commands: mpsc::Sender<ChannelCommand>,
    state: watch::Receiver<ChannelState>,
}

impl ChannelClient {
    /// Starts the channel task on the current tokio runtime. The channel is
    /// idle until [`ChannelClient::connect`].
    pub fn spawn<Source: ConnectionTokenSource>(
        configuration: ChannelConfiguration,
        token_source: Source,
    ) -> Result<(Self, ChannelEvents), ChannelSpawnError> {
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| ChannelSpawnError::NoRuntime)?;
        let (commands, command_receiver) = mpsc::channel(COMMAND_CAPACITY);
        let (state_sender, state) = watch::channel(ChannelState::default());
        let (event_sender, events) = mpsc::unbounded_channel();

        let channel_task = task::ChannelTask::new(
            configuration,
            token_source,
            command_receiver,
            state_sender,
            event_sender,
        );
        runtime.spawn(channel_task.run());

        Ok((Self { commands, state }, events))
    }

    /// A receiver of the state. `changed()` and `wait_for()` tell about each
    /// change.
    pub fn state(&self) -> watch::Receiver<ChannelState> {
        self.state.clone()
    }

    pub async fn send_command(&self, command: ChannelCommand) -> Result<(), ChannelStoppedError> {
        self.commands
            .send(command)
            .await
            .map_err(|_| ChannelStoppedError)
    }

    pub async fn connect(&self) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::Connect).await
    }

    pub async fn disconnect(&self) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::Disconnect).await
    }

    pub async fn update_announcement(
        &self,
        announcement: AnnounceContent,
    ) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::UpdateAnnouncement(announcement))
            .await
    }

    pub async fn send_feed_entries(
        &self,
        content: FeedEntriesContent,
    ) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::SendFeedEntries(content))
            .await
    }

    /// Waits for all pages, or until the channel ends or stops
    pub async fn request_feed_entry_keys(
        &self,
        query: FeedEntryKeysQuery,
    ) -> Result<FeedEntryKeys, FeedEntryKeysError> {
        let (answer, receiver) = oneshot::channel();
        self.send_command(ChannelCommand::RequestFeedEntryKeys { query, answer })
            .await
            .map_err(|_| FeedEntryKeysError::Stopped)?;
        receiver.await.map_err(|_| FeedEntryKeysError::Stopped)?
    }
}
