//! The patterns of the log entries (`LOG_ANALYZER_ENTRY_PATTERNS` of SAM)

use std::collections::HashMap;

use fancy_regex::{Captures, Regex, RegexInput};

use super::definitions::{DefinitionError, LogEntryPatternDefinition};
use super::javascript_expression::{LineAnchors, translate};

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

    /// The named groups that took part in the match
    #[cfg(test)]
    pub fn groups(
        &self,
        captures: &Captures<'_, str>,
    ) -> std::collections::BTreeMap<String, String> {
        self.line_expression
            .capture_names()
            .flatten()
            .filter_map(|name| {
                captures
                    .name(name)
                    .map(|group| (name.to_owned(), group.as_str().to_owned()))
            })
            .collect()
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

fn compile(
    definition: &LogEntryPatternDefinition,
    line_anchors: LineAnchors,
) -> Result<Regex, DefinitionError> {
    let source = translate(&definition.source, line_anchors).map_err(|source| {
        DefinitionError::UntranslatableExpression {
            entry_type: definition.entry_type.clone(),
            source,
        }
    })?;
    Regex::new(&source).map_err(|source| DefinitionError::InvalidPatternExpression {
        entry_type: definition.entry_type.clone(),
        source: Box::new(source),
    })
}

fn invalid_chain(definition: &LogEntryPatternDefinition, reason: &'static str) -> DefinitionError {
    DefinitionError::InvalidVersionChain {
        entry_type: definition.entry_type.clone(),
        reason,
    }
}

/// The newer versions of each pattern, the newest first, from the
/// `supersedes` links (like `collectLogAnalyzerEntryVersions` of SAM)
fn collect_newer_versions(
    definitions: &[LogEntryPatternDefinition],
) -> Result<Vec<Vec<usize>>, DefinitionError> {
    let mut index_by_type = HashMap::new();
    for (index, definition) in definitions.iter().enumerate() {
        if index_by_type
            .insert(definition.entry_type.as_str(), index)
            .is_some()
        {
            return Err(invalid_chain(definition, "two patterns have this type"));
        }
    }

    let mut newer_version_by_index = vec![None; definitions.len()];
    for (index, definition) in definitions.iter().enumerate() {
        let Some(older_type) = &definition.supersedes else {
            continue;
        };
        let older_index = *index_by_type
            .get(older_type.as_str())
            .ok_or_else(|| invalid_chain(definition, "it supersedes an unknown type"))?;
        if newer_version_by_index[older_index].replace(index).is_some() {
            return Err(invalid_chain(
                definition,
                "its older version has two newer versions",
            ));
        }
    }

    let mut newer_versions_by_index = Vec::with_capacity(definitions.len());
    for (index, definition) in definitions.iter().enumerate() {
        let mut newer_versions = Vec::new();
        let mut version = newer_version_by_index[index];
        while let Some(newer_index) = version {
            if newer_index == index || newer_versions.contains(&newer_index) {
                return Err(invalid_chain(definition, "the versions form a cycle"));
            }
            newer_versions.insert(0, newer_index);
            version = newer_version_by_index[newer_index];
        }
        newer_versions_by_index.push(newer_versions);
    }

    for (index, definition) in definitions.iter().enumerate() {
        if definition.supersedes.is_some() {
            continue;
        }
        for &version in [index].iter().chain(&newer_versions_by_index[index]) {
            if definitions[version].oldest_type != definition.entry_type {
                return Err(invalid_chain(
                    &definitions[version],
                    "its oldest type is not the start of its chain",
                ));
            }
        }
    }

    Ok(newer_versions_by_index)
}

impl LogEntryPatterns {
    pub fn new(definitions: Vec<LogEntryPatternDefinition>) -> Result<Self, DefinitionError> {
        let newer_versions_by_index = collect_newer_versions(&definitions)?;

        let mut markers: Vec<(String, Vec<usize>)> = Vec::new();
        let mut patterns = Vec::with_capacity(definitions.len());
        for (index, (definition, newer_versions)) in definitions
            .into_iter()
            .zip(newer_versions_by_index)
            .enumerate()
        {
            if definition.flags != SUPPORTED_FLAGS {
                return Err(DefinitionError::UnsupportedFlags {
                    entry_type: definition.entry_type,
                    flags: definition.flags,
                });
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

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.patterns.len()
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
