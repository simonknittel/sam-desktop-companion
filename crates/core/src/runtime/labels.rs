//! The German labels of the sharing popover (`shared/definitions/labels.json`):
//! the log entry types in the order of its lists

use serde::Deserialize;

use super::snapshot::{LogEntryTypeCategory, LogEntryTypeRule};
use crate::protocol::SharedDefinitionsError;

const LABELS_FILE: &str = "shared/definitions/labels.json";
const LABELS_JSON: &str = include_str!("../../../../shared/definitions/labels.json");

#[derive(Debug, Deserialize)]
struct LabelsFile {
    log_entry_categories: Vec<CategoryLabel>,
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
    title: String,
}

/// The categories with all types off. The snapshot sets the rules.
pub(crate) fn load_log_entry_type_categories()
-> Result<Vec<LogEntryTypeCategory>, SharedDefinitionsError> {
    let labels: LabelsFile = serde_json::from_str(LABELS_JSON)
        .map_err(|error| SharedDefinitionsError::new(LABELS_FILE, error))?;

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
                    title: label.title,
                    is_on: false,
                })
                .collect(),
        })
        .collect())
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
            .map(|rule| {
                rules
                    .oldest_type(&rule.entry_type)
                    .expect("the label of a type without a pattern")
            })
            .collect();

        assert_eq!(labeled_types, rule_types);
    }
}
