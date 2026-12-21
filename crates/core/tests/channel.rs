//! The channel client against a fake relay service: a local WebSocket server
//! that the tests control message by message

// Always true for an integration test. Clippy then accepts `expect()` also
// in the helper functions (see `clippy.toml`).
#![cfg(test)]

mod common;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::{FakeTokenSource, ReceivedMessage};
use companion_core::channel::{
    ChannelClient, ChannelCloseReason, ChannelConfiguration, ChannelEvent, ChannelEvents,
    ChannelState, ChannelStatus, ChannelTimings, FeedEntryKeysError, FeedEntryKeysQuery,
    ObservedGrpcFrame, PermittedUploads, RelayUrl,
};
use companion_core::protocol::{
    AcknowledgementErrorCode, ActionRequestContent, ActionResult, ActionResultContent,
    ActionResultReason, ActionRule, AnnounceContent, AnnouncedCapability, AnnouncedConnector,
    CHANNEL_PROTOCOL_VERSION, CapabilityId, CapabilityRule, ConnectionToken, ConnectorId,
    ConnectorRule, FeedEntriesContent, FeedEntriesSource, FeedEntryKey,
    FeedEntryKeysRequestContent, GameContext, HelloContent, IsoDateTime, LocalAccessLayerSummary,
    LogEntry, MessageId, RelayCloseReason, RuntimeId, RuntimeKind, RuntimeVersion,
    SharedDefinitions,
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// The longest wait for a message or a state of the channel
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Shorter than the delay of the protocol, thus a reconnect takes less than
/// 100 milliseconds
const FIRST_RECONNECT_DELAY: Duration = Duration::from_millis(100);

/// A message that the client sends at once arrives within this time
const SETTLE_TIME: Duration = Duration::from_millis(300);

/// Shorter than the limit of the protocol, but long enough for a page
/// without a wait for the rate
const KEY_PAGE_TIMEOUT: Duration = Duration::from_millis(600);

/// Much shorter than in the protocol, thus a frame goes up soon
const SHORT_HISTORY_BLOCK_DURATION: Duration = Duration::from_millis(50);

/// Longer than each test. Thus a block goes up only for a different reason
/// than its length.
const LONG_HISTORY_BLOCK_DURATION: Duration = Duration::from_secs(60);

const RUNTIME_ID: &str = "0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10";
const RUNTIME_VERSION: &str = "1.0.0";

fn load_definitions() -> Arc<SharedDefinitions> {
    Arc::new(SharedDefinitions::load().expect("the definitions load"))
}

/// The log file connector, and the gRPC connector without capabilities, with
/// the game actions on
fn create_announcement(definitions: &SharedDefinitions) -> AnnounceContent {
    let log_file = definitions.connector(ConnectorId::LogFile);
    let grpc = definitions.connector(ConnectorId::Grpc);
    AnnounceContent {
        connectors: vec![
            AnnouncedConnector {
                id: log_file.id,
                version: log_file.version,
                capabilities: vec![AnnouncedCapability {
                    id: CapabilityId::LogEntries,
                    version: definitions.capability(CapabilityId::LogEntries).version,
                }],
            },
            AnnouncedConnector {
                id: grpc.id,
                version: grpc.version,
                capabilities: Vec::new(),
            },
        ],
        local_access_layer: LocalAccessLayerSummary {
            capability_rules: vec![CapabilityRule {
                capability_id: CapabilityId::LogEntries,
                is_on: true,
                is_filtered: false,
            }],
            connector_rules: vec![ConnectorRule {
                connector_id: ConnectorId::Grpc,
                is_on: true,
            }],
            action_rules: vec![ActionRule {
                capability_id: CapabilityId::GameActions,
                is_on: true,
            }],
        },
    }
}

fn create_action_result(request_id: &MessageId, reason: ActionResultReason) -> ActionResultContent {
    ActionResultContent {
        request_id: request_id.clone(),
        result: ActionResult::Failed,
        reason: Some(reason),
    }
}

fn create_log_entries(
    definitions: &SharedDefinitions,
    entry_count: u32,
    first_line_number: u32,
) -> FeedEntriesContent {
    FeedEntriesContent {
        source: FeedEntriesSource {
            capability_id: CapabilityId::LogEntries,
            capability_version: definitions.capability(CapabilityId::LogEntries).version,
            connector_id: ConnectorId::LogFile,
            connector_version: definitions.connector(ConnectorId::LogFile).version,
        },
        entries: (first_line_number..first_line_number + entry_count)
            .map(|line_number| LogEntry {
                entry_type: "joinPu".to_owned(),
                raw_line: format!("line {line_number}"),
                event_at: IsoDateTime::parse("2026-11-23T20:00:00.000Z").expect("a valid time"),
                line_number,
                game_environment: Some("LIVE".to_owned()),
                game_build: Some("10523456".to_owned()),
            })
            .collect(),
    }
}

/// One call of `TelemetryStream`
struct TestStream(Arc<GameContext>);

impl TestStream {
    fn new() -> Self {
        Self(Arc::new(GameContext {
            game_environment: Some("LIVE".to_owned()),
            game_build: Some("10523456".to_owned()),
            game_version: None,
        }))
    }

    async fn send_frame(&self, channel: &TestChannel, byte: u8) {
        self.send_frame_of(channel, byte, Instant::now()).await;
    }

    async fn send_frame_of(&self, channel: &TestChannel, byte: u8, received_at: Instant) {
        channel
            .client
            .observe_grpc_frame(ObservedGrpcFrame {
                game: Arc::clone(&self.0),
                bytes: vec![byte].into(),
                received_at,
            })
            .await
            .expect("the channel runs");
    }
}

/// The number of the first frame of a block, and the bytes of the frames
fn read_block(message: &ReceivedMessage) -> (u64, Vec<u8>) {
    assert_eq!(message.message_type, "grpc_frame_block");
    let first_sequence = message.content["first_sequence"]
        .as_u64()
        .expect("a number");
    (first_sequence, message.frames.concat())
}

/// The bytes of the frames of a message of the live lane
fn read_live_frames(message: &ReceivedMessage) -> Vec<u8> {
    assert_eq!(message.message_type, "grpc_live_frames");
    message.frames.concat()
}

fn get_line_numbers(message: &ReceivedMessage) -> Vec<u64> {
    assert_eq!(message.message_type, "feed_entries");
    message.content["entries"]
        .as_array()
        .expect("a list of entries")
        .iter()
        .map(|entry| entry["line_number"].as_u64().expect("a line number"))
        .collect()
}

/// A window of one day
fn create_key_query(day: &str) -> FeedEntryKeysQuery {
    let time = |text: String| IsoDateTime::parse(&text).expect("a valid time");
    FeedEntryKeysQuery {
        start: time(format!("{day}T00:00:00.000Z")),
        end: time(format!("{day}T23:59:59.999Z")),
    }
}

fn create_key(character: char) -> FeedEntryKey {
    FeedEntryKey::parse(&character.to_string().repeat(64)).expect("a valid key")
}

/// The local access layer permits each entry, and the frames while their
/// switch is on
struct TestPermissions {
    is_grpc_upload_on: AtomicBool,
}

impl PermittedUploads for TestPermissions {
    fn select_permitted_entries(&self, entries: Vec<LogEntry>) -> Vec<LogEntry> {
        entries
    }

    fn permits_grpc_upload(&self) -> bool {
        self.is_grpc_upload_on.load(Ordering::SeqCst)
    }
}

struct FakeRelay {
    definitions: Arc<SharedDefinitions>,
    relay_url: RelayUrl,
    connections: mpsc::UnboundedReceiver<FakeRelayConnection>,
}

impl FakeRelay {
    async fn start(definitions: Arc<SharedDefinitions>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a local address");
        let (sender, connections) = mpsc::unbounded_channel();

        let connection_definitions = Arc::clone(&definitions);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                let connection = FakeRelayConnection {
                    socket,
                    definitions: Arc::clone(&connection_definitions),
                };
                if sender.send(connection).is_err() {
                    return;
                }
            }
        });

        Self {
            definitions,
            relay_url: RelayUrl::parse(&format!("ws://{address}/")).expect("a valid URL"),
            connections,
        }
    }

    async fn next_connection(&mut self) -> FakeRelayConnection {
        timeout(WAIT_TIMEOUT, self.connections.recv())
            .await
            .expect("a connection in time")
            .expect("the fake relay service runs")
    }

    async fn assert_no_connection(&mut self, duration: Duration) {
        assert!(
            timeout(duration, self.connections.recv()).await.is_err(),
            "the channel connected again"
        );
    }
}

struct FakeRelayConnection {
    socket: WebSocketStream<TcpStream>,
    definitions: Arc<SharedDefinitions>,
}

impl FakeRelayConnection {
    /// The next message of the client
    async fn receive(&mut self) -> ReceivedMessage {
        loop {
            let message = timeout(WAIT_TIMEOUT, self.socket.next())
                .await
                .expect("a message in time")
                .expect("an open connection")
                .expect("a message");
            if let Some(message) = ReceivedMessage::read(&message) {
                return message;
            }
        }
    }

    /// Like `receive()`, it answers the pings
    async fn assert_no_message(&mut self, duration: Duration) {
        let end = Instant::now() + duration;
        while let Ok(message) = timeout_at(end, self.socket.next()).await {
            let message = message.expect("an open connection").expect("a message");
            if let Some(message) = ReceivedMessage::read(&message) {
                panic!("the client sent a message: {message:?}");
            }
        }
    }

    async fn set_live_lane(&mut self, interval_milliseconds: Option<u32>) {
        self.send(common::live_lane(interval_milliseconds)).await;
    }

    async fn send(&mut self, message: Message) {
        self.socket
            .send(message)
            .await
            .expect("the message goes out");
    }

    async fn acknowledge(&mut self, message: &ReceivedMessage, new_entry_count: Option<u32>) {
        self.send(common::accepted(message, new_entry_count)).await;
    }

    async fn close(&mut self, reason: RelayCloseReason) {
        common::close(&mut self.socket, &self.definitions, reason).await;
    }

    /// Answers the `hello` and the `announce` like the relay service, and
    /// gives the `hello`
    async fn welcome(&mut self) -> ReceivedMessage {
        let hello = self.receive().await;
        assert_eq!(hello.message_type, "hello");
        self.send(common::welcome()).await;

        let announcement = self.receive().await;
        assert_eq!(announcement.message_type, "announce");
        self.acknowledge(&announcement, None).await;
        hello
    }
}

struct TestChannel {
    definitions: Arc<SharedDefinitions>,
    client: ChannelClient,
    events: ChannelEvents,
    /// The state of the last `StateChanged` event
    state: ChannelState,
    /// The events other than `StateChanged` that `wait_for_state()` received
    other_events: VecDeque<ChannelEvent>,
    permissions: Arc<TestPermissions>,
}

impl TestChannel {
    fn spawn(relay: &FakeRelay, change_timings: impl FnOnce(&mut ChannelTimings)) -> Self {
        let definitions = Arc::clone(&relay.definitions);
        let mut timings = ChannelTimings::new(&definitions);
        timings.first_reconnect_delay = FIRST_RECONNECT_DELAY;
        timings.grpc_history_block_duration = SHORT_HISTORY_BLOCK_DURATION;
        change_timings(&mut timings);

        let permissions = Arc::new(TestPermissions {
            is_grpc_upload_on: AtomicBool::new(true),
        });
        let configuration = ChannelConfiguration {
            definitions: Arc::clone(&definitions),
            runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
            runtime_version: RuntimeVersion::parse(RUNTIME_VERSION).expect("a valid version"),
            announcement: create_announcement(&definitions),
            timings,
            permitted_uploads: Arc::clone(&permissions) as Arc<dyn PermittedUploads>,
        };
        let token_source = FakeTokenSource::new(relay.relay_url.clone());
        let (client, events) =
            ChannelClient::spawn(&Handle::current(), configuration, token_source);

        Self {
            definitions,
            client,
            events,
            state: ChannelState::default(),
            other_events: VecDeque::new(),
            permissions,
        }
    }

    /// The game stops: the announcement has no gRPC connector any more
    async fn stop_game(&self) -> AnnounceContent {
        let mut announcement = create_announcement(&self.definitions);
        announcement
            .connectors
            .retain(|connector| connector.id != ConnectorId::Grpc);
        self.client
            .update_announcement(announcement.clone())
            .await
            .expect("the channel runs");
        announcement
    }

    /// Like the switch of the gRPC connector in the window
    async fn set_grpc_upload_permitted(&self, is_permitted: bool) {
        self.permissions
            .is_grpc_upload_on
            .store(is_permitted, Ordering::SeqCst);
        self.client
            .update_announcement(create_announcement(&self.definitions))
            .await
            .expect("the channel runs");
        // The channel asks for the permission when it handles the announcement
        tokio::time::sleep(SETTLE_TIME).await;
    }

    /// The current state when it matches the condition, else the next state
    /// that matches
    async fn wait_for_state(
        &mut self,
        mut condition: impl FnMut(&ChannelState) -> bool,
    ) -> ChannelState {
        timeout(WAIT_TIMEOUT, async {
            while !condition(&self.state) {
                match self.events.recv().await.expect("the channel runs") {
                    ChannelEvent::StateChanged(state) => self.state = state,
                    event => self.other_events.push_back(event),
                }
            }
            self.state
        })
        .await
        .expect("the state in time")
    }

    /// The state after the events that arrived
    fn current_state(&mut self) -> ChannelState {
        while let Ok(event) = self.events.try_recv() {
            match event {
                ChannelEvent::StateChanged(state) => self.state = state,
                event => self.other_events.push_back(event),
            }
        }
        self.state
    }

    /// The next event other than `StateChanged`
    async fn next_event(&mut self) -> ChannelEvent {
        if let Some(event) = self.other_events.pop_front() {
            return event;
        }
        timeout(WAIT_TIMEOUT, async {
            loop {
                match self.events.recv().await.expect("the channel runs") {
                    ChannelEvent::StateChanged(state) => self.state = state,
                    event => return event,
                }
            }
        })
        .await
        .expect("an event in time")
    }

    /// Connects through the handshake and the announcement
    async fn connect(&mut self, relay: &mut FakeRelay) -> FakeRelayConnection {
        self.client.connect().await.expect("the channel runs");
        let mut connection = relay.next_connection().await;
        connection.welcome().await;
        self.wait_for_state(|state| state.status == ChannelStatus::Connected)
            .await;
        connection
    }
}

#[tokio::test]
async fn uploads_the_entries_after_the_handshake_and_the_announcement() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    channel.client.connect().await.expect("the channel runs");
    let mut connection = relay.next_connection().await;

    let hello = connection.receive().await;
    assert_eq!(hello.protocol_version, u64::from(CHANNEL_PROTOCOL_VERSION));
    hello.assert_content(
        "hello",
        HelloContent {
            token: ConnectionToken::parse("token-1").expect("a valid token"),
            runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
            runtime_kind: RuntimeKind::DesktopCompanion,
            runtime_version: RuntimeVersion::parse(RUNTIME_VERSION).expect("a valid version"),
        },
    );

    connection.send(common::welcome()).await;
    let announcement = connection.receive().await;
    announcement.assert_content("announce", create_announcement(&channel.definitions));
    connection.acknowledge(&announcement, None).await;
    let state = channel
        .wait_for_state(|state| state.status == ChannelStatus::Connected)
        .await;
    assert_eq!(state.close_reason, None);

    let entries = create_log_entries(&channel.definitions, 150, 1);
    channel
        .client
        .send_feed_entries(entries)
        .await
        .expect("the channel runs");

    // The maximum of the capability is 100 entries in each batch
    let first_batch = connection.receive().await;
    let second_batch = connection.receive().await;
    assert_eq!(
        get_line_numbers(&first_batch),
        (1..=100).collect::<Vec<_>>()
    );
    assert_eq!(
        get_line_numbers(&second_batch),
        (101..=150).collect::<Vec<_>>()
    );

    connection.acknowledge(&first_batch, Some(100)).await;
    connection.acknowledge(&second_batch, Some(50)).await;
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesAccepted { entry_count: 100 }
    );
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesAccepted { entry_count: 50 }
    );
}

#[tokio::test]
async fn a_refusal_with_update_necessary_ends_the_channel_and_removes_its_entries() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    channel.client.connect().await.expect("the channel runs");
    // The entries wait for the `welcome`
    let entries = create_log_entries(&channel.definitions, 3, 1);
    channel
        .client
        .send_feed_entries(entries)
        .await
        .expect("the channel runs");
    let mut connection = relay.next_connection().await;
    connection.receive().await;
    connection
        .send(common::refusal(RelayCloseReason::UpdateNecessary))
        .await;

    let state = channel
        .wait_for_state(|state| state.status == ChannelStatus::Ended)
        .await;
    assert_eq!(
        state.close_reason,
        Some(ChannelCloseReason::Relay(RelayCloseReason::UpdateNecessary))
    );
    // The entries never go up, thus the runtime can end an upload of older
    // entries
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesDropped { entry_count: 3 }
    );
    relay.assert_no_connection(FIRST_RECONNECT_DELAY * 5).await;
}

#[tokio::test]
async fn connects_again_after_a_restart_of_the_relay_service() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    let mut connection = channel.connect(&mut relay).await;
    connection
        .close(RelayCloseReason::RelayServiceRestart)
        .await;
    channel
        .wait_for_state(|state| {
            state.close_reason
                == Some(ChannelCloseReason::Relay(
                    RelayCloseReason::RelayServiceRestart,
                ))
        })
        .await;

    let mut second_connection = relay.next_connection().await;
    let hello = second_connection.welcome().await;
    assert_eq!(hello.content["token"], "token-2");
    let state = channel
        .wait_for_state(|state| state.status == ChannelStatus::Connected)
        .await;
    assert_eq!(state.close_reason, None);
}

#[tokio::test]
async fn sends_a_batch_without_an_ack_again_after_a_reconnect() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    let mut connection = channel.connect(&mut relay).await;
    let entries = create_log_entries(&channel.definitions, 3, 1);
    channel
        .client
        .send_feed_entries(entries)
        .await
        .expect("the channel runs");
    let batch = connection.receive().await;

    // A lost connection without a reason, before the `ack`
    drop(connection);
    channel
        .wait_for_state(|state| state.status != ChannelStatus::Connected)
        .await;

    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    let resent_batch = second_connection.receive().await;
    assert_ne!(resent_batch.id, batch.id);
    assert_eq!(get_line_numbers(&resent_batch), get_line_numbers(&batch));

    second_connection.acknowledge(&resent_batch, Some(0)).await;
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesAccepted { entry_count: 3 }
    );
}

/// A block that the relay service refused with a temporary error goes up
/// again after the delay, before the newer frames. Also after a lost
/// connection: the frames wait for the next connection.
#[tokio::test]
async fn sends_the_grpc_frames_again_after_a_refusal_and_after_a_lost_connection() {
    let retry_delay = Duration::from_millis(300);
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| timings.retry_delay = retry_delay);
    let stream = TestStream::new();

    let mut connection = channel.connect(&mut relay).await;
    stream.send_frame(&channel, 1).await;
    let upload = connection.receive().await;
    assert_eq!(read_block(&upload), (0, vec![1]));
    stream.send_frame(&channel, 2).await;
    let sent_at = Instant::now();
    connection
        .send(common::refused(
            &upload,
            AcknowledgementErrorCode::InternalError,
        ))
        .await;

    let resend = connection.receive().await;
    assert_ne!(resend.id, upload.id);
    assert!(sent_at.elapsed() >= retry_delay.mul_f32(0.9));
    let mut expected_content = upload.content.clone();
    for time in ["sent_at", "started_at", "observed_until"] {
        expected_content[time] = resend.content[time].clone();
    }
    assert_eq!(resend.content, expected_content);

    // A lost connection without a reason, before the `ack`
    drop(connection);
    channel
        .wait_for_state(|state| state.status != ChannelStatus::Connected)
        .await;
    stream.send_frame(&channel, 3).await;
    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    for expected_block in [(0, vec![1]), (1, vec![2]), (2, vec![3])] {
        let block = second_connection.receive().await;
        assert_eq!(read_block(&block), expected_block);
        assert_eq!(block.content["stream_id"], upload.content["stream_id"]);
        second_connection.acknowledge(&block, None).await;
    }

    // The last frame before a sign-out goes up at once, also soon after the
    // block before it. After the sign-out, nothing of the time before goes up.
    stream.send_frame(&channel, 4).await;
    channel.client.disconnect().await.expect("the channel runs");
    stream.send_frame(&channel, 5).await;
    let last_block = timeout(SETTLE_TIME, second_connection.receive())
        .await
        .expect("the last block in time");
    assert_eq!(read_block(&last_block), (3, vec![4]));
    second_connection.acknowledge(&last_block, None).await;
    let mut third_connection = channel.connect(&mut relay).await;
    third_connection.assert_no_message(SETTLE_TIME).await;
    stream.send_frame(&channel, 6).await;
    let block = third_connection.receive().await;
    assert_eq!(read_block(&block), (0, vec![6]));
    assert_ne!(block.content["stream_id"], upload.content["stream_id"]);
}

/// After a block that the relay service refused as not valid, for example
/// of a connector version that a later SAM refuses, no frame goes up until
/// the next connection. The relay service counts each refusal as an error
/// and closes the connection after some errors.
#[tokio::test]
async fn stops_the_grpc_frames_until_the_next_connection_after_a_block_that_is_not_valid() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let stream = TestStream::new();
    let upload_interval = Duration::from_millis(
        channel
            .definitions
            .grpc_frame_limits()
            .minimum_upload_interval_milliseconds,
    );

    let mut connection = channel.connect(&mut relay).await;
    stream.send_frame(&channel, 1).await;
    let upload = connection.receive().await;
    assert_eq!(read_block(&upload), (0, vec![1]));
    connection
        .send(common::refused(
            &upload,
            AcknowledgementErrorCode::MessageNotValid,
        ))
        .await;
    // Then the rate permits the next block at once
    tokio::time::sleep(upload_interval).await;
    stream.send_frame(&channel, 2).await;
    connection.assert_no_message(SETTLE_TIME).await;

    // A lost connection without a reason
    drop(connection);
    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    channel
        .wait_for_state(|state| state.status == ChannelStatus::Connected)
        .await;
    stream.send_frame(&channel, 3).await;
    let upload = second_connection.receive().await;
    assert_eq!(read_block(&upload), (0, vec![3]));
}

/// The last frames before the end of the game go up at once. The relay service
/// refuses the frames of a connector that is not in the announcement, thus
/// the connector leaves the announcement after them.
#[tokio::test]
async fn the_last_grpc_frames_go_up_after_the_end_of_the_game() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.grpc_history_block_duration = LONG_HISTORY_BLOCK_DURATION;
    });
    let mut connection = channel.connect(&mut relay).await;
    TestStream::new().send_frame(&channel, 1).await;
    // A new stream of the game ends the block of the stream before it
    TestStream::new().send_frame(&channel, 2).await;
    let upload = connection.receive().await;
    assert_eq!(read_block(&upload), (0, vec![1]));

    let announcement = channel.stop_game().await;
    // The game stops, and then the connection ends
    connection.assert_no_message(SETTLE_TIME).await;
    drop(connection);

    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    let resend = second_connection.receive().await;
    assert_eq!(read_block(&resend), read_block(&upload));
    second_connection.acknowledge(&resend, None).await;
    let last_block = second_connection.receive().await;
    assert_eq!(read_block(&last_block), (0, vec![2]));
    assert_ne!(last_block.content["stream_id"], resend.content["stream_id"]);
    second_connection.acknowledge(&last_block, None).await;
    let last_announcement = second_connection.receive().await;
    last_announcement.assert_content("announce", announcement);
}

/// At the end of the program, the block of the last seconds goes up. A relay
/// service that does not answer does not stop the end.
#[tokio::test]
async fn the_open_grpc_block_goes_up_before_the_end_of_the_channel() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.grpc_history_block_duration = LONG_HISTORY_BLOCK_DURATION;
    });
    let stream = TestStream::new();
    let mut connection = channel.connect(&mut relay).await;
    stream.send_frame(&channel, 1).await;
    stream.send_frame(&channel, 2).await;
    connection.assert_no_message(SETTLE_TIME).await;

    drop(channel);
    let block = connection.receive().await;
    assert_eq!(read_block(&block), (0, vec![1, 2]));
    let end = timeout(Duration::from_secs(2), connection.socket.next())
        .await
        .expect("the end of the connection in time");
    assert!(matches!(end, Some(Ok(Message::Close(_)))));
}

/// The frames that are older than the buffer do not go up, and the connector
/// leaves the announcement also without them
#[tokio::test]
async fn the_grpc_connector_leaves_the_announcement_when_the_last_frames_are_too_old() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let buffer = Duration::from_millis(channel.definitions.grpc_frame_limits().buffer_milliseconds);
    let Some(old_time) = Instant::now().checked_sub(buffer + Duration::from_secs(60)) else {
        // Windows started less than 11 minutes ago
        return;
    };
    let stream = TestStream::new();
    let mut connection = channel.connect(&mut relay).await;
    stream.send_frame(&channel, 1).await;
    let upload = connection.receive().await;
    stream.send_frame_of(&channel, 2, old_time).await;

    let announcement = channel.stop_game().await;
    connection.assert_no_message(SETTLE_TIME).await;
    connection.acknowledge(&upload, None).await;
    let last_announcement = connection.receive().await;
    last_announcement.assert_content("announce", announcement);
}

/// The frames from the time without a connection stay on the computer when
/// the owner turns off the upload before the next connection
#[tokio::test]
async fn removes_the_waiting_grpc_frames_when_the_owner_turns_off_the_upload() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let stream = TestStream::new();
    let connection = channel.connect(&mut relay).await;
    drop(connection);
    channel
        .wait_for_state(|state| state.status != ChannelStatus::Connected)
        .await;
    stream.send_frame(&channel, 1).await;

    channel.set_grpc_upload_permitted(false).await;
    channel.set_grpc_upload_permitted(true).await;
    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    second_connection.assert_no_message(SETTLE_TIME).await;
    stream.send_frame(&channel, 2).await;
    let block = second_connection.receive().await;
    assert_eq!(read_block(&block), (0, vec![2]));
}

/// The start, the change of the interval and the stop
#[tokio::test]
async fn the_live_lane_sends_the_changed_frames_at_the_interval_of_the_relay_service() {
    let interval = Duration::from_millis(400);
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.grpc_history_block_duration = LONG_HISTORY_BLOCK_DURATION;
    });
    let stream = TestStream::new();
    let mut connection = channel.connect(&mut relay).await;

    // Without a viewer, nothing goes up before the end of the block. The
    // start sends the last frame at once, also when it is old.
    stream.send_frame(&channel, 1).await;
    connection.assert_no_message(SETTLE_TIME).await;
    connection.set_live_lane(Some(400)).await;
    let message = timeout(interval / 2, connection.receive())
        .await
        .expect("a message at once");
    assert_eq!(read_live_frames(&message), [1]);

    // A repeat gives no message. The first changed frame after a quiet phase
    // goes up at once, and the next ones together after the interval.
    stream.send_frame(&channel, 1).await;
    connection.assert_no_message(interval * 5 / 4).await;
    let changed_at = Instant::now();
    stream.send_frame(&channel, 2).await;
    assert_eq!(read_live_frames(&connection.receive().await), [2]);
    assert!(changed_at.elapsed() < interval / 2);
    for byte in [3, 3, 4] {
        stream.send_frame(&channel, byte).await;
    }
    assert_eq!(read_live_frames(&connection.receive().await), [3, 4]);
    assert!(changed_at.elapsed() >= interval.mul_f32(0.9));

    // A new interval applies at once
    connection.set_live_lane(Some(10_000)).await;
    stream.send_frame(&channel, 5).await;
    connection.assert_no_message(interval * 5 / 4).await;
    connection.set_live_lane(Some(100)).await;
    assert_eq!(read_live_frames(&connection.receive().await), [5]);

    connection.set_live_lane(None).await;
    connection.assert_no_message(SETTLE_TIME).await;
    stream.send_frame(&channel, 6).await;
    connection.assert_no_message(SETTLE_TIME).await;

    // The end of the connection also turns the lane off
    connection.set_live_lane(Some(100)).await;
    assert_eq!(read_live_frames(&connection.receive().await), [6]);
    drop(connection);
    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    stream.send_frame(&channel, 7).await;
    second_connection.assert_no_message(SETTLE_TIME).await;
    second_connection.set_live_lane(Some(100)).await;
    assert_eq!(read_live_frames(&second_connection.receive().await), [7]);

    // Without a running game, there is no current value
    second_connection.set_live_lane(None).await;
    channel.stop_game().await;
    let last_block = second_connection.receive().await;
    assert_eq!(read_block(&last_block), (0, vec![1, 2, 3, 4, 5, 6, 7]));
    second_connection.set_live_lane(Some(100)).await;
    second_connection.assert_no_message(SETTLE_TIME).await;
}

/// While the relay service does not read, only one live message is on its
/// way. Thus the other messages do not wait behind old live messages, and the
/// next live message has the newest frames.
#[tokio::test]
async fn a_slow_connection_gets_only_the_newest_live_frames() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.grpc_history_block_duration = LONG_HISTORY_BLOCK_DURATION;
    });
    let maximum_frames = channel
        .definitions
        .grpc_frame_limits()
        .maximum_frames_per_live_message;
    let stream = TestStream::new();
    let mut connection = channel.connect(&mut relay).await;
    connection.set_live_lane(Some(100)).await;
    stream.send_frame(&channel, 1).await;
    assert_eq!(read_live_frames(&connection.receive().await), [1]);

    let last_byte = 1 + u8::try_from(maximum_frames).expect("a small limit") + 10;
    for byte in 2..=last_byte {
        stream.send_frame(&channel, byte).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let result = create_action_result(&MessageId::generate(), ActionResultReason::RateLimited);
    channel
        .client
        .send_action_result(result.clone())
        .await
        .expect("the channel runs");
    tokio::time::sleep(SETTLE_TIME).await;

    let upload = connection.receive().await;
    upload.assert_content("action_result", &result);
    let newest_bytes: Vec<u8> = (12..=last_byte).collect();
    assert_eq!(newest_bytes.len(), maximum_frames);
    assert_eq!(read_live_frames(&connection.receive().await), newest_bytes);
}

/// The blocks of the time without a connection go up one each second, and
/// the live messages do not wait for them
#[tokio::test]
async fn the_live_lane_runs_next_to_the_waiting_blocks_after_a_reconnect() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let upload_interval = Duration::from_millis(
        channel
            .definitions
            .grpc_frame_limits()
            .minimum_upload_interval_milliseconds,
    );
    let stream = TestStream::new();
    let connection = channel.connect(&mut relay).await;
    drop(connection);
    channel
        .wait_for_state(|state| state.status != ChannelStatus::Connected)
        .await;
    let start = Instant::now();
    for (byte, delay) in [(1, 0), (2, 100), (3, 200)] {
        let received_at = start + Duration::from_millis(delay);
        stream.send_frame_of(&channel, byte, received_at).await;
    }

    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    let block = second_connection.receive().await;
    let first_block_at = Instant::now();
    assert_eq!(read_block(&block), (0, vec![1]));
    second_connection.acknowledge(&block, None).await;

    second_connection.set_live_lane(Some(100)).await;
    assert_eq!(read_live_frames(&second_connection.receive().await), [3]);
    stream.send_frame(&channel, 4).await;
    assert_eq!(read_live_frames(&second_connection.receive().await), [4]);
    assert!(first_block_at.elapsed() < upload_interval);

    let block = second_connection.receive().await;
    assert_eq!(read_block(&block), (1, vec![2]));
    assert!(first_block_at.elapsed() >= upload_interval.mul_f32(0.9));
}

/// The channel asks the local access layer right before each live message
#[tokio::test]
async fn no_live_frame_goes_up_after_the_owner_turned_off_the_upload() {
    let interval = Duration::from_millis(500);
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.grpc_history_block_duration = LONG_HISTORY_BLOCK_DURATION;
    });
    let stream = TestStream::new();
    let mut connection = channel.connect(&mut relay).await;
    connection.set_live_lane(Some(500)).await;
    stream.send_frame(&channel, 1).await;
    assert_eq!(read_live_frames(&connection.receive().await), [1]);

    // The frame waits for the interval when the switch turns off
    stream.send_frame(&channel, 2).await;
    channel
        .permissions
        .is_grpc_upload_on
        .store(false, Ordering::SeqCst);
    connection.assert_no_message(interval * 3 / 2).await;
    stream.send_frame(&channel, 3).await;
    // The channel asks when it handles the frame
    connection.assert_no_message(SETTLE_TIME).await;

    channel.set_grpc_upload_permitted(true).await;
    connection.assert_no_message(SETTLE_TIME).await;
    stream.send_frame(&channel, 4).await;
    assert_eq!(read_live_frames(&connection.receive().await), [4]);
}

#[tokio::test]
async fn renews_the_token_over_the_open_connection() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.token_renewal_interval = Duration::from_millis(200);
        timings.token_lifetime = Duration::from_millis(400);
        timings.token_renewal_grace = Duration::from_millis(100);
    });

    let mut connection = channel.connect(&mut relay).await;
    for expected_token in ["token-2", "token-3"] {
        let renewal = connection.receive().await;
        assert_eq!(renewal.message_type, "token_renewal");
        assert_eq!(renewal.content["token"], expected_token);
        connection.acknowledge(&renewal, None).await;
    }

    // The accepted renewals moved the expiry of the token
    assert_eq!(channel.current_state().status, ChannelStatus::Connected);
    let renewal = connection.receive().await;
    assert_eq!(renewal.message_type, "token_renewal");
}

/// The data lane of the relay service holds 8 messages, thus the client sends
/// one `feed_entry_keys_request` at a time
#[tokio::test]
async fn requests_the_own_entry_keys_page_by_page_and_one_request_at_a_time() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let mut connection = channel.connect(&mut relay).await;

    let query = create_key_query("2026-11-23");
    let client = channel.client.clone();
    let request_query = query.clone();
    let keys_request =
        tokio::spawn(async move { client.request_feed_entry_keys(request_query).await });

    let first_request = connection.receive().await;
    let client = channel.client.clone();
    let other_query = create_key_query("2026-11-24");
    let request_query = other_query.clone();
    let other_keys_request =
        tokio::spawn(async move { client.request_feed_entry_keys(request_query).await });
    connection.assert_no_message(SETTLE_TIME).await;
    first_request.assert_content(
        "feed_entry_keys_request",
        FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: query.start.clone(),
            end: query.end.clone(),
            page_cursor: None,
        },
    );
    connection
        .send(common::feed_entry_keys(
            &first_request,
            &[create_key('a'), create_key('b')],
            Some(&create_key('b')),
        ))
        .await;

    let second_request = connection.receive().await;
    second_request.assert_content(
        "feed_entry_keys_request",
        FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: query.start,
            end: query.end,
            page_cursor: Some(create_key('b')),
        },
    );
    connection
        .send(common::feed_entry_keys(
            &second_request,
            &[create_key('c')],
            None,
        ))
        .await;

    let keys = timeout(WAIT_TIMEOUT, keys_request)
        .await
        .expect("the keys in time")
        .expect("the request task runs");
    assert_eq!(
        keys,
        Ok(vec![create_key('a'), create_key('b'), create_key('c')])
    );

    let other_request = connection.receive().await;
    other_request.assert_content(
        "feed_entry_keys_request",
        FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: other_query.start,
            end: other_query.end,
            page_cursor: None,
        },
    );
    connection
        .send(common::feed_entry_keys(
            &other_request,
            &[create_key('d')],
            None,
        ))
        .await;
    let other_keys = timeout(WAIT_TIMEOUT, other_keys_request)
        .await
        .expect("the keys in time")
        .expect("the request task runs");
    assert_eq!(other_keys, Ok(vec![create_key('d')]));
}

/// Like the browser runtime: the time limit is for each page, not for all
/// pages together
#[tokio::test]
async fn each_page_of_the_own_entry_keys_has_its_own_time_limit() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| {
        timings.key_page_timeout = KEY_PAGE_TIMEOUT;
    });
    let mut connection = channel.connect(&mut relay).await;

    let client = channel.client.clone();
    let query = create_key_query("2026-11-23");
    let keys_request = tokio::spawn(async move { client.request_feed_entry_keys(query).await });

    // Two late answers: together longer than the time limit of one page
    for key in ['a', 'b'] {
        let request = connection.receive().await;
        tokio::time::sleep(KEY_PAGE_TIMEOUT * 3 / 4).await;
        connection
            .send(common::feed_entry_keys(
                &request,
                &[create_key(key)],
                Some(&create_key(key)),
            ))
            .await;
    }

    // A limit for all pages would end the request before the third page.
    // The relay service does not answer it.
    connection.receive().await;
    let keys = timeout(WAIT_TIMEOUT, keys_request)
        .await
        .expect("the answer in time")
        .expect("the request task runs");
    assert_eq!(keys, Err(FeedEntryKeysError::TimedOut));
}

#[tokio::test]
async fn removes_the_entries_while_the_program_is_turned_off() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    let mut connection = channel.connect(&mut relay).await;
    connection.close(RelayCloseReason::ProgramTurnedOff).await;
    channel
        .wait_for_state(ChannelState::is_program_turned_off)
        .await;

    let entries = create_log_entries(&channel.definitions, 10, 1);
    channel
        .client
        .send_feed_entries(entries)
        .await
        .expect("the channel runs");
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesDropped { entry_count: 10 }
    );

    // The program can be on again: the channel tries again
    relay.next_connection().await.receive().await;
}

/// The relay service accepts one `announce` each second with a burst of 5,
/// and counts each refusal as an error
#[tokio::test]
async fn sends_the_announcements_at_most_at_the_rate_of_the_relay_service() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let mut connection = channel.connect(&mut relay).await;
    let start = Instant::now();

    // Each change comes after the `ack` of the previous announcement
    let mut announcement_count = 0;
    for change_number in 0..10 {
        let mut announcement = create_announcement(&channel.definitions);
        announcement.local_access_layer.capability_rules[0].is_on = change_number % 2 == 1;
        channel
            .client
            .update_announcement(announcement)
            .await
            .expect("the channel runs");

        let Ok(message) =
            timeout_at(start + Duration::from_millis(1_500), connection.receive()).await
        else {
            break;
        };
        assert_eq!(message.message_type, "announce");
        connection.acknowledge(&message, None).await;
        announcement_count += 1;
    }

    // The first `announce` of the connection, 3 more of the burst, and one
    // after one second
    assert!(
        (3..=4).contains(&announcement_count),
        "{announcement_count} announcements"
    );
}

#[tokio::test]
async fn gives_each_action_request_to_the_caller_and_sends_its_result_until_the_ack() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let mut connection = channel.connect(&mut relay).await;

    let request_id = MessageId::generate();
    let sent_at = Instant::now();
    connection
        .send(common::action_request(
            &request_id,
            "v_invoke_ping",
            Some(500),
            4_000,
        ))
        .await;
    let ChannelEvent::ActionRequested(request) = channel.next_event().await else {
        panic!("an action request");
    };
    assert_eq!(
        request.content,
        ActionRequestContent {
            request_id: request_id.clone(),
            capability_id: CapabilityId::GameActions,
            capability_version: 1,
            action_name: "v_invoke_ping".to_owned(),
            hold_milliseconds: Some(500),
            time_to_live_milliseconds: 4_000,
        }
    );
    assert!(request.received_at >= sent_at);

    let result = create_action_result(&request_id, ActionResultReason::RateLimited);
    channel
        .client
        .send_action_result(result.clone())
        .await
        .expect("the channel runs");
    let upload = connection.receive().await;
    upload.assert_content("action_result", &result);
    connection.acknowledge(&upload, None).await;
    connection.assert_no_message(SETTLE_TIME).await;
}

/// The result tells SAM what the game did, thus it also goes up after a lost
/// connection, and after a temporary refusal
#[tokio::test]
async fn sends_an_action_result_without_an_ack_again_after_a_reconnect_and_a_temporary_refusal() {
    let retry_delay = Duration::from_millis(300);
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |timings| timings.retry_delay = retry_delay);
    let mut connection = channel.connect(&mut relay).await;

    let result = create_action_result(&MessageId::generate(), ActionResultReason::GameNotConnected);
    channel
        .client
        .send_action_result(result.clone())
        .await
        .expect("the channel runs");
    let upload = connection.receive().await;
    upload.assert_content("action_result", &result);

    // A lost connection without a reason, before the `ack`
    drop(connection);
    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    let resend = second_connection.receive().await;
    assert_ne!(resend.id, upload.id);
    resend.assert_content("action_result", &result);

    let refused_at = Instant::now();
    second_connection
        .send(common::refused(
            &resend,
            AcknowledgementErrorCode::InternalError,
        ))
        .await;
    let second_resend = second_connection.receive().await;
    assert!(refused_at.elapsed() >= retry_delay.mul_f32(0.9));
    second_resend.assert_content("action_result", &result);
    second_connection.acknowledge(&second_resend, None).await;
    second_connection.assert_no_message(SETTLE_TIME).await;
}
