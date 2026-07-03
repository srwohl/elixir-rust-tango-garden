//! `TANGO_HOST` discovery: the `TANGO_HOST` environment variable, falling
//! back to `/etc/tangorc`'s `TANGO_HOST=` line — the two ways a real Tango
//! client locates its Database (`tango_ex`'s `Tango.DeviceProxy` only
//! implements the env-var half so far).

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TangoHostError {
    /// Neither `TANGO_HOST` nor the tangorc file named a database host.
    NotFound,
    /// A `TANGO_HOST`-shaped value did not parse as `host:port`.
    Malformed(String),
}

/// Resolve `(host, port)` for the Tango Database: the `TANGO_HOST`
/// environment variable first, then `/etc/tangorc`'s `TANGO_HOST=` line. A
/// comma-separated value (Tango's multi-Database-instance convention)
/// resolves to its first entry.
pub fn tango_host() -> Result<(String, u16), TangoHostError> {
    if let Ok(v) = std::env::var("TANGO_HOST") {
        if !v.is_empty() {
            return parse_tango_host(&v);
        }
    }
    tango_host_from_tangorc(Path::new("/etc/tangorc"))
}

/// As [`tango_host`], but reading a specific tangorc-shaped file — the seam
/// unit tests use instead of the real `/etc/tangorc`.
pub fn tango_host_from_tangorc(path: &Path) -> Result<(String, u16), TangoHostError> {
    let contents = std::fs::read_to_string(path).map_err(|_| TangoHostError::NotFound)?;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("TANGO_HOST=") {
            return parse_tango_host(value.trim());
        }
    }
    Err(TangoHostError::NotFound)
}

fn parse_tango_host(value: &str) -> Result<(String, u16), TangoHostError> {
    let first = value.split(',').next().unwrap_or(value);
    let (host, port) = first
        .split_once(':')
        .ok_or_else(|| TangoHostError::Malformed(value.to_string()))?;
    let port: u16 = port
        .parse()
        .map_err(|_| TangoHostError::Malformed(value.to_string()))?;
    if host.is_empty() {
        return Err(TangoHostError::Malformed(value.to_string()));
    }
    Ok((host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_plain_host_port() {
        assert_eq!(
            parse_tango_host("tango-host.example.com:10000"),
            Ok(("tango-host.example.com".to_string(), 10000))
        );
    }

    #[test]
    fn takes_the_first_entry_of_a_comma_separated_list() {
        assert_eq!(
            parse_tango_host("host1:10000,host2:10001"),
            Ok(("host1".to_string(), 10000))
        );
    }

    #[test]
    fn rejects_a_value_with_no_port() {
        assert_eq!(
            parse_tango_host("just-a-host"),
            Err(TangoHostError::Malformed("just-a-host".to_string()))
        );
    }

    #[test]
    fn rejects_a_non_numeric_port() {
        assert!(parse_tango_host("host:not-a-port").is_err());
    }

    #[test]
    fn tangorc_file_supplies_tango_host_when_present() {
        let dir = std::env::temp_dir().join(format!("tangorc-test-{}", std::process::id()));
        std::fs::write(
            &dir,
            "# a comment\nSOME_OTHER_KEY=ignored\nTANGO_HOST=rc-host:10000\n",
        )
        .unwrap();

        let result = tango_host_from_tangorc(&dir);
        std::fs::remove_file(&dir).ok();

        assert_eq!(result, Ok(("rc-host".to_string(), 10000)));
    }

    #[test]
    fn missing_tangorc_file_is_not_found() {
        let path = std::env::temp_dir().join("definitely-does-not-exist-tangorc");
        assert_eq!(
            tango_host_from_tangorc(&path),
            Err(TangoHostError::NotFound)
        );
    }

    #[test]
    fn tangorc_file_without_a_tango_host_line_is_not_found() {
        let dir = std::env::temp_dir().join(format!("tangorc-empty-{}", std::process::id()));
        std::fs::write(&dir, "SOME_OTHER_KEY=value\n").unwrap();

        let result = tango_host_from_tangorc(&dir);
        std::fs::remove_file(&dir).ok();

        assert_eq!(result, Err(TangoHostError::NotFound));
    }
}
