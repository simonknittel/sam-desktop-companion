//! The read of text files: the files of the game (the log files, `USER.cfg`
//! and `build_manifest.id`), the settings file and the files of the local
//! access layer

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The byte order mark of UTF-8
const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";

/// The bytes without a byte order mark of UTF-8 at their start
pub(crate) fn strip_byte_order_mark(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(bytes)
}

/// Reads a small file in full. A larger file gives an error of the kind
/// `InvalidData`.
pub(crate) fn read_small_file(path: &Path, maximum_bytes: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(maximum_bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is too large",
        ));
    }
    Ok(bytes)
}
