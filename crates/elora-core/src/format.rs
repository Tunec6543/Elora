//! Plain-text size formatting for logs and diagnostics.
//!
//! User-facing formatting (localized sizes and dates) belongs to the frontend.
//! The prototype's `format_modified` was dropped on purpose: date display is a
//! UI concern (`Intl.DateTimeFormat`) and would pull `chrono` into the core.

/// Bytes to gigabytes (binary, 1024^3).
pub fn format_gb(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

/// Human-readable size: `512 B`, `1.5 MB`, ...
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_without_decimals() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1023), "1023 B");
    }

    #[test]
    fn formats_binary_units() {
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn caps_at_terabytes() {
        assert_eq!(format_size(2048 * 1024 * 1024 * 1024 * 1024), "2048.0 TB");
        assert_eq!(format_size(u64::MAX).split(' ').nth(1), Some("TB"));
    }

    #[test]
    fn converts_to_gigabytes() {
        assert!((format_gb(1024 * 1024 * 1024) - 1.0).abs() < f64::EPSILON);
    }
}
