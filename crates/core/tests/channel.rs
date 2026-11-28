//! The channel client against a fake relay service: a local WebSocket server
//! that the tests control message by message

// Always true for an integration test. Clippy then accepts `expect()` also
// in the helper functions (see `clippy.toml`).
#![cfg(test)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use companion_core::channel::{
    ChannelClient, ChannelCloseReason, ChannelConfiguration, ChannelDropReason, ChannelEvent,
    ChannelEvents, ChannelState, ChannelStatus, ChannelTimings, ConnectionTokenError,
    ConnectionTokenGrant, ConnectionTokenSource, FeedEntryKeys, FeedEntryKeysError,
    FeedEntryKeysQuery, RelayUrl,
};
use companion_core::protocol::{
    AcknowledgementContent, AnnounceContent, AnnouncedCapability, AnnouncedConnector, CapabilityId,
    CapabilityRule, CloseReasonContent, ConnectionToken, ConnectorId, DownMessage, DownMessageBody,
    FeedEntriesContent, FeedEntriesSource, FeedEntryKey, FeedEntryKeysContent,
    FeedEntryKeysRequestContent, HelloContent, IsoDateTime, LocalAccessLayerSummary, LogEntry,
    RelayCloseReason, RuntimeId, RuntimeKind, RuntimeVersion, SharedDefinitions, UpMessage,
    UpMessageBody, WelcomeContent, parse_up_message,
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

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

const RUNTIME_ID: &str = "0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10";
const RUNTIME_VERSION: &str = "1.0.0";

fn load_definitions() -> Arc<SharedDefinitions> {
    Arc::new(SharedDefinitions::load().expect("the definitions load"))
}

fn create_announcement(definitions: &SharedDefinitions) -> AnnounceContent {
    AnnounceContent {
        connectors: vec![AnnouncedConnector {
            id: ConnectorId::LogFile,
            version: definitions.connector(ConnectorId::LogFile).version,
            capabilities: vec![AnnouncedCapability {
                id: CapabilityId::LogEntries,
                version: definitions.capability(CapabilityId::LogEntries).version,
            }],
        }],
        local_access_layer: LocalAccessLayerSummary {
            capability_rules: vec![CapabilityRule {
                capability_id: CapabilityId::LogEntries,
                is_on: true,
                is_filtered: false,
            }],
        },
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

fn get_line_numbers(message: &UpMessage) -> Vec<u32> {
    let UpMessageBody::FeedEntries(content) = &message.body else {
        panic!(
            "expected feed_entries, got {:?}",
            message.body.message_type()
        );
    };
    content
        .entries
        .iter()
        .map(|entry| entry.line_number)
        .collect()
}

fn create_key(character: char) -> FeedEntryKey {
    FeedEntryKey::parse(&character.to_string().repeat(64)).expect("a valid key")
}

/// Gives the tokens `token-1`, `token-2`, …
struct FakeTokenSource {
    relay_url: RelayUrl,
    token_count: Arc<AtomicU32>,
}

impl ConnectionTokenSource for FakeTokenSource {
    async fn request_connection_token(&self) -> Result<ConnectionTokenGrant, ConnectionTokenError> {
        let token_number = self.token_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ConnectionTokenGrant {
            token: ConnectionToken::parse(&format!("token-{token_number}")).expect("a valid token"),
            relay_url: self.relay_url.clone(),
        })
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
    /// The next message of the client. Each message must be valid.
    async fn receive(&mut self) -> UpMessage {
        loop {
            let message = timeout(WAIT_TIMEOUT, self.socket.next())
                .await
                .expect("a message in time")
                .expect("an open connection")
                .expect("a message");
            if let Message::Text(text) = message {
                return parse_up_message(text.as_str(), &self.definitions)
                    .expect("a valid message of the client");
            }
        }
    }

    async fn assert_no_message(&mut self, duration: Duration) {
        assert!(
            timeout(duration, self.socket.next()).await.is_err(),
            "the client sent a message"
        );
    }

    async fn send(&mut self, body: DownMessageBody) {
        let message = DownMessage::new(body, self.definitions.protocol_version());
        let text = serde_json::to_string(&message).expect("the message serializes");
        self.socket
            .send(Message::text(text))
            .await
            .expect("the message goes out");
    }

    async fn acknowledge(&mut self, message: &UpMessage, new_entry_count: Option<u32>) {
        self.send(DownMessageBody::Acknowledgement(
            AcknowledgementContent::Accepted {
                message_id: message.id.clone(),
                new_entry_count,
            },
        ))
        .await;
    }

    /// Like the relay service: the `close` message, then the close code
    async fn close(&mut self, reason: RelayCloseReason) {
        self.send(DownMessageBody::Close(CloseReasonContent { reason }))
            .await;
        let frame = CloseFrame {
            code: self.definitions.close_code(reason).into(),
            reason: "".into(),
        };
        // The client can close the connection first
        let _ = self.socket.close(Some(frame)).await;
    }

    /// Answers the `hello` and the `announce` like the relay service, and
    /// gives the `hello`
    async fn welcome(&mut self) -> HelloContent {
        let hello = self.receive().await;
        let UpMessageBody::Hello(hello_content) = hello.body else {
            panic!("expected hello, got {:?}", hello.body.message_type());
        };
        self.send(DownMessageBody::Welcome(WelcomeContent {})).await;

        let announcement = self.receive().await;
        assert!(matches!(announcement.body, UpMessageBody::Announce(_)));
        self.acknowledge(&announcement, None).await;
        hello_content
    }
}

struct TestChannel {
    definitions: Arc<SharedDefinitions>,
    client: ChannelClient,
    events: ChannelEvents,
    state: watch::Receiver<ChannelState>,
}

impl TestChannel {
    fn spawn(relay: &FakeRelay, change_timings: impl FnOnce(&mut ChannelTimings)) -> Self {
        let definitions = Arc::clone(&relay.definitions);
        let mut timings = ChannelTimings::new(definitions.relay_limits());
        timings.first_reconnect_delay = FIRST_RECONNECT_DELAY;
        change_timings(&mut timings);

        let configuration = ChannelConfiguration {
            definitions: Arc::clone(&definitions),
            runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
            runtime_kind: RuntimeKind::DesktopCompanion,
            runtime_version: RuntimeVersion::parse(RUNTIME_VERSION).expect("a valid version"),
            announcement: create_announcement(&definitions),
            timings,
            permitted_entries: None,
        };
        let token_source = FakeTokenSource {
            relay_url: relay.relay_url.clone(),
            token_count: Arc::new(AtomicU32::new(0)),
        };
        let (client, events) =
            ChannelClient::spawn(configuration, token_source).expect("a tokio runtime");

        Self {
            definitions,
            state: client.state(),
            client,
            events,
        }
    }

    async fn wait_for_state(
        &mut self,
        condition: impl FnMut(&ChannelState) -> bool,
    ) -> ChannelState {
        *timeout(WAIT_TIMEOUT, self.state.wait_for(condition))
            .await
            .expect("the state in time")
            .expect("the channel runs")
    }

    async fn next_event(&mut self) -> ChannelEvent {
        timeout(WAIT_TIMEOUT, self.events.recv())
            .await
            .expect("an event in time")
            .expect("the channel runs")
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
    // The desktop companion gets the own entry keys from the relay service
    assert_eq!(hello.protocol_version, 2);
    assert_eq!(
        hello.body,
        UpMessageBody::Hello(HelloContent {
            token: ConnectionToken::parse("token-1").expect("a valid token"),
            runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
            runtime_kind: RuntimeKind::DesktopCompanion,
            runtime_version: RuntimeVersion::parse(RUNTIME_VERSION).expect("a valid version"),
        })
    );

    connection
        .send(DownMessageBody::Welcome(WelcomeContent {}))
        .await;
    let announcement = connection.receive().await;
    assert_eq!(
        announcement.body,
        UpMessageBody::Announce(create_announcement(&channel.definitions))
    );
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
        ChannelEvent::EntriesAccepted {
            capability_id: CapabilityId::LogEntries,
            entry_count: 100,
            new_entry_count: Some(100),
        }
    );
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesAccepted {
            capability_id: CapabilityId::LogEntries,
            entry_count: 50,
            new_entry_count: Some(50),
        }
    );
    channel
        .wait_for_state(|state| state.queued_entry_count == 0)
        .await;
}

#[tokio::test]
async fn a_refusal_with_update_necessary_ends_the_channel_without_a_reconnect() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    channel.client.connect().await.expect("the channel runs");
    let mut connection = relay.next_connection().await;
    connection.receive().await;
    connection
        .send(DownMessageBody::Refusal(CloseReasonContent {
            reason: RelayCloseReason::UpdateNecessary,
        }))
        .await;

    let state = channel
        .wait_for_state(|state| state.status == ChannelStatus::Ended)
        .await;
    assert_eq!(
        state.close_reason,
        Some(ChannelCloseReason::Relay(RelayCloseReason::UpdateNecessary))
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
    assert_eq!(hello.token.as_str(), "token-2");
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
    let state = channel
        .wait_for_state(|state| state.status != ChannelStatus::Connected)
        .await;
    assert_eq!(state.queued_entry_count, 3);

    let mut second_connection = relay.next_connection().await;
    second_connection.welcome().await;
    let resent_batch = second_connection.receive().await;
    assert_ne!(resent_batch.id, batch.id);
    assert_eq!(get_line_numbers(&resent_batch), get_line_numbers(&batch));

    second_connection.acknowledge(&resent_batch, Some(0)).await;
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesAccepted {
            capability_id: CapabilityId::LogEntries,
            entry_count: 3,
            new_entry_count: Some(0),
        }
    );
    channel
        .wait_for_state(|state| state.queued_entry_count == 0)
        .await;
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
        let UpMessageBody::TokenRenewal(content) = &renewal.body else {
            panic!(
                "expected token_renewal, got {:?}",
                renewal.body.message_type()
            );
        };
        assert_eq!(content.token.as_str(), expected_token);
        connection.acknowledge(&renewal, None).await;
    }

    // The accepted renewals moved the expiry of the token
    assert_eq!(channel.state.borrow().status, ChannelStatus::Connected);
    let renewal = connection.receive().await;
    assert!(matches!(renewal.body, UpMessageBody::TokenRenewal(_)));
}

/// The data lane of the relay service holds 8 messages, thus the client sends
/// one `feed_entry_keys_request` at a time
#[tokio::test]
async fn requests_the_own_entry_keys_page_by_page_and_one_request_at_a_time() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});
    let mut connection = channel.connect(&mut relay).await;

    let start = IsoDateTime::parse("2026-11-23T00:00:00.000Z").expect("a valid time");
    let end = IsoDateTime::parse("2026-11-24T00:00:00.000Z").expect("a valid time");
    let client = channel.client.clone();
    let query = FeedEntryKeysQuery {
        start: Some(start.clone()),
        end: Some(end.clone()),
        maximum_page_count: 50,
    };
    let keys_request = tokio::spawn(async move { client.request_feed_entry_keys(query).await });

    let first_request = connection.receive().await;
    let client = channel.client.clone();
    let other_query = FeedEntryKeysQuery {
        start: None,
        end: None,
        maximum_page_count: 50,
    };
    let other_keys_request =
        tokio::spawn(async move { client.request_feed_entry_keys(other_query).await });
    connection.assert_no_message(SETTLE_TIME).await;
    assert_eq!(
        first_request.body,
        UpMessageBody::FeedEntryKeysRequest(FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: Some(start.clone()),
            end: Some(end.clone()),
            page_cursor: None,
        })
    );
    connection
        .send(DownMessageBody::FeedEntryKeys(FeedEntryKeysContent {
            message_id: first_request.id.clone(),
            keys: vec![create_key('a'), create_key('b')],
            next_page_cursor: Some(create_key('b')),
        }))
        .await;

    let second_request = connection.receive().await;
    assert_eq!(
        second_request.body,
        UpMessageBody::FeedEntryKeysRequest(FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: Some(start),
            end: Some(end),
            page_cursor: Some(create_key('b')),
        })
    );
    connection
        .send(DownMessageBody::FeedEntryKeys(FeedEntryKeysContent {
            message_id: second_request.id.clone(),
            keys: vec![create_key('c')],
            next_page_cursor: None,
        }))
        .await;

    let keys = timeout(WAIT_TIMEOUT, keys_request)
        .await
        .expect("the keys in time")
        .expect("the request task runs");
    assert_eq!(
        keys,
        Ok(FeedEntryKeys {
            keys: vec![create_key('a'), create_key('b'), create_key('c')],
            is_complete: true,
        })
    );

    let other_request = connection.receive().await;
    assert_eq!(
        other_request.body,
        UpMessageBody::FeedEntryKeysRequest(FeedEntryKeysRequestContent {
            capability_id: CapabilityId::LogEntries,
            start: None,
            end: None,
            page_cursor: None,
        })
    );
    connection
        .send(DownMessageBody::FeedEntryKeys(FeedEntryKeysContent {
            message_id: other_request.id.clone(),
            keys: vec![create_key('d')],
            next_page_cursor: None,
        }))
        .await;
    let other_keys = timeout(WAIT_TIMEOUT, other_keys_request)
        .await
        .expect("the keys in time")
        .expect("the request task runs");
    assert_eq!(
        other_keys,
        Ok(FeedEntryKeys {
            keys: vec![create_key('d')],
            is_complete: true,
        })
    );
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
    let query = FeedEntryKeysQuery {
        start: None,
        end: None,
        maximum_page_count: 50,
    };
    let keys_request = tokio::spawn(async move { client.request_feed_entry_keys(query).await });

    // Two late answers: together longer than the time limit of one page
    for key in ['a', 'b'] {
        let request = connection.receive().await;
        tokio::time::sleep(KEY_PAGE_TIMEOUT * 3 / 4).await;
        connection
            .send(DownMessageBody::FeedEntryKeys(FeedEntryKeysContent {
                message_id: request.id.clone(),
                keys: vec![create_key(key)],
                next_page_cursor: Some(create_key(key)),
            }))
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
    assert_eq!(channel.next_event().await, ChannelEvent::ProgramTurnedOff);

    let entries = create_log_entries(&channel.definitions, 10, 1);
    channel
        .client
        .send_feed_entries(entries)
        .await
        .expect("the channel runs");
    assert_eq!(
        channel.next_event().await,
        ChannelEvent::EntriesDropped {
            capability_id: CapabilityId::LogEntries,
            entry_count: 10,
            reason: ChannelDropReason::TurnedOff,
        }
    );

    // The program can be on again: the channel tries again
    relay.next_connection().await.receive().await;
}

/// The runtime stops the automatic upload at this event, also when it reads
/// the state only after the reconnect
#[tokio::test]
async fn tells_the_switch_also_when_a_reconnect_replaced_the_state() {
    let mut relay = FakeRelay::start(load_definitions()).await;
    let mut channel = TestChannel::spawn(&relay, |_| {});

    let mut connection = channel.connect(&mut relay).await;
    connection.close(RelayCloseReason::ProgramTurnedOff).await;
    relay.next_connection().await.welcome().await;
    channel
        .wait_for_state(|state| state.status == ChannelStatus::Connected)
        .await;

    assert!(!channel.state.borrow().is_program_turned_off());
    assert_eq!(channel.next_event().await, ChannelEvent::ProgramTurnedOff);
}
