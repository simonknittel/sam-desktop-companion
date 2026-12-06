//! The version of a release: `MAJOR.MINOR.PATCH`, the version of the
//! package in `Cargo.toml`

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReleaseVersion {
    major: u64,
    minor: u64,
    patch: u64,
}

impl ReleaseVersion {
    /// Only three numbers without a leading zero, like a version of SemVer
    /// without a pre-release and without build metadata
    pub fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.split('.').map(parse_number);
        let version = Self {
            major: numbers.next()??,
            minor: numbers.next()??,
            patch: numbers.next()??,
        };
        numbers.next().is_none().then_some(version)
    }

    /// The version of this program. None for a version with a pre-release
    /// or build metadata: such a program does not look for updates.
    pub fn current() -> Option<Self> {
        Self::parse(env!("CARGO_PKG_VERSION"))
    }
}

fn parse_number(text: &str) -> Option<u64> {
    let is_valid = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if is_valid { text.parse().ok() } else { None }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_each_number_and_not_the_text() {
        let version = |text| ReleaseVersion::parse(text).unwrap();

        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version("0.2.1") > version("0.2.0"));
        assert_eq!(version("0.2.0").to_string(), "0.2.0");
        for not_valid in [
            "",
            "1.2",
            "1.2.3.4",
            "1.02.3",
            "1.2.3-beta.1",
            "v1.2.3",
            "1.2.+3",
        ] {
            assert_eq!(ReleaseVersion::parse(not_valid), None, "{not_valid}");
        }
        assert!(ReleaseVersion::current().is_some());
    }
}
