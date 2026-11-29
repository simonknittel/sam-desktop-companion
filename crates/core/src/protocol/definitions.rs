//! The shared definitions of SAM in `shared/definitions/`: the close codes,
//! the rules to connect again, the catalog and the limits of the relay
//! service.
//!
//! The loader ignores values that this program does not know, for example a
//! new runtime kind or a new capability: a runtime of an older release does
//! not use them. A test makes sure that the enums of this module agree with
//! the copy of the definitions.

use serde::Deserialize;

use super::enums::{CapabilityId, ConnectorId, ProtocolEnum, RelayCloseReason, StateCapabilityId};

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
    minimum_upload_interval_milliseconds: u64,
    #[serde(flatten)]
    kind: CapabilityKindEntry,
}

/// The fields of each kind. A kind that this program does not know (for
/// example "action") gives no values.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CapabilityKindEntry {
    Feed(FeedLimits),
    State {
        maximum_upload_interval_milliseconds: u64,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ConnectorEntry {
    id: String,
    version: u32,
    capability_ids: Vec<String>,
}

/// The values of `catalog.json` for one capability that each kind has
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityDefinition {
    pub id: CapabilityId,
    /// The current version. A released version does not change.
    pub version: u32,
    /// A runtime sends a maximum of one batch (a feed) or one value (a
    /// state) of the capability in this interval, with a burst of
    /// `RelayLimits::upload_burst_batches`
    pub minimum_upload_interval_milliseconds: u64,
}

/// The limits of the kind "feed". `log_entries` is the only feed capability.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FeedLimits {
    pub maximum_entries_per_batch: usize,
    /// In UTF-16 code units
    pub maximum_raw_line_length: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorDefinition {
    pub id: ConnectorId,
    pub version: u32,
    /// The capabilities that the connector supplies, without the
    /// capabilities that this program does not know
    pub capability_ids: Vec<CapabilityId>,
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
    pub maximum_feed_entry_key_pages_per_check: u32,
    pub feed_entry_key_request_interval_milliseconds: u64,
    pub feed_entry_key_request_burst_size: u32,
    pub maximum_errors_per_minute: u32,
}

/// The shared definitions. `load()` makes sure that each value of the enums
/// of this module has its definition, thus the getters cannot fail.
#[derive(Clone, Debug)]
pub struct SharedDefinitions {
    close_codes: [u16; RelayCloseReason::COUNT],
    reconnect_after_close: [bool; RelayCloseReason::COUNT],
    reconnect_after_close_without_reason: bool,
    capabilities: [CapabilityDefinition; CapabilityId::COUNT],
    log_entries_limits: FeedLimits,
    /// `maximum_upload_interval_milliseconds` of each state capability
    maximum_state_upload_intervals: [u64; StateCapabilityId::COUNT],
    connectors: [ConnectorDefinition; ConnectorId::COUNT],
    relay_limits: RelayLimits,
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
        let capabilities = collect_by_variant::<CapabilityId, _, { CapabilityId::COUNT }>(
            catalog.capabilities.iter().filter_map(|entry| {
                let id = CapabilityId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id.clone(),
                    CapabilityDefinition {
                        id,
                        version: entry.version,
                        minimum_upload_interval_milliseconds: entry
                            .minimum_upload_interval_milliseconds,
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
        let maximum_state_upload_intervals =
            collect_by_variant::<StateCapabilityId, _, { StateCapabilityId::COUNT }>(
                catalog
                    .capabilities
                    .iter()
                    .filter_map(|entry| match entry.kind {
                        CapabilityKindEntry::State {
                            maximum_upload_interval_milliseconds,
                        } => Some((entry.id.clone(), maximum_upload_interval_milliseconds)),
                        CapabilityKindEntry::Feed(_) | CapabilityKindEntry::Other => None,
                    }),
                "state capability",
            )?;
        let connectors = collect_by_variant::<ConnectorId, _, { ConnectorId::COUNT }>(
            catalog.connectors.into_iter().filter_map(|entry| {
                let id = ConnectorId::from_protocol_value(&entry.id)?;
                Some((
                    entry.id,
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

        Ok(Self {
            close_codes,
            reconnect_after_close,
            reconnect_after_close_without_reason: protocol.reconnect_after_close_without_reason,
            capabilities,
            log_entries_limits,
            maximum_state_upload_intervals,
            connectors,
            relay_limits: catalog.relay_limits,
            desktop_companion_url_scheme: catalog.desktop_companion_url_scheme,
            desktop_companion_open_url: catalog.desktop_companion_open_url,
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

    /// A runtime sends the value of the state again after this interval, also
    /// without a change. Thus a consumer can tell a value without a change
    /// from a stale value.
    pub fn maximum_state_upload_interval_milliseconds(&self, id: StateCapabilityId) -> u64 {
        self.maximum_state_upload_intervals[id.index()]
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
}
