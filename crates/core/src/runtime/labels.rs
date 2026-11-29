//! The German labels of the sharing popover (`shared/definitions/labels.json`):
//! the log entry types in the order of its lists, the capabilities and the
//! connectors

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::Error as _;

use super::snapshot::{LogEntryTypeCategory, LogEntryTypeRule, StateCapabilityRule};
use crate::protocol::{ConnectorId, StateCapabilityId};

const LABELS_JSON: &str = include_str!("../../../../shared/definitions/labels.json");

#[derive(Debug, Deserialize)]
struct LabelsFile {
    log_entry_categories: Vec<CategoryLabel>,
    capabilities: BTreeMap<String, String>,
    connectors: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct CategoryLabel {
    id: String,
    title: String,
    types: Vec<TypeLabel>,
}

#[derive(Debug, Deserialize)]
struct TypeLabel {
    #[serde(rename = "type")]
    entry_type: String,
    oldest_type: String,
    title: String,
}

/// The categories with all types off. The snapshot sets the rules.
pub(crate) fn load_log_entry_type_categories()
-> Result<Vec<LogEntryTypeCategory>, serde_json::Error> {
    let labels: LabelsFile = serde_json::from_str(LABELS_JSON)?;

    Ok(labels
        .log_entry_categories
        .into_iter()
        .map(|category| LogEntryTypeCategory {
            id: category.id,
            title: category.title,
            types: category
                .types
                .into_iter()
                .map(|label| LogEntryTypeRule {
                    entry_type: label.entry_type,
                    oldest_type: label.oldest_type,
                    title: label.title,
                    is_on: false,
                })
                .collect(),
        })
        .collect())
}

/// The title of the gRPC connector, and its capabilities in the order of the
/// catalog with all off. The snapshot sets the rules.
pub(crate) fn load_grpc_labels() -> Result<(String, Vec<StateCapabilityRule>), serde_json::Error> {
    let labels: LabelsFile = serde_json::from_str(LABELS_JSON)?;
    let label = |labels: &BTreeMap<String, String>, id: &str| {
        labels
            .get(id)
            .cloned()
            .ok_or_else(|| serde_json::Error::custom(format!("no label for {id}")))
    };

    let capabilities = StateCapabilityId::ALL
        .iter()
        .map(|&capability_id| {
            Ok(StateCapabilityRule {
                capability_id,
                title: label(&labels.capabilities, capability_id.as_str())?,
                is_on: false,
            })
        })
        .collect::<Result<_, serde_json::Error>>()?;
    Ok((
        label(&labels.connectors, ConnectorId::Grpc.as_str())?,
        capabilities,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::load_log_entry_type_categories;
    use crate::log_file::test_support::rules;

    /// The owner can turn a type on only through its label
    #[test]
    fn each_type_of_the_patterns_has_a_label() {
        let rules = rules();
        let rule_types: BTreeSet<&str> = rules
            .entry_types()
            .map(|(_, oldest_type)| oldest_type)
            .collect();

        let categories = load_log_entry_type_categories().unwrap();
        let labeled_types: BTreeSet<&str> = categories
            .iter()
            .flat_map(|category| &category.types)
            .map(|rule| rule.oldest_type.as_str())
            .collect();

        assert_eq!(labeled_types, rule_types);
    }
}
