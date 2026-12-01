//! The runtime against a fake relay service and log files in a temporary
//! installation folder: the rules of decision 27 from the read of
//! `Game.log` to the upload

// Always true for an integration test. Clippy then accepts `expect()` also
// in the helper functions (see `clippy.toml`).
#![cfg(test)]

mod common;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::future::pending;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Local, SecondsFormat, TimeDelta, Utc};
use common::{FakeTokenSource, ReceivedMessage};
use companion_core::channel::{ChannelStatus, RelayUrl};
use companion_core::grpc::{
    DetectedGame, GrpcConnection, GrpcServerLines, GrpcTimings, PortLine, SwitchLine,
    UserConfigurationState,
};
use companion_core::log_file::{EntryWindow, LogFileRules, create_log_entry_hash};
use companion_core::protocol::{
    FeedEntryKey, RelayCloseReason, RuntimeId, RuntimeVersion, SharedDefinitions, StateCapabilityId,
};
use companion_core::runtime::{
    GrpcEnvironment, InstallationFolderState, OlderEntriesState, RuntimeCommand,
    RuntimeConfiguration, RuntimeHandle, RuntimeSnapshot, RuntimeStatus, RuntimeTimings,
    UserConfigurationRequestId, UserConfigurationWrite,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// The longest wait for a state of the runtime or of the relay service
const WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Many reads in a short time. A line that goes up does it within
/// `SETTLE_TIME`.
const READ_INTERVAL: Duration = Duration::from_millis(50);
const SETTLE_TIME: Duration = Duration::from_millis(500);

/// One key on each page, thus each check of the relay service has more than
/// one page
const KEY_PAGE_SIZE: usize = 1;

const CITIZEN_ID: &str = "clhaw95yi0000jr08ybuvy137";
const RUNTIME_ID: &str = "0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10";
const GAME_BUILD: &str = "13220821";

static DEFINITIONS: LazyLock<Arc<SharedDefinitions>> =
    LazyLock::new(|| Arc::new(SharedDefinitions::load().expect("the definitions load")));
static RULES: LazyLock<LogFileRules> =
    LazyLock::new(|| LogFileRules::load(&DEFINITIONS).expect("the rules load"));
static FOLDER_NUMBER: AtomicUsize = AtomicUsize::new(0);

fn to_iso_date(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A `joinPu` line. The port identifies it. The IP rule replaces the
/// address.
fn join_line(time: DateTime<Utc>, port: u32) -> String {
    format!(
        "<{}> [Notice] <Join PU> address[198.51.100.23] port[{port}] shard[pub_euw1b_10512345_101] locationId[-281470681677823] [Team_GameServices][GIM][Matchmaking]",
        to_iso_date(time)
    )
}

/// A `fineNotification` line without an IP address. The amount identifies
/// it.
fn fine_line(time: DateTime<Utc>, amount: u32) -> String {
    format!(
        "<{}> [Notice] <SHUDEvent_OnNotification> Added notification \"Fined {amount} UEC: \" [4] to queue. New queue size: 1, MissionId: [00000000-0000-0000-0000-000000000000], ObjectiveId: [] [Team_CoreGameplayFeatures][Missions][Comms]",
        to_iso_date(time)
    )
}

fn key_of(entry_type: &str, raw_line: &str) -> String {
    let oldest_type = RULES.oldest_type(entry_type).expect("a known type");
    create_log_entry_hash(oldest_type, raw_line)
}

fn parse_time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .expect("a valid time")
        .with_timezone(&Utc)
}

/// An entry of a `feed_entries` message
#[derive(Clone, Debug)]
struct ReceivedEntry {
    entry_type: String,
    raw_line: String,
    event_at: DateTime<Utc>,
    game_environment: Option<String>,
    game_build: Option<String>,
}

impl ReceivedEntry {
    fn parse(entry: &Value) -> Self {
        let text = |name: &str| entry[name].as_str().map(str::to_owned);
        Self {
            entry_type: text("type").expect("a type"),
            raw_line: text("raw_line").expect("a raw line"),
            event_at: parse_time(entry["event_at"].as_str().expect("a time")),
            game_environment: text("game_environment"),
            game_build: text("game_build"),
        }
    }
}

/// A `feed_entry_keys_request` message
#[derive(Clone, Debug)]
struct KeyRequest {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    page_cursor: Option<String>,
}

impl KeyRequest {
    fn parse(content: &Value) -> Self {
        let time = |name: &str| parse_time(content[name].as_str().expect("a time"));
        Self {
            start: time("start"),
            end: time("end"),
            page_cursor: content["page_cursor"].as_str().map(str::to_owned),
        }
    }
}

fn is_type_on(snapshot: &RuntimeSnapshot, entry_type: &str) -> bool {
    snapshot
        .log_entry_types
        .iter()
        .flat_map(|category| &category.types)
        .any(|rule| rule.entry_type == entry_type && rule.is_on)
}

fn announces_grpc(announcement: &Value) -> bool {
    announcement["connectors"]
        .as_array()
        .expect("a list of the connectors")
        .iter()
        .any(|connector| connector["id"] == "grpc")
}

#[derive(Clone, Debug, Default)]
struct RelayRecord {
    /// The entries of all `feed_entries` messages, also of the messages
    /// without an `ack`
    received: Vec<ReceivedEntry>,
    /// The entries that the relay service has: the time and the raw line by
    /// the key
    stored: BTreeMap<String, (DateTime<Utc>, String)>,
    key_requests: Vec<KeyRequest>,
    /// The content of each `announce`
    announcements: Vec<Value>,
    /// The values of all `state_values` messages
    state_values: Vec<Value>,
    is_program_turned_off: bool,
    /// The relay service records the entries, but sends no `ack` and does
    /// not keep them
    is_holding_acks: bool,
    /// The relay service closes its connections with a restart and refuses
    /// new connections
    is_down: bool,
}

impl RelayRecord {
    /// The state values of the capability
    fn state_values_of(&self, capability_id: StateCapabilityId) -> Vec<&Value> {
        self.state_values
            .iter()
            .filter(|value| value["capability_id"] == capability_id.as_str())
            .collect()
    }

    /// The newest announcement has the gRPC connector
    fn is_grpc_announced(&self) -> bool {
        self.announcements.last().is_some_and(announces_grpc)
    }

    fn received_count(&self, token: &str) -> usize {
        self.received
            .iter()
            .filter(|entry| entry.raw_line.contains(token))
            .count()
    }

    fn has(&self, token: &str) -> bool {
        self.stored
            .values()
            .any(|(_, raw_line)| raw_line.contains(token))
    }

    fn store(&mut self, entry: &ReceivedEntry) -> bool {
        self.stored
            .insert(
                key_of(&entry.entry_type, &entry.raw_line),
                (entry.event_at, entry.raw_line.clone()),
            )
            .is_none()
    }

    /// The keys of the window in ascending order, after the cursor
    fn find_key_page(&self, request: &KeyRequest) -> (Vec<FeedEntryKey>, Option<FeedEntryKey>) {
        let mut keys = self
            .stored
            .iter()
            .filter(|(key, (event_at, _))| {
                *event_at >= request.start
                    && *event_at < request.end
                    && request
                        .page_cursor
                        .as_ref()
                        .is_none_or(|cursor| key.as_str() > cursor.as_str())
            })
            .map(|(key, _)| FeedEntryKey::parse(key).expect("a valid key"));

        let page: Vec<FeedEntryKey> = keys.by_ref().take(KEY_PAGE_SIZE).collect();
        let next_page_cursor = match keys.next() {
            Some(_) => page.last().cloned(),
            None => None,
        };
        (page, next_page_cursor)
    }
}

/// A relay service that answers each message like the real one
struct FakeRelay {
    relay_url: RelayUrl,
    record: Arc<watch::Sender<RelayRecord>>,
}

impl FakeRelay {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a local address");
        let record = Arc::new(watch::Sender::new(RelayRecord::default()));

        let connection_record = Arc::clone(&record);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // The drop of the stream refuses the connection
                if connection_record.borrow().is_down {
                    continue;
                }
                if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
                    tokio::spawn(serve_connection(socket, Arc::clone(&connection_record)));
                }
            }
        });

        Self {
            relay_url: RelayUrl::parse(&format!("ws://{address}/")).expect("a valid URL"),
            record,
        }
    }

    fn change(&self, change: impl FnOnce(&mut RelayRecord)) {
        self.record.send_modify(change);
    }

    fn record(&self) -> RelayRecord {
        self.record.borrow().clone()
    }

    async fn wait_for(&self, condition: impl FnMut(&RelayRecord) -> bool) {
        let mut receiver = self.record.subscribe();
        let _ = timeout(WAIT_TIMEOUT, receiver.wait_for(condition))
            .await
            .expect("the relay service in time");
    }
}

async fn wait_for_switch_off(record: &mut watch::Receiver<RelayRecord>) {
    let _ = record.wait_for(|record| record.is_program_turned_off).await;
}

async fn wait_for_down(record: &mut watch::Receiver<RelayRecord>) {
    let _ = record.wait_for(|record| record.is_down).await;
}

async fn serve_connection(
    mut socket: WebSocketStream<TcpStream>,
    record: Arc<watch::Sender<RelayRecord>>,
) {
    let mut switch = record.subscribe();
    let mut down = record.subscribe();
    loop {
        let message = tokio::select! {
            message = socket.next() => message,
            () = wait_for_switch_off(&mut switch) => {
                common::close(&mut socket, &DEFINITIONS, RelayCloseReason::ProgramTurnedOff).await;
                return;
            }
            () = wait_for_down(&mut down) => {
                common::close(&mut socket, &DEFINITIONS, RelayCloseReason::RelayServiceRestart)
                    .await;
                return;
            }
        };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(_)) => continue,
            None | Some(Err(_)) => return,
        };
        if let Some(answer) = answer(&record, &ReceivedMessage::parse(text.as_str())) {
            // The runtime can close the connection first
            let _ = socket.send(answer).await;
        }
    }
}

fn answer(record: &watch::Sender<RelayRecord>, message: &ReceivedMessage) -> Option<Message> {
    match message.message_type.as_str() {
        "hello" => Some(common::welcome()),
        "feed_entries" => {
            let entries: Vec<ReceivedEntry> = message.content["entries"]
                .as_array()
                .expect("a list of entries")
                .iter()
                .map(ReceivedEntry::parse)
                .collect();
            let mut new_entry_count = None;
            record.send_modify(|record| {
                record.received.extend(entries.iter().cloned());
                if !record.is_holding_acks {
                    let stored_count = entries.iter().filter(|entry| record.store(entry)).count();
                    new_entry_count = Some(u32::try_from(stored_count).expect("a small count"));
                }
            });
            new_entry_count.map(|new_entry_count| common::accepted(message, Some(new_entry_count)))
        }
        "feed_entry_keys_request" => {
            let request = KeyRequest::parse(&message.content);
            let mut page = None;
            record.send_modify(|record| {
                page = Some(record.find_key_page(&request));
                record.key_requests.push(request);
            });
            page.map(|(keys, next_page_cursor)| {
                common::feed_entry_keys(message, &keys, next_page_cursor.as_ref())
            })
        }
        "announce" => {
            record.send_modify(|record| record.announcements.push(message.content.clone()));
            Some(common::accepted(message, None))
        }
        "state_values" => {
            let values = message.content["values"]
                .as_array()
                .expect("a list of values")
                .clone();
            record.send_modify(|record| record.state_values.extend(values));
            Some(common::accepted(message, None))
        }
        // `heartbeat` and `token_renewal`
        _ => Some(common::accepted(message, None)),
    }
}

const GRPC_FRAME_CASES: &str = include_str!("../../../shared/fixtures/grpc-frames/cases.json");

/// The time between two frames of the fake game
const FRAME_INTERVAL: Duration = Duration::from_millis(50);

/// The frame of the shared test data of SAM with the description
fn recorded_frame(description: &str) -> Bytes {
    let cases: Value = serde_json::from_str(GRPC_FRAME_CASES).expect("the cases are JSON");
    let frame = cases["cases"]
        .as_array()
        .expect("a list of the cases")
        .iter()
        .find(|case| case["description"] == description)
        .and_then(|case| case["frame"].as_str())
        .expect("the case");
    base64::engine::general_purpose::STANDARD
        .decode(frame)
        .expect("a frame in Base64")
        .into()
}

/// What the fake game does after its frames
#[derive(Clone, Copy)]
enum AfterFrames {
    /// Sends the frames again and again
    Repeat,
    /// Keeps the stream open without data
    Stall,
}

/// The gRPC interface of the game. `TelemetryStream` sends the frames. The
/// drop stops the game.
struct FakeGame {
    address: SocketAddr,
    /// The frames that each stream sends from its next round
    frames: watch::Sender<Vec<Bytes>>,
    stream_count: Arc<AtomicUsize>,
    not_valid_message: Arc<tokio::sync::Notify>,
    task: JoinHandle<()>,
}

impl FakeGame {
    async fn start(frames: Vec<Bytes>, after_frames: AfterFrames) -> Self {
        Self::start_on(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            frames,
            after_frames,
        )
        .await
    }

    /// Port 0 gives a free port. The port of a stopped game starts the game
    /// again.
    async fn start_on(address: SocketAddr, frames: Vec<Bytes>, after_frames: AfterFrames) -> Self {
        let listener = TcpListener::bind(address).await.expect("a free port");
        let address = listener.local_addr().expect("a local address");
        let (frames, frames_receiver) = watch::channel(frames);
        let stream_count = Arc::new(AtomicUsize::new(0));
        let not_valid_message = Arc::new(tokio::sync::Notify::new());

        let game_stream_count = Arc::clone(&stream_count);
        let game_not_valid_message = Arc::clone(&not_valid_message);
        let task = tokio::spawn(async move {
            let mut streams = tokio::task::JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                game_stream_count.fetch_add(1, Ordering::SeqCst);
                streams.spawn(serve_telemetry_stream(
                    socket,
                    frames_receiver.clone(),
                    after_frames,
                    Arc::clone(&game_not_valid_message),
                ));
            }
        });
        Self {
            address,
            frames,
            stream_count,
            not_valid_message,
            task,
        }
    }

    /// The streams send these frames after the frames of their round
    fn change_frames(&self, frames: Vec<Bytes>) {
        self.frames.send_replace(frames);
    }

    fn stream_count(&self) -> usize {
        self.stream_count.load(Ordering::SeqCst)
    }

    /// The next message of the open stream does not match the definitions:
    /// field 6 is a number and not a message
    fn send_not_valid_message(&self) {
        self.not_valid_message.notify_one();
    }

    async fn wait_for_streams(&self, stream_count: usize) {
        timeout(WAIT_TIMEOUT, async {
            while self.stream_count() < stream_count {
                tokio::time::sleep(FRAME_INTERVAL).await;
            }
        })
        .await
        .expect("the streams in time");
    }
}

impl Drop for FakeGame {
    fn drop(&mut self) {
        // The drop of the set of the streams closes their connections
        self.task.abort();
    }
}

/// One message with the framing of gRPC
fn framed(message: &[u8]) -> Bytes {
    let mut bytes = vec![0];
    bytes.extend_from_slice(
        &u32::try_from(message.len())
            .expect("a short message")
            .to_be_bytes(),
    );
    bytes.extend_from_slice(message);
    bytes.into()
}

async fn serve_telemetry_stream(
    socket: TcpStream,
    frames: watch::Receiver<Vec<Bytes>>,
    after_frames: AfterFrames,
    not_valid_message: Arc<tokio::sync::Notify>,
) {
    let mut connection = h2::server::handshake(socket)
        .await
        .expect("an HTTP/2 client");
    let Some(Ok((request, mut respond))) = connection.accept().await else {
        return;
    };
    assert_eq!(
        request.uri().path(),
        "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream"
    );
    let response = http::Response::builder()
        .status(200)
        .header("content-type", "application/grpc")
        .body(())
        .expect("a valid response");
    let mut stream = respond
        .send_response(response, false)
        .expect("the response is sent");

    let send_frames = async {
        loop {
            let frames = frames.borrow().clone();
            for frame in &frames {
                if stream.send_data(framed(frame), false).is_err() {
                    return;
                }
                tokio::time::sleep(FRAME_INTERVAL).await;
            }
            if frames.is_empty() || matches!(after_frames, AfterFrames::Stall) {
                break;
            }
        }
        pending::<()>().await;
    };
    // The connection sends the data while it waits for a next request
    tokio::select! {
        () = send_frames => {}
        () = not_valid_message.notified() => {
            let _ = stream.send_data(framed(&[0x30, 0x01]), false);
            let _ = connection.accept().await;
        }
        _ = connection.accept() => {}
    }
}

/// No game: nothing listens on the port
fn address_without_game() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a free port")
        .local_addr()
        .expect("a local address")
}

/// Also makes the folder of the file
fn append_line(path: &Path, line: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("the folder of the file");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("the log file opens");
    file.write_all(format!("{line}\r\n").as_bytes())
        .expect("the line is written");
}

/// The settings folder and the installation folder of the game on one
/// computer
struct TestComputer {
    root: PathBuf,
}

impl TestComputer {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "companion-core-runtime-{}-{}",
            std::process::id(),
            FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("settings")).expect("a settings folder");

        let computer = Self { root };
        fs::create_dir_all(computer.environment_folder("LIVE").join("logbackups"))
            .expect("an environment folder");
        computer.start_session("LIVE");
        computer
    }

    fn installation_folder(&self) -> PathBuf {
        self.root.join("StarCitizen")
    }

    /// A different installation, for example on a different drive
    fn other_installation_folder(&self) -> PathBuf {
        self.root.join("Other").join("StarCitizen")
    }

    /// The game writes a line to `Game.log` of `LIVE` of the other
    /// installation
    fn write_line_of_other_installation(&self, line: &str) {
        append_line(
            &self
                .other_installation_folder()
                .join("LIVE")
                .join("Game.log"),
            line,
        );
    }

    fn environment_folder(&self, environment: &str) -> PathBuf {
        self.installation_folder().join(environment)
    }

    /// Also makes the environment folder
    fn write_file_of_environment(&self, environment: &str, file_name: &str, content: &str) {
        let folder = self.environment_folder(environment);
        fs::create_dir_all(&folder).expect("the environment folder");
        fs::write(folder.join(file_name), content).expect("the file is written");
    }

    /// `build_manifest.id` of the launcher with the build number
    fn write_build_manifest(&self, environment: &str, build: &str) {
        self.write_file_of_environment(
            environment,
            "build_manifest.id",
            &format!(
                "{{\r\n    \"Data\": {{\r\n        \"RequestedP4ChangeNum\": \"{build}\",\r\n        \"Version\": \"4.10.201.48085\"\r\n    }}\r\n}}"
            ),
        );
    }

    /// The header of `Game.log` of the environment
    fn start_session(&self, environment: &str) {
        let started_at = to_iso_date(Utc::now() - TimeDelta::hours(1));
        for line in [
            format!(
                "<{started_at}> BackupNameAttachment=\" Build({GAME_BUILD}) 25 Nov 26 (20 41 58)\"  -- used by backup system"
            ),
            format!("<{started_at}> Log started"),
            format!(
                "<{started_at}> Executable: C:\\Program Files\\Roberts Space Industries\\StarCitizen\\{environment}\\Bin64\\StarCitizen.exe"
            ),
        ] {
            self.write_line_of_environment(environment, &line);
        }
    }

    /// The game writes a line to `Game.log` of `LIVE`
    fn write_line(&self, line: &str) {
        self.write_line_of_environment("LIVE", line);
    }

    fn write_line_of_environment(&self, environment: &str, line: &str) {
        append_line(&self.environment_folder(environment).join("Game.log"), line);
    }

    /// A finished session in `logbackups/`, with the time of the last change
    /// of a crashed session
    fn write_backup(&self, session_start: DateTime<Local>, lines: &[String]) {
        let file_name = format!(
            "Game Build(1) {}.log",
            session_start.format("%d %b %y (%H %M %S)")
        );
        let path = self
            .environment_folder("LIVE")
            .join("logbackups")
            .join(file_name);
        let mut file = File::create(&path).expect("the backup opens");
        for line in lines {
            file.write_all(format!("{line}\r\n").as_bytes())
                .expect("the line is written");
        }
        let modified = (session_start + TimeDelta::hours(1)).into();
        file.set_modified(modified).expect("the time is set");
    }

    fn spawn_runtime(&self, relay: &FakeRelay) -> TestRuntime {
        self.spawn_runtime_with_game(relay, address_without_game())
    }

    /// The game is at the address when `USER.cfg` has no port
    fn spawn_runtime_with_game(&self, relay: &FakeRelay, grpc_address: SocketAddr) -> TestRuntime {
        self.spawn_runtime_with_folder(relay, grpc_address, Some(self.installation_folder()))
    }

    fn spawn_runtime_with_folder(
        &self,
        relay: &FakeRelay,
        default_grpc_address: SocketAddr,
        installation_folder: Option<PathBuf>,
    ) -> TestRuntime {
        let grpc_timings = GrpcTimings {
            idle_timeout: Duration::from_millis(300),
            start_delay: Duration::from_millis(100),
            attempt_delays: [100, 200].map(Duration::from_millis).to_vec(),
            later_attempt_delay: Duration::from_millis(200),
            ..GrpcTimings::new()
        };
        self.spawn_runtime_with_grpc_timings(
            relay,
            default_grpc_address,
            installation_folder,
            grpc_timings,
        )
    }

    fn spawn_runtime_with_grpc_timings(
        &self,
        relay: &FakeRelay,
        default_grpc_address: SocketAddr,
        installation_folder: Option<PathBuf>,
        grpc_timings: GrpcTimings,
    ) -> TestRuntime {
        let mut timings = RuntimeTimings::new(DEFINITIONS.relay_limits());
        timings.read_interval = READ_INTERVAL;
        timings.channel.key_page_timeout = Duration::from_secs(5);
        timings.channel.first_reconnect_delay = Duration::from_millis(100);
        timings.channel.maximum_reconnect_delay = Duration::from_millis(200);
        timings.grpc = grpc_timings;

        let handle = RuntimeHandle::spawn(
            RuntimeConfiguration {
                settings_folder: self.root.join("settings"),
                citizen_id: CITIZEN_ID.to_owned(),
                runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
                runtime_version: RuntimeVersion::parse("1.0.0").expect("a valid version"),
                installation_folder,
                default_grpc_address,
                timings: Some(timings),
            },
            FakeTokenSource::new(relay.relay_url.clone()),
        )
        .expect("the runtime starts");

        TestRuntime {
            snapshot: handle.snapshot(),
            handle,
        }
    }
}

impl Drop for TestComputer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct TestRuntime {
    handle: RuntimeHandle,
    snapshot: watch::Receiver<RuntimeSnapshot>,
}

impl TestRuntime {
    fn send(&self, command: RuntimeCommand) {
        self.handle.send(command).expect("the runtime runs");
    }

    async fn wait_for(
        &mut self,
        condition: impl FnMut(&RuntimeSnapshot) -> bool,
    ) -> RuntimeSnapshot {
        timeout(WAIT_TIMEOUT, self.snapshot.wait_for(condition))
            .await
            .expect("the snapshot in time")
            .expect("the runtime runs")
            .clone()
    }

    /// Turns the types on, and waits for the live read with the `welcome`
    async fn wait_for_live_read(&mut self, entry_types: &[&str]) {
        if !entry_types.is_empty() {
            self.send(RuntimeCommand::SetLogEntryTypes {
                entry_types: entry_types
                    .iter()
                    .map(|&entry_type| entry_type.to_owned())
                    .collect(),
                is_on: true,
            });
        }
        self.wait_for(|snapshot| {
            snapshot.status == RuntimeStatus::Reading
                && snapshot.channel.status == ChannelStatus::Connected
                && entry_types
                    .iter()
                    .all(|entry_type| is_type_on(snapshot, entry_type))
        })
        .await;
    }
}

#[tokio::test]
async fn the_live_entries_of_a_type_that_is_off_never_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["joinPu"]).await;

    computer.write_line(&join_line(Utc::now(), 1001));
    computer.write_line(&fine_line(Utc::now(), 501));
    relay.wait_for(|record| record.has("port[1001]")).await;

    // A type that turns off stops its next lines
    runtime.send(RuntimeCommand::SetLogEntryTypes {
        entry_types: vec!["joinPu".to_owned()],
        is_on: false,
    });
    runtime
        .wait_for(|snapshot| !is_type_on(snapshot, "joinPu"))
        .await;
    computer.write_line(&join_line(Utc::now(), 1002));
    computer.write_line(&fine_line(Utc::now(), 502));
    tokio::time::sleep(SETTLE_TIME).await;

    let record = relay.record();
    assert_eq!(record.received_count("port[1001]"), 1);
    assert_eq!(record.received_count("port[1002]"), 0);
    assert_eq!(record.received_count("Fined"), 0);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn the_live_entries_of_all_environment_folders_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    computer.start_session("PTU");
    computer.start_session("TECH-PREVIEW");
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["joinPu"]).await;

    computer.write_line(&join_line(Utc::now(), 1101));
    computer.write_line_of_environment("PTU", &join_line(Utc::now(), 1102));
    computer.write_line_of_environment("TECH-PREVIEW", &join_line(Utc::now(), 1103));
    relay
        .wait_for(|record| {
            record.has("port[1101]") && record.has("port[1102]") && record.has("port[1103]")
        })
        .await;

    let installation_folder = runtime.snapshot.borrow().installation_folder.clone();
    assert_eq!(
        installation_folder,
        InstallationFolderState::Readable {
            path: computer.installation_folder(),
            environment_folders: vec![
                computer.environment_folder("LIVE"),
                computer.environment_folder("PTU"),
                computer.environment_folder("TECH-PREVIEW")
            ],
            log_file_count: 3,
        }
    );

    // Each entry has the values of the header of its own file. The game
    // environment is the name of the folder, not its path.
    let record = relay.record();
    for (port, environment) in [(1101, "LIVE"), (1102, "PTU"), (1103, "TECH-PREVIEW")] {
        let entry = record
            .received
            .iter()
            .find(|entry| entry.raw_line.contains(&format!("port[{port}]")))
            .expect("the entry went up");
        assert_eq!(entry.game_environment.as_deref(), Some(environment));
        assert_eq!(entry.game_build.as_deref(), Some(GAME_BUILD));
    }
    runtime.handle.quit().await;
}

#[tokio::test]
async fn only_the_entries_from_the_start_of_the_reading_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    computer.write_line(&join_line(Utc::now() - TimeDelta::minutes(1), 2001));
    let mut first_run = computer.spawn_runtime(&relay);
    first_run.wait_for_live_read(&["joinPu"]).await;

    computer.write_line(&join_line(Utc::now(), 2002));
    relay.wait_for(|record| record.has("port[2002]")).await;
    first_run.handle.quit().await;

    // The game writes while the program restarts, for example for an update
    computer.write_line(&join_line(Utc::now(), 2003));
    let mut second_run = computer.spawn_runtime(&relay);
    second_run.wait_for_live_read(&[]).await;
    computer.write_line(&join_line(Utc::now(), 2004));
    relay.wait_for(|record| record.has("port[2004]")).await;
    tokio::time::sleep(SETTLE_TIME).await;

    let record = relay.record();
    assert_eq!(record.received_count("port[2001]"), 0);
    assert_eq!(record.received_count("port[2002]"), 1);
    assert_eq!(record.received_count("port[2003]"), 0);
    assert_eq!(record.received_count("port[2004]"), 1);
    // No check of the keys of the relay service after a start
    assert!(record.key_requests.is_empty());
    second_run.handle.quit().await;
}

#[tokio::test]
async fn an_entry_during_a_short_disconnect_goes_up_after_the_reconnect() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["joinPu"]).await;

    relay.change(|record| record.is_down = true);
    runtime
        .wait_for(|snapshot| snapshot.channel.status != ChannelStatus::Connected)
        .await;
    computer.write_line(&join_line(Utc::now(), 2101));
    tokio::time::sleep(SETTLE_TIME).await;
    assert_eq!(relay.record().received_count("port[2101]"), 0);

    relay.change(|record| record.is_down = false);
    relay.wait_for(|record| record.has("port[2101]")).await;
    tokio::time::sleep(SETTLE_TIME).await;
    assert_eq!(relay.record().received_count("port[2101]"), 1);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn a_different_folder_reads_live_from_its_selection_and_drops_the_waiting_entries() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["joinPu"]).await;

    // The relay service gets the line, but the change comes before its `ack`
    relay.change(|record| record.is_holding_acks = true);
    computer.write_line(&join_line(Utc::now(), 2201));
    relay
        .wait_for(|record| record.received_count("port[2201]") == 1)
        .await;

    // The game writes into the other installation before its selection
    computer.write_line_of_other_installation(&format!(
        "<{}> Log started",
        to_iso_date(Utc::now() - TimeDelta::hours(1))
    ));
    computer.write_line_of_other_installation(&join_line(Utc::now(), 2202));
    tokio::time::sleep(Duration::from_millis(10)).await;

    let other_installation = computer.other_installation_folder();
    runtime.send(RuntimeCommand::SelectInstallationFolder(
        other_installation.clone(),
    ));
    runtime
        .wait_for(|snapshot| {
            snapshot.installation_folder.path() == Some(&other_installation)
                && snapshot.status == RuntimeStatus::Reading
                && snapshot.channel.status == ChannelStatus::Connected
        })
        .await;
    relay.change(|record| record.is_holding_acks = false);
    computer.write_line_of_other_installation(&join_line(Utc::now(), 2203));
    relay.wait_for(|record| record.has("port[2203]")).await;
    tokio::time::sleep(SETTLE_TIME).await;

    let record = relay.record();
    assert_eq!(record.received_count("port[2201]"), 1);
    assert!(!record.has("port[2201]"));
    assert_eq!(record.received_count("port[2202]"), 0);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn the_entries_of_the_time_of_a_switch_never_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["joinPu"]).await;

    // The relay service gets the line, but the switch comes before its `ack`
    relay.change(|record| record.is_holding_acks = true);
    computer.write_line(&join_line(Utc::now(), 3001));
    relay
        .wait_for(|record| record.received_count("port[3001]") == 1)
        .await;
    relay.change(|record| record.is_program_turned_off = true);
    runtime
        .wait_for(|snapshot| snapshot.channel.is_program_turned_off())
        .await;
    computer.write_line(&join_line(Utc::now(), 3002));
    tokio::time::sleep(SETTLE_TIME).await;

    relay.change(|record| {
        record.is_program_turned_off = false;
        record.is_holding_acks = false;
    });
    runtime
        .wait_for(|snapshot| {
            snapshot.channel.status == ChannelStatus::Connected
                && !snapshot.channel.is_program_turned_off()
        })
        .await;
    computer.write_line(&join_line(Utc::now(), 3003));
    relay.wait_for(|record| record.has("port[3003]")).await;
    tokio::time::sleep(SETTLE_TIME).await;

    let record = relay.record();
    assert_eq!(record.received_count("port[3001]"), 1);
    assert!(!record.has("port[3001]"));
    assert_eq!(record.received_count("port[3002]"), 0);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn a_request_for_older_entries_shows_the_count_and_uploads_only_after_the_confirmation() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    // Older than the start of the reading: only the request reads the file
    let session_start = Local::now() - TimeDelta::days(10);
    let line_at = |minutes| session_start.with_timezone(&Utc) + TimeDelta::minutes(minutes);
    let shared_line = fine_line(line_at(1), 701);
    computer.write_backup(
        session_start,
        &[
            shared_line.clone(),
            fine_line(line_at(2), 702),
            fine_line(line_at(3), 703),
            join_line(line_at(4), 4001),
        ],
    );
    relay.change(|record| {
        record.stored.insert(
            key_of("fineNotification", &shared_line),
            (parse_time(&to_iso_date(line_at(1))), shared_line.clone()),
        );
    });

    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["fineNotification"]).await;
    runtime.send(RuntimeCommand::PrepareOlderEntries(EntryWindow {
        start: Some(Utc::now() - TimeDelta::days(11)),
        end: None,
    }));
    let snapshot = runtime
        .wait_for(|snapshot| {
            matches!(
                snapshot.older_entries,
                OlderEntriesState::WaitingForConfirmation { .. }
            )
        })
        .await;
    let OlderEntriesState::WaitingForConfirmation {
        request_id,
        entry_count,
        counts_by_type,
        ..
    } = snapshot.older_entries
    else {
        unreachable!("the state of the wait");
    };
    // The relay service has the first line, and `joinPu` is off
    assert_eq!(entry_count, 2);
    assert_eq!(
        counts_by_type,
        BTreeMap::from([("fineNotification".to_owned(), 2)])
    );
    let key_request = relay.record().key_requests.first().cloned();
    assert_eq!(
        key_request.map(|request| request.end),
        Some(parse_time(&to_iso_date(
            line_at(3) + TimeDelta::milliseconds(1)
        )))
    );

    tokio::time::sleep(SETTLE_TIME).await;
    assert!(relay.record().received.is_empty());

    runtime.send(RuntimeCommand::ConfirmOlderEntries(request_id));
    runtime
        .wait_for(|snapshot| {
            matches!(
                snapshot.older_entries,
                OlderEntriesState::Done {
                    entry_count: 2,
                    uploaded_count: 2,
                    ..
                }
            )
        })
        .await;

    let record = relay.record();
    assert_eq!(record.received_count("Fined 701 UEC"), 0);
    assert_eq!(record.received_count("Fined 702 UEC"), 1);
    assert_eq!(record.received_count("Fined 703 UEC"), 1);
    assert_eq!(record.received_count("port[4001]"), 0);
    runtime.handle.quit().await;
}

/// A link to itself: its metadata gives an error on each read. Windows needs
/// a privilege for a symbolic link.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_backup_hides_neither_the_other_log_files_nor_their_older_entries() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let session_start = Local::now() - TimeDelta::days(10);
    computer.write_backup(
        session_start,
        &[fine_line(
            session_start.with_timezone(&Utc) + TimeDelta::minutes(1),
            801,
        )],
    );
    let unreadable_backup = computer
        .environment_folder("LIVE")
        .join("logbackups")
        .join("Game Build(1) 01 Jan 26 (00 00 00).log");
    std::os::unix::fs::symlink(&unreadable_backup, &unreadable_backup).expect("the link is made");

    let mut runtime = computer.spawn_runtime(&relay);
    runtime.wait_for_live_read(&["fineNotification"]).await;
    let snapshot = runtime
        .wait_for(|snapshot| {
            matches!(
                snapshot.installation_folder,
                InstallationFolderState::Readable { .. }
            )
        })
        .await;
    assert!(matches!(
        snapshot.installation_folder,
        InstallationFolderState::Readable {
            log_file_count: 2,
            ..
        }
    ));

    runtime.send(RuntimeCommand::PrepareOlderEntries(EntryWindow {
        start: Some(Utc::now() - TimeDelta::days(11)),
        end: None,
    }));
    // The count takes the readable files, also when the unreadable file can
    // be outside of the window
    runtime
        .wait_for(|snapshot| {
            matches!(
                snapshot.older_entries,
                OlderEntriesState::WaitingForConfirmation { entry_count: 1, .. }
            )
        })
        .await;
    runtime.handle.quit().await;
}

/// The values of a state capability that is off never leave the computer,
/// and the fields of the frame that no state contains never leave the
/// computer. The gRPC connector is in the announcement only while the game
/// runs.
#[tokio::test]
async fn the_values_of_a_state_capability_that_is_off_never_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    // The values change at each frame
    let game = FakeGame::start(
        vec![
            recorded_frame("Seated as the pilot of a powered Aegis Tiburon, landed in the hangar"),
            recorded_frame("Flight in space with boost: the altitude above the ground is null"),
        ],
        AfterFrames::Repeat,
    )
    .await;
    let mut runtime = computer.spawn_runtime_with_game(&relay, game.address);
    runtime
        .wait_for(|snapshot| {
            snapshot.grpc.connection == GrpcConnection::Connected
                && snapshot.channel.status == ChannelStatus::Connected
        })
        .await;
    relay.wait_for(RelayRecord::is_grpc_announced).await;
    tokio::time::sleep(SETTLE_TIME).await;
    assert!(relay.record().state_values.is_empty());

    for capability_id in [
        StateCapabilityId::PlayerVitals,
        StateCapabilityId::ShipStatus,
    ] {
        runtime.send(RuntimeCommand::SetStateCapability {
            capability_id,
            is_on: true,
        });
    }
    relay
        .wait_for(|record| {
            !record
                .state_values_of(StateCapabilityId::PlayerVitals)
                .is_empty()
                && !record
                    .state_values_of(StateCapabilityId::ShipStatus)
                    .is_empty()
        })
        .await;
    let record = relay.record();
    for capability_id in [
        StateCapabilityId::PlayerVitals,
        StateCapabilityId::ShipStatus,
    ] {
        assert_eq!(
            record.state_values_of(capability_id)[0]["capability_version"],
            DEFINITIONS
                .capability(capability_id.capability_id())
                .version
        );
    }
    let player_vitals = record.state_values_of(StateCapabilityId::PlayerVitals)[0];
    assert_eq!(player_vitals["game_environment"], "LIVE");
    assert_eq!(player_vitals["game_build"], Value::Null);
    assert_eq!(
        player_vitals["value"]["seat_name"],
        "AEGS_Tiburon_SeatDashboard_Pilot_942389233278"
    );
    let vehicle = &record.state_values_of(StateCapabilityId::ShipStatus)[0]["value"]["vehicle"];
    assert_eq!(vehicle["name"], "AEGS_Tiburon_942389233209");
    assert_eq!(vehicle["class_name"], "AEGS_Tiburon");

    // A capability that turns off stops its next values. The other
    // capability goes up after its minimum interval.
    runtime.send(RuntimeCommand::SetStateCapability {
        capability_id: StateCapabilityId::PlayerVitals,
        is_on: false,
    });
    runtime
        .wait_for(|snapshot| {
            snapshot
                .grpc
                .capabilities
                .iter()
                .all(|rule| rule.capability_id != StateCapabilityId::PlayerVitals || !rule.is_on)
        })
        .await;
    let player_vitals_count = relay
        .record()
        .state_values_of(StateCapabilityId::PlayerVitals)
        .len();
    let ship_status_count = relay
        .record()
        .state_values_of(StateCapabilityId::ShipStatus)
        .len();
    relay
        .wait_for(|record| {
            record.state_values_of(StateCapabilityId::ShipStatus).len() > ship_status_count
        })
        .await;
    let record = relay.record();
    assert_eq!(
        record
            .state_values_of(StateCapabilityId::PlayerVitals)
            .len(),
        player_vitals_count
    );
    assert!(
        record
            .state_values_of(StateCapabilityId::WalletBalance)
            .is_empty()
    );
    // No state contains the weapons of the seat (field 4.4), because the
    // meaning of some of their fields is not known. Thus the weapon
    // `HRST_LaserBeam_Tiburon_942389233380` of the frames stays on the
    // computer.
    let weapon_entity_id = "942389233380";
    let uploads = serde_json::to_string(&record.state_values).expect("JSON");
    assert!(!uploads.contains(weapon_entity_id));

    // The game stops
    drop(game);
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::GameNotFound)
        .await;
    relay.wait_for(|record| !record.is_grpc_announced()).await;
    runtime.handle.quit().await;
}

/// In the main menu, the game repeats the last frame of the universe. After
/// the limit, the frames give no values, and the connection stays open. The
/// first different frame gives values again. Without new values, the
/// channel sends no value without a change (see `state_schedule`).
#[tokio::test]
async fn identical_frames_give_no_values_until_a_frame_differs() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(
        vec![recorded_frame(
            "Seated as the pilot of a powered Aegis Tiburon, landed in the hangar",
        )],
        AfterFrames::Repeat,
    )
    .await;
    let repeated_frame_limit = Duration::from_millis(300);
    let grpc_timings = GrpcTimings {
        idle_timeout: Duration::from_millis(300),
        repeated_frame_limit,
        ..GrpcTimings::new()
    };
    let runtime = computer.spawn_runtime_with_grpc_timings(
        &relay,
        game.address,
        Some(computer.installation_folder()),
        grpc_timings,
    );
    runtime.send(RuntimeCommand::SetStateCapability {
        capability_id: StateCapabilityId::ShipStatus,
        is_on: true,
    });
    relay
        .wait_for(|record| record.state_values_of(StateCapabilityId::ShipStatus).len() == 1)
        .await;

    tokio::time::sleep(repeated_frame_limit * 3).await;
    assert_eq!(
        runtime.snapshot.borrow().grpc.connection,
        GrpcConnection::Connected
    );

    game.change_frames(vec![recorded_frame(
        "Flight in space with boost: the altitude above the ground is null",
    )]);
    relay
        .wait_for(|record| record.state_values_of(StateCapabilityId::ShipStatus).len() == 2)
        .await;
    let record = relay.record();
    let values = record.state_values_of(StateCapabilityId::ShipStatus);
    assert_ne!(values[0]["value"], values[1]["value"]);
    assert_eq!(game.stream_count(), 1);
    runtime.handle.quit().await;
}

/// The game stops, its port stays closed for some attempts of the connector,
/// and the game starts again on the same port. Then the connector is
/// connected again and uploads the values of the new frames.
#[tokio::test]
async fn the_connector_connects_again_after_a_restart_of_the_game() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(
        vec![recorded_frame(
            "Seated as the pilot of a powered Aegis Tiburon, landed in the hangar",
        )],
        AfterFrames::Repeat,
    )
    .await;
    let game_address = game.address;
    let mut runtime = computer.spawn_runtime_with_game(&relay, game_address);
    runtime.send(RuntimeCommand::SetStateCapability {
        capability_id: StateCapabilityId::PlayerVitals,
        is_on: true,
    });
    relay
        .wait_for(|record| {
            record
                .state_values_of(StateCapabilityId::PlayerVitals)
                .iter()
                .any(|value| {
                    value["value"]["seat_name"] == "AEGS_Tiburon_SeatDashboard_Pilot_942389233278"
                })
        })
        .await;

    drop(game);
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::GameNotFound)
        .await;
    relay.wait_for(|record| !record.is_grpc_announced()).await;
    // Longer than some reconnect delays of the test
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        runtime.snapshot.borrow().grpc.connection,
        GrpcConnection::GameNotFound
    );

    let game = FakeGame::start_on(
        game_address,
        vec![recorded_frame("On foot in the hangar, without a vehicle")],
        AfterFrames::Repeat,
    )
    .await;
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::Connected)
        .await;
    relay.wait_for(RelayRecord::is_grpc_announced).await;
    relay
        .wait_for(|record| {
            record
                .state_values_of(StateCapabilityId::PlayerVitals)
                .last()
                .is_some_and(|value| value["value"]["seat_name"].is_null())
        })
        .await;
    assert_eq!(game.stream_count(), 1);
    runtime.handle.quit().await;
}

/// The gRPC connector needs only the port of the game. Without the Star
/// Citizen folder, the runtime connects to SAM and uploads the values of the
/// game, and only the log file connector waits for the folder.
#[tokio::test]
async fn the_grpc_connector_runs_without_the_installation_folder() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(
        vec![recorded_frame("On foot in the hangar, without a vehicle")],
        AfterFrames::Repeat,
    )
    .await;
    let mut runtime = computer.spawn_runtime_with_folder(&relay, game.address, None);
    runtime.send(RuntimeCommand::SetStateCapability {
        capability_id: StateCapabilityId::PlayerVitals,
        is_on: true,
    });
    let snapshot = runtime
        .wait_for(|snapshot| {
            snapshot.grpc.connection == GrpcConnection::Connected
                && snapshot.channel.status == ChannelStatus::Connected
        })
        .await;
    assert_eq!(snapshot.status, RuntimeStatus::Stopped);
    assert_eq!(
        snapshot.installation_folder,
        InstallationFolderState::NotSelected
    );
    relay
        .wait_for(|record| {
            !record
                .state_values_of(StateCapabilityId::PlayerVitals)
                .is_empty()
        })
        .await;
    let announced_connectors = |record: &RelayRecord| -> Vec<String> {
        record.announcements.last().expect("an announcement")["connectors"]
            .as_array()
            .expect("a list of the connectors")
            .iter()
            .map(|connector| connector["id"].as_str().expect("an id").to_owned())
            .collect()
    };
    assert_eq!(announced_connectors(&relay.record()), ["grpc"]);

    runtime.send(RuntimeCommand::SelectInstallationFolder(
        computer.installation_folder(),
    ));
    runtime
        .wait_for(|snapshot| {
            snapshot.status == RuntimeStatus::Reading
                && snapshot.grpc.connection == GrpcConnection::Connected
        })
        .await;
    relay
        .wait_for(|record| announced_connectors(record) == ["log_file", "grpc"])
        .await;
    runtime.handle.quit().await;
}

/// The connector is connected only with the first valid frame. The idle
/// timeout ends a stream without data, and the connector tries again.
#[tokio::test]
async fn a_stream_without_frames_does_not_announce_the_connector() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(Vec::new(), AfterFrames::Stall).await;
    let mut runtime = computer.spawn_runtime_with_game(&relay, game.address);
    runtime
        .wait_for(|snapshot| snapshot.channel.status == ChannelStatus::Connected)
        .await;

    game.wait_for_streams(3).await;
    assert!(!relay.record().announcements.iter().any(announces_grpc));
    assert_eq!(
        runtime.snapshot.borrow().grpc.connection,
        GrpcConnection::GameNotFound
    );
    runtime.handle.quit().await;
}

/// The connector stops at a message that does not match the definitions,
/// and leaves the announcement
#[tokio::test]
async fn a_message_that_does_not_match_the_definitions_stops_the_connector() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(
        vec![recorded_frame("On foot in the hangar, without a vehicle")],
        AfterFrames::Repeat,
    )
    .await;
    let mut runtime = computer.spawn_runtime_with_game(&relay, game.address);
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::Connected)
        .await;
    relay.wait_for(RelayRecord::is_grpc_announced).await;

    game.send_not_valid_message();
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::MessageNotValid)
        .await;
    relay.wait_for(|record| !record.is_grpc_announced()).await;

    // The connector task ended, and it does not connect again
    tokio::time::sleep(SETTLE_TIME).await;
    assert_eq!(
        runtime.snapshot.borrow().grpc.connection,
        GrpcConnection::MessageNotValid
    );
    assert_eq!(game.stream_count(), 1);
    runtime.handle.quit().await;
}

fn environment_names(snapshot: &RuntimeSnapshot) -> Vec<&str> {
    snapshot
        .grpc
        .environments
        .iter()
        .map(|environment| environment.name.as_str())
        .collect()
}

fn environment<'snapshot>(
    snapshot: &'snapshot RuntimeSnapshot,
    name: &str,
) -> &'snapshot GrpcEnvironment {
    snapshot
        .grpc
        .environments
        .iter()
        .find(|environment| environment.name == name)
        .expect("the environment")
}

const COMPLETE_SERVER_LINES: GrpcServerLines = GrpcServerLines {
    server_enabled: SwitchLine::On,
    port: PortLine::Valid(2942),
    telemetry_enabled: SwitchLine::On,
};

/// The connector takes the environment folder whose `Game.log` changed last
/// (LIVE), the port of its `USER.cfg`, and its build. The values of the
/// connection have its environment and its build.
#[tokio::test]
async fn the_connector_takes_the_port_and_the_game_of_the_newest_game_log() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game = FakeGame::start(
        vec![recorded_frame("On foot in the hangar, without a vehicle")],
        AfterFrames::Repeat,
    )
    .await;
    computer.write_build_manifest("LIVE", GAME_BUILD);
    computer.write_file_of_environment(
        "LIVE",
        "USER.cfg",
        &format!(
            "grpc.client.server.enabled = true\r\ngrpc.client.server.port = {}\r\nserver.game.telemetry.enabled = true\r\n",
            game.address.port()
        ),
    );
    // An older session of the PTU, with the port of no game
    computer.start_session("PTU");
    computer.write_build_manifest("PTU", "13248297");
    computer.write_file_of_environment(
        "PTU",
        "USER.cfg",
        &format!(
            "grpc.client.server.port = {}\r\n",
            address_without_game().port()
        ),
    );
    File::options()
        .write(true)
        .open(computer.environment_folder("PTU").join("Game.log"))
        .expect("the log file opens")
        .set_modified((Utc::now() - TimeDelta::hours(1)).into())
        .expect("the time is set");

    // The default port reaches no game
    let mut runtime = computer.spawn_runtime_with_game(&relay, address_without_game());
    runtime.send(RuntimeCommand::SetStateCapability {
        capability_id: StateCapabilityId::PlayerVitals,
        is_on: true,
    });
    let snapshot = runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::Connected)
        .await;
    assert_eq!(
        snapshot.grpc.game,
        Some(DetectedGame {
            address: game.address,
            game_environment: Some("LIVE".to_owned()),
            game_build: Some(GAME_BUILD.to_owned()),
            environment_folder: Some(computer.environment_folder("LIVE")),
        })
    );
    assert_eq!(snapshot.grpc.next_attempt_at, None);
    assert_eq!(environment_names(&snapshot), ["LIVE", "PTU"]);
    assert!(environment(&snapshot, "LIVE").is_connected);
    assert!(!environment(&snapshot, "PTU").is_connected);
    assert_eq!(
        environment(&snapshot, "LIVE").user_configuration,
        UserConfigurationState::Read(GrpcServerLines {
            port: PortLine::Valid(game.address.port()),
            ..COMPLETE_SERVER_LINES
        })
    );

    relay
        .wait_for(|record| {
            !record
                .state_values_of(StateCapabilityId::PlayerVitals)
                .is_empty()
        })
        .await;
    let record = relay.record();
    let player_vitals = record.state_values_of(StateCapabilityId::PlayerVitals)[0];
    assert_eq!(player_vitals["game_environment"], "LIVE");
    assert_eq!(player_vitals["game_build"], GAME_BUILD);
    runtime.handle.quit().await;
}

/// The time until the next try of the connector while the game is not found
fn time_to_next_attempt(snapshot: &RuntimeSnapshot) -> Option<TimeDelta> {
    if snapshot.grpc.connection != GrpcConnection::GameNotFound {
        return None;
    }
    snapshot
        .grpc
        .next_attempt_at
        .map(|next_attempt_at| next_attempt_at - Utc::now())
}

/// The end of a connection starts the cycle again, also when a later try
/// made the connection
#[tokio::test]
async fn the_end_of_a_connection_starts_the_cycle_again() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let game_address = address_without_game();
    let grpc_timings = GrpcTimings {
        idle_timeout: Duration::from_millis(300),
        start_delay: Duration::from_millis(200),
        attempt_delays: [200, 200].map(Duration::from_millis).to_vec(),
        later_attempt_delay: Duration::from_secs(2),
        ..GrpcTimings::new()
    };
    let mut runtime = computer.spawn_runtime_with_grpc_timings(
        &relay,
        game_address,
        Some(computer.installation_folder()),
        grpc_timings,
    );
    // Between the delays of the cycle and the later delay
    let cycle_limit = TimeDelta::seconds(1);
    let is_cycle_attempt_next =
        |snapshot: &RuntimeSnapshot| time_to_next_attempt(snapshot).map(|time| time < cycle_limit);
    runtime
        .wait_for(|snapshot| is_cycle_attempt_next(snapshot) == Some(false))
        .await;

    let game = FakeGame::start_on(
        game_address,
        vec![recorded_frame("On foot in the hangar, without a vehicle")],
        AfterFrames::Repeat,
    )
    .await;
    runtime
        .wait_for(|snapshot| snapshot.grpc.connection == GrpcConnection::Connected)
        .await;

    drop(game);
    runtime
        .wait_for(|snapshot| is_cycle_attempt_next(snapshot) == Some(true))
        .await;
    runtime.handle.quit().await;
}

/// Sends `RuntimeCommand::SetGrpcServer`, and waits for its result
async fn set_grpc_server(
    runtime: &mut TestRuntime,
    request_number: u64,
    environment_folder: &Path,
    is_on: bool,
) -> (UserConfigurationWrite, RuntimeSnapshot) {
    let request_id = UserConfigurationRequestId(request_number);
    runtime.send(RuntimeCommand::SetGrpcServer {
        request_id,
        environment_folder: environment_folder.to_path_buf(),
        is_on,
    });
    let snapshot = runtime
        .wait_for(|snapshot| {
            snapshot
                .grpc
                .user_configuration_write
                .is_some_and(|result| result.request_id == request_id)
        })
        .await;
    let write = snapshot
        .grpc
        .user_configuration_write
        .expect("the result")
        .write;
    (write, snapshot)
}

/// The names of the backup copies of `USER.cfg` in the environment folder
fn backup_copies(environment_folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(environment_folder)
        .expect("the folder")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with("USER.cfg.") && name.ends_with(".bak"))
        .collect();
    names.sort();
    names
}

/// "Telemetrie aktivieren" and "Telemetrie deaktivieren" change `USER.cfg`
/// of the environment folder, keep a copy of the previous file, and give
/// the result of each request with its id
#[tokio::test]
async fn set_grpc_server_turns_the_lines_of_user_cfg_on_and_off() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    // The connector takes LIVE, the only folder with `Game.log`. The test
    // changes only the other folders, because a written file has the port
    // of a game that can run on this computer.
    computer.write_build_manifest("TECH-PREVIEW", "13300000");
    let mut runtime = computer.spawn_runtime(&relay);
    let snapshot = runtime
        .wait_for(|snapshot| environment_names(snapshot) == ["LIVE", "TECH-PREVIEW"])
        .await;
    let tech_preview = environment(&snapshot, "TECH-PREVIEW");
    assert_eq!(
        tech_preview.user_configuration,
        UserConfigurationState::Missing
    );
    assert!(!tech_preview.is_connected);
    assert_eq!(snapshot.grpc.user_configuration_write, None);

    let (write, snapshot) = set_grpc_server(&mut runtime, 1, &tech_preview.folder, true).await;
    assert_eq!(write, UserConfigurationWrite::Done);
    assert_eq!(
        environment(&snapshot, "TECH-PREVIEW").user_configuration,
        UserConfigurationState::Read(COMPLETE_SERVER_LINES)
    );
    assert!(backup_copies(&tech_preview.folder).is_empty());

    // A new environment folder with the port of the owner. The check finds
    // it when the owner opens the tab.
    let previous_file = "g_language = english\r\ngrpc.client.server.port = 2943\r\n";
    computer.write_build_manifest("PTU", "13248297");
    computer.write_file_of_environment("PTU", "USER.cfg", previous_file);
    runtime.send(RuntimeCommand::CheckUserConfigurations);
    let snapshot = runtime
        .wait_for(|snapshot| environment_names(snapshot) == ["LIVE", "PTU", "TECH-PREVIEW"])
        .await;
    let ptu_folder = environment(&snapshot, "PTU").folder.clone();
    assert_eq!(
        environment(&snapshot, "PTU").user_configuration,
        UserConfigurationState::Read(GrpcServerLines {
            server_enabled: SwitchLine::Missing,
            port: PortLine::Valid(2943),
            telemetry_enabled: SwitchLine::Missing,
        })
    );

    let (write, snapshot) = set_grpc_server(&mut runtime, 2, &ptu_folder, true).await;
    assert_eq!(write, UserConfigurationWrite::Done);
    let turned_on = GrpcServerLines {
        port: PortLine::Valid(2943),
        ..COMPLETE_SERVER_LINES
    };
    assert_eq!(
        environment(&snapshot, "PTU").user_configuration,
        UserConfigurationState::Read(turned_on)
    );
    let backups = backup_copies(&ptu_folder);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(ptu_folder.join(&backups[0])).expect("the backup copy"),
        previous_file
    );

    // The port and the other lines stay
    let (write, snapshot) = set_grpc_server(&mut runtime, 3, &ptu_folder, false).await;
    assert_eq!(write, UserConfigurationWrite::Done);
    assert_eq!(
        environment(&snapshot, "PTU").user_configuration,
        UserConfigurationState::Read(GrpcServerLines {
            server_enabled: SwitchLine::Off,
            telemetry_enabled: SwitchLine::Off,
            ..turned_on
        })
    );
    assert_eq!(
        fs::read_to_string(ptu_folder.join("USER.cfg")).expect("the file"),
        "g_language = english\r\ngrpc.client.server.port = 2943\r\ngrpc.client.server.enabled=false\r\nserver.game.telemetry.enabled=false\r\n"
    );
    assert_eq!(backup_copies(&ptu_folder).len(), 2);

    // A folder that is not an environment folder of the check
    let other_folder = computer.other_installation_folder().join("LIVE");
    fs::create_dir_all(&other_folder).expect("a folder");
    let (write, _) = set_grpc_server(&mut runtime, 4, &other_folder, true).await;
    assert_eq!(write, UserConfigurationWrite::Failed);
    assert!(!other_folder.join("USER.cfg").exists());
    runtime.handle.quit().await;
}

/// A write that fails keeps the previous `USER.cfg` and its backup copy. The
/// program does not change a file that it cannot read safely.
#[tokio::test]
async fn a_failed_write_keeps_user_cfg_and_its_backup_copy() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    // Only folders without `Game.log`: the connector takes LIVE (see
    // `set_grpc_server_turns_the_lines_of_user_cfg_on_and_off`)
    let previous_file = "g_language = english\r\n";
    computer.write_build_manifest("HOTFIX", "13300002");
    computer.write_file_of_environment("HOTFIX", "USER.cfg", previous_file);
    let hotfix_folder = computer.environment_folder("HOTFIX");
    // A folder with the name of the temporary file of the atomic write
    fs::create_dir(hotfix_folder.join("USER.cfg.tmp")).expect("a folder");
    // A line in the style of the console of the game
    let console_file = "grpc.client.server.port 2943\r\n";
    computer.write_build_manifest("PTU", "13248297");
    computer.write_file_of_environment("PTU", "USER.cfg", console_file);
    let ptu_folder = computer.environment_folder("PTU");

    let mut runtime = computer.spawn_runtime(&relay);
    runtime
        .wait_for(|snapshot| environment_names(snapshot) == ["HOTFIX", "LIVE", "PTU"])
        .await;
    let (write, snapshot) = set_grpc_server(&mut runtime, 1, &hotfix_folder, true).await;
    assert_eq!(write, UserConfigurationWrite::Failed);
    assert_eq!(
        environment(&snapshot, "HOTFIX").user_configuration,
        UserConfigurationState::Read(GrpcServerLines {
            server_enabled: SwitchLine::Missing,
            port: PortLine::Missing,
            telemetry_enabled: SwitchLine::Missing,
        })
    );
    assert_eq!(
        fs::read_to_string(hotfix_folder.join("USER.cfg")).expect("the file"),
        previous_file
    );
    let backups = backup_copies(&hotfix_folder);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(hotfix_folder.join(&backups[0])).expect("the backup copy"),
        previous_file
    );

    assert_eq!(
        environment(&snapshot, "PTU").user_configuration,
        UserConfigurationState::NotReadable
    );
    let (write, _) = set_grpc_server(&mut runtime, 2, &ptu_folder, true).await;
    assert_eq!(write, UserConfigurationWrite::NotChangeable);
    assert_eq!(
        fs::read_to_string(ptu_folder.join("USER.cfg")).expect("the file"),
        console_file
    );
    assert!(backup_copies(&ptu_folder).is_empty());
    runtime.handle.quit().await;
}
