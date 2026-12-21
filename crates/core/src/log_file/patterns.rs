//! The patterns of the log entries (`LOG_ANALYZER_ENTRY_PATTERNS` of SAM)

use std::collections::HashMap;
use std::fmt;

use fancy_regex::{Captures, Regex, RegexInput};

use super::definitions::{LOG_ENTRY_PATTERNS_FILE, LogEntryPatternDefinition};
use super::javascript_expression::{LineAnchors, translate};
use crate::protocol::SharedDefinitionsError;

const SUPPORTED_FLAGS: &str = "gm";

#[derive(Debug)]
pub(crate) struct LogEntryPattern {
    pub entry_type: String,
    pub oldest_type: String,
    pub takes_time_of_preceding_line: bool,
    /// The indexes of the newer versions in `LogEntryPatterns`, the newest
    /// first
    pub newer_versions: Vec<usize>,
    /// The expression with the flags `m` and `y` in JavaScript, for the scan
    /// of a text with many lines
    line_expression: Regex,
    /// The expression without flags, for one raw line
    raw_line_expression: Regex,
}

impl LogEntryPattern {
    /// The match that starts at `position`, like `exec` of JavaScript with
    /// the flag `y` and `lastIndex` at `position`
    pub fn match_at<'text>(
        &self,
        text: &'text str,
        position: usize,
    ) -> Result<Option<Captures<'text, str>>, fancy_regex::Error> {
        self.line_expression
            .captures_input(RegexInput::new(text).from_pos(position).anchored(true))
    }

    /// Like `matchLogAnalyzerEntryLine` of SAM
    pub fn match_raw_line<'text>(
        &self,
        raw_line: &'text str,
    ) -> Result<Option<Captures<'text, str>>, fancy_regex::Error> {
        self.raw_line_expression.captures(raw_line)
    }
}

#[derive(Debug)]
pub(crate) struct LogEntryPatterns {
    patterns: Vec<LogEntryPattern>,
    /// Each marker with the indexes of its patterns, in the order of the
    /// definitions. One scan for a marker finds the lines of all its
    /// patterns.
    markers: Vec<(String, Vec<usize>)>,
}

fn not_valid(
    definition: &LogEntryPatternDefinition,
    problem: impl fmt::Display,
) -> SharedDefinitionsError {
    SharedDefinitionsError::new(
        LOG_ENTRY_PATTERNS_FILE,
        format!("the pattern {}: {problem}", definition.entry_type),
    )
}

fn compile(
    definition: &LogEntryPatternDefinition,
    line_anchors: LineAnchors,
) -> Result<Regex, SharedDefinitionsError> {
    let source = translate(&definition.source, line_anchors)
        .map_err(|error| not_valid(definition, error))?;
    Regex::new(&source).map_err(|error| not_valid(definition, error))
}

/// The indexes of the newer versions of each pattern (`newer_types`, the
/// newest first)
fn index_newer_versions(
    definitions: &[LogEntryPatternDefinition],
) -> Result<Vec<Vec<usize>>, SharedDefinitionsError> {
    let index_by_type: HashMap<&str, usize> = definitions
        .iter()
        .enumerate()
        .map(|(index, definition)| (definition.entry_type.as_str(), index))
        .collect();
    definitions
        .iter()
        .map(|definition| {
            definition
                .newer_types
                .iter()
                .map(|newer_type| {
                    index_by_type
                        .get(newer_type.as_str())
                        .copied()
                        .ok_or_else(|| {
                            not_valid(
                                definition,
                                format!("the newer type {newer_type} is not known"),
                            )
                        })
                })
                .collect()
        })
        .collect()
}

impl LogEntryPatterns {
    pub fn new(
        definitions: Vec<LogEntryPatternDefinition>,
    ) -> Result<Self, SharedDefinitionsError> {
        let newer_versions_by_index = index_newer_versions(&definitions)?;

        let mut markers: Vec<(String, Vec<usize>)> = Vec::new();
        let mut patterns = Vec::with_capacity(definitions.len());
        for (index, (definition, newer_versions)) in definitions
            .into_iter()
            .zip(newer_versions_by_index)
            .enumerate()
        {
            if definition.flags != SUPPORTED_FLAGS {
                return Err(not_valid(
                    &definition,
                    format!(
                        "the flags {:?}, but the translation supports only {SUPPORTED_FLAGS:?}",
                        definition.flags
                    ),
                ));
            }

            let line_expression = compile(&definition, LineAnchors::Multiline)?;
            let raw_line_expression = compile(&definition, LineAnchors::WholeText)?;

            match markers
                .iter_mut()
                .find(|(marker, _)| *marker == definition.marker)
            {
                Some((_, indexes)) => indexes.push(index),
                None => markers.push((definition.marker, vec![index])),
            }

            patterns.push(LogEntryPattern {
                entry_type: definition.entry_type,
                oldest_type: definition.oldest_type,
                takes_time_of_preceding_line: definition.takes_time_of_preceding_line,
                newer_versions,
                line_expression,
                raw_line_expression,
            });
        }

        Ok(Self { patterns, markers })
    }

    pub fn get(&self, index: usize) -> Option<&LogEntryPattern> {
        self.patterns.get(index)
    }

    pub fn iter(&self) -> impl Iterator<Item = &LogEntryPattern> {
        self.patterns.iter()
    }

    pub fn find(&self, entry_type: &str) -> Option<&LogEntryPattern> {
        self.patterns
            .iter()
            .find(|pattern| pattern.entry_type == entry_type)
    }

    pub fn markers(&self) -> &[(String, Vec<usize>)] {
        &self.markers
    }
}
