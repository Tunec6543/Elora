//! Status of a scan run as stored in `scans.status`, and why a scan was interrupted.

/// Lifecycle state of one scan run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
    /// Stopped by something outside the scan itself; see [`InterruptReason`].
    /// The previous index is unchanged.
    Interrupted,
}

impl ScanStatus {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    /// Parses a stored value; `None` for anything unknown.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "cancelled" => Self::Cancelled,
            "failed" => Self::Failed,
            "interrupted" => Self::Interrupted,
            _ => return None,
        })
    }
}

/// Why a scan is [`ScanStatus::Interrupted`]. More reasons are added by later
/// migrations when the code that produces them exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptReason {
    /// The device was disconnected or lost during the scan (definitive, or a
    /// suspicion already confirmed by a re-probe).
    DeviceLost,
}

impl InterruptReason {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeviceLost => "device_lost",
        }
    }

    /// Parses a stored value; `None` for anything unknown.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "device_lost" => Some(Self::DeviceLost),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_text_round_trips() {
        for status in [
            ScanStatus::Running,
            ScanStatus::Completed,
            ScanStatus::Cancelled,
            ScanStatus::Failed,
            ScanStatus::Interrupted,
        ] {
            assert_eq!(ScanStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(
            InterruptReason::parse(InterruptReason::DeviceLost.as_str()),
            Some(InterruptReason::DeviceLost)
        );
        assert_eq!(ScanStatus::parse("paused"), None);
        assert_eq!(ScanStatus::parse(""), None);
        assert_eq!(InterruptReason::parse("staging_full"), None);
    }
}
