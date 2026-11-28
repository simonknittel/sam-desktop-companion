//! The shared definitions of SAM that the log file connector uses (see
//! `shared/definitions/README.md`)

use serde::Deserialize;

use super::header::{HeaderRuleError, LogFileHeaderRule};
use super::ip_address_marker::IpAddressRule;
use super::javascript_expression::TranslationError;
use super::patterns::LogEntryPatterns;
use crate::protocol::{CapabilityId, SharedDefinitions};

const LOG_ENTRY_PATTERNS_FILE: &str = "shared/definitions/log-entry-patterns.json";
const LOG_ENTRY_PATTERNS_JSON: &str =
    include_str!("../../../../shared/definitions/log-entry-patterns.json");
const IP_ADDRESS_RULE_FILE: &str = "shared/definitions/ip-address-rule.json";
const IP_ADDRESS_RULE_JSON: &str =
    include_str!("../../../../shared/definitions/ip-address-rule.json");

#[derive(Debug, thiserror::Error)]
pub enum DefinitionError {
    #[error("{file} does not agree with the expected structure")]
    InvalidJson {
        file: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error(
        "the pattern {entry_type} has the flags {flags:?}, but the translation supports only \"gm\""
    )]
    UnsupportedFlags { entry_type: String, flags: String },
    #[error("the expression of the pattern {entry_type} cannot be translated")]
    UntranslatableExpression {
        entry_type: String,
        #[source]
        source: TranslationError,
    },
    #[error("the expression of the pattern {entry_type} does not compile")]
    InvalidPatternExpression {
        entry_type: String,
        #[source]
        source: Box<fancy_regex::Error>,
    },
    #[error("the versions of the pattern {entry_type} are not a valid chain: {reason}")]
    InvalidVersionChain {
        entry_type: String,
        reason: &'static str,
    },
    #[error("the expression {name} of the IP rule does not compile")]
    InvalidIpAddressExpression {
        name: String,
        #[source]
        source: Box<regex::Error>,
    },
    #[error("the replacement of the IP rule refers to an unknown group or has an unknown syntax")]
    InvalidIpAddressReplacement,
    #[error(transparent)]
    Header(#[from] HeaderRuleError),
}

#[derive(Debug, Deserialize)]
struct LogEntryPatternsFile {
    patterns: Vec<LogEntryPatternDefinition>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct LogEntryPatternDefinition {
    #[serde(rename = "type")]
    pub entry_type: String,
    pub oldest_type: String,
    pub supersedes: Option<String>,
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
) -> Result<Value, DefinitionError> {
    serde_json::from_str(json).map_err(|source| DefinitionError::InvalidJson { file, source })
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
    pub fn load(definitions: &SharedDefinitions) -> Result<Self, DefinitionError> {
        let patterns_file: LogEntryPatternsFile =
            parse(LOG_ENTRY_PATTERNS_FILE, LOG_ENTRY_PATTERNS_JSON)?;
        let ip_address_rule: IpAddressRuleDefinition =
            parse(IP_ADDRESS_RULE_FILE, IP_ADDRESS_RULE_JSON)?;

        Ok(Self {
            patterns: LogEntryPatterns::new(patterns_file.patterns)?,
            ip_address_rule: IpAddressRule::new(ip_address_rule)?,
            header_rule: LogFileHeaderRule::load()?,
            maximum_raw_line_length: definitions
                .capability(CapabilityId::LogEntries)
                .maximum_raw_line_length,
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
