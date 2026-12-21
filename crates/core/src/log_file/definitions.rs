//! The shared definitions of SAM that the log file connector uses (see
//! `shared/definitions/README.md`)

use serde::Deserialize;

use super::header::LogFileHeaderRule;
use super::ip_address_marker::IpAddressRule;
use super::patterns::LogEntryPatterns;
use crate::protocol::{SharedDefinitions, SharedDefinitionsError};

pub(super) const LOG_ENTRY_PATTERNS_FILE: &str = "shared/definitions/log-entry-patterns.json";
const LOG_ENTRY_PATTERNS_JSON: &str =
    include_str!("../../../../shared/definitions/log-entry-patterns.json");
pub(super) const IP_ADDRESS_RULE_FILE: &str = "shared/definitions/ip-address-rule.json";
const IP_ADDRESS_RULE_JSON: &str =
    include_str!("../../../../shared/definitions/ip-address-rule.json");

#[derive(Debug, Deserialize)]
struct LogEntryPatternsFile {
    patterns: Vec<LogEntryPatternDefinition>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct LogEntryPatternDefinition {
    #[serde(rename = "type")]
    pub entry_type: String,
    pub oldest_type: String,
    /// The newer versions of the type, the newest first
    pub newer_types: Vec<String>,
    pub marker: String,
    pub source: String,
    pub flags: String,
    pub takes_time_of_preceding_line: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IpAddressRuleDefinition {
    pub patterns: Vec<IpAddressPatternDefinition>,
    pub passes_per_pattern: usize,
    pub replacement: IpAddressReplacementDefinition,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IpAddressPatternDefinition {
    pub name: String,
    pub source: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IpAddressReplacementDefinition {
    pub rust: String,
}

fn parse<'json, Value: Deserialize<'json>>(
    file: &'static str,
    json: &'json str,
) -> Result<Value, SharedDefinitionsError> {
    serde_json::from_str(json).map_err(|error| SharedDefinitionsError::new(file, error))
}

/// The compiled rules of the log file connector. A load compiles about 100
/// expressions, thus load the rules one time and share them.
#[derive(Debug)]
pub struct LogFileRules {
    pub(crate) patterns: LogEntryPatterns,
    pub(crate) ip_address_rule: IpAddressRule,
    pub(crate) header_rule: LogFileHeaderRule,
    /// In UTF-16 code units, like `length` of a string in JavaScript. The
    /// relay checks the line with the IP marker.
    pub(crate) maximum_raw_line_length: usize,
}

impl LogFileRules {
    /// Loads the rules from the shared definitions in the program. The
    /// limit of the raw lines is in the catalog.
    pub fn load(definitions: &SharedDefinitions) -> Result<Self, SharedDefinitionsError> {
        let patterns_file: LogEntryPatternsFile =
            parse(LOG_ENTRY_PATTERNS_FILE, LOG_ENTRY_PATTERNS_JSON)?;
        let ip_address_rule: IpAddressRuleDefinition =
            parse(IP_ADDRESS_RULE_FILE, IP_ADDRESS_RULE_JSON)?;

        Ok(Self {
            patterns: LogEntryPatterns::new(patterns_file.patterns)?,
            ip_address_rule: IpAddressRule::new(ip_address_rule)?,
            header_rule: LogFileHeaderRule::load()?,
            maximum_raw_line_length: definitions.log_entries_limits().maximum_raw_line_length,
        })
    }

    /// The oldest type of the pattern chain of a type (see `supersedes` of
    /// the patterns). The hash of an entry uses it. `None` for an unknown
    /// type.
    pub fn oldest_type(&self, entry_type: &str) -> Option<&str> {
        self.patterns
            .find(entry_type)
            .map(|pattern| pattern.oldest_type.as_str())
    }

    /// Each type with its oldest type, in the order of the definitions
    pub fn entry_types(&self) -> impl Iterator<Item = (&str, &str)> {
        self.patterns
            .iter()
            .map(|pattern| (pattern.entry_type.as_str(), pattern.oldest_type.as_str()))
    }
}
