//! The German labels of the log entry types in the order of the lists of the
//! sharing popover (`shared/definitions/labels.json`)

use serde::Deserialize;

use super::snapshot::{LogEntryTypeCategory, LogEntryTypeRule};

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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::load_log_entry_type_categories;
    use crate::log_file::LogFileRules;

    /// The owner can turn a type on only through its label
    #[test]
    fn each_type_of_the_patterns_has_a_label() {
        let rules = LogFileRules::load().unwrap();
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
