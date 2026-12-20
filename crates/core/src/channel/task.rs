//! The task of the channel: the port of `ChannelClient` of the browser
//! runtime (`channelClient.ts`), as one loop that handles the commands, the
//! socket and the timers one after the other

use std::collections::VecDeque;
use std::future::{Future, pending};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::protocol::{
    AcknowledgementContent, AcknowledgementErrorCode, ActionRequestContent, ActionResultContent,
    AnnounceContent, AnnouncedConnector, BinaryUpMessage, CapabilityId, ConnectionToken,
    ConnectorId, DownMessageBody, FeedEntriesContent, FeedEntriesSource, FeedEntryKey,
    FeedEntryKeysContent, FeedEntryKeysRequestContent, HeartbeatContent, HelloContent,
    LiveLaneContent, MessageId, RelayCloseReason, RuntimeId, RuntimeKind, RuntimeVersion,
    SharedDefinitions, TokenRenewalContent, UpMessage, UpMessageBody, parse_down_message,
};

use super::action_results::{ActionResultQueue, KeptResult};
use super::grpc_block_queue::{GrpcBlockQueue, GrpcFrameBlock};
use super::live_lane::LiveLane;
use super::rate_limiter::RateLimiter;
use super::socket::{
    OpenSocketError, OpenSocketFuture, SocketReader, SocketWriter, TlsConfiguration, WebSocket,
    open_socket, split_socket,
};
use super::timings::{
    ANNOUNCE_BURST_SIZE, ANNOUNCE_INTERVAL, LAST_GRPC_BLOCKS_TIMEOUT, TOKEN_REQUEST_TIMEOUT,
    handshake_timeout, heartbeat_interval, write_timeout,
};
use super::upload_queue::{QueuedBatch, UploadQueue};
use super::{
    ChannelCloseReason, ChannelCommand, ChannelConfiguration, ChannelEvent, ChannelState,
    ChannelStatus, ChannelTimings, ConnectionTokenError, ConnectionTokenGrant,
    ConnectionTokenSource, FeedEntryKeysError, FeedEntryKeysQuery, ObservedGrpcFrame,
    PermittedUploads, ReceivedActionRequest,
};

type TokenRequestFuture =
    Pin<Box<dyn Future<Output = Result<ConnectionTokenGrant, ConnectionTokenError>> + Send>>;

struct TokenRequest {
    requested_at: Instant,
    future: TokenRequestFuture,
}

/// A `token_renewal` without an `ack`
struct PendingRenewal {
    message_id: MessageId,
    requested_at: Instant,
}

enum ConnectionStage {
    RequestingToken(TokenRequest),
    Opening {
        socket: OpenSocketFuture,
        token: ConnectionToken,
    },
    Open {
        reader: SocketReader,
        writer: SocketWriter,
    },
}

/// One connection attempt, from the token request to the close. A drop
/// cancels its token requests and its timers, and closes its socket.
struct Connection {
    stage: ConnectionStage,
    is_welcomed: bool,
    /// The first `ack` of a heartbeat shows a stable connection
    is_stable: bool,
    /// The request time of the last token that the relay service accepted
    token_requested_at: Instant,
    outstanding_heartbeat_id: Option<MessageId>,
    renewal_request: Option<TokenRequest>,
    renewal: Option<PendingRenewal>,
    /// The `announce` without an `ack`. The client sends one at a time, and
    /// after its `ack` the newest announcement when it is different.
    pending_announcement: Option<(MessageId, AnnounceContent)>,
    /// The client sends batches only for the parts of this announcement
    acknowledged_announcement: Option<AnnounceContent>,
    /// The relay service refused a frame block as not valid (see
    /// `handle_refused_grpc_block()`)
    is_grpc_upload_stopped: bool,
    live_lane: LiveLane,
    /// A message of the live lane waits until the socket has the messages
    /// before it
    is_live_message_waiting: bool,
    /// Quick changes of the connectors or of the local access layer do not
    /// send more `announce` messages than the relay service accepts
    announce_rate_limiter: RateLimiter,
    handshake_deadline: Option<Instant>,
    heartbeat_at: Option<Instant>,
    token_renewal_at: Option<Instant>,
    token_expiry_at: Option<Instant>,
    announce_retry_at: Option<Instant>,
    live_message_at: Option<Instant>,
}

impl Connection {
    fn new(token_request: TokenRequest) -> Self {
        Self {
            // One less of burst than the relay service accepts, like the
            // uploads
            announce_rate_limiter: RateLimiter::new(
                ANNOUNCE_INTERVAL,
                ANNOUNCE_BURST_SIZE.saturating_sub(1),
            ),
            token_requested_at: token_request.requested_at,
            stage: ConnectionStage::RequestingToken(token_request),
            is_welcomed: false,
            is_stable: false,
            outstanding_heartbeat_id: None,
            renewal_request: None,
            renewal: None,
            pending_announcement: None,
            acknowledged_announcement: None,
            is_grpc_upload_stopped: false,
            live_lane: LiveLane::default(),
            is_live_message_waiting: false,
            handshake_deadline: None,
            heartbeat_at: None,
            token_renewal_at: None,
            token_expiry_at: None,
            announce_retry_at: None,
            live_message_at: None,
        }
    }

    fn writer(&self) -> Option<&SocketWriter> {
        match &self.stage {
            ConnectionStage::Open { writer, .. } => Some(writer),
            ConnectionStage::RequestingToken(_) | ConnectionStage::Opening { .. } => None,
        }
    }

    fn send(&self, message: &UpMessage) {
        // The types of the protocol always serialize
        if let Some(writer) = self.writer()
            && let Ok(text) = serde_json::to_string(message)
        {
            writer.send(Message::text(text));
        }
    }

    fn send_binary(&self, message: &BinaryUpMessage) {
        if let Some(writer) = self.writer()
            && let Ok(bytes) = message.to_bytes()
        {
            writer.send(Message::binary(bytes));
        }
    }

    /// The renewal comes `token_renewal_interval` after the request of the
    /// last accepted token. Without an accepted renewal, the client closes
    /// the connection when the relay service also does: at the end of the
    /// grace time after the expiry of the token.
    fn schedule_token_timers(&mut self, timings: &ChannelTimings, now: Instant) {
        let token_age = now.saturating_duration_since(self.token_requested_at);
        self.token_renewal_at =
            Some(now + timings.token_renewal_interval.saturating_sub(token_age));
        self.token_expiry_at = Some(
            now + (timings.token_lifetime + timings.token_renewal_grace).saturating_sub(token_age),
        );
    }
}

struct KeyRequest {
    query: FeedEntryKeysQuery,
    keys: Vec<FeedEntryKey>,
    page_count: u32,
    next_page_cursor: Option<FeedEntryKey>,
    /// The `feed_entry_keys_request` of this connection without an answer
    pending_message_id: Option<MessageId>,
    /// The end of the time limit of the current page
    page_deadline: Instant,
    answer: oneshot::Sender<Result<Vec<FeedEntryKey>, FeedEntryKeysError>>,
}

/// What the channel does with a message that the relay service refused: the
/// "send again" notes of `AcknowledgementErrorCode`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    /// The message does not go up again
    Drop,
    /// The message waits for the `ack` of a new `announce`
    Reannounce,
    /// The message goes up again after the pause
    Pause(Duration),
}

#[derive(Clone, Copy, Debug)]
enum Timer {
    Reconnect,
    Upload,
    GrpcUpload,
    KeyRequest,
    ActionResult,
    Handshake,
    Heartbeat,
    TokenRenewal,
    TokenExpiry,
    AnnounceRetry,
    LiveMessage,
}

enum ConnectionEvent {
    Token(Result<ConnectionTokenGrant, ConnectionTokenError>),
    Opened(Result<Box<WebSocket>, OpenSocketError>),
    Message(Option<Result<Message, tungstenite::Error>>),
    RenewalToken {
        requested_at: Instant,
        result: Result<ConnectionTokenGrant, ConnectionTokenError>,
    },
    /// The socket has all messages, and a message of the live lane waited
    /// for it
    Written,
}

enum Event {
    Command(Option<ChannelCommand>),
    Connection(ConnectionEvent),
    Timer,
}

/// The next event of the connection. The futures stay in the connection, thus
/// a different branch of the loop does not lose them.
async fn next_connection_event(connection: &mut Option<Connection>) -> ConnectionEvent {
    let Some(connection) = connection.as_mut() else {
        return pending().await;
    };

    match &mut connection.stage {
        ConnectionStage::RequestingToken(request) => {
            ConnectionEvent::Token((&mut request.future).await)
        }
        ConnectionStage::Opening { socket, .. } => ConnectionEvent::Opened(socket.await),
        ConnectionStage::Open { reader, writer } => {
            let renewal_request = &mut connection.renewal_request;
            tokio::select! {
                message = reader.next() => ConnectionEvent::Message(message),
                (requested_at, result) = wait_for_renewal(renewal_request) => {
                    ConnectionEvent::RenewalToken { requested_at, result }
                }
                () = writer.wait_until_written(), if connection.is_live_message_waiting => {
                    ConnectionEvent::Written
                }
            }
        }
    }
}

async fn wait_for_renewal(
    request: &mut Option<TokenRequest>,
) -> (Instant, Result<ConnectionTokenGrant, ConnectionTokenError>) {
    match request {
        Some(request) => (request.requested_at, (&mut request.future).await),
        None => pending().await,
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending().await,
    }
}

fn close_reason_of_token_error(error: ConnectionTokenError) -> Option<ChannelCloseReason> {
    match error {
        ConnectionTokenError::AccessDenied => {
            Some(ChannelCloseReason::Relay(RelayCloseReason::AccessDenied))
        }
        ConnectionTokenError::SessionEnded => Some(ChannelCloseReason::SessionEnded),
        ConnectionTokenError::NoRelay => Some(ChannelCloseReason::NoRelay),
        ConnectionTokenError::Temporary => None,
    }
}

pub(super) struct ChannelTask<Source> {
    definitions: Arc<SharedDefinitions>,
    token_source: Arc<Source>,
    tls_configuration: Arc<TlsConfiguration>,
    runtime_id: RuntimeId,
    runtime_version: RuntimeVersion,
    timings: ChannelTimings,
    permitted_uploads: Arc<dyn PermittedUploads>,
    commands: mpsc::Receiver<ChannelCommand>,
    state_sender: watch::Sender<ChannelState>,
    events: mpsc::UnboundedSender<ChannelEvent>,
    state: ChannelState,
    announcement: AnnounceContent,
    queue: UploadQueue,
    /// `log_entries` is the only feed capability of the catalog
    upload_interval: Duration,
    upload_rate_limiter: RateLimiter,
    grpc_blocks: GrpcBlockQueue,
    /// The last received frame while the game runs, also a repeat, for the
    /// start of the live lane
    last_grpc_frame: Option<ObservedGrpcFrame>,
    grpc_upload_interval: Duration,
    grpc_rate_limiter: RateLimiter,
    key_request_rate_limiter: RateLimiter,
    /// Only the first request has a `feed_entry_keys_request` on the
    /// connection, because the data lane of the relay service holds 8
    /// messages. The other requests wait.
    key_requests: VecDeque<KeyRequest>,
    /// The results of the action requests until their `ack`
    action_results: ActionResultQueue,
    connection: Option<Connection>,
    failed_attempt_count: u32,
    reconnect_at: Option<Instant>,
    upload_at: Option<Instant>,
    grpc_upload_at: Option<Instant>,
    key_request_at: Option<Instant>,
    /// The end of the pause after a refused result
    action_result_at: Option<Instant>,
}

impl<Source: ConnectionTokenSource> ChannelTask<Source> {
    pub(super) fn new(
        configuration: ChannelConfiguration,
        token_source: Source,
        commands: mpsc::Receiver<ChannelCommand>,
        state_sender: watch::Sender<ChannelState>,
        events: mpsc::UnboundedSender<ChannelEvent>,
    ) -> Self {
        let ChannelConfiguration {
            definitions,
            runtime_id,
            runtime_version,
            announcement,
            timings,
            permitted_uploads,
        } = configuration;
        let relay_limits = definitions.relay_limits();
        // One batch less of burst than the relay service accepts, because the
        // network can make two batches arrive closer together than the client
        // sent them
        let upload_interval = Duration::from_millis(
            definitions
                .log_entries_limits()
                .minimum_upload_interval_milliseconds,
        );
        let upload_rate_limiter = RateLimiter::new(
            upload_interval,
            relay_limits.upload_burst_batches.saturating_sub(1),
        );
        // No burst: after a reconnect, the waiting blocks go up one after the
        // other
        let grpc_upload_interval = Duration::from_millis(
            definitions
                .grpc_frame_limits()
                .minimum_upload_interval_milliseconds,
        );
        let grpc_rate_limiter = RateLimiter::new(grpc_upload_interval, 1);
        // Also one request less of burst
        let key_request_rate_limiter = RateLimiter::new(
            Duration::from_millis(relay_limits.feed_entry_key_request_interval_milliseconds),
            relay_limits
                .feed_entry_key_request_burst_size
                .saturating_sub(1),
        );

        Self {
            queue: UploadQueue::new(Arc::clone(&definitions)),
            grpc_blocks: GrpcBlockQueue::new(
                definitions.grpc_frame_limits(),
                timings.grpc_history_block_duration,
            ),
            last_grpc_frame: None,
            definitions,
            token_source: Arc::new(token_source),
            tls_configuration: Arc::new(TlsConfiguration::default()),
            runtime_id,
            runtime_version,
            timings,
            permitted_uploads,
            commands,
            state_sender,
            events,
            state: ChannelState::default(),
            announcement,
            upload_interval,
            upload_rate_limiter,
            grpc_upload_interval,
            grpc_rate_limiter,
            key_request_rate_limiter,
            key_requests: VecDeque::new(),
            action_results: ActionResultQueue::default(),
            connection: None,
            failed_attempt_count: 0,
            reconnect_at: None,
            upload_at: None,
            grpc_upload_at: None,
            key_request_at: None,
            action_result_at: None,
        }
    }

    pub(super) async fn run(mut self) {
        loop {
            let deadline = self.next_deadline();
            let event = tokio::select! {
                command = self.commands.recv() => Event::Command(command),
                event = next_connection_event(&mut self.connection) => Event::Connection(event),
                () = sleep_until(deadline) => Event::Timer,
            };

            match event {
                // All handles of the channel are dropped
                Event::Command(None) => break,
                Event::Command(Some(command)) => self.handle_command(command).await,
                Event::Connection(event) => self.handle_connection_event(event),
                Event::Timer => self.run_due_timers(),
            }
        }

        self.send_last_grpc_blocks().await;
        self.close_connection();
        self.fail_key_requests(FeedEntryKeysError::Stopped);
    }

    fn timer_deadlines(&mut self) -> Vec<(Timer, &mut Option<Instant>)> {
        let mut deadlines = vec![
            (Timer::Reconnect, &mut self.reconnect_at),
            (Timer::Upload, &mut self.upload_at),
            (Timer::GrpcUpload, &mut self.grpc_upload_at),
            (Timer::KeyRequest, &mut self.key_request_at),
            (Timer::ActionResult, &mut self.action_result_at),
        ];
        if let Some(connection) = self.connection.as_mut() {
            deadlines.extend([
                (Timer::Handshake, &mut connection.handshake_deadline),
                (Timer::Heartbeat, &mut connection.heartbeat_at),
                (Timer::TokenRenewal, &mut connection.token_renewal_at),
                (Timer::TokenExpiry, &mut connection.token_expiry_at),
                (Timer::AnnounceRetry, &mut connection.announce_retry_at),
                (Timer::LiveMessage, &mut connection.live_message_at),
            ]);
        }
        deadlines
    }

    fn next_deadline(&mut self) -> Option<Instant> {
        let key_page_deadline = self
            .key_requests
            .iter()
            .map(|request| request.page_deadline)
            .min();
        self.timer_deadlines()
            .into_iter()
            .filter_map(|(_, deadline)| *deadline)
            .chain(key_page_deadline)
            .min()
    }

    /// Removes the earliest timer that is due
    fn take_due_timer(&mut self, now: Instant) -> Option<Timer> {
        let (timer, deadline) = self
            .timer_deadlines()
            .into_iter()
            .filter(|(_, deadline)| deadline.is_some_and(|deadline| deadline <= now))
            .min_by_key(|(_, deadline)| **deadline)?;
        *deadline = None;
        Some(timer)
    }

    fn run_due_timers(&mut self) {
        let now = Instant::now();
        while let Some(timer) = self.take_due_timer(now) {
            match timer {
                Timer::Reconnect => self.start_attempt(),
                Timer::Upload => self.send_waiting_batches(),
                Timer::GrpcUpload => self.send_grpc_blocks(),
                Timer::KeyRequest => self.send_key_request_page(),
                Timer::ActionResult => self.send_action_results(),
                Timer::Handshake => self.end_connection(None),
                Timer::Heartbeat => self.send_heartbeat(),
                Timer::TokenRenewal => self.renew_token(),
                Timer::TokenExpiry => self.end_connection(Some(ChannelCloseReason::Relay(
                    RelayCloseReason::TokenNotValid,
                ))),
                Timer::AnnounceRetry => self.send_announcement(),
                Timer::LiveMessage => self.send_live_message(),
            }
        }
        self.fail_late_key_requests(now);
    }

    async fn handle_command(&mut self, command: ChannelCommand) {
        match command {
            ChannelCommand::Connect => self.connect(),
            ChannelCommand::Disconnect => self.disconnect().await,
            ChannelCommand::UpdateAnnouncement(announcement) => {
                self.update_announcement(announcement)
            }
            ChannelCommand::SendFeedEntries(content) => self.send_feed_entries(content),
            ChannelCommand::ObserveGrpcFrame(frame) => self.observe_grpc_frame(&frame),
            ChannelCommand::RequestFeedEntryKeys { query, answer } => {
                self.request_feed_entry_keys(query, answer)
            }
            ChannelCommand::SendActionResult(content) => self.send_action_result(content),
        }
    }

    fn handle_connection_event(&mut self, event: ConnectionEvent) {
        match event {
            ConnectionEvent::Token(result) => self.handle_token(result),
            ConnectionEvent::Opened(result) => self.handle_opened_socket(result),
            ConnectionEvent::Message(message) => self.handle_socket_message(message),
            ConnectionEvent::RenewalToken {
                requested_at,
                result,
            } => self.handle_renewal_token(requested_at, result),
            ConnectionEvent::Written => self.send_live_message(),
        }
    }

    fn publish_state(&self) {
        let state = self.state;
        self.state_sender.send_if_modified(|current| {
            let is_changed = *current != state;
            *current = state;
            is_changed
        });
    }

    fn report_dropped(&self, entry_count: usize) {
        // The caller can drop the receiver of the events
        let _ = self
            .events
            .send(ChannelEvent::EntriesDropped { entry_count });
    }

    fn connect(&mut self) {
        if !matches!(
            self.state.status,
            ChannelStatus::Idle | ChannelStatus::Ended
        ) {
            return;
        }

        self.failed_attempt_count = 0;
        self.state.close_reason = None;
        self.publish_state();
        self.apply_access_change();
        self.start_attempt();
    }

    async fn disconnect(&mut self) {
        self.send_last_grpc_blocks().await;
        self.reconnect_at = None;
        // Also the batches without an `ack`: `close_connection()` puts them
        // back into the waiting batches
        self.close_connection();
        self.drop_queue();
        self.state.status = ChannelStatus::Idle;
        self.state.close_reason = None;
        self.publish_state();
        self.fail_key_requests(FeedEntryKeysError::Stopped);
    }

    fn update_announcement(&mut self, announcement: AnnounceContent) {
        let previous_announcement = self.current_announcement();
        self.announcement = announcement;
        if !self.is_grpc_connector_in(&self.announcement) {
            // The game stopped: no more frame comes into the block, and the
            // block also has the frames of the live lane
            self.grpc_blocks.close_open_block();
            self.clear_live_frames();
        }
        self.apply_access_change();

        if self.current_announcement() != previous_announcement
            && self
                .connection
                .as_ref()
                .is_some_and(|connection| connection.is_welcomed)
        {
            self.send_announcement();
        }
    }

    fn send_feed_entries(&mut self, content: FeedEntriesContent) {
        let FeedEntriesContent { source, entries } = content;
        if entries.is_empty() {
            return;
        }

        if !self.is_upload_permitted(&source) {
            self.report_dropped(entries.len());
            return;
        }

        let too_large_entry_count = self.queue.add(&source, entries);
        if too_large_entry_count > 0 {
            self.report_dropped(too_large_entry_count);
        }
        self.send_waiting_batches();
    }

    /// The client does not upload while the Remote Control Program is off. It
    /// removes the entries and does not keep them for later: an automatic
    /// upload after the program is on again would send entries of a time in
    /// which the program was off (decision 27 and "Switches" of the concept).
    fn is_upload_permitted(&self, source: &FeedEntriesSource) -> bool {
        self.announcement.is_capability_on(source.capability_id)
            && !self.state.is_program_turned_off()
    }

    fn is_grpc_connector_in(&self, announcement: &AnnounceContent) -> bool {
        announcement.is_connector_announced(
            ConnectorId::Grpc,
            self.definitions.connector(ConnectorId::Grpc).version,
        )
    }

    /// The announcement that the relay service gets. It keeps the gRPC
    /// connector after the game stopped until the last frames went up: the
    /// relay service refuses the blocks of a connector that is not in the
    /// announcement.
    fn current_announcement(&self) -> AnnounceContent {
        let mut announcement = self.announcement.clone();
        if self.grpc_blocks.has_blocks() && !self.is_grpc_connector_in(&announcement) {
            let connector = self.definitions.connector(ConnectorId::Grpc);
            announcement.connectors.push(AnnouncedConnector {
                id: connector.id,
                version: connector.version,
                capabilities: Vec::new(),
            });
        }
        announcement
    }

    /// Like `is_upload_permitted()`, with the local access layer at this time
    fn is_grpc_upload_permitted(&self) -> bool {
        !matches!(
            self.state.status,
            ChannelStatus::Idle | ChannelStatus::Ended
        ) && !self.state.is_program_turned_off()
            && self.permitted_uploads.permits_grpc_upload()
            && !self
                .connection
                .as_ref()
                .is_some_and(|connection| connection.is_grpc_upload_stopped)
    }

    /// Without a connection, the frames wait in memory for the time of the
    /// buffer
    fn observe_grpc_frame(&mut self, frame: &ObservedGrpcFrame) {
        if !self.is_grpc_upload_permitted() {
            return;
        }
        if self.is_grpc_connector_in(&self.announcement) {
            self.push_live_frame(frame);
            // A block at the end of its time goes up without the frame. Else
            // the frame starts a block that SAM can read alone, thus with a
            // repeat.
            self.send_grpc_blocks();
            self.grpc_blocks.push(frame);
        } else {
            // A late frame of a game that stopped
            self.grpc_blocks.push(frame);
            self.grpc_blocks.close_open_block();
        }
        self.send_grpc_blocks();
    }

    /// Keeps the frame for a start of the live lane. A frame that is
    /// different from the frame before it goes up when the lane is on.
    fn push_live_frame(&mut self, frame: &ObservedGrpcFrame) {
        let limits = self.definitions.grpc_frame_limits();
        if frame.bytes.len() > limits.maximum_frame_bytes {
            self.last_grpc_frame = None;
            return;
        }
        let previous_frame = self.last_grpc_frame.replace(frame.clone());
        if let Some(connection) = self.connection.as_mut() {
            connection
                .live_lane
                .push(frame, previous_frame.as_ref(), limits);
        }
        self.send_live_message();
    }

    fn handle_live_lane(&mut self, content: &LiveLaneContent) {
        let interval = content
            .interval_milliseconds
            .map(|milliseconds| Duration::from_millis(milliseconds.into()));
        if let Some(connection) = self.connection.as_mut() {
            connection
                .live_lane
                .set_interval(interval, self.last_grpc_frame.as_ref());
        }
        self.send_live_message();
    }

    fn clear_live_frames(&mut self) {
        self.last_grpc_frame = None;
        if let Some(connection) = self.connection.as_mut() {
            connection.live_lane.clear();
        }
    }

    /// Sends the waiting frames of the live lane when the interval passed and
    /// the upload is permitted now. No live message waits in the writer:
    ///
    /// - The last message must arrive first (see `LiveLane`). A ping goes out
    ///   after each message, and each WebSocket server answers it with a pong.
    ///   The write tells less, because the operating system buffers many
    ///   messages.
    /// - The socket must have all other messages. Thus a live message does not
    ///   delay them, and its time of the upload is correct.
    fn send_live_message(&mut self) {
        let now = Instant::now();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        connection.live_message_at = None;
        connection.is_live_message_waiting = false;
        let Some(message_at) = connection.live_lane.next_message_at(now) else {
            return;
        };
        if message_at > now {
            connection.live_message_at = Some(message_at);
            return;
        }
        if !self.is_grpc_upload_permitted() {
            self.clear_live_frames();
            return;
        }
        if !self.is_grpc_connector_acknowledged() {
            return;
        }

        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        if connection
            .writer()
            .is_some_and(SocketWriter::has_unwritten_messages)
        {
            connection.is_live_message_waiting = true;
            return;
        }
        let Some(message) = connection.live_lane.take_message(
            self.definitions.connector(ConnectorId::Grpc),
            self.definitions.grpc_frame_limits(),
        ) else {
            return;
        };
        connection.send_binary(&message);
        if let Some(writer) = connection.writer() {
            writer.send(Message::Ping(Bytes::new()));
        }
    }

    /// The relay service refuses the frames of a connector that is not in
    /// the last announcement that it accepted
    fn is_grpc_connector_acknowledged(&self) -> bool {
        self.connection
            .as_ref()
            .and_then(|connection| connection.acknowledged_announcement.as_ref())
            .is_some_and(|announcement| self.is_grpc_connector_in(announcement))
    }

    /// Removes the waiting blocks when the upload is not permitted now. Else
    /// sends the oldest block when the acknowledged announcement contains the
    /// connector, and the block before it has its `ack`. While the rate does
    /// not permit it, the timer sends the block later.
    fn send_grpc_blocks(&mut self) {
        self.grpc_upload_at = None;
        if !self.is_grpc_upload_permitted() {
            self.grpc_blocks.clear();
            self.clear_live_frames();
        }
        if !self.grpc_blocks.has_blocks() {
            self.announce_after_last_grpc_block();
            return;
        }

        let Some(block_at) = self.grpc_blocks.next_block_at() else {
            return;
        };
        if !self.is_grpc_connector_acknowledged() {
            return;
        }

        let now = Instant::now();
        let send_at = self
            .grpc_rate_limiter
            .next_allowed_after(now)
            .map_or(block_at, |allowed_at| allowed_at.max(block_at));
        if send_at > now {
            self.grpc_upload_at = Some(send_at);
            return;
        }
        let Some(block) = self.grpc_blocks.take_next(now) else {
            // All blocks were older than the buffer
            self.announce_after_last_grpc_block();
            return;
        };
        let message_id = MessageId::generate();
        let connector = self.definitions.connector(ConnectorId::Grpc);
        let Some(message) = block.to_message(message_id.clone(), connector, now, Utc::now()) else {
            tracing::warn!("the clock of the computer has a time that SAM cannot read");
            self.announce_after_last_grpc_block();
            return;
        };

        self.grpc_rate_limiter.record(now);
        if let Some(connection) = self.connection.as_ref() {
            connection.send_binary(&message);
        }
        self.grpc_blocks.mark_sent(message_id, block);
    }

    /// Before the end of the channel and before a disconnect: sends the open
    /// block, which can have many seconds of the game, and waits for its
    /// `ack`. A relay service that does not answer delays the end only for a
    /// short time, and the frames are lost.
    async fn send_last_grpc_blocks(&mut self) {
        self.grpc_blocks.close_open_block();
        self.clear_live_frames();
        // Like the uploads of the feed entries: the last block does not wait
        // for the interval after the block before it
        let burst_size = self.definitions.relay_limits().upload_burst_batches;
        self.grpc_rate_limiter
            .set_burst_size(burst_size.saturating_sub(1));
        self.send_grpc_blocks();

        let end = Instant::now() + LAST_GRPC_BLOCKS_TIMEOUT;
        while self.grpc_blocks.has_blocks()
            && self.is_grpc_connector_acknowledged()
            && Instant::now() < end
        {
            let deadline = self.next_deadline();
            tokio::select! {
                event = next_connection_event(&mut self.connection) => {
                    self.handle_connection_event(event);
                }
                () = sleep_until(deadline) => self.run_due_timers(),
                () = tokio::time::sleep_until(end) => {}
            }
        }
        self.grpc_rate_limiter.set_burst_size(1);
    }

    /// The relay service can have an announcement that kept the gRPC connector
    /// for the last blocks (see `current_announcement()`)
    fn announce_after_last_grpc_block(&mut self) {
        let announcement = self.current_announcement();
        let is_different = self.connection.as_ref().is_some_and(|connection| {
            connection.announce_retry_at.is_none()
                && connection
                    .acknowledged_announcement
                    .as_ref()
                    .is_some_and(|acknowledged| *acknowledged != announcement)
        });
        if is_different {
            self.send_announcement();
        }
    }

    /// The rule for a refused message. `rate_interval` is the interval of
    /// its message type.
    fn retry_rule(&self, error_code: AcknowledgementErrorCode, rate_interval: Duration) -> Retry {
        match error_code {
            AcknowledgementErrorCode::MessageNotValid
            | AcknowledgementErrorCode::EntriesNotValid => Retry::Drop,
            AcknowledgementErrorCode::CapabilityNotAnnounced => Retry::Reannounce,
            AcknowledgementErrorCode::RateLimitExceeded => Retry::Pause(rate_interval),
            AcknowledgementErrorCode::TokenNotValid | AcknowledgementErrorCode::InternalError => {
                Retry::Pause(self.timings.retry_delay)
            }
        }
    }

    /// The uploads wait for the `ack` of a new `announce`
    fn announce_again(&mut self) {
        if let Some(connection) = self.connection.as_mut() {
            connection.acknowledged_announcement = None;
        }
        self.send_announcement();
    }

    /// After a block that is not valid, no frame goes up until the next
    /// connection (see "gRPC connector" of `docs/connectors.md`)
    fn handle_refused_grpc_block(
        &mut self,
        block: GrpcFrameBlock,
        error_code: AcknowledgementErrorCode,
    ) {
        let frame_count = block.frame_count();
        match self.retry_rule(error_code, self.grpc_upload_interval) {
            Retry::Drop => {
                tracing::warn!(
                    %error_code,
                    frame_count,
                    "the relay service refused gRPC frames: no frame goes up until the next connection"
                );
                if let Some(connection) = self.connection.as_mut() {
                    connection.is_grpc_upload_stopped = true;
                }
                self.send_grpc_blocks();
                return;
            }
            Retry::Reannounce => {
                self.grpc_blocks.return_to_front(block);
                self.announce_again();
            }
            Retry::Pause(pause) => {
                self.grpc_blocks.return_to_front(block);
                self.grpc_rate_limiter.pause(Instant::now(), pause);
            }
        }

        tracing::warn!(
            %error_code,
            frame_count,
            "the relay service refused gRPC frames with a temporary error"
        );
        self.send_grpc_blocks();
    }

    /// Removes the entries of a taken batch that the local access layer does
    /// not permit now. False when no entry stays: the batch leaves the queue.
    fn keep_permitted_entries(&self, batch: &mut QueuedBatch) -> bool {
        let entries = std::mem::take(&mut batch.entries);
        let entry_count = entries.len();
        let permitted = self.permitted_uploads.select_permitted_entries(entries);
        let removed_count = entry_count.saturating_sub(permitted.len());
        if removed_count > 0 {
            batch.keep_entries(permitted);
            self.report_dropped(removed_count);
        } else {
            batch.entries = permitted;
        }

        !batch.entries.is_empty()
    }

    /// After a change of the connection or of the local access layer
    fn apply_access_change(&mut self) {
        let mut remaining_batches = VecDeque::new();
        for batch in self.queue.take_waiting() {
            if self.is_upload_permitted(&batch.source) {
                remaining_batches.push_back(batch);
            } else {
                self.report_dropped(batch.entries.len());
            }
        }

        let mut permitted_batches = VecDeque::new();
        for mut batch in remaining_batches {
            if self.keep_permitted_entries(&mut batch) {
                permitted_batches.push_back(batch);
            }
        }
        self.queue.restore_waiting(permitted_batches);
        self.send_waiting_batches();
        self.send_grpc_blocks();
    }

    fn request_token(&self) -> TokenRequest {
        let token_source = Arc::clone(&self.token_source);
        TokenRequest {
            requested_at: Instant::now(),
            future: Box::pin(async move {
                tokio::time::timeout(
                    TOKEN_REQUEST_TIMEOUT,
                    token_source.request_connection_token(),
                )
                .await
                .unwrap_or(Err(ConnectionTokenError::Temporary))
            }),
        }
    }

    fn start_attempt(&mut self) {
        self.connection = Some(Connection::new(self.request_token()));
        self.state.status = ChannelStatus::Connecting;
        self.publish_state();
    }

    fn handle_token(&mut self, result: Result<ConnectionTokenGrant, ConnectionTokenError>) {
        let grant = match result {
            Ok(grant) => grant,
            Err(error) => {
                self.end_connection(close_reason_of_token_error(error));
                return;
            }
        };

        let socket = open_socket(
            grant.relay_url,
            Arc::clone(&self.tls_configuration),
            self.definitions.relay_limits().maximum_message_bytes,
        );
        let handshake_deadline =
            Instant::now() + handshake_timeout(self.definitions.relay_limits());
        if let Some(connection) = self.connection.as_mut() {
            connection.stage = ConnectionStage::Opening {
                socket,
                token: grant.token,
            };
            connection.handshake_deadline = Some(handshake_deadline);
        }
    }

    fn handle_opened_socket(&mut self, result: Result<Box<WebSocket>, OpenSocketError>) {
        let socket = match result {
            Ok(socket) => socket,
            Err(error) => {
                tracing::warn!(%error, "the connection to the relay service did not open");
                self.end_connection(None);
                return;
            }
        };
        let (reader, writer) = split_socket(socket, write_timeout(self.definitions.relay_limits()));
        let Some(connection) = self.connection.as_mut() else {
            return;
        };

        let previous_stage = std::mem::replace(
            &mut connection.stage,
            ConnectionStage::Open { reader, writer },
        );
        let ConnectionStage::Opening { token, .. } = previous_stage else {
            return;
        };
        connection.send(&UpMessage::new(UpMessageBody::Hello(HelloContent {
            token,
            runtime_id: self.runtime_id.clone(),
            runtime_kind: RuntimeKind::DesktopCompanion,
            runtime_version: self.runtime_version.clone(),
        })));
    }

    fn handle_socket_message(&mut self, message: Option<Result<Message, tungstenite::Error>>) {
        match message {
            Some(Ok(Message::Text(text))) => self.handle_text(text.as_str()),
            Some(Ok(Message::Close(frame))) => {
                let reason = frame
                    .and_then(|frame| self.definitions.close_reason_of_code(frame.code.into()));
                self.end_connection(reason.map(ChannelCloseReason::Relay));
            }
            // The relay service received the last live message
            Some(Ok(Message::Pong(_))) => {
                if let Some(connection) = self.connection.as_mut() {
                    connection.live_lane.confirm_arrival();
                }
                self.send_live_message();
            }
            Some(Ok(_)) => {}
            // For example a lost network connection, or a message above the
            // maximum size
            Some(Err(_)) | None => self.end_connection(None),
        }
    }

    fn handle_text(&mut self, text: &str) {
        // The relay service sends a newer message type only to a runtime of a
        // newer protocol version. Thus a message that is not valid is a
        // defect, and the client ignores it.
        let message = match parse_down_message(text, &self.definitions) {
            Ok(message) => message,
            Err(error) => {
                tracing::warn!(%error, "the relay service sent a message that is not valid");
                return;
            }
        };

        match message.body {
            DownMessageBody::Welcome(_) => self.handle_welcome(),
            // The reason of the message has priority over the close code,
            // which a proxy can change
            DownMessageBody::Refusal(content) | DownMessageBody::Close(content) => {
                self.end_connection(Some(ChannelCloseReason::Relay(content.reason)))
            }
            DownMessageBody::Acknowledgement(content) => self.handle_acknowledgement(content),
            DownMessageBody::FeedEntryKeys(content) => self.handle_feed_entry_keys(content),
            DownMessageBody::ActionRequest(content) => self.handle_action_request(content),
            DownMessageBody::LiveLane(content) => self.handle_live_lane(&content),
        }
    }

    /// The runtime checks the request and answers it. The relay service
    /// sends a request only after the `welcome` and the announcement.
    fn handle_action_request(&self, content: ActionRequestContent) {
        // The caller can drop the receiver of the events
        let _ = self
            .events
            .send(ChannelEvent::ActionRequested(ReceivedActionRequest {
                content,
                received_at: Instant::now(),
            }));
    }

    fn send_action_result(&mut self, content: ActionResultContent) {
        if !self.action_results.push(content, Instant::now()) {
            tracing::warn!("too many action results wait: the oldest result does not go up");
        }
        self.send_action_results();
    }

    /// Sends the waiting results after the `ack` of an announcement of the
    /// connection, like the uploads. A refused result waits for the end of
    /// its pause.
    fn send_action_results(&mut self) {
        self.action_result_at = None;
        let Some(connection) = self
            .connection
            .as_ref()
            .filter(|connection| connection.acknowledged_announcement.is_some())
        else {
            return;
        };

        let now = Instant::now();
        while let Some(result) = self.action_results.take_next(now) {
            let message = UpMessage::new(UpMessageBody::ActionResult(result.content.clone()));
            connection.send(&message);
            self.action_results.mark_sent(message.id, result);
        }
    }

    fn handle_refused_action_result(
        &mut self,
        result: KeptResult,
        error_code: AcknowledgementErrorCode,
    ) {
        match self.retry_rule(error_code, self.timings.retry_delay) {
            Retry::Drop => {
                tracing::warn!(%error_code, "the relay service refused an action result");
                return;
            }
            Retry::Reannounce => self.announce_again(),
            Retry::Pause(pause) => self.action_result_at = Some(Instant::now() + pause),
        }

        tracing::warn!(
            %error_code,
            "the relay service refused an action result with a temporary error"
        );
        self.action_results.return_to_front(result);
        if self.action_result_at.is_none() {
            self.send_action_results();
        }
    }

    fn handle_welcome(&mut self) {
        let now = Instant::now();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        if connection.is_welcomed {
            return;
        }

        connection.is_welcomed = true;
        connection.handshake_deadline = None;
        connection.heartbeat_at = Some(now + heartbeat_interval(self.definitions.relay_limits()));
        connection.schedule_token_timers(&self.timings, now);
        self.send_announcement();

        self.state.status = ChannelStatus::Connected;
        self.state.close_reason = None;
        self.publish_state();
        self.apply_access_change();
        self.send_key_request_page();
    }

    fn send_heartbeat(&mut self) {
        let now = Instant::now();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };

        // The relay service did not answer the previous heartbeat within one
        // interval. The connection is dead, for example after a lost network
        // connection without a close.
        if connection.outstanding_heartbeat_id.is_some() {
            self.end_connection(None);
            return;
        }

        let heartbeat = UpMessage::new(UpMessageBody::Heartbeat(HeartbeatContent {}));
        connection.outstanding_heartbeat_id = Some(heartbeat.id.clone());
        connection.send(&heartbeat);
        connection.heartbeat_at = Some(now + heartbeat_interval(self.definitions.relay_limits()));
    }

    fn renew_token(&mut self) {
        let request = self.request_token();
        if let Some(connection) = self.connection.as_mut() {
            connection.renewal_request = Some(request);
        }
    }

    fn handle_renewal_token(
        &mut self,
        requested_at: Instant,
        result: Result<ConnectionTokenGrant, ConnectionTokenError>,
    ) {
        let now = Instant::now();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        connection.renewal_request = None;

        match result {
            Ok(grant) => {
                let message = UpMessage::new(UpMessageBody::TokenRenewal(TokenRenewalContent {
                    token: grant.token,
                }));
                connection.renewal = Some(PendingRenewal {
                    message_id: message.id.clone(),
                    requested_at,
                });
                connection.send(&message);
            }
            Err(
                error @ (ConnectionTokenError::AccessDenied | ConnectionTokenError::SessionEnded),
            ) => self.end_connection(close_reason_of_token_error(error)),
            // The browser runtime ignores the relay URL of a renewal, thus a
            // missing relay service is a temporary error here
            Err(ConnectionTokenError::NoRelay | ConnectionTokenError::Temporary) => {
                connection.token_renewal_at = Some(now + self.timings.retry_delay);
            }
        }
    }

    /// Sends the newest announcement. While an `announce` waits for its
    /// `ack` or for the rate, the `ack` or the timer sends the newest
    /// announcement. Thus many quick changes send few messages, and the relay
    /// service does not count them as errors of its rate limit.
    fn send_announcement(&mut self) {
        let now = Instant::now();
        let announcement = self.current_announcement();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        if connection.pending_announcement.is_some() {
            return;
        }
        if let Some(allowed_at) = connection.announce_rate_limiter.next_allowed_after(now) {
            connection.announce_retry_at = Some(allowed_at);
            return;
        }

        connection.announce_retry_at = None;
        connection.announce_rate_limiter.record(now);
        let message = UpMessage::new(UpMessageBody::Announce(announcement.clone()));
        connection.pending_announcement = Some((message.id.clone(), announcement));
        connection.send(&message);
    }

    fn handle_acknowledgement(&mut self, content: AcknowledgementContent) {
        let now = Instant::now();
        let current_announcement = self.current_announcement();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        let message_id = content.message_id().clone();
        let error_code = match &content {
            AcknowledgementContent::Accepted { .. } => None,
            AcknowledgementContent::Refused { error_code, .. } => Some(*error_code),
        };

        // Each `ack` of the relay service answers a different message. Thus
        // the order of the checks does not matter.
        if connection.outstanding_heartbeat_id.as_ref() == Some(&message_id) {
            connection.outstanding_heartbeat_id = None;
            if !connection.is_stable {
                connection.is_stable = true;
                self.failed_attempt_count = 0;
            }
            return;
        }

        if let Some(renewal) = connection
            .renewal
            .take_if(|renewal| renewal.message_id == message_id)
        {
            match error_code {
                None => {
                    connection.token_requested_at = renewal.requested_at;
                    connection.schedule_token_timers(&self.timings, now);
                }
                Some(_) => connection.token_renewal_at = Some(now + self.timings.retry_delay),
            }
            return;
        }

        if let Some((_, announcement)) = connection
            .pending_announcement
            .take_if(|(pending_message_id, _)| *pending_message_id == message_id)
        {
            match error_code {
                None => {
                    let is_current = announcement == current_announcement;
                    connection.acknowledged_announcement = Some(announcement);
                    if !is_current {
                        self.send_announcement();
                    }
                    self.send_live_message();
                    self.send_waiting_batches();
                    self.send_grpc_blocks();
                    if self.action_result_at.is_none() {
                        self.send_action_results();
                    }
                }
                Some(AcknowledgementErrorCode::MessageNotValid) => {}
                Some(_) => connection.announce_retry_at = Some(now + self.timings.retry_delay),
            }
            return;
        }

        if self
            .key_requests
            .front()
            .is_some_and(|request| request.pending_message_id.as_ref() == Some(&message_id))
        {
            if let Some(error_code) = error_code {
                self.handle_refused_key_request(error_code);
            }
            return;
        }

        if let Some(block) = self.grpc_blocks.take_sent(&message_id) {
            match error_code {
                Some(error_code) => self.handle_refused_grpc_block(block, error_code),
                None => self.send_grpc_blocks(),
            }
            return;
        }

        if let Some(result) = self.action_results.take_sent(&message_id) {
            match error_code {
                Some(error_code) => self.handle_refused_action_result(result, error_code),
                None => {
                    if self.action_result_at.is_none() {
                        self.send_action_results();
                    }
                }
            }
            return;
        }

        let Some(batch) = self.queue.take_sent(&message_id) else {
            return;
        };
        match content {
            AcknowledgementContent::Accepted { .. } => {
                let _ = self.events.send(ChannelEvent::EntriesAccepted {
                    entry_count: batch.entries.len(),
                });
            }
            AcknowledgementContent::Refused { error_code, .. } => {
                self.handle_refused_batch(batch, error_code)
            }
        }
    }

    fn handle_refused_batch(&mut self, batch: QueuedBatch, error_code: AcknowledgementErrorCode) {
        match self.retry_rule(error_code, self.upload_interval) {
            Retry::Drop => {
                self.report_dropped(batch.entries.len());
                return;
            }
            Retry::Reannounce => self.announce_again(),
            Retry::Pause(pause) => self.upload_rate_limiter.pause(Instant::now(), pause),
        }

        self.queue.return_to_front(batch);
        self.send_waiting_batches();
    }

    /// Sends the waiting batches in their order, as the rate permits, and
    /// schedules the next batch
    fn send_waiting_batches(&mut self) {
        self.upload_at = None;
        let Some(announcement) = self
            .connection
            .as_ref()
            .and_then(|connection| connection.acknowledged_announcement.clone())
        else {
            return;
        };

        let now = Instant::now();
        let mut remaining_batches = VecDeque::new();

        for mut batch in self.queue.take_waiting() {
            if self.upload_at.is_some() || !announcement.is_feed_source_announced(&batch.source) {
                remaining_batches.push_back(batch);
                continue;
            }
            if let Some(batch_at) = self.upload_rate_limiter.next_allowed_after(now) {
                self.upload_at = Some(batch_at);
                remaining_batches.push_back(batch);
                continue;
            }

            if !self.keep_permitted_entries(&mut batch) {
                continue;
            }

            self.upload_rate_limiter.record(now);
            let message = UpMessage::new(UpMessageBody::FeedEntries(FeedEntriesContent {
                source: batch.source.clone(),
                entries: batch.entries.clone(),
            }));
            if let Some(connection) = self.connection.as_ref() {
                connection.send(&message);
            }
            self.queue.mark_sent(message.id, batch);
        }

        self.queue.restore_waiting(remaining_batches);
    }

    fn request_feed_entry_keys(
        &mut self,
        query: FeedEntryKeysQuery,
        answer: oneshot::Sender<Result<Vec<FeedEntryKey>, FeedEntryKeysError>>,
    ) {
        let error = if self.state.is_program_turned_off() {
            Some(FeedEntryKeysError::TurnedOff)
        } else {
            match self.state.status {
                ChannelStatus::Idle => Some(FeedEntryKeysError::Stopped),
                ChannelStatus::Ended => Some(FeedEntryKeysError::Ended),
                ChannelStatus::Connecting
                | ChannelStatus::Connected
                | ChannelStatus::WaitingForReconnect => None,
            }
        };
        if let Some(error) = error {
            let _ = answer.send(Err(error));
            return;
        }

        self.key_requests.push_back(KeyRequest {
            query,
            keys: Vec::new(),
            page_count: 0,
            next_page_cursor: None,
            pending_message_id: None,
            page_deadline: Instant::now() + self.timings.key_page_timeout,
            answer,
        });
        self.send_key_request_page();
    }

    /// Sends the request for the next page of the first key request, as the
    /// rate permits
    fn send_key_request_page(&mut self) {
        self.key_request_at = None;
        // A caller that stopped to wait does not need the keys
        while self.key_requests.front().is_some_and(|request| {
            request.answer.is_closed() && request.pending_message_id.is_none()
        }) {
            self.key_requests.pop_front();
        }

        let Some(connection) = self
            .connection
            .as_ref()
            .filter(|connection| connection.is_welcomed)
        else {
            return;
        };
        let Some(request) = self.key_requests.front_mut() else {
            return;
        };
        if request.pending_message_id.is_some() {
            return;
        }

        let now = Instant::now();
        if let Some(request_at) = self.key_request_rate_limiter.next_allowed_after(now) {
            self.key_request_at = Some(request_at);
            return;
        }

        self.key_request_rate_limiter.record(now);
        let message = UpMessage::new(UpMessageBody::FeedEntryKeysRequest(
            FeedEntryKeysRequestContent {
                capability_id: CapabilityId::LogEntries,
                start: request.query.start.clone(),
                end: request.query.end.clone(),
                page_cursor: request.next_page_cursor.clone(),
            },
        ));
        request.pending_message_id = Some(message.id.clone());
        connection.send(&message);
    }

    fn handle_feed_entry_keys(&mut self, content: FeedEntryKeysContent) {
        let Some(request) = self.key_requests.front_mut() else {
            return;
        };
        if request.pending_message_id.as_ref() != Some(&content.message_id) {
            return;
        }

        request.pending_message_id = None;
        request.keys.extend(content.keys);
        request.page_count = request.page_count.saturating_add(1);

        let is_last_page = content.next_page_cursor.is_none();
        let maximum_page_count = self
            .definitions
            .relay_limits()
            .maximum_feed_entry_key_pages_per_check;
        if is_last_page || request.page_count >= maximum_page_count {
            if let Some(request) = self.key_requests.pop_front() {
                let _ = request.answer.send(Ok(request.keys));
            }
        } else {
            request.next_page_cursor = content.next_page_cursor;
            request.page_deadline = Instant::now() + self.timings.key_page_timeout;
        }

        self.send_key_request_page();
    }

    fn handle_refused_key_request(&mut self, error_code: AcknowledgementErrorCode) {
        if let Some(request) = self.key_requests.front_mut() {
            request.pending_message_id = None;
        }

        let rate_interval = Duration::from_millis(
            self.definitions
                .relay_limits()
                .feed_entry_key_request_interval_milliseconds,
        );
        let pause = match self.retry_rule(error_code, rate_interval) {
            Retry::Drop => {
                if let Some(request) = self.key_requests.pop_front() {
                    let _ = request
                        .answer
                        .send(Err(FeedEntryKeysError::Refused(error_code)));
                }
                None
            }
            // The exception: a key request does not wait for the `ack` of an
            // `announce`, thus it does not announce again. It tries again
            // after the delay of a temporary error.
            Retry::Reannounce => Some(self.timings.retry_delay),
            Retry::Pause(pause) => Some(pause),
        };
        if let Some(pause) = pause {
            self.key_request_rate_limiter.pause(Instant::now(), pause);
        }

        self.send_key_request_page();
    }

    /// Fails each request whose page got no answer in time. Like in the
    /// browser runtime, the limit also runs while a request waits behind the
    /// first one. A late answer has the message id of a failed request, thus
    /// the channel ignores it.
    fn fail_late_key_requests(&mut self, now: Instant) {
        let (late_requests, waiting_requests) =
            std::mem::take(&mut self.key_requests)
                .into_iter()
                .partition::<Vec<_>, _>(|request| request.page_deadline <= now);
        self.key_requests = waiting_requests.into();
        if late_requests.is_empty() {
            return;
        }
        for request in late_requests {
            let _ = request.answer.send(Err(FeedEntryKeysError::TimedOut));
        }
        self.send_key_request_page();
    }

    fn fail_key_requests(&mut self, error: FeedEntryKeysError) {
        for request in self.key_requests.drain(..) {
            let _ = request.answer.send(Err(error));
        }
        self.key_request_at = None;
    }

    /// After a stop or at the end of the channel: the entries never go up.
    /// Call it after `close_connection()`, which puts the batches without an
    /// `ack` back into the queue.
    fn drop_queue(&mut self) {
        for batch in self.queue.take_waiting() {
            self.report_dropped(batch.entries.len());
        }
        self.grpc_blocks.clear();
        self.clear_live_frames();
    }

    /// Ends the connection without a change of the status. The action
    /// results without an `ack` wait for the next connection: also a
    /// disconnect keeps them, because they tell SAM what the game did.
    fn close_connection(&mut self) {
        self.connection = None;
        self.upload_at = None;
        self.grpc_upload_at = None;
        self.key_request_at = None;
        self.action_result_at = None;
        self.action_results.return_sent();
        // The relay service removes the duplicates with the key of each entry,
        // thus a resend is safe. The local access layer applies again before
        // it.
        self.queue.return_sent();
        self.grpc_blocks.return_sent();
        for request in &mut self.key_requests {
            request.pending_message_id = None;
        }
    }

    fn should_reconnect(&self, reason: Option<ChannelCloseReason>) -> bool {
        match reason {
            None => self.definitions.should_reconnect_after_close(None),
            Some(ChannelCloseReason::Relay(reason)) => {
                self.definitions.should_reconnect_after_close(Some(reason))
            }
            Some(ChannelCloseReason::NoRelay | ChannelCloseReason::SessionEnded) => false,
        }
    }

    /// `reason` is None for a close without a reason of the relay service
    fn end_connection(&mut self, reason: Option<ChannelCloseReason>) {
        if self.connection.is_none() {
            return;
        }
        tracing::info!(?reason, "the connection to the relay service ended");
        self.close_connection();

        if self.should_reconnect(reason) {
            self.failed_attempt_count = self.failed_attempt_count.saturating_add(1);
            self.reconnect_at =
                Some(Instant::now() + self.timings.reconnect_delay(self.failed_attempt_count));
            self.state.status = ChannelStatus::WaitingForReconnect;
            self.state.close_reason = reason.or(self.state.close_reason);
            if self.state.is_program_turned_off() {
                self.fail_key_requests(FeedEntryKeysError::TurnedOff);
            }
        } else {
            self.drop_queue();
            self.state.status = ChannelStatus::Ended;
            self.state.close_reason = reason;
            self.fail_key_requests(FeedEntryKeysError::Ended);
        }
        self.publish_state();
        if reason
            == Some(ChannelCloseReason::Relay(
                RelayCloseReason::ProgramTurnedOff,
            ))
        {
            // The caller can drop the receiver of the events
            let _ = self.events.send(ChannelEvent::ProgramTurnedOff);
        }

        self.apply_access_change();
    }
}
