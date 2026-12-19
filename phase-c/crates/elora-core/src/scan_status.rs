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
    /// When the scan finished its lease could not be confirmed current. This includes the case where the
    /// guard could not determine the volume's identity: it does not necessarily mean that the same
    /// volume was positively confirmed.
    LeaseStale,
    /// When the scan finished a different device was found where its volume was.
    IdentityChanged,
    /// The volume's index was changed by someone else (its `index_generation` moved) while the
    /// scan was running, so the staged result was refused instead of being applied on top of it.
    IndexChanged,
    /// The scan's stage outgrew the staging cap or the staging disk filled up. The index is
    /// untouched.
    StagingFull,
}

impl InterruptReason {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeviceLost => "device_lost",
            Self::LeaseStale => "lease_stale",
            Self::IdentityChanged => "identity_changed",
            Self::IndexChanged => "index_changed",
            Self::StagingFull => "staging_full",
        }
    }

    /// Parses a stored value; `None` for anything unknown.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "device_lost" => Some(Self::DeviceLost),
            "lease_stale" => Some(Self::LeaseStale),
            "identity_changed" => Some(Self::IdentityChanged),
            "index_changed" => Some(Self::IndexChanged),
            "staging_full" => Some(Self::StagingFull),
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
        assert_eq!(InterruptReason::parse("staging_overflow"), None);
    }

    #[test]
    fn the_new_reasons_round_trip_through_their_stored_text() {
        for (reason, text) in [
            (InterruptReason::DeviceLost, "device_lost"),
            (InterruptReason::LeaseStale, "lease_stale"),
            (InterruptReason::IdentityChanged, "identity_changed"),
            (InterruptReason::IndexChanged, "index_changed"),
            (InterruptReason::StagingFull, "staging_full"),
        ] {
            assert_eq!(reason.as_str(), text);
            assert_eq!(InterruptReason::parse(text), Some(reason));
        }
        assert_eq!(InterruptReason::parse("lease-stale"), None);
    }
}
