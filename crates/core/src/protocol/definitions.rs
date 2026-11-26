//! The shared definitions of SAM in `shared/definitions/`: the protocol
//! versions, the close codes, the rules to connect again, the catalog and the
//! limits of the relay service.
//!
//! The loader ignores values that this program does not know, for example a
//! new runtime kind or a new capability: a runtime of an older release does
//! not use them. A test makes sure that the enums of this module agree with
//! the copy of the definitions.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::enums::{
    CapabilityId, ConnectorId, DownMessageType, ProtocolEnum, RelayCloseReason, RuntimeKind,
    UpMessageType,
};

const PROTOCOL_FILE: &str = "protocol.json";
const CATALOG_FILE: &str = "catalog.json";
const LOG_ENTRY_PATTERNS_FILE: &str = "log-entry-patterns.json";

const PROTOCOL_JSON: &str = include_str!("../../../../shared/definitions/protocol.json");
const CATALOG_JSON: &str = include_str!("../../../../shared/definitions/catalog.json");
const LOG_ENTRY_PATTERNS_JSON: &str =
    include_str!("../../../../shared/definitions/log-entry-patterns.json");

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
    protocol_version: u32,
    minimum_protocol_version: u32,
    close_reasons: Vec<CloseReasonEntry>,
    reconnect_after_close_without_reason: bool,
    up_message_protocol_versions: BTreeMap<String, u32>,
    down_message_protocol_versions: BTreeMap<String, u32>,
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
    runtime_kinds: Vec<String>,
    relay_limits: RelayLimits,
    desktop_companion_url_scheme: String,
    desktop_companion_open_url: String,
}

#[derive(Deserialize)]
struct CapabilityEntry {
    id: String,
    version: u32,
    minimum_upload_interval_milliseconds: u64,
    maximum_entries_per_batch: usize,
    maximum_raw_line_length: usize,
}

#[derive(Deserialize)]
struct ConnectorEntry {
    id: String,
    version: u32,
}

#[derive(Deserialize)]
struct LogEntryPatternsFile {
    patterns: Vec<LogEntryPatternEntry>,
}

#[derive(Deserialize)]
struct LogEntryPatternEntry {
    #[serde(rename = "type")]
    entry_type: String,
}

/// The values of `catalog.json` for one capability
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityDefinition {
    pub id: CapabilityId,
    /// The current version. A released version does not change.
    pub version: u32,
    /// A runtime sends a maximum of one batch of the capability in this
    /// interval, with a burst of `RelayLimits::upload_burst_batches`
    pub minimum_upload_interval_milliseconds: u64,
    pub maximum_entries_per_batch: usize,
    /// In UTF-16 code units
    pub maximum_raw_line_length: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorDefinition {
    pub id: ConnectorId,
    pub version: u32,
}

/// `RELAY_LIMITS` of `catalog.ts`: the limits of the relay service, which the
/// runtimes also obey
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RelayLimits {
    pub maximum_message_bytes: usize,
    pub maximum_runtimes_per_owner: u32,
    pub connection_token_lifetime_milliseconds: u64,
    pub token_renewal_interval_milliseconds: u64,
    pub token_renewal_grace_milliseconds: u64,
    pub handshake_timeout_milliseconds: u64,
    pub heartbeat_interval_milliseconds: u64,
    pub presence_lease_milliseconds: u64,
    pub upload_burst_batches: u32,
    pub maximum_feed_entry_keys_per_page: usize,
    pub feed_entry_key_request_interval_milliseconds: u64,
    pub feed_entry_key_request_burst_size: u32,
    pub maximum_errors_per_minute: u32,
}

/// The shared definitions. `load()` makes sure that each value of the enums
/// of this module has its definition, thus the getters cannot fail.
#[derive(Clone, Debug)]
pub struct SharedDefinitions {
    protocol_version: u32,
    minimum_protocol_version: u32,
    close_codes: [u16; RelayCloseReason::COUNT],
    reconnect_after_close: [bool; RelayCloseReason::COUNT],
    reconnect_after_close_without_reason: bool,
    up_message_protocol_versions: [u32; UpMessageType::COUNT],
    down_message_protocol_versions: [u32; DownMessageType::COUNT],
    capabilities: [CapabilityDefinition; CapabilityId::COUNT],
    connectors: [ConnectorDefinition; ConnectorId::COUNT],
    runtime_kinds: Vec<RuntimeKind>,
    relay_limits: RelayLimits,
    log_entry_types: BTreeSet<String>,
    desktop_companion_url_scheme: String,
    desktop_companion_open_url: String,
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

impl SharedDefinitions {
    /// Reads the copy of the shared definitions that is compiled into the
    /// program
    pub fn load() -> Result<Self, DefinitionsError> {
        let protocol: ProtocolFile = parse_file(PROTOCOL_FILE, PROTOCOL_JSON)?;
        let catalog: CatalogFile = parse_file(CATALOG_FILE, CATALOG_JSON)?;
        let patterns: LogEntryPatternsFile =
            parse_file(LOG_ENTRY_PATTERNS_FILE, LOG_ENTRY_PATTERNS_JSON)?;

        let close_codes = collect_by_variant::<RelayCloseReason, _, { RelayCloseReason::COUNT }>(
            protocol
                .close_reasons
                .iter()
                .map(|entry| (entry.reason.clone(), entry.close_code)),
            "close code",
        )?;
        let reconnect_after_close =
            collect_by_variant::<RelayCloseReason, _, { RelayCloseReason::COUNT }>(
                protocol
                    .close_reasons
                    .iter()
                    .map(|entry| (entry.reason.clone(), entry.reconnect)),
                "reconnect rule",
            )?;
        let up_message_protocol_versions =
            collect_by_variant::<UpMessageType, _, { UpMessageType::COUNT }>(
                protocol.up_message_protocol_versions,
                "protocol version",
            )?;
        let down_message_protocol_versions =
            collect_by_variant::<DownMessageType, _, { DownMessageType::COUNT }>(
                protocol.down_message_protocol_versions,
                "protocol version",
            )?;
        let capabilities = collect_by_variant::<CapabilityId, _, { CapabilityId::COUNT }>(
            catalog.capabilities.into_iter().filter_map(|entry| {
                let id = CapabilityId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id,
                    CapabilityDefinition {
                        id,
                        version: entry.version,
                        minimum_upload_interval_milliseconds: entry
                            .minimum_upload_interval_milliseconds,
                        maximum_entries_per_batch: entry.maximum_entries_per_batch,
                        maximum_raw_line_length: entry.maximum_raw_line_length,
                    },
                ))
            }),
            "capability",
        )?;
        let connectors = collect_by_variant::<ConnectorId, _, { ConnectorId::COUNT }>(
            catalog.connectors.into_iter().filter_map(|entry| {
                let id = ConnectorId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id,
                    ConnectorDefinition {
                        id,
                        version: entry.version,
                    },
                ))
            }),
            "connector",
        )?;

        Ok(Self {
            protocol_version: protocol.protocol_version,
            minimum_protocol_version: protocol.minimum_protocol_version,
            close_codes,
            reconnect_after_close,
            reconnect_after_close_without_reason: protocol.reconnect_after_close_without_reason,
            up_message_protocol_versions,
            down_message_protocol_versions,
            capabilities,
            connectors,
            runtime_kinds: catalog
                .runtime_kinds
                .iter()
                .filter_map(|kind| RuntimeKind::from_protocol_value(kind))
                .collect(),
            relay_limits: catalog.relay_limits,
            desktop_companion_url_scheme: catalog.desktop_companion_url_scheme,
            desktop_companion_open_url: catalog.desktop_companion_open_url,
            log_entry_types: patterns
                .patterns
                .into_iter()
                .map(|pattern| pattern.entry_type)
                .collect(),
        })
    }

    /// The newest protocol version that the relay service accepts
    pub fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    /// The relay service refuses a `hello` of an older version with
    /// `update_necessary`
    pub fn minimum_protocol_version(&self) -> u32 {
        self.minimum_protocol_version
    }

    pub fn accepts_protocol_version(&self, protocol_version: u32) -> bool {
        (self.minimum_protocol_version..=self.protocol_version).contains(&protocol_version)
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

    /// The protocol version that added the message type
    pub fn up_message_protocol_version(&self, message_type: UpMessageType) -> u32 {
        self.up_message_protocol_versions[message_type.index()]
    }

    /// The protocol version that added the message type
    pub fn down_message_protocol_version(&self, message_type: DownMessageType) -> u32 {
        self.down_message_protocol_versions[message_type.index()]
    }

    pub fn capability(&self, id: CapabilityId) -> &CapabilityDefinition {
        &self.capabilities[id.index()]
    }

    pub fn connector(&self, id: ConnectorId) -> &ConnectorDefinition {
        &self.connectors[id.index()]
    }

    /// The runtime kinds of the catalog that this program knows
    pub fn runtime_kinds(&self) -> &[RuntimeKind] {
        &self.runtime_kinds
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

    /// All types of the log entries, also the types of the old versions of
    /// the patterns
    pub fn log_entry_types(&self) -> impl Iterator<Item = &str> {
        self.log_entry_types.iter().map(String::as_str)
    }

    pub fn is_log_entry_type(&self, value: &str) -> bool {
        self.log_entry_types.contains(value)
    }
}
