//! The helpers of the unit tests of more than one module

use serde_json::{Number, Value};

/// JavaScript has one type of number: `100` and `100.0` are the same value
pub(crate) fn with_float_numbers(value: Value) -> Value {
    match value {
        Value::Number(number) => number
            .as_f64()
            .and_then(Number::from_f64)
            .map_or(Value::Null, Value::Number),
        Value::Array(items) => Value::Array(items.into_iter().map(with_float_numbers).collect()),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, with_float_numbers(value)))
                .collect(),
        ),
        other => other,
    }
}
