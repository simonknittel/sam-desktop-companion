//! The helpers of the unit tests of more than one module

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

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

static FOLDER_NUMBER: AtomicU32 = AtomicU32::new(0);

/// A temporary folder that the drop removes
pub(crate) struct TemporaryFolder(PathBuf);

impl TemporaryFolder {
    /// `name` tells the test in the name of the folder
    pub(crate) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "companion-core-{name}-{}-{}",
            std::process::id(),
            FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self, relative_path: &str) -> PathBuf {
        self.0.join(relative_path)
    }

    pub(crate) fn create_folder(&self, relative_path: &str) -> PathBuf {
        let path = self.path(relative_path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Also makes the folder of the file
    pub(crate) fn write(&self, relative_path: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
