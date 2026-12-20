//! The shared definitions of SAM in `shared/definitions/`: the close codes,
//! the rules to connect again, the catalog, the limits of the frames
//! of the gRPC connector, the limits of the action requests and the limits
//! of the relay service.
//!
//! The loader ignores values that this program does not know, for example a
//! new runtime kind or a new capability: a runtime of an older release does
//! not use them. It also ignores the names of the game actions
//! (`game_actions` of the catalog): the list belongs to SAM, and the game
//! refuses a name that it does not know. A test makes sure that the enums of
//! this module agree with the copy of the definitions.

use serde::Deserialize;

use super::enums::{CapabilityId, ConnectorId, ProtocolEnum, RelayCloseReason};

const PROTOCOL_FILE: &str = "protocol.json";
const CATALOG_FILE: &str = "catalog.json";

const PROTOCOL_JSON: &str = include_str!("../../../../shared/definitions/protocol.json");
const CATALOG_JSON: &str = include_str!("../../../../shared/definitions/catalog.json");

#[derive(Debug, thiserror::Error)]
pub enum DefinitionsError {
    #[error("the shared definition file {file} is not valid")]
    NotValid {
        file: &'static str,
        source: serde_json::Error,
    },
    #[error("the shared definitions have no {name} for {value}")]
    Missing {
        name: &'static str,
        value: &'static str,
    },
}

#[derive(Deserialize)]
struct ProtocolFile {
    close_reasons: Vec<CloseReasonEntry>,
    reconnect_after_close_without_reason: bool,
}

#[derive(Deserialize)]
struct CloseReasonEntry {
    reason: String,
    close_code: u16,
    reconnect: bool,
}

#[derive(Deserialize)]
struct CatalogFile {
    capabilities: Vec<CapabilityEntry>,
    connectors: Vec<ConnectorEntry>,
    relay_limits: RelayLimits,
    desktop_companion_url_scheme: String,
    desktop_companion_open_url: String,
}

#[derive(Deserialize)]
struct CapabilityEntry {
    id: String,
    version: u32,
    #[serde(flatten)]
    kind: CapabilityKindEntry,
}

/// The fields of each kind that this program reads. A kind that this
/// program does not know gives no values.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CapabilityKindEntry {
    Feed(FeedLimits),
    State(StateEntry),
    Action(ActionLimits),
    #[serde(other)]
    Other,
}

/// The relay service derives the values of the states from the frames of
/// the gRPC connector. The program reads only the stale time.
#[derive(Deserialize)]
struct StateEntry {
    stale_after_milliseconds: u64,
}

/// The limits of the frames are only in the entry of the gRPC connector
#[derive(Deserialize)]
struct ConnectorEntry {
    id: String,
    version: u32,
    capability_ids: Vec<String>,
    minimum_upload_interval_milliseconds: Option<u64>,
    history_block_milliseconds: Option<u64>,
    maximum_frames_per_live_message: Option<usize>,
    maximum_frame_bytes: Option<usize>,
    maximum_frames_per_block: Option<usize>,
    maximum_block_bytes: Option<usize>,
    unchanged_interval_milliseconds: Option<u64>,
    buffer_milliseconds: Option<u64>,
}

/// The values of `catalog.json` for one capability that each kind has
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityDefinition {
    pub id: CapabilityId,
    /// The current version. A released version does not change.
    pub version: u32,
}

/// The limits of the kind "feed". `log_entries` is the only feed capability.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FeedLimits {
    /// A runtime sends a maximum of one batch in this interval, with a burst
    /// of `RelayLimits::upload_burst_batches`
    pub minimum_upload_interval_milliseconds: u64,
    pub maximum_entries_per_batch: usize,
    /// In UTF-16 code units
    pub maximum_raw_line_length: usize,
}

/// The limits of the kind "action". `game_actions` is the only action
/// capability.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ActionLimits {
    /// The maximum of `time_to_live_milliseconds` of an `action_request`
    pub time_to_live_milliseconds: u32,
    /// The maximum of `hold_milliseconds` of an `action_request`
    pub maximum_hold_milliseconds: u32,
}

/// The limits of the two lanes of the gRPC connector: the blocks of the
/// history lane (`grpc_frame_block`) and the messages of the live lane
/// (`grpc_live_frames`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcFrameLimits {
    /// The relay service accepts a maximum of one block in this interval,
    /// with a burst of `RelayLimits::upload_burst_batches`
    pub minimum_upload_interval_milliseconds: u64,
    /// The length of a block
    pub history_block_milliseconds: u64,
    /// When more frames wait, the newest frames go up
    pub maximum_frames_per_live_message: usize,
    pub maximum_frame_bytes: usize,
    pub maximum_frames_per_block: usize,
    /// The bytes of the compressed frames of one message, in both lanes
    pub maximum_block_bytes: usize,
    /// The time between two blocks while the game sends only the same frame
    pub unchanged_interval_milliseconds: u64,
    /// The age of the oldest frame that waits for a connection
    pub buffer_milliseconds: u64,
    /// The shortest stale time of the states of the connector. The relay
    /// service sees a longer pause between two frames as a gap.
    pub stale_after_milliseconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorDefinition {
    pub id: ConnectorId,
    pub version: u32,
    /// The capabilities that the connector supplies, without the
    /// capabilities that this program does not know
    pub capability_ids: Vec<CapabilityId>,
}

/// The limits of the relay service that this program obeys, from
/// `RELAY_LIMITS` of `catalog.ts`
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RelayLimits {
    pub maximum_message_bytes: usize,
    pub connection_token_lifetime_milliseconds: u64,
    pub token_renewal_interval_milliseconds: u64,
    pub token_renewal_grace_milliseconds: u64,
    pub handshake_timeout_milliseconds: u64,
    pub heartbeat_interval_milliseconds: u64,
    pub upload_burst_batches: u32,
    pub maximum_feed_entry_keys_per_page: usize,
    pub maximum_feed_entry_key_pages_per_check: u32,
    pub feed_entry_key_request_interval_milliseconds: u64,
    pub feed_entry_key_request_burst_size: u32,
}

/// The shared definitions. `load()` makes sure that each value of the enums
/// of this module has its definition, thus the getters cannot fail.
#[derive(Clone, Debug)]
pub struct SharedDefinitions {
    close_codes: [u16; RelayCloseReason::ALL.len()],
    reconnect_after_close: [bool; RelayCloseReason::ALL.len()],
    reconnect_after_close_without_reason: bool,
    capabilities: [CapabilityDefinition; CapabilityId::ALL.len()],
    log_entries_limits: FeedLimits,
    grpc_frame_limits: GrpcFrameLimits,
    connectors: [ConnectorDefinition; ConnectorId::ALL.len()],
    relay_limits: RelayLimits,
    desktop_companion_url_scheme: String,
    desktop_companion_open_url: String,
    game_action_limits: ActionLimits,
}

fn parse_file<File: for<'de> Deserialize<'de>>(
    file: &'static str,
    json: &str,
) -> Result<File, DefinitionsError> {
    serde_json::from_str(json).map_err(|source| DefinitionsError::NotValid { file, source })
}

/// The value of each variant of the enum, in the order of `ALL`. Entries
/// with a key that the enum does not have stay out.
fn collect_by_variant<Key: ProtocolEnum, Value: Clone, const COUNT: usize>(
    entries: impl IntoIterator<Item = (String, Value)>,
    name: &'static str,
) -> Result<[Value; COUNT], DefinitionsError> {
    let known_entries: Vec<(Key, Value)> = entries
        .into_iter()
        .filter_map(|(key, value)| Some((Key::from_protocol_value(&key)?, value)))
        .collect();

    let values = Key::ALL
        .iter()
        .map(|variant| {
            known_entries
                .iter()
                .find(|(key, _)| key == variant)
                .map(|(_, value)| value.clone())
                .ok_or(DefinitionsError::Missing {
                    name,
                    value: variant.as_str(),
                })
        })
        .collect::<Result<Vec<Value>, DefinitionsError>>()?;

    <[Value; COUNT]>::try_from(values).map_err(|_| DefinitionsError::Missing {
        name,
        value: "all values",
    })
}

/// The limits of the entry of the gRPC connector, and the shortest stale
/// time of its states
fn read_grpc_frame_limits(catalog: &CatalogFile) -> Result<GrpcFrameLimits, DefinitionsError> {
    let missing = |name| DefinitionsError::Missing {
        name,
        value: ConnectorId::Grpc.as_str(),
    };
    let connector = catalog
        .connectors
        .iter()
        .find(|entry| entry.id == ConnectorId::Grpc.as_str())
        .ok_or(missing("connector"))?;
    let stale_after_milliseconds = catalog
        .capabilities
        .iter()
        .filter(|entry| connector.capability_ids.contains(&entry.id))
        .filter_map(|entry| match &entry.kind {
            CapabilityKindEntry::State(state) => Some(state.stale_after_milliseconds),
            CapabilityKindEntry::Feed(_)
            | CapabilityKindEntry::Action(_)
            | CapabilityKindEntry::Other => None,
        })
        .min()
        .ok_or(missing("state capability"))?;

    Ok(GrpcFrameLimits {
        minimum_upload_interval_milliseconds: connector
            .minimum_upload_interval_milliseconds
            .ok_or(missing("minimum upload interval"))?,
        history_block_milliseconds: connector
            .history_block_milliseconds
            .ok_or(missing("length of a history block"))?,
        maximum_frames_per_live_message: connector
            .maximum_frames_per_live_message
            .ok_or(missing("maximum of frames in a live message"))?,
        maximum_frame_bytes: connector
            .maximum_frame_bytes
            .ok_or(missing("maximum of bytes in a frame"))?,
        maximum_frames_per_block: connector
            .maximum_frames_per_block
            .ok_or(missing("maximum of frames in a block"))?,
        maximum_block_bytes: connector
            .maximum_block_bytes
            .ok_or(missing("maximum of bytes in a block"))?,
        unchanged_interval_milliseconds: connector
            .unchanged_interval_milliseconds
            .ok_or(missing("interval of an unchanged game"))?,
        buffer_milliseconds: connector
            .buffer_milliseconds
            .ok_or(missing("time of the buffer"))?,
        stale_after_milliseconds,
    })
}

impl SharedDefinitions {
    /// Reads the copy of the shared definitions that is compiled into the
    /// program
    pub fn load() -> Result<Self, DefinitionsError> {
        let protocol: ProtocolFile = parse_file(PROTOCOL_FILE, PROTOCOL_JSON)?;
        let catalog: CatalogFile = parse_file(CATALOG_FILE, CATALOG_JSON)?;

        let close_codes = collect_by_variant::<RelayCloseReason, _, { RelayCloseReason::ALL.len() }>(
            protocol
                .close_reasons
                .iter()
                .map(|entry| (entry.reason.clone(), entry.close_code)),
            "close code",
        )?;
        let reconnect_after_close =
            collect_by_variant::<RelayCloseReason, _, { RelayCloseReason::ALL.len() }>(
                protocol
                    .close_reasons
                    .iter()
                    .map(|entry| (entry.reason.clone(), entry.reconnect)),
                "reconnect rule",
            )?;
        let capabilities = collect_by_variant::<CapabilityId, _, { CapabilityId::ALL.len() }>(
            catalog.capabilities.iter().filter_map(|entry| {
                let id = CapabilityId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id.clone(),
                    CapabilityDefinition {
                        id,
                        version: entry.version,
                    },
                ))
            }),
            "capability",
        )?;
        let log_entries_limits = catalog
            .capabilities
            .iter()
            .find_map(|entry| match &entry.kind {
                CapabilityKindEntry::Feed(limits)
                    if entry.id == CapabilityId::LogEntries.as_str() =>
                {
                    Some(limits.clone())
                }
                _ => None,
            })
            .ok_or(DefinitionsError::Missing {
                name: "feed capability",
                value: CapabilityId::LogEntries.as_str(),
            })?;
        let connectors = collect_by_variant::<ConnectorId, _, { ConnectorId::ALL.len() }>(
            catalog.connectors.iter().filter_map(|entry| {
                let id = ConnectorId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id.clone(),
                    ConnectorDefinition {
                        id,
                        version: entry.version,
                        capability_ids: entry
                            .capability_ids
                            .iter()
                            .filter_map(|id| CapabilityId::from_protocol_value(id))
                            .collect(),
                    },
                ))
            }),
            "connector",
        )?;
        let grpc_frame_limits = read_grpc_frame_limits(&catalog)?;
        let game_action_limits = catalog
            .capabilities
            .iter()
            .find_map(|entry| match &entry.kind {
                CapabilityKindEntry::Action(limits)
                    if entry.id == CapabilityId::GameActions.as_str() =>
                {
                    Some(limits.clone())
                }
                _ => None,
            })
            .ok_or(DefinitionsError::Missing {
                name: "action capability",
                value: CapabilityId::GameActions.as_str(),
            })?;

        Ok(Self {
            close_codes,
            reconnect_after_close,
            reconnect_after_close_without_reason: protocol.reconnect_after_close_without_reason,
            capabilities,
            log_entries_limits,
            grpc_frame_limits,
            connectors,
            relay_limits: catalog.relay_limits,
            desktop_companion_url_scheme: catalog.desktop_companion_url_scheme,
            desktop_companion_open_url: catalog.desktop_companion_open_url,
            game_action_limits,
        })
    }

    /// The WebSocket close code of the reason (4000 to 4999)
    pub fn close_code(&self, reason: RelayCloseReason) -> u16 {
        self.close_codes[reason.index()]
    }

    /// None for a code that the relay service does not send, for example 1006
    pub fn close_reason_of_code(&self, close_code: u16) -> Option<RelayCloseReason> {
        RelayCloseReason::ALL
            .iter()
            .copied()
            .find(|reason| self.close_code(*reason) == close_code)
    }

    /// Tells if a runtime connects again after a close. None is a close
    /// without a reason of the relay service, for example a lost network
    /// connection.
    pub fn should_reconnect_after_close(&self, reason: Option<RelayCloseReason>) -> bool {
        match reason {
            Some(reason) => self.reconnect_after_close[reason.index()],
            None => self.reconnect_after_close_without_reason,
        }
    }

    pub fn capability(&self, id: CapabilityId) -> &CapabilityDefinition {
        &self.capabilities[id.index()]
    }

    /// The limits of `log_entries`, the only feed capability
    pub fn log_entries_limits(&self) -> &FeedLimits {
        &self.log_entries_limits
    }

    pub fn grpc_frame_limits(&self) -> &GrpcFrameLimits {
        &self.grpc_frame_limits
    }

    pub fn connector(&self, id: ConnectorId) -> &ConnectorDefinition {
        &self.connectors[id.index()]
    }

    pub fn relay_limits(&self) -> &RelayLimits {
        &self.relay_limits
    }

    /// The URL scheme that opens the desktop companion (decision 37)
    pub fn desktop_companion_url_scheme(&self) -> &str {
        &self.desktop_companion_url_scheme
    }

    /// The only URL of the scheme that the desktop companion accepts. It
    /// only shows the window.
    pub fn desktop_companion_open_url(&self) -> &str {
        &self.desktop_companion_open_url
    }

    /// The limits of an `action_request` of `game_actions`
    pub fn game_action_limits(&self) -> &ActionLimits {
        &self.game_action_limits
    }
}
