use sha2::{Digest, Sha256};

/// The key of an entry of the feed `log_entries` (see `logEntryHash.ts` of
/// SAM): SHA-256 of the oldest type of the pattern chain, a line feed and the
/// raw line with the IP marker, in lowercase hexadecimal digits
pub fn create_log_entry_hash(oldest_type: &str, raw_line_with_marker: &str) -> String {
    let digest = Sha256::digest(format!("{oldest_type}\n{raw_line_with_marker}"));
    format!("{digest:x}")
}
