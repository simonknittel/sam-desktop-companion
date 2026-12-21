//! The channel client: the WebSocket client of the desktop companion for the
//! protocol of the relay service (see [`crate::protocol`]). It ports the
//! behavior of the channel client of the browser runtime
//! (`packages/remote-control-program-runtime/src/channel/` of SAM): the
//! handshake and the announcement, the heartbeats, the token renewal, the
//! upload of the feed entries until their `ack`, the rules to connect again,
//! and the switch of the program and the local access layer. It adds the
//! request for the keys of the own feed entries, the two lanes for the
//! frames of the gRPC connector, and the action requests with their results.
//!
//! The channel runs in its own tokio task. The caller sends commands through
//! [`ChannelClient`], reads the state from a `watch` channel, and receives the
//! events of the uploads from an `mpsc` channel.

mod acknowledged_queue;
mod action_results;
mod grpc_block_queue;
mod live_lane;
mod packed_frames;
mod rate_limiter;
mod socket;
mod task;
mod timings;
mod upload_queue;

use std::future::Future;
use std::sync::Arc;

use bytes::Bytes;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::protocol::{
    AcknowledgementErrorCode, ActionRequestContent, ActionResultContent, AnnounceContent,
    ConnectionToken, FeedEntriesContent, FeedEntryKey, GameContext, IsoDateTime, LogEntry,
    RelayCloseReason, RuntimeId, RuntimeVersion, SharedDefinitions,
};

pub use socket::RelayUrl;
pub use timings::ChannelTimings;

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
/// `hello` and for each renewal. The channel stops a request after a time
/// limit.
pub trait ConnectionTokenSource: Send + Sync + 'static {
    fn request_connection_token(
        &self,
    ) -> impl Future<Output = Result<ConnectionTokenGrant, ConnectionTokenError>> + Send;
}

/// The local access layer at the time of each send
pub trait PermittedUploads: Send + Sync + 'static {
    /// The entries of a batch that the local access layer permits now. The
    /// channel asks before each send (also before a resend after a reconnect)
    /// and after each change of the announcement, and removes the other
    /// entries.
    fn select_permitted_entries(&self, entries: Vec<LogEntry>) -> Vec<LogEntry>;

    /// The frames of the gRPC connector leave the machine now. The channel
    /// asks when a frame arrives, before each send of a message with frames and
    /// after each change of the announcement, and removes the waiting frames
    /// when the answer is no.
    fn permits_grpc_upload(&self) -> bool;
}

/// One message of `TelemetryStream` of the gRPC interface of the game
#[derive(Clone)]
pub struct ObservedGrpcFrame {
    /// The same `Arc` for all frames of one call of `TelemetryStream`. The
    /// channel detects a new call with it.
    pub game: Arc<GameContext>,
    /// The message without a change and without the 5 bytes of the framing
    /// of gRPC
    pub bytes: Bytes,
    /// The time of the arrival. The connector does not decode the frames,
    /// thus not the time of the game in their header (`game_time_unix_ms`).
    pub received_at: Instant,
}

/// Without the bytes: they contain all data of the game, also the wallet
/// balance
impl std::fmt::Debug for ObservedGrpcFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ObservedGrpcFrame")
            .field("game", &self.game)
            .field("received_at", &self.received_at)
            .field("byte_length", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

pub struct ChannelConfiguration {
    pub definitions: Arc<SharedDefinitions>,
    pub runtime_id: RuntimeId,
    pub runtime_version: RuntimeVersion,
    /// The first announcement. [`ChannelClient::update_announcement`]
    /// changes it.
    pub announcement: AnnounceContent,
    pub timings: ChannelTimings,
    pub permitted_uploads: Arc<dyn PermittedUploads>,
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
    /// `update_necessary` (see `close_reason`), and removed the entries of
    /// the queue. `connect()` starts a new attempt.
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

/// An `action_request` of the relay service
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedActionRequest {
    pub content: ActionRequestContent,
    /// The time to live of the request starts at its arrival
    pub received_at: Instant,
}

/// Each entry that the channel got leaves it with one event
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelEvent {
    /// The relay service accepted the entries
    EntriesAccepted { entry_count: usize },
    /// The entries do not go up: the switch of the organization or the local
    /// access layer, a refusal of the relay service, an entry that does not
    /// fit into one message, or the end of the channel
    EntriesDropped { entry_count: usize },
    /// The relay service refused or closed the connection with
    /// `program_turned_off`. The `watch` channel of the state keeps only the
    /// newest state, thus a reconnect can replace the state with this reason
    /// before the caller reads it. This event always arrives.
    ProgramTurnedOff,
    /// The relay service requests an action. The caller answers each
    /// request with [`ChannelClient::send_action_result`].
    ActionRequested(ReceivedActionRequest),
}

/// The events of the uploads. An unbounded channel, because the channel task
/// must not wait for the caller. The uploads bound the number of events.
pub type ChannelEvents = mpsc::UnboundedReceiver<ChannelEvent>;

/// A request for the keys of the own `log_entries` that the relay service
/// has, in a time window on the time of the observation. The channel stops
/// after `maximum_feed_entry_key_pages_per_check` pages of the relay limits:
/// the relay service removes the duplicates of the entries above them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedEntryKeysQuery {
    /// Inclusive
    pub start: IsoDateTime,
    /// Exclusive
    pub end: IsoDateTime,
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

enum ChannelCommand {
    Connect,
    /// Closes the connection and removes all entries of the queue: after a
    /// change of the installation folder, the entries of the previous folder
    /// do not go up. Before it, the last frames of the gRPC connector go up
    /// when the relay service answers in a short time. A reconnect after a
    /// lost connection keeps the queue and the frames.
    Disconnect,
    /// After a change of the local access layer or of the connectors: the
    /// channel removes the waiting entries that the local access layer does
    /// not permit any more, and sends the announcement when it changed
    UpdateAnnouncement(AnnounceContent),
    /// Queues the entries. The channel sends them in batches when the relay
    /// service accepted an announcement that contains the connector and the
    /// capability, and keeps each batch until its `ack`. The queue has no
    /// limit: the runtime gives the channel only a few batches at a time.
    SendFeedEntries(FeedEntriesContent),
    /// One frame of the gRPC connector (see "gRPC connector" of `docs/connectors.md`)
    ObserveGrpcFrame(ObservedGrpcFrame),
    /// The channel requests the pages one after the other at the rate of
    /// the relay service, also across a reconnect. Each page has its own
    /// time limit ([`ChannelTimings::key_page_timeout`]). The answer has the
    /// keys of all pages, in ascending order on each page.
    RequestFeedEntryKeys {
        query: FeedEntryKeysQuery,
        answer: oneshot::Sender<Result<Vec<FeedEntryKey>, FeedEntryKeysError>>,
    },
    /// The result of an action request. The channel keeps it until its
    /// `ack`, also across a reconnect, until the relay service ignores it
    /// (see `action_results.rs`).
    SendActionResult(ActionResultContent),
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
    /// Starts the channel task on the tokio runtime. The channel is idle
    /// until [`ChannelClient::connect`].
    pub fn spawn<Source: ConnectionTokenSource>(
        runtime: &Handle,
        configuration: ChannelConfiguration,
        token_source: Source,
    ) -> (Self, ChannelEvents) {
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

        (Self { commands, state }, events)
    }

    /// A receiver of the state. `changed()` and `wait_for()` tell about each
    /// change.
    pub fn state(&self) -> watch::Receiver<ChannelState> {
        self.state.clone()
    }

    async fn send_command(&self, command: ChannelCommand) -> Result<(), ChannelStoppedError> {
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

    pub async fn observe_grpc_frame(
        &self,
        frame: ObservedGrpcFrame,
    ) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::ObserveGrpcFrame(frame))
            .await
    }

    pub async fn send_action_result(
        &self,
        content: ActionResultContent,
    ) -> Result<(), ChannelStoppedError> {
        self.send_command(ChannelCommand::SendActionResult(content))
            .await
    }

    /// Waits for all pages, or until the channel ends or stops
    pub async fn request_feed_entry_keys(
        &self,
        query: FeedEntryKeysQuery,
    ) -> Result<Vec<FeedEntryKey>, FeedEntryKeysError> {
        let (answer, receiver) = oneshot::channel();
        self.send_command(ChannelCommand::RequestFeedEntryKeys { query, answer })
            .await
            .map_err(|_| FeedEntryKeysError::Stopped)?;
        receiver.await.map_err(|_| FeedEntryKeysError::Stopped)?
    }
}
