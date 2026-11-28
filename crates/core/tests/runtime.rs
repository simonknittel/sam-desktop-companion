//! The runtime against a fake relay service and log files in a temporary
//! installation folder: the rules of decision 27 from the read of
//! `Game.log` to the upload

// Always true for an integration test. Clippy then accepts `expect()` also
// in the helper functions (see `clippy.toml`).
#![cfg(test)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, Local, SecondsFormat, TimeDelta, Utc};
use companion_core::channel::{
    ChannelStatus, ConnectionTokenError, ConnectionTokenGrant, ConnectionTokenSource, RelayUrl,
};
use companion_core::log_file::{EntryWindow, LogFileRules, create_log_entry_hash};
use companion_core::protocol::{
    AcknowledgementContent, CloseReasonContent, ConnectionToken, DownMessage, DownMessageBody,
    FeedEntryKey, FeedEntryKeysContent, FeedEntryKeysRequestContent, IsoDateTime, LogEntry,
    RelayCloseReason, RuntimeId, RuntimeVersion, SharedDefinitions, UpMessage, UpMessageBody,
    WelcomeContent, parse_up_message,
};
use companion_core::runtime::{
    InstallationFolderState, OlderEntriesState, RuntimeCommand, RuntimeConfiguration,
    RuntimeHandle, RuntimeSnapshot, RuntimeStatus, RuntimeTimings,
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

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
    LazyLock::new(|| LogFileRules::load().expect("the rules load"));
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

fn is_type_on(snapshot: &RuntimeSnapshot, entry_type: &str) -> bool {
    snapshot
        .log_entry_types
        .iter()
        .flat_map(|category| &category.types)
        .any(|rule| rule.entry_type == entry_type && rule.is_on)
}

#[derive(Clone, Debug, Default)]
struct RelayRecord {
    /// The entries of all `feed_entries` messages, also of the messages
    /// without an `ack`
    received: Vec<LogEntry>,
    /// The entries that the relay service has: the time and the raw line by
    /// the key
    stored: BTreeMap<String, (String, String)>,
    key_requests: Vec<FeedEntryKeysRequestContent>,
    is_program_turned_off: bool,
    /// The relay service records the entries, but sends no `ack` and does
    /// not keep them
    is_holding_acks: bool,
    /// The relay service closes its connections with a restart and refuses
    /// new connections
    is_down: bool,
}

impl RelayRecord {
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

    fn store(&mut self, entry: &LogEntry) -> bool {
        self.stored
            .insert(
                key_of(&entry.entry_type, &entry.raw_line),
                (entry.event_at.as_str().to_owned(), entry.raw_line.clone()),
            )
            .is_none()
    }

    /// The keys of the window in ascending order, after the cursor
    fn find_key_page(
        &self,
        request: &FeedEntryKeysRequestContent,
    ) -> (Vec<FeedEntryKey>, Option<FeedEntryKey>) {
        let parse = |iso_date: &str| {
            DateTime::parse_from_rfc3339(iso_date)
                .expect("a valid time")
                .with_timezone(&Utc)
        };
        let mut keys = self
            .stored
            .iter()
            .filter(|(key, (event_at, _))| {
                let event_at = parse(event_at);
                request
                    .start
                    .as_ref()
                    .is_none_or(|start| event_at >= parse(start.as_str()))
                    && request
                        .end
                        .as_ref()
                        .is_none_or(|end| event_at < parse(end.as_str()))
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

struct FakeTokenSource {
    relay_url: RelayUrl,
}

impl ConnectionTokenSource for FakeTokenSource {
    async fn request_connection_token(&self) -> Result<ConnectionTokenGrant, ConnectionTokenError> {
        Ok(ConnectionTokenGrant {
            token: ConnectionToken::parse("token").expect("a valid token"),
            relay_url: self.relay_url.clone(),
        })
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

async fn send(socket: &mut WebSocketStream<TcpStream>, body: DownMessageBody) {
    let message = DownMessage::new(body, DEFINITIONS.protocol_version());
    let text = serde_json::to_string(&message).expect("the message serializes");
    // The runtime can close the connection first
    let _ = socket.send(Message::text(text)).await;
}

/// Like the relay service: the `close` message, then the close code
async fn close(socket: &mut WebSocketStream<TcpStream>, reason: RelayCloseReason) {
    send(
        socket,
        DownMessageBody::Close(CloseReasonContent { reason }),
    )
    .await;
    let frame = CloseFrame {
        code: DEFINITIONS.close_code(reason).into(),
        reason: "".into(),
    };
    let _ = socket.close(Some(frame)).await;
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
                close(&mut socket, RelayCloseReason::ProgramTurnedOff).await;
                return;
            }
            () = wait_for_down(&mut down) => {
                close(&mut socket, RelayCloseReason::RelayServiceRestart).await;
                return;
            }
        };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(_)) => continue,
            None | Some(Err(_)) => return,
        };
        let message =
            parse_up_message(text.as_str(), &DEFINITIONS).expect("a valid message of the runtime");
        if let Some(body) = answer(&record, message) {
            send(&mut socket, body).await;
        }
    }
}

fn answer(record: &watch::Sender<RelayRecord>, message: UpMessage) -> Option<DownMessageBody> {
    let message_id = message.id;
    match message.body {
        UpMessageBody::Hello(_) => Some(DownMessageBody::Welcome(WelcomeContent {})),
        UpMessageBody::Announce(_)
        | UpMessageBody::Heartbeat(_)
        | UpMessageBody::TokenRenewal(_) => Some(DownMessageBody::Acknowledgement(
            AcknowledgementContent::Accepted {
                message_id,
                new_entry_count: None,
            },
        )),
        UpMessageBody::FeedEntries(content) => {
            let mut new_entry_count = None;
            record.send_modify(|record| {
                record.received.extend(content.entries.iter().cloned());
                if !record.is_holding_acks {
                    let stored_count = content
                        .entries
                        .iter()
                        .filter(|entry| record.store(entry))
                        .count();
                    new_entry_count = Some(u32::try_from(stored_count).expect("a small count"));
                }
            });
            new_entry_count.map(|new_entry_count| {
                DownMessageBody::Acknowledgement(AcknowledgementContent::Accepted {
                    message_id,
                    new_entry_count: Some(new_entry_count),
                })
            })
        }
        UpMessageBody::FeedEntryKeysRequest(content) => {
            let mut page = None;
            record.send_modify(|record| {
                page = Some(record.find_key_page(&content));
                record.key_requests.push(content);
            });
            page.map(|(keys, next_page_cursor)| {
                DownMessageBody::FeedEntryKeys(FeedEntryKeysContent {
                    message_id,
                    keys,
                    next_page_cursor,
                })
            })
        }
    }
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

    fn environment_folder(&self, environment: &str) -> PathBuf {
        self.installation_folder().join(environment)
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

    /// Also makes the environment folder
    fn write_line_of_environment(&self, environment: &str, line: &str) {
        let environment_folder = self.environment_folder(environment);
        fs::create_dir_all(&environment_folder).expect("an environment folder");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(environment_folder.join("Game.log"))
            .expect("Game.log opens");
        file.write_all(format!("{line}\r\n").as_bytes())
            .expect("the line is written");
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
        let mut timings = RuntimeTimings::new(DEFINITIONS.relay_limits());
        timings.read_interval = READ_INTERVAL;
        timings.channel.key_page_timeout = Duration::from_secs(5);
        timings.channel.first_reconnect_delay = Duration::from_millis(100);
        timings.channel.maximum_reconnect_delay = Duration::from_millis(200);

        let handle = RuntimeHandle::spawn(
            RuntimeConfiguration {
                settings_folder: self.root.join("settings"),
                citizen_id: CITIZEN_ID.to_owned(),
                runtime_id: RuntimeId::parse(RUNTIME_ID).expect("a valid runtime id"),
                runtime_version: RuntimeVersion::parse("1.0.0").expect("a valid version"),
                installation_folder: Some(self.installation_folder()),
                timings: Some(timings),
            },
            FakeTokenSource {
                relay_url: relay.relay_url.clone(),
            },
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

    /// Turns the types on, starts, and waits for the live read with the
    /// `welcome`
    async fn start(&mut self, entry_types: &[&str]) {
        if !entry_types.is_empty() {
            self.send(RuntimeCommand::SetLogEntryTypes {
                entry_types: entry_types
                    .iter()
                    .map(|&entry_type| entry_type.to_owned())
                    .collect(),
                is_on: true,
            });
        }
        self.send(RuntimeCommand::Start);
        self.wait_for(|snapshot| {
            snapshot.status == RuntimeStatus::Reading
                && snapshot.channel.status == ChannelStatus::Connected
        })
        .await;
    }
}

#[tokio::test]
async fn the_live_entries_of_a_type_that_is_off_never_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["joinPu"]).await;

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
    assert_eq!(runtime.snapshot.borrow().uploads.entry_count, 1);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn the_live_entries_of_all_environment_folders_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    computer.start_session("PTU");
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["joinPu"]).await;

    computer.write_line(&join_line(Utc::now(), 1101));
    computer.write_line_of_environment("PTU", &join_line(Utc::now(), 1102));
    relay
        .wait_for(|record| record.has("port[1101]") && record.has("port[1102]"))
        .await;

    let installation_folder = runtime.snapshot.borrow().installation_folder.clone();
    assert_eq!(
        installation_folder,
        InstallationFolderState::Readable {
            path: computer.installation_folder(),
            environment_folders: vec![
                computer.environment_folder("LIVE"),
                computer.environment_folder("PTU")
            ],
            log_file_count: 2,
        }
    );

    // Each entry has the values of the header of its own file. The game
    // environment is the name of the folder, not its path.
    let record = relay.record();
    for (port, environment) in [(1101, "LIVE"), (1102, "PTU")] {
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
    first_run.start(&["joinPu"]).await;

    computer.write_line(&join_line(Utc::now(), 2002));
    relay.wait_for(|record| record.has("port[2002]")).await;
    first_run.handle.quit().await;

    // The game writes while the program restarts, for example for an update
    computer.write_line(&join_line(Utc::now(), 2003));
    let mut second_run = computer.spawn_runtime(&relay);
    second_run.start(&[]).await;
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
    runtime.start(&["joinPu"]).await;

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
async fn a_different_folder_reads_live_from_its_selection() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["joinPu"]).await;

    // The game writes into a different installation before its selection
    let other_installation = computer.root.join("Other").join("StarCitizen");
    let other_live_log = other_installation.join("LIVE").join("Game.log");
    fs::create_dir_all(other_live_log.parent().expect("an environment folder"))
        .expect("an environment folder");
    let write_other_line = |line: &str| {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&other_live_log)
            .expect("Game.log opens");
        file.write_all(format!("{line}\r\n").as_bytes())
            .expect("the line is written");
    };
    write_other_line(&format!(
        "<{}> Log started",
        to_iso_date(Utc::now() - TimeDelta::hours(1))
    ));
    write_other_line(&join_line(Utc::now(), 2201));
    tokio::time::sleep(Duration::from_millis(10)).await;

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
    write_other_line(&join_line(Utc::now(), 2202));
    relay.wait_for(|record| record.has("port[2202]")).await;
    tokio::time::sleep(SETTLE_TIME).await;

    assert_eq!(relay.record().received_count("port[2201]"), 0);
    runtime.handle.quit().await;
}

#[tokio::test]
async fn the_entries_of_the_time_of_a_switch_never_go_up() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["joinPu"]).await;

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
async fn the_entries_in_the_channel_at_a_stop_never_go_up_after_a_new_start() {
    let relay = FakeRelay::start().await;
    let computer = TestComputer::new();
    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["joinPu"]).await;

    // The relay service gets the line, but the stop comes before its `ack`
    relay.change(|record| record.is_holding_acks = true);
    computer.write_line(&join_line(Utc::now(), 3101));
    relay
        .wait_for(|record| record.received_count("port[3101]") == 1)
        .await;
    runtime.send(RuntimeCommand::Stop);
    runtime
        .wait_for(|snapshot| {
            snapshot.status == RuntimeStatus::Stopped
                && snapshot.channel.status == ChannelStatus::Idle
        })
        .await;
    assert_eq!(runtime.snapshot.borrow().channel.queued_entry_count, 0);

    relay.change(|record| record.is_holding_acks = false);
    runtime.start(&[]).await;
    computer.write_line(&join_line(Utc::now(), 3102));
    relay.wait_for(|record| record.has("port[3102]")).await;
    tokio::time::sleep(SETTLE_TIME).await;

    let record = relay.record();
    assert_eq!(record.received_count("port[3101]"), 1);
    assert!(!record.has("port[3101]"));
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
            (to_iso_date(line_at(1)), shared_line.clone()),
        );
    });

    let mut runtime = computer.spawn_runtime(&relay);
    runtime.start(&["fineNotification"]).await;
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
        key_request.and_then(|request| request.end),
        Some(
            IsoDateTime::parse(&to_iso_date(line_at(3) + TimeDelta::milliseconds(1)))
                .expect("a valid time")
        )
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
    runtime.start(&["fineNotification"]).await;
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
