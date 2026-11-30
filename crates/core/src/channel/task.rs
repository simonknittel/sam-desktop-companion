//! The task of the channel: the port of `ChannelClient` of the browser
//! runtime (`channelClient.ts`), as one loop that handles the commands, the
//! socket and the timers one after the other

use std::collections::VecDeque;
use std::future::{Future, pending};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::protocol::{
    AcknowledgementContent, AcknowledgementErrorCode, AnnounceContent, CapabilityId,
    ConnectionToken, ConnectorId, DownMessageBody, FeedEntriesContent, FeedEntriesSource,
    FeedEntryKey, FeedEntryKeysContent, FeedEntryKeysRequestContent, HeartbeatContent,
    HelloContent, MessageId, RelayCloseReason, RuntimeId, RuntimeKind, RuntimeVersion,
    SharedDefinitions, StateCapabilityId, StateValuesContent, TokenRenewalContent, UpMessage,
    UpMessageBody, parse_down_message,
};

use super::rate_limiter::RateLimiter;
use super::socket::{
    OpenSocketError, OpenSocketFuture, SocketReader, SocketWriter, TlsConfiguration, WebSocket,
    open_socket, split_socket,
};
use super::state_schedule::StateSchedule;
use super::upload_queue::{QueuedBatch, UploadQueue};
use super::{
    CHANNEL_PROTOCOL_VERSION, ChannelCloseReason, ChannelCommand, ChannelConfiguration,
    ChannelEvent, ChannelState, ChannelStatus, ChannelTimings, ConnectionTokenError,
    ConnectionTokenGrant, ConnectionTokenSource, FeedEntryKeysError, FeedEntryKeysQuery,
    PermittedUploads,
};

/// The `state_values` without an `ack` that the client remembers, to tell
/// their answers from the answers of the batches. An older message without
/// an answer drops out: the client ignores its answer, and the end of the
/// connection can send its values again. The relay service ignores a value
/// whose observation it already stored.
const MAXIMUM_STATE_MESSAGES_WITHOUT_ACK: usize = 16;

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
    /// The client sends batches and states only for the parts of this
    /// announcement
    acknowledged_announcement: Option<AnnounceContent>,
    /// The `state_values` without an `ack`, the oldest first
    state_message_ids: VecDeque<MessageId>,
    /// Quick changes of the connectors or of the local access layer do not
    /// send more `announce` messages than the relay service accepts
    announce_rate_limiter: RateLimiter,
    handshake_deadline: Option<Instant>,
    heartbeat_at: Option<Instant>,
    token_renewal_at: Option<Instant>,
    token_expiry_at: Option<Instant>,
    announce_retry_at: Option<Instant>,
}

impl Connection {
    fn new(token_request: TokenRequest, timings: &ChannelTimings) -> Self {
        Self {
            // One less of burst than the relay service accepts, like the
            // uploads
            announce_rate_limiter: RateLimiter::new(
                timings.announce_interval,
                timings.announce_burst_size.saturating_sub(1),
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
            state_message_ids: VecDeque::new(),
            handshake_deadline: None,
            heartbeat_at: None,
            token_renewal_at: None,
            token_expiry_at: None,
            announce_retry_at: None,
        }
    }

    fn send(&self, message: &UpMessage) {
        let ConnectionStage::Open { writer, .. } = &self.stage else {
            return;
        };
        // The types of the protocol always serialize
        if let Ok(text) = serde_json::to_string(message) {
            writer.send(text);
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

#[derive(Clone, Copy, Debug)]
enum Timer {
    Reconnect,
    Upload,
    StateUpload,
    KeyRequest,
    Handshake,
    Heartbeat,
    TokenRenewal,
    TokenExpiry,
    AnnounceRetry,
}

enum ConnectionEvent {
    Token(Result<ConnectionTokenGrant, ConnectionTokenError>),
    Opened(Result<Box<WebSocket>, OpenSocketError>),
    Message(Option<Result<Message, tungstenite::Error>>),
    RenewalToken {
        requested_at: Instant,
        result: Result<ConnectionTokenGrant, ConnectionTokenError>,
    },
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
        ConnectionStage::Open { reader, .. } => {
            let renewal_request = &mut connection.renewal_request;
            tokio::select! {
                message = reader.next() => ConnectionEvent::Message(message),
                (requested_at, result) = wait_for_renewal(renewal_request) => {
                    ConnectionEvent::RenewalToken { requested_at, result }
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

/// The connector and the capability with the version of the catalog are in
/// the announcement
fn is_state_announced(
    definitions: &SharedDefinitions,
    announcement: &AnnounceContent,
    connector_id: ConnectorId,
    connector_version: u32,
    capability_id: StateCapabilityId,
) -> bool {
    let capability_id = capability_id.capability_id();
    announcement.is_announced(
        connector_id,
        connector_version,
        capability_id,
        definitions.capability(capability_id).version,
    )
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
    states: StateSchedule,
    key_request_rate_limiter: RateLimiter,
    /// Only the first request has a `feed_entry_keys_request` on the
    /// connection, because the data lane of the relay service holds 8
    /// messages. The other requests wait.
    key_requests: VecDeque<KeyRequest>,
    connection: Option<Connection>,
    failed_attempt_count: u32,
    reconnect_at: Option<Instant>,
    upload_at: Option<Instant>,
    state_upload_at: Option<Instant>,
    key_request_at: Option<Instant>,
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
                .capability(CapabilityId::LogEntries)
                .minimum_upload_interval_milliseconds,
        );
        let upload_rate_limiter = RateLimiter::new(
            upload_interval,
            relay_limits.upload_burst_batches.saturating_sub(1),
        );
        // Also one request less of burst
        let key_request_rate_limiter = RateLimiter::new(
            Duration::from_millis(relay_limits.feed_entry_key_request_interval_milliseconds),
            relay_limits
                .feed_entry_key_request_burst_size
                .saturating_sub(1),
        );

        Self {
            queue: UploadQueue::new(Arc::clone(&definitions)),
            states: StateSchedule::new(&definitions),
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
            key_request_rate_limiter,
            key_requests: VecDeque::new(),
            connection: None,
            failed_attempt_count: 0,
            reconnect_at: None,
            upload_at: None,
            state_upload_at: None,
            key_request_at: None,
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
                Event::Command(Some(command)) => self.handle_command(command),
                Event::Connection(event) => self.handle_connection_event(event),
                Event::Timer => self.run_due_timers(),
            }
        }

        self.close_connection();
        self.fail_key_requests(FeedEntryKeysError::Stopped);
    }

    fn timer_deadlines(&mut self) -> Vec<(Timer, &mut Option<Instant>)> {
        let mut deadlines = vec![
            (Timer::Reconnect, &mut self.reconnect_at),
            (Timer::Upload, &mut self.upload_at),
            (Timer::StateUpload, &mut self.state_upload_at),
            (Timer::KeyRequest, &mut self.key_request_at),
        ];
        if let Some(connection) = self.connection.as_mut() {
            deadlines.extend([
                (Timer::Handshake, &mut connection.handshake_deadline),
                (Timer::Heartbeat, &mut connection.heartbeat_at),
                (Timer::TokenRenewal, &mut connection.token_renewal_at),
                (Timer::TokenExpiry, &mut connection.token_expiry_at),
                (Timer::AnnounceRetry, &mut connection.announce_retry_at),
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
                Timer::StateUpload => self.send_state_values(),
                Timer::KeyRequest => self.send_key_request_page(),
                Timer::Handshake => self.end_connection(None),
                Timer::Heartbeat => self.send_heartbeat(),
                Timer::TokenRenewal => self.renew_token(),
                Timer::TokenExpiry => self.end_connection(Some(ChannelCloseReason::Relay(
                    RelayCloseReason::TokenNotValid,
                ))),
                Timer::AnnounceRetry => self.send_announcement(),
            }
        }
        self.fail_late_key_requests(now);
    }

    fn handle_command(&mut self, command: ChannelCommand) {
        match command {
            ChannelCommand::Connect => self.connect(),
            ChannelCommand::Disconnect => self.disconnect(),
            ChannelCommand::UpdateAnnouncement(announcement) => {
                self.update_announcement(announcement)
            }
            ChannelCommand::SendFeedEntries(content) => self.send_feed_entries(content),
            ChannelCommand::ObserveStates(content) => self.observe_states(content),
            ChannelCommand::RequestFeedEntryKeys { query, answer } => {
                self.request_feed_entry_keys(query, answer)
            }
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

    fn disconnect(&mut self) {
        self.reconnect_at = None;
        // Also the batches without an `ack`: `close_connection()` puts them
        // back into the waiting batches
        self.close_connection();
        self.drop_queue();
        self.states.remove_waiting(|_, _, _| true);
        self.state.status = ChannelStatus::Idle;
        self.state.close_reason = None;
        self.publish_state();
        self.fail_key_requests(FeedEntryKeysError::Stopped);
    }

    fn update_announcement(&mut self, announcement: AnnounceContent) {
        let is_changed = announcement != self.announcement;
        self.announcement = announcement;
        self.apply_access_change();

        if is_changed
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

    /// Like `is_upload_permitted()`, with the local access layer at this time
    fn is_state_permitted(&self, capability_id: StateCapabilityId) -> bool {
        self.announcement
            .is_capability_on(capability_id.capability_id())
            && !self.state.is_program_turned_off()
            && self.permitted_uploads.permits_state(capability_id)
    }

    /// A channel that does not connect keeps no value: the values of a
    /// stopped runtime do not go up after its next start
    fn observe_states(&mut self, mut content: StateValuesContent) {
        if matches!(
            self.state.status,
            ChannelStatus::Idle | ChannelStatus::Ended
        ) {
            return;
        }
        content
            .values
            .retain(|value| self.is_state_permitted(value.value.capability_id()));
        self.states.observe(content, Instant::now());
        self.send_state_values();
    }

    /// Removes the waiting values that the local access layer, the switch of
    /// the organization or the newest announcement do not permit now. Then
    /// sends the due values of the parts of the acknowledged announcement,
    /// and schedules the next values.
    fn send_state_values(&mut self) {
        self.state_upload_at = None;
        let is_permitted: Vec<bool> = StateCapabilityId::ALL
            .iter()
            .map(|&capability_id| self.is_state_permitted(capability_id))
            .collect();
        self.states
            .remove_waiting(|connector_id, connector_version, capability_id| {
                !is_permitted[capability_id.index()]
                    || !is_state_announced(
                        &self.definitions,
                        &self.announcement,
                        connector_id,
                        connector_version,
                        capability_id,
                    )
            });

        let Some(announcement) = self
            .connection
            .as_ref()
            .and_then(|connection| connection.acknowledged_announcement.as_ref())
        else {
            return;
        };
        let can_send = |connector_id, connector_version, capability_id| {
            is_state_announced(
                &self.definitions,
                announcement,
                connector_id,
                connector_version,
                capability_id,
            )
        };
        let messages = self.states.take_due(Instant::now(), can_send);
        self.state_upload_at = self.states.next_due_at(can_send);
        for (message_id, content) in messages {
            self.send_state_message(message_id, content);
        }
    }

    fn send_state_message(&mut self, message_id: MessageId, content: StateValuesContent) {
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        let message = UpMessage {
            id: message_id,
            protocol_version: CHANNEL_PROTOCOL_VERSION,
            body: UpMessageBody::StateValues(content),
        };
        connection.send(&message);
        connection.state_message_ids.push_back(message.id);
        if connection.state_message_ids.len() > MAXIMUM_STATE_MESSAGES_WITHOUT_ACK {
            connection.state_message_ids.pop_front();
        }
    }

    /// Follows the "send again" notes of `AcknowledgementErrorCode`, like the
    /// batches. A value goes up again as soon as the minimum interval of its
    /// capability permits, not after `retry_delay`: the relay service accepts
    /// this rate also after a refusal.
    fn handle_refused_state_values(
        &mut self,
        message_id: &MessageId,
        error_code: AcknowledgementErrorCode,
    ) {
        tracing::warn!(%error_code, "the relay service refused state values");
        match error_code {
            AcknowledgementErrorCode::MessageNotValid
            | AcknowledgementErrorCode::EntriesNotValid => self.states.settle(message_id),
            // The values wait for the `ack` of a new `announce`
            AcknowledgementErrorCode::CapabilityNotAnnounced => {
                self.states.send_again(message_id);
                if let Some(connection) = self.connection.as_mut() {
                    connection.acknowledged_announcement = None;
                }
                self.send_announcement();
            }
            AcknowledgementErrorCode::RateLimitExceeded
            | AcknowledgementErrorCode::TokenNotValid
            | AcknowledgementErrorCode::InternalError => self.states.send_again(message_id),
        }
        self.send_state_values();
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
        self.send_state_values();
    }

    fn request_token(&self) -> TokenRequest {
        let token_source = Arc::clone(&self.token_source);
        let timeout = self.timings.token_request_timeout;
        TokenRequest {
            requested_at: Instant::now(),
            future: Box::pin(async move {
                tokio::time::timeout(timeout, token_source.request_connection_token())
                    .await
                    .unwrap_or(Err(ConnectionTokenError::Temporary))
            }),
        }
    }

    fn start_attempt(&mut self) {
        self.connection = Some(Connection::new(self.request_token(), &self.timings));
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
        let handshake_deadline = Instant::now() + self.timings.handshake_timeout;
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
        let (reader, writer) = split_socket(socket, self.timings.write_timeout);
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
        connection.send(&UpMessage::new(
            UpMessageBody::Hello(HelloContent {
                token,
                runtime_id: self.runtime_id.clone(),
                runtime_kind: RuntimeKind::DesktopCompanion,
                runtime_version: self.runtime_version.clone(),
            }),
            CHANNEL_PROTOCOL_VERSION,
        ));
    }

    fn handle_socket_message(&mut self, message: Option<Result<Message, tungstenite::Error>>) {
        match message {
            Some(Ok(Message::Text(text))) => self.handle_text(text.as_str()),
            Some(Ok(Message::Close(frame))) => {
                let reason = frame
                    .and_then(|frame| self.definitions.close_reason_of_code(frame.code.into()));
                self.end_connection(reason.map(ChannelCloseReason::Relay));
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
                tracing::warn!(problem = ?error.problem, "the relay service sent a message that is not valid");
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
        connection.heartbeat_at = Some(now + self.timings.heartbeat_interval);
        connection.schedule_token_timers(&self.timings, now);
        self.send_announcement();

        self.state.status = ChannelStatus::Connected;
        self.state.close_reason = None;
        self.publish_state();
        self.states.forget_sent_values();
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

        let heartbeat = UpMessage::new(
            UpMessageBody::Heartbeat(HeartbeatContent {}),
            CHANNEL_PROTOCOL_VERSION,
        );
        connection.outstanding_heartbeat_id = Some(heartbeat.id.clone());
        connection.send(&heartbeat);
        connection.heartbeat_at = Some(now + self.timings.heartbeat_interval);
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
                let message = UpMessage::new(
                    UpMessageBody::TokenRenewal(TokenRenewalContent { token: grant.token }),
                    CHANNEL_PROTOCOL_VERSION,
                );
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
        let message = UpMessage::new(
            UpMessageBody::Announce(self.announcement.clone()),
            CHANNEL_PROTOCOL_VERSION,
        );
        connection.pending_announcement = Some((message.id.clone(), self.announcement.clone()));
        connection.send(&message);
    }

    fn handle_acknowledgement(&mut self, content: AcknowledgementContent) {
        let now = Instant::now();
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
                    let is_current = announcement == self.announcement;
                    connection.acknowledged_announcement = Some(announcement);
                    if !is_current {
                        self.send_announcement();
                    }
                    self.send_waiting_batches();
                    self.send_state_values();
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

        if let Some(position) = connection
            .state_message_ids
            .iter()
            .position(|state_message_id| *state_message_id == message_id)
        {
            connection.state_message_ids.remove(position);
            match error_code {
                None => self.states.settle(&message_id),
                Some(error_code) => self.handle_refused_state_values(&message_id, error_code),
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

    /// Follows the "send again" notes of `AcknowledgementErrorCode`
    fn handle_refused_batch(&mut self, batch: QueuedBatch, error_code: AcknowledgementErrorCode) {
        let now = Instant::now();

        match error_code {
            AcknowledgementErrorCode::MessageNotValid
            | AcknowledgementErrorCode::EntriesNotValid => {
                self.report_dropped(batch.entries.len());
            }
            // The uploads wait for the `ack` of a new `announce`
            AcknowledgementErrorCode::CapabilityNotAnnounced => {
                self.queue.return_to_front(batch);
                if let Some(connection) = self.connection.as_mut() {
                    connection.acknowledged_announcement = None;
                }
                self.send_announcement();
            }
            AcknowledgementErrorCode::RateLimitExceeded => {
                self.queue.return_to_front(batch);
                self.upload_rate_limiter.pause(now, self.upload_interval);
                self.send_waiting_batches();
            }
            AcknowledgementErrorCode::TokenNotValid | AcknowledgementErrorCode::InternalError => {
                self.queue.return_to_front(batch);
                self.upload_rate_limiter
                    .pause(now, self.timings.retry_delay);
                self.send_waiting_batches();
            }
        }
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
            let message = UpMessage::new(
                UpMessageBody::FeedEntries(FeedEntriesContent {
                    source: batch.source.clone(),
                    entries: batch.entries.clone(),
                }),
                CHANNEL_PROTOCOL_VERSION,
            );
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
        let message = UpMessage::new(
            UpMessageBody::FeedEntryKeysRequest(FeedEntryKeysRequestContent {
                capability_id: CapabilityId::LogEntries,
                start: request.query.start.clone(),
                end: request.query.end.clone(),
                page_cursor: request.next_page_cursor.clone(),
            }),
            CHANNEL_PROTOCOL_VERSION,
        );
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

    /// Follows the "send again" notes of `AcknowledgementErrorCode`, like the
    /// batches
    fn handle_refused_key_request(&mut self, error_code: AcknowledgementErrorCode) {
        let now = Instant::now();
        if let Some(request) = self.key_requests.front_mut() {
            request.pending_message_id = None;
        }

        match error_code {
            AcknowledgementErrorCode::MessageNotValid
            | AcknowledgementErrorCode::EntriesNotValid => {
                if let Some(request) = self.key_requests.pop_front() {
                    let _ = request
                        .answer
                        .send(Err(FeedEntryKeysError::Refused(error_code)));
                }
            }
            AcknowledgementErrorCode::RateLimitExceeded => {
                let interval = Duration::from_millis(
                    self.definitions
                        .relay_limits()
                        .feed_entry_key_request_interval_milliseconds,
                );
                self.key_request_rate_limiter.pause(now, interval);
            }
            AcknowledgementErrorCode::CapabilityNotAnnounced
            | AcknowledgementErrorCode::TokenNotValid
            | AcknowledgementErrorCode::InternalError => {
                self.key_request_rate_limiter
                    .pause(now, self.timings.retry_delay);
            }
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
    }

    /// Ends the connection without a change of the status
    fn close_connection(&mut self) {
        self.connection = None;
        self.upload_at = None;
        self.state_upload_at = None;
        self.key_request_at = None;
        // The relay service removes the duplicates with the key of each entry,
        // thus a resend is safe. The local access layer applies again before
        // it.
        self.queue.return_sent();
        // The relay service ignores a value whose observation is not newer
        // than the observation that it stored, thus the resend of a value
        // that it stored without an `ack` changes nothing
        self.states.send_unanswered_again();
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
            self.states.remove_waiting(|_, _, _| true);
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
