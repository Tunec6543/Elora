//! Tracking which volumes are connected, and handing out leases on them.
//!
//! The registry compares what the probe reports with what it knew before and
//! turns the difference into events. Presence is truth from the last refresh;
//! the persisted `online` flag is only a record of it.
//!
//! A [`VolumeLease`] says "this volume, mounted here, as of epoch N". The epoch
//! is an in-memory counter bumped on every arrival, removal or identity change
//! of that volume, so any work started under an old lease can tell that the
//! device may have come and gone since. It is deliberately separate from the
//! persisted `volumes.index_generation`, which says whether the *index* changed.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use super::identity::{IdentityMatch, match_identity};
use super::probe::VolumeProbe;
use super::{Confidence, VolumeId, VolumeSnapshot};
use crate::index::{Index, SampleCheck};
use crate::{Error, Result};

/// Permission to work on a volume at a given place, valid until its epoch changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeLease {
    pub volume_id: VolumeId,
    /// Where the volume is mounted for the lifetime of this lease.
    pub mount_point: PathBuf,
    pub epoch: u64,
}

impl VolumeLease {
    pub(crate) fn new(volume_id: VolumeId, mount_point: PathBuf, epoch: u64) -> Self {
        Self {
            volume_id,
            mount_point,
            epoch,
        }
    }

    /// The real location of a volume-relative path while this lease holds.
    pub fn absolute(&self, relative: &Path) -> PathBuf {
        self.mount_point.join(relative)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeEvent {
    Arrived {
        volume_id: VolumeId,
        mount_point: PathBuf,
        /// First time this device is seen (a new record was created).
        is_new: bool,
        confidence: Confidence,
        /// Known volumes this one could not be told apart from (a new record was created anyway).
        ambiguous_with: Vec<VolumeId>,
    },
    Removed {
        volume_id: VolumeId,
        mount_point: PathBuf,
    },
    /// Label, size, file system, read-only flag or identifiers of a connected volume changed.
    Changed {
        volume_id: VolumeId,
        mount_point: PathBuf,
    },
}

/// What was done about an index that does not belong to the mounted volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MismatchResolution {
    /// The volume has an OS-unique id, so it is the same volume with replaced
    /// content (reformat, restore): its index was reset.
    IndexReset,
    /// A different device that looked identical got a record of its own;
    /// scan under this lease.
    Split(VolumeLease),
}

enum Identified {
    Existing(VolumeId),
    New {
        confidence: Confidence,
        ambiguous_with: Vec<VolumeId>,
    },
}

pub struct VolumeRegistry {
    probe: Box<dyn VolumeProbe>,
    online: HashMap<VolumeId, VolumeSnapshot>,
    epochs: HashMap<VolumeId, u64>,
    initialized: bool,
}

impl fmt::Debug for VolumeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VolumeRegistry")
            .field("online", &self.online.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl VolumeRegistry {
    pub fn new(probe: impl VolumeProbe + 'static) -> Self {
        Self {
            probe: Box::new(probe),
            online: HashMap::new(),
            epochs: HashMap::new(),
            initialized: false,
        }
    }

    /// Asks the probe what is mounted, updates the index, and reports what changed.
    pub fn refresh(&mut self, index: &mut Index) -> Result<Vec<VolumeEvent>> {
        let mut snapshots = self.probe.snapshot()?;
        snapshots.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
        snapshots.dedup_by(|a, b| a.mount_point == b.mount_point);

        let mut events = Vec::new();
        if !self.initialized {
            // Whatever a previous (possibly crashed) run recorded, nothing is known to be connected yet.
            index.mark_all_volumes_offline()?;
            self.initialized = true;
        }

        // 1. Volumes whose mount point is gone, before anything new is matched.
        let mut gone: Vec<VolumeId> = self
            .online
            .iter()
            .filter(|(_, snapshot)| {
                !snapshots
                    .iter()
                    .any(|seen| seen.mount_point == snapshot.mount_point)
            })
            .map(|(id, _)| *id)
            .collect();
        gone.sort();
        for id in gone {
            self.take_offline(index, id, &mut events)?;
        }

        // 2. Everything that is mounted.
        for snapshot in snapshots {
            let bound = self
                .online
                .iter()
                .find(|(_, known)| known.mount_point == snapshot.mount_point)
                .map(|(id, _)| *id);

            match self.identify(index, &snapshot)? {
                Identified::Existing(id) if bound == Some(id) => {
                    self.refresh_properties(index, id, snapshot, &mut events)?;
                }
                Identified::Existing(id) => {
                    if let Some(replaced) = bound {
                        self.take_offline(index, replaced, &mut events)?;
                    }
                    if self.online.contains_key(&id) {
                        continue; // the same volume mounted a second time: keep the first
                    }
                    index.mark_volume_online(id, &snapshot)?;
                    let info = index.volume(id)?.ok_or(Error::VolumeNotFound(id.0))?;
                    self.announce(
                        id,
                        snapshot,
                        false,
                        info.confidence,
                        Vec::new(),
                        &mut events,
                    );
                }
                Identified::New {
                    confidence,
                    ambiguous_with,
                } => {
                    if let Some(replaced) = bound {
                        self.take_offline(index, replaced, &mut events)?;
                    }
                    let id = index.insert_volume(&snapshot, confidence)?;
                    self.announce(id, snapshot, true, confidence, ambiguous_with, &mut events);
                }
            }
        }
        Ok(events)
    }

    /// Records that the device of a connected volume was lost (a scan returned `Error::DeviceLost`).
    ///
    /// The volume is marked offline right away, its epoch is bumped so existing leases go stale,
    /// and a `Removed` event is returned. Does nothing (no events) if the volume is not connected.
    /// The app or job layer calls this after receiving `Error::DeviceLost`; `Index::scan` never
    /// touches the registry.
    pub fn report_device_lost(&mut self, index: &Index, id: VolumeId) -> Result<Vec<VolumeEvent>> {
        let mut events = Vec::new();
        self.take_offline(index, id, &mut events)?;
        Ok(events)
    }

    /// A lease on a connected volume, or `None` if it is not connected.
    pub fn lease(&self, id: VolumeId) -> Option<VolumeLease> {
        let snapshot = self.online.get(&id)?;
        Some(VolumeLease::new(
            id,
            snapshot.mount_point.clone(),
            self.epoch(id),
        ))
    }

    /// Whether the volume is still connected, at the same place, and nothing
    /// has come or gone since the lease was handed out.
    pub fn is_current(&self, lease: &VolumeLease) -> bool {
        self.online
            .get(&lease.volume_id)
            .is_some_and(|snapshot| snapshot.mount_point == lease.mount_point)
            && self.epoch(lease.volume_id) == lease.epoch
    }

    /// The connected volume that contains `path` (the one with the longest
    /// matching mount point), with the path relative to it.
    pub fn lease_for_path(&self, path: &Path) -> Option<(VolumeLease, PathBuf)> {
        let (id, snapshot) = self
            .online
            .iter()
            .filter(|(_, snapshot)| path.starts_with(&snapshot.mount_point))
            .max_by_key(|(_, snapshot)| snapshot.mount_point.components().count())?;
        let relative = path.strip_prefix(&snapshot.mount_point).ok()?.to_path_buf();
        Some((self.lease(*id)?, relative))
    }

    /// Call after `Error::IdentityMismatch`: the volume at this mount point is not
    /// what its index describes. A volume with an OS-unique id is the same volume
    /// with replaced content, so its index is reset; otherwise it is a different
    /// device that looked identical, and it gets a record of its own. The old
    /// volume keeps its index and is marked offline. Existing leases become stale.
    pub fn resolve_mismatch(
        &mut self,
        index: &mut Index,
        id: VolumeId,
    ) -> Result<MismatchResolution> {
        let snapshot = self
            .online
            .get(&id)
            .cloned()
            .ok_or(Error::VolumeOffline(id.0))?;
        let info = index.volume(id)?.ok_or(Error::VolumeNotFound(id.0))?;

        if info.strong_id.is_some() {
            index.reset_volume_index(id)?;
            self.bump(id);
            return Ok(MismatchResolution::IndexReset);
        }

        let new_id = index.insert_volume(&snapshot, Confidence::Ambiguous)?;
        index.set_volume_offline(id)?;
        self.online.remove(&id);
        self.bump(id);
        self.online.insert(new_id, snapshot);
        self.bump(new_id);
        let lease = self.lease(new_id).ok_or(Error::VolumeOffline(new_id.0))?;
        Ok(MismatchResolution::Split(lease))
    }

    fn epoch(&self, id: VolumeId) -> u64 {
        self.epochs.get(&id).copied().unwrap_or(0)
    }

    fn bump(&mut self, id: VolumeId) {
        *self.epochs.entry(id).or_insert(0) += 1;
    }

    fn take_offline(
        &mut self,
        index: &Index,
        id: VolumeId,
        events: &mut Vec<VolumeEvent>,
    ) -> Result<()> {
        if let Some(snapshot) = self.online.remove(&id) {
            index.set_volume_offline(id)?;
            self.bump(id);
            events.push(VolumeEvent::Removed {
                volume_id: id,
                mount_point: snapshot.mount_point,
            });
        }
        Ok(())
    }

    fn announce(
        &mut self,
        id: VolumeId,
        snapshot: VolumeSnapshot,
        is_new: bool,
        confidence: Confidence,
        ambiguous_with: Vec<VolumeId>,
        events: &mut Vec<VolumeEvent>,
    ) {
        events.push(VolumeEvent::Arrived {
            volume_id: id,
            mount_point: snapshot.mount_point.clone(),
            is_new,
            confidence,
            ambiguous_with,
        });
        self.online.insert(id, snapshot);
        self.bump(id);
    }

    fn refresh_properties(
        &mut self,
        index: &Index,
        id: VolumeId,
        snapshot: VolumeSnapshot,
        events: &mut Vec<VolumeEvent>,
    ) -> Result<()> {
        let info = index.volume(id)?.ok_or(Error::VolumeNotFound(id.0))?;
        let changed = info.label != snapshot.label
            || info.file_system != snapshot.file_system
            || info.total_bytes != snapshot.total_bytes
            || info.read_only != snapshot.read_only
            || info.media != snapshot.media
            || (info.strong_id.is_none() && snapshot.strong_id.is_some())
            || (info.serial.is_none() && snapshot.serial.is_some());
        if changed {
            index.mark_volume_online(id, &snapshot)?;
            events.push(VolumeEvent::Changed {
                volume_id: id,
                mount_point: snapshot.mount_point.clone(),
            });
        }
        self.online.insert(id, snapshot);
        Ok(())
    }

    fn identify(&self, index: &Index, snapshot: &VolumeSnapshot) -> Result<Identified> {
        let online_at: HashMap<VolumeId, PathBuf> = self
            .online
            .iter()
            .map(|(id, known)| (*id, known.mount_point.clone()))
            .collect();
        let known = index.identity_candidates(&online_at)?;
        Ok(match match_identity(&known, snapshot) {
            IdentityMatch::Strong(id) | IdentityMatch::Weak(id) => Identified::Existing(id),
            IdentityMatch::Ambiguous(ids) => match self.disambiguate(index, &ids, snapshot)? {
                Some(id) => Identified::Existing(id),
                None => Identified::New {
                    confidence: Confidence::Ambiguous,
                    ambiguous_with: ids,
                },
            },
            IdentityMatch::New => Identified::New {
                confidence: if snapshot.strong_id.is_some() {
                    Confidence::Strong
                } else {
                    Confidence::Weak
                },
                ambiguous_with: Vec::new(),
            },
        })
    }

    /// Several known volumes look like this one: the files decide, if exactly one index fits.
    fn disambiguate(
        &self,
        index: &Index,
        ids: &[VolumeId],
        snapshot: &VolumeSnapshot,
    ) -> Result<Option<VolumeId>> {
        let mut confirmed = Vec::new();
        for &id in ids {
            if index.volume_has_files(id)?
                && matches!(
                    index.verify_volume_sample(id, &snapshot.mount_point)?,
                    SampleCheck::Confirmed { .. }
                )
            {
                confirmed.push(id);
            }
        }
        Ok(match confirmed.as_slice() {
            [one] => Some(*one),
            _ => None,
        })
    }
}
