//! Deciding which known volume a snapshot is.
//!
//! The rules, in order:
//! 1. An OS-unique id (`strong_id`) that equals a known one is the same volume.
//! 2. Otherwise a *weak* match: same file system and size, and either equal serial
//!    numbers or (when a serial is missing on either side) equal labels. A different
//!    strong id on both sides, or a known volume that is connected at another mount
//!    point right now, rules a candidate out: one device cannot be in two places.
//! 3. Exactly one weak candidate is reused; several are `Ambiguous`; none is `New`.
//!
//! A weak match is only a hypothesis. The caller verifies it against the files
//! (see `Index::verify_sample`) before trusting an index with it.

use std::path::PathBuf;

use super::{VolumeId, VolumeSnapshot};

/// A known volume, reduced to what identification needs.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: VolumeId,
    pub strong_id: Option<String>,
    pub serial: Option<String>,
    pub file_system: String,
    pub label: String,
    pub total_bytes: u64,
    /// Where the volume is connected right now, if it is.
    pub online_at: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityMatch {
    Strong(VolumeId),
    Weak(VolumeId),
    Ambiguous(Vec<VolumeId>),
    New,
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub fn match_identity(known: &[Candidate], seen: &VolumeSnapshot) -> IdentityMatch {
    if let Some(strong) = seen.strong_id.as_deref() {
        let equal: Vec<VolumeId> = known
            .iter()
            .filter(|candidate| {
                candidate
                    .strong_id
                    .as_deref()
                    .is_some_and(|id| same_text(id, strong))
            })
            .map(|candidate| candidate.id)
            .collect();
        match equal.as_slice() {
            [one] => return IdentityMatch::Strong(*one),
            [] => {}
            several => return IdentityMatch::Ambiguous(several.to_vec()),
        }
    }

    let weak: Vec<VolumeId> = known
        .iter()
        .filter(|candidate| is_weak_candidate(candidate, seen))
        .map(|candidate| candidate.id)
        .collect();
    match weak.as_slice() {
        [] => IdentityMatch::New,
        [one] => IdentityMatch::Weak(*one),
        several => IdentityMatch::Ambiguous(several.to_vec()),
    }
}

fn is_weak_candidate(known: &Candidate, seen: &VolumeSnapshot) -> bool {
    if known
        .online_at
        .as_ref()
        .is_some_and(|mount| *mount != seen.mount_point)
    {
        return false;
    }
    if let (Some(a), Some(b)) = (&known.strong_id, &seen.strong_id)
        && !same_text(a, b)
    {
        return false;
    }
    if !same_text(&known.file_system, &seen.file_system) || known.total_bytes != seen.total_bytes {
        return false;
    }
    match (&known.serial, &seen.serial) {
        (Some(a), Some(b)) => same_text(a, b),
        _ => same_text(&known.label, &seen.label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(id: i64, label: &str) -> Candidate {
        Candidate {
            id: VolumeId(id),
            strong_id: None,
            serial: None,
            file_system: "NTFS".into(),
            label: label.into(),
            total_bytes: 1_000_000_000,
            online_at: None,
        }
    }

    fn seen(label: &str) -> VolumeSnapshot {
        VolumeSnapshot::new("E:\\").with_label(label)
    }

    #[test]
    fn an_equal_strong_id_is_the_same_volume() {
        let mut volume = known(1, "Old label");
        volume.strong_id = Some("GUID-1".into());
        volume.total_bytes = 5; // size and label are irrelevant when the OS id matches
        let snapshot = seen("New label").with_strong_id("guid-1");
        assert_eq!(
            match_identity(&[volume], &snapshot),
            IdentityMatch::Strong(VolumeId(1))
        );
    }

    #[test]
    fn an_unknown_strong_id_with_nothing_similar_is_new() {
        let snapshot = seen("Photos").with_strong_id("GUID-9");
        assert_eq!(
            match_identity(&[known(1, "Backup")], &snapshot),
            IdentityMatch::New
        );
    }

    #[test]
    fn a_different_strong_id_rules_out_an_otherwise_identical_volume() {
        let mut volume = known(1, "USB");
        volume.strong_id = Some("GUID-1".into());
        let snapshot = seen("USB").with_strong_id("GUID-2");
        assert_eq!(match_identity(&[volume], &snapshot), IdentityMatch::New);
    }

    #[test]
    fn a_weakly_known_volume_that_gains_a_strong_id_is_matched_for_upgrade() {
        let snapshot = seen("USB").with_strong_id("GUID-1");
        assert_eq!(
            match_identity(&[known(1, "USB")], &snapshot),
            IdentityMatch::Weak(VolumeId(1))
        );
    }

    #[test]
    fn label_file_system_and_size_identify_a_volume_without_serial() {
        assert_eq!(
            match_identity(&[known(1, "Backup")], &seen("backup")),
            IdentityMatch::Weak(VolumeId(1))
        );
        assert_eq!(
            match_identity(&[known(1, "Backup")], &seen("Other")),
            IdentityMatch::New
        );
    }

    #[test]
    fn equal_serials_survive_a_relabel_and_different_serials_do_not_match() {
        let mut volume = known(1, "Old name");
        volume.serial = Some("ABCD-1234".into());
        let relabeled = seen("New name").with_serial("abcd-1234");
        assert_eq!(
            match_identity(std::slice::from_ref(&volume), &relabeled),
            IdentityMatch::Weak(VolumeId(1))
        );
        let other_device = seen("Old name").with_serial("FFFF-0000");
        assert_eq!(match_identity(&[volume], &other_device), IdentityMatch::New);
    }

    #[test]
    fn a_reformat_or_resize_is_a_new_volume() {
        let volume = known(1, "USB");
        assert_eq!(
            match_identity(
                std::slice::from_ref(&volume),
                &seen("USB").with_file_system("exFAT")
            ),
            IdentityMatch::New
        );
        assert_eq!(
            match_identity(&[volume], &seen("USB").with_total_bytes(2_000_000_000)),
            IdentityMatch::New
        );
    }

    #[test]
    fn several_indistinguishable_candidates_are_ambiguous() {
        let result = match_identity(
            &[known(1, "USB"), known(2, "USB"), known(3, "Other")],
            &seen("USB"),
        );
        assert_eq!(
            result,
            IdentityMatch::Ambiguous(vec![VolumeId(1), VolumeId(2)])
        );
    }

    #[test]
    fn a_volume_connected_elsewhere_cannot_be_the_same_device() {
        // two identical sticks plugged in at once are two devices
        let mut first = known(1, "USB");
        first.online_at = Some(PathBuf::from("E:\\"));
        let second_stick = VolumeSnapshot::new("F:\\").with_label("USB");
        assert_eq!(
            match_identity(std::slice::from_ref(&first), &second_stick),
            IdentityMatch::New
        );
        // ...but the same mount point is the same volume
        assert_eq!(
            match_identity(&[first], &seen("USB")),
            IdentityMatch::Weak(VolumeId(1))
        );
    }

    #[test]
    fn strong_matches_ignore_where_the_volume_is_connected() {
        let mut volume = known(1, "X");
        volume.strong_id = Some("GUID-1".into());
        volume.online_at = Some(PathBuf::from("D:\\"));
        let snapshot = VolumeSnapshot::new("F:\\").with_strong_id("GUID-1");
        assert_eq!(
            match_identity(&[volume], &snapshot),
            IdentityMatch::Strong(VolumeId(1))
        );
    }
}
