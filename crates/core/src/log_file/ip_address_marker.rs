//! The IP rule: it replaces each IP address of a raw line with a marker before
//! the line leaves the connector (decision 22 of the concept, see
//! `ipAddressMarker.ts` of SAM).
//!
//! JavaScript applies the expressions to UTF-16 code units: a character
//! outside of the Basic Multilingual Plane is two characters for a negated
//! class. Thus the result can be different from the `regex` crate, for
//! example in `[2001:db8::1]:443🚀[2001:db8::2]:443`. The rule here also
//! applies the expressions to UTF-16 code units, so that it gives the same
//! lines and hashes as the TypeScript connector.

use regex::bytes::{Regex, RegexBuilder};

use super::definitions::{DefinitionError, IpAddressRuleDefinition};

/// The expressions contain only ASCII characters, thus each other code unit
/// has the same effect
const NON_ASCII_CODE_UNIT: u8 = 0x80;

#[derive(Debug)]
enum ReplacementPart {
    Text(Vec<u16>),
    Group(usize),
}

#[derive(Debug)]
pub struct IpAddressRule {
    /// In the order of their application. Each byte of their text is one
    /// UTF-16 code unit (see `to_code_unit_bytes`).
    expressions: Vec<Regex>,
    passes_per_expression: usize,
    replacement: Vec<ReplacementPart>,
}

/// Parses the replacement in the syntax of the `regex` crate. Only
/// `${number}` refers to a group.
fn parse_replacement(replacement: &str) -> Result<Vec<ReplacementPart>, DefinitionError> {
    let mut parts = Vec::new();
    let mut rest = replacement;
    while !rest.is_empty() {
        if let Some(group_reference) = rest.strip_prefix("${") {
            let (group, remainder) = group_reference
                .split_once('}')
                .ok_or(DefinitionError::InvalidIpAddressReplacement)?;
            let group = group
                .parse()
                .map_err(|_| DefinitionError::InvalidIpAddressReplacement)?;
            parts.push(ReplacementPart::Group(group));
            rest = remainder;
        } else {
            let (text, remainder) = rest.split_at(rest.find("${").unwrap_or(rest.len()));
            if text.contains('$') {
                return Err(DefinitionError::InvalidIpAddressReplacement);
            }
            parts.push(ReplacementPart::Text(text.encode_utf16().collect()));
            rest = remainder;
        }
    }
    Ok(parts)
}

fn to_code_unit_bytes(code_units: &[u16]) -> Vec<u8> {
    code_units
        .iter()
        .map(|&code_unit| {
            u8::try_from(code_unit)
                .ok()
                .filter(u8::is_ascii)
                .unwrap_or(NON_ASCII_CODE_UNIT)
        })
        .collect()
}

impl IpAddressRule {
    pub(crate) fn new(definition: IpAddressRuleDefinition) -> Result<Self, DefinitionError> {
        let expressions: Vec<Regex> = definition
            .patterns
            .into_iter()
            .map(|pattern| {
                RegexBuilder::new(&pattern.source)
                    .unicode(false)
                    .build()
                    .map_err(|source| DefinitionError::InvalidIpAddressExpression {
                        name: pattern.name,
                        source: Box::new(source),
                    })
            })
            .collect::<Result<_, _>>()?;

        let replacement = parse_replacement(&definition.replacement.rust)?;
        let has_unknown_group = replacement.iter().any(|part| {
            matches!(part, ReplacementPart::Group(group)
                if expressions.iter().any(|expression| *group >= expression.captures_len()))
        });
        if has_unknown_group {
            return Err(DefinitionError::InvalidIpAddressReplacement);
        }

        Ok(Self {
            expressions,
            passes_per_expression: definition.passes_per_pattern,
            replacement,
        })
    }

    /// Like `String.prototype.replace` of JavaScript with the flag `g`
    fn replace_all(&self, expression: &Regex, code_units: &[u16]) -> Vec<u16> {
        let haystack = to_code_unit_bytes(code_units);
        let mut replaced = Vec::with_capacity(code_units.len());
        let mut last_end = 0;

        for captures in expression.captures_iter(&haystack) {
            let Some(whole_match) = captures.get(0) else {
                continue;
            };
            replaced.extend_from_slice(&code_units[last_end..whole_match.start()]);
            for part in &self.replacement {
                match part {
                    ReplacementPart::Text(text) => replaced.extend_from_slice(text),
                    ReplacementPart::Group(group) => {
                        if let Some(group) = captures.get(*group) {
                            replaced.extend_from_slice(&code_units[group.range()]);
                        }
                    }
                }
            }
            last_end = whole_match.end();
        }

        replaced.extend_from_slice(&code_units[last_end..]);
        replaced
    }

    /// Replaces each IP address of a raw line with the marker
    pub fn replace_ip_addresses(&self, raw_line: &str) -> String {
        let mut code_units: Vec<u16> = raw_line.encode_utf16().collect();
        for expression in &self.expressions {
            for _ in 0..self.passes_per_expression {
                code_units = self.replace_all(expression, &code_units);
            }
        }
        // A match starts and ends next to an address of ASCII characters,
        // thus the replacement keeps each pair of surrogates together
        String::from_utf16_lossy(&code_units)
    }

    /// True when the line contains an IP address that `replace_ip_addresses`
    /// replaces. The relay refuses such a line.
    #[cfg(test)]
    pub fn contains_ip_address(&self, line: &str) -> bool {
        let haystack = to_code_unit_bytes(&line.encode_utf16().collect::<Vec<_>>());
        self.expressions
            .iter()
            .any(|expression| expression.is_match(&haystack))
    }
}

#[cfg(test)]
mod tests {
    use crate::log_file::test_support::rules;

    /// The results of `replaceIpAddresses` of SAM in Node.js
    #[test]
    fn counts_a_character_outside_of_the_basic_multilingual_plane_like_javascript() {
        let rules = rules();
        let rule = &rules.ip_address_rule;

        assert_eq!(
            rule.replace_ip_addresses(
                "[2001:db8::1]:443\u{1F680}[2001:db8::2]:443\u{1F680}[2001:db8::3]:1"
            ),
            "IP_REDACTED\u{1F680}IP_REDACTED\u{1F680}IP_REDACTED"
        );
        assert_eq!(
            rule.replace_ip_addresses("1.2.3.4\u{1F680}5.6.7.8\u{1F680}9.9.9.9\u{1F680}10.0.0.1"),
            "IP_REDACTED\u{1F680}IP_REDACTED\u{1F680}IP_REDACTED\u{1F680}IP_REDACTED"
        );
    }
}
