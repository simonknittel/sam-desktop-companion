//! The header of a log file (decision 17, `logFileHeader.ts` of SAM): the
//! game environment and the build number that each entry of the file gets.
//! The rule is in `shared/definitions/README.md`. The same file has the
//! check of the game version, which the gRPC connector applies to `Version`
//! of `build_manifest.id`.

use std::fmt;

use fancy_regex::Regex;
use serde::Deserialize;

use super::javascript_expression::{LineAnchors, TranslationError, translate};
use crate::protocol::utf16_length;

const LOG_FILE_HEADER_FILE: &str = "shared/definitions/log-file-header.json";
const LOG_FILE_HEADER_JSON: &str =
    include_str!("../../../../shared/definitions/log-file-header.json");

/// The group of a line expression with the value
const VALUE_GROUP: &str = "value";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeaderField {
    GameEnvironment,
    GameBuild,
}

impl HeaderField {
    /// The key of the field in the definitions and in a log entry of the
    /// protocol
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GameEnvironment => "game_environment",
            Self::GameBuild => "game_build",
        }
    }
}

impl fmt::Display for HeaderField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The name of the check of the game version in the definitions
const GAME_VERSION: &str = "game_version";

#[derive(Debug, thiserror::Error)]
pub enum HeaderRuleError {
    #[error("{LOG_FILE_HEADER_FILE} does not agree with the expected structure")]
    InvalidJson(#[source] serde_json::Error),
    #[error("the header field {field} has the flags {flags:?}, but the rule supports no flags")]
    UnsupportedFlags { field: HeaderField, flags: String },
    /// `field` is a header field or `game_version`
    #[error("an expression of {field} cannot be translated")]
    UntranslatableExpression {
        field: &'static str,
        #[source]
        source: TranslationError,
    },
    #[error("an expression of {field} does not compile")]
    InvalidExpression {
        field: &'static str,
        #[source]
        source: Box<fancy_regex::Error>,
    },
    #[error("the expression of the header field {field} has no group \"{VALUE_GROUP}\"")]
    MissingValueGroup { field: HeaderField },
    #[error("the header field {field} needs exactly one rule")]
    WrongRuleCount { field: HeaderField },
}

#[derive(Deserialize)]
struct HeaderRuleDefinition {
    line_count: u64,
    fields: Vec<HeaderFieldDefinition>,
    game_version: ValueCheckDefinition,
}

#[derive(Deserialize)]
struct ValueCheckDefinition {
    value_source: String,
    maximum_value_length: usize,
}

#[derive(Deserialize)]
struct HeaderFieldDefinition {
    field: HeaderField,
    source: String,
    flags: String,
    #[serde(flatten)]
    value_check: ValueCheckDefinition,
}

/// The values of the header of one log file. None: no header line gave a
/// valid value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFileHeader {
    /// The name of the environment folder, for example `LIVE`. Never a path.
    pub game_environment: Option<String>,
    /// The build number, for example `13220821`
    pub game_build: Option<String>,
}

impl LogFileHeader {
    pub(crate) const EMPTY: Self = Self {
        game_environment: None,
        game_build: None,
    };

    fn is_complete(&self) -> bool {
        self.game_environment.is_some() && self.game_build.is_some()
    }
}

/// The check of a value. The schema of the log entries of the protocol has
/// the same check.
#[derive(Clone, Debug)]
pub(crate) struct ValueCheck {
    expression: Regex,
    /// In UTF-16 code units, like `length` of a string in JavaScript
    maximum_length: usize,
}

impl ValueCheck {
    fn new(
        field: &'static str,
        definition: &ValueCheckDefinition,
    ) -> Result<Self, HeaderRuleError> {
        Ok(Self {
            expression: compile(field, &definition.value_source)?,
            maximum_length: definition.maximum_value_length,
        })
    }

    pub fn accepts(&self, value: &str) -> bool {
        utf16_length(value) <= self.maximum_length
            && self.expression.is_match(value).unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
struct HeaderFieldRule {
    line_expression: Regex,
    value_check: ValueCheck,
}

impl HeaderFieldRule {
    fn new(definition: &HeaderFieldDefinition) -> Result<Self, HeaderRuleError> {
        let field = definition.field;
        if !definition.flags.is_empty() {
            return Err(HeaderRuleError::UnsupportedFlags {
                field,
                flags: definition.flags.clone(),
            });
        }
        let line_expression = compile(field.as_str(), &definition.source)?;
        if !line_expression
            .capture_names()
            .any(|name| name == Some(VALUE_GROUP))
        {
            return Err(HeaderRuleError::MissingValueGroup { field });
        }

        Ok(Self {
            line_expression,
            value_check: ValueCheck::new(field.as_str(), &definition.value_check)?,
        })
    }

    /// A stopped try of the engine (for example at its backtrack limit)
    /// gives no value
    fn find_value(&self, line: &str) -> Option<String> {
        let captures = self.line_expression.captures(line).ok()??;
        let value = captures.name(VALUE_GROUP)?.as_str();
        self.value_check.accepts(value).then(|| value.to_owned())
    }
}

/// Without flags, `^` and `$` match only at the start and at the end of the
/// line
fn compile(field: &'static str, source: &str) -> Result<Regex, HeaderRuleError> {
    let translation = translate(source, LineAnchors::WholeText)
        .map_err(|source| HeaderRuleError::UntranslatableExpression { field, source })?;
    Regex::new(&translation).map_err(|source| HeaderRuleError::InvalidExpression {
        field,
        source: Box::new(source),
    })
}

#[derive(Clone, Debug)]
pub(crate) struct LogFileHeaderRule {
    /// The first lines of a file are the header
    line_count: u64,
    game_environment: HeaderFieldRule,
    game_build: HeaderFieldRule,
    game_version: ValueCheck,
}

impl LogFileHeaderRule {
    /// Loads the rule from the shared definitions in the program
    pub fn load() -> Result<Self, HeaderRuleError> {
        let definition: HeaderRuleDefinition =
            serde_json::from_str(LOG_FILE_HEADER_JSON).map_err(HeaderRuleError::InvalidJson)?;
        let find_rule = |field: HeaderField| {
            let mut definitions = definition
                .fields
                .iter()
                .filter(|definition| definition.field == field);
            match (definitions.next(), definitions.next()) {
                (Some(definition), None) => HeaderFieldRule::new(definition),
                _ => Err(HeaderRuleError::WrongRuleCount { field }),
            }
        };

        Ok(Self {
            line_count: definition.line_count,
            game_environment: find_rule(HeaderField::GameEnvironment)?,
            game_build: find_rule(HeaderField::GameBuild)?,
            game_version: ValueCheck::new(GAME_VERSION, &definition.game_version)?,
        })
    }

    /// The check of a value, for example of the name of an environment
    /// folder
    pub fn value_check(&self, field: HeaderField) -> &ValueCheck {
        match field {
            HeaderField::GameEnvironment => &self.game_environment.value_check,
            HeaderField::GameBuild => &self.game_build.value_check,
        }
    }

    /// The check of `Version` of `build_manifest.id`, for example
    /// `4.10.201.48085`
    pub fn game_version_check(&self) -> &ValueCheck {
        &self.game_version
    }

    /// Adds the values of the header lines in `text` to `header`. The first
    /// line of `text` has the number `first_line_number`. Each line of
    /// `text` must be complete: give a file that the game still writes only
    /// up to its last line end. A value that `header` has stays, thus a read
    /// in parts gives the values of a full read.
    pub fn read_lines(&self, text: &str, first_line_number: u64, header: &mut LogFileHeader) {
        // The range ends the loop after the last header line
        let header_lines = (first_line_number..=self.line_count).zip(text.split_inclusive('\n'));
        for (_, line) in header_lines {
            if header.is_complete() {
                return;
            }
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            for (rule, value) in [
                (&self.game_environment, &mut header.game_environment),
                (&self.game_build, &mut header.game_build),
            ] {
                if value.is_none() {
                    *value = rule.find_value(line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::{LogFileHeader, LogFileHeaderRule};
    use crate::log_file::test_support::shared_path;

    #[derive(Deserialize)]
    struct HeaderCasesFile {
        cases: Vec<HeaderCase>,
    }

    #[derive(Deserialize)]
    struct HeaderCase {
        description: String,
        lines: Vec<String>,
        game_environment: Option<String>,
        game_build: Option<String>,
    }

    fn read_cases() -> Vec<HeaderCase> {
        let path = shared_path("fixtures/log-file-header/cases.json");
        let file: HeaderCasesFile =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(!file.cases.is_empty());
        file.cases
    }

    #[test]
    fn gives_the_values_of_the_shared_cases() {
        let rule = LogFileHeaderRule::load().unwrap();

        for case in read_cases() {
            let expected = LogFileHeader {
                game_environment: case.game_environment.clone(),
                game_build: case.game_build.clone(),
            };

            // A complete file: its last line has no line end
            let mut full_read = LogFileHeader::default();
            rule.read_lines(&case.lines.join("\n"), 1, &mut full_read);
            assert_eq!(full_read, expected, "{}", case.description);

            // A file that the game writes: one read for each new line
            let mut read_in_parts = LogFileHeader::default();
            for (line_number, line) in (1..).zip(&case.lines) {
                rule.read_lines(&format!("{line}\n"), line_number, &mut read_in_parts);
            }
            assert_eq!(read_in_parts, expected, "{}", case.description);
        }
    }
}
