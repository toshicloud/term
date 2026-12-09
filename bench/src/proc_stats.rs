//! Linux /proc/self/status memory readers with graceful non-Linux fallback.

/// Parse a "Key: value kB" (e.g. VmRSS:) entry out of /proc/self/status text.
/// Returns the value in KiB, or None when absent or malformed.
pub(crate) fn parse_status_kib(text: &str, key: &str) -> Option<u64> {
    let prefix = format!("{key}:");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn current_kib(key: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_status_kib(&text, key)
}

#[cfg(not(target_os = "linux"))]
fn current_kib(_key: &str) -> Option<u64> {
    None
}

/// Current resident set size in KiB (VmRSS:), None off Linux.
pub(crate) fn current_rss_kib() -> Option<u64> {
    current_kib("VmRSS")
}

/// Current virtual memory size in KiB (VmSize:), None off Linux.
pub(crate) fn current_vsz_kib() -> Option<u64> {
    current_kib("VmSize")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Name:\ttoshi-bench\nVmPeak:\t  123456 kB\nVmSize:\t  100000 kB\nVmRSS:\t   42424 kB\nVmData:\t   12345 kB\n";

    #[test]
    fn parses_rss_and_vsize() {
        assert_eq!(parse_status_kib(SAMPLE, "VmRSS"), Some(42_424));
        assert_eq!(parse_status_kib(SAMPLE, "VmSize"), Some(100_000));
    }

    #[test]
    fn missing_or_malformed_keys_are_none() {
        assert_eq!(parse_status_kib(SAMPLE, "VmHWM"), None);
        assert_eq!(parse_status_kib("VmRSS: nope kB\n", "VmRSS"), None);
        assert_eq!(parse_status_kib("", "VmRSS"), None);
    }

    #[test]
    fn current_readers_do_not_panic() {
        let _ = current_rss_kib();
        let _ = current_vsz_kib();
    }
}
