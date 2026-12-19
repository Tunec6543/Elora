//! Sample check: do the stored files exist on the volume that is mounted now?
//!
//! A weak identity match is only a hypothesis (two sticks with the same label and
//! size look alike). Before an index is diffed against a mounted volume, about
//! [`SAMPLE_SIZE`] stored files are looked up on it: a file counts as matching
//! when it exists at the same relative path with the same size.
//!
//! Modification times are deliberately not compared: FAT/exFAT keep local time,
//! so a daylight-saving change shifts every file and would look like a new device.
//! The threshold is low (see [`SampleCheck::classify`]) because a drive whose
//! owner deleted most files is still the same drive; a different device shares
//! almost no (path, size) pairs.

use std::path::Path;

use super::Index;
use super::queries::PathResolver;
use crate::Result;
use crate::device_error::classify_io;
use crate::device_watch::DeviceWatch;
use crate::fs::FileKind;
use crate::volume::VolumeId;

/// How many stored files are checked.
pub const SAMPLE_SIZE: usize = 20;
/// Result of a sample check that can also notice a lost device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sampled {
    Check(SampleCheck),
    /// The device is lost (decided by the `DeviceWatch`); nothing can be said about identity.
    DeviceLost,
}

/// Below this many checked files a failure is not conclusive (a single changed file would decide it).
const MIN_CONCLUSIVE: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleCheck {
    /// Nothing is indexed yet, so there is nothing to compare.
    NoSample,
    /// Too few files to tell; callers proceed.
    Inconclusive { checked: u32, matched: u32 },
    /// At least a fifth of the sampled files are there with the same size.
    Confirmed { checked: u32, matched: u32 },
    /// Most sampled files are missing or different: not the volume that was indexed.
    Mismatch { checked: u32, matched: u32 },
}

impl SampleCheck {
    pub fn is_mismatch(self) -> bool {
        matches!(self, Self::Mismatch { .. })
    }

    /// `matched` out of `checked` sampled files exist with the same size.
    fn classify(checked: u32, matched: u32) -> Self {
        if checked == 0 {
            Self::NoSample
        } else if matched * 5 >= checked {
            Self::Confirmed { checked, matched }
        } else if checked < MIN_CONCLUSIVE {
            Self::Inconclusive { checked, matched }
        } else {
            Self::Mismatch { checked, matched }
        }
    }
}

impl Index {
    /// Checks the indexed files of every root of a volume against the mounted volume.
    pub fn verify_volume_sample(
        &self,
        volume: VolumeId,
        mount_point: &Path,
    ) -> Result<SampleCheck> {
        let roots: Vec<i64> = self
            .roots_of_volume(volume)?
            .into_iter()
            .map(|root| root.id)
            .collect();
        self.verify_sample(&roots, mount_point)
    }

    /// Like [`Index::verify_volume_sample`], but a lost device is reported as
    /// [`Sampled::DeviceLost`] instead of looking like a different device. Used by `scan`.
    pub(crate) fn verify_volume_sample_watched(
        &self,
        volume: VolumeId,
        mount_point: &Path,
        watch: &mut DeviceWatch,
    ) -> Result<Sampled> {
        let roots: Vec<i64> = self
            .roots_of_volume(volume)?
            .into_iter()
            .map(|root| root.id)
            .collect();
        self.sample(&roots, mount_point, Some(watch))
    }

    /// Checks indexed files of the given roots against `mount_point`.
    /// Reads the index and stats files; takes no write lock.
    pub fn verify_sample(&self, root_ids: &[i64], mount_point: &Path) -> Result<SampleCheck> {
        match self.sample(root_ids, mount_point, None)? {
            Sampled::Check(check) => Ok(check),
            Sampled::DeviceLost => Err(crate::Error::System(
                "sample check reported a lost device without a device watch".to_string(),
            )),
        }
    }

    fn sample(
        &self,
        root_ids: &[i64],
        mount_point: &Path,
        mut watch: Option<&mut DeviceWatch>,
    ) -> Result<Sampled> {
        if root_ids.is_empty() {
            return Ok(Sampled::Check(SampleCheck::NoSample));
        }
        let placeholders = vec!["?"; root_ids.len()].join(",");
        let count: i64 = self.connection().query_row(
            &format!(
                "SELECT COUNT(*) FROM entries WHERE is_dir = 0 AND root_id IN ({placeholders})"
            ),
            rusqlite::params_from_iter(root_ids),
            |row| row.get(0),
        )?;
        if count == 0 {
            return Ok(Sampled::Check(SampleCheck::NoSample));
        }
        // Every `step`-th file by id: spread over the tree without sorting it.
        let step = (count / SAMPLE_SIZE as i64).max(1);
        let mut statement = self.connection().prepare(&format!(
            "SELECT parent_id, name, size FROM entries
             WHERE is_dir = 0 AND root_id IN ({placeholders}) AND id % {step} = 0
             ORDER BY id LIMIT {SAMPLE_SIZE}"
        ))?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(root_ids), |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut resolver = PathResolver::new(self.connection())?;
        let (mut checked, mut matched) = (0_u32, 0_u32);
        for (parent, name, size) in rows {
            let Some(parent) = parent else { continue };
            checked += 1;
            let path = mount_point.join(resolver.directory(parent)?).join(name);
            let metadata = match self.fs().symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    if let Some(watch) = watch.as_deref_mut()
                        && watch.observe(classify_io(&error), 1)?
                    {
                        return Ok(Sampled::DeviceLost);
                    }
                    continue;
                }
            };
            if metadata.kind == FileKind::File
                && i64::try_from(metadata.len).is_ok_and(|len| len == size)
            {
                matched += 1;
            }
        }
        Ok(Sampled::Check(SampleCheck::classify(checked, matched)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_thresholds() {
        assert_eq!(SampleCheck::classify(0, 0), SampleCheck::NoSample);
        assert!(matches!(
            SampleCheck::classify(20, 20),
            SampleCheck::Confirmed { .. }
        ));
        assert!(
            matches!(SampleCheck::classify(20, 4), SampleCheck::Confirmed { .. }),
            "a fifth is enough"
        );
        assert!(matches!(
            SampleCheck::classify(20, 3),
            SampleCheck::Mismatch { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(20, 0),
            SampleCheck::Mismatch { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(5, 1),
            SampleCheck::Confirmed { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(5, 0),
            SampleCheck::Mismatch { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(3, 0),
            SampleCheck::Mismatch { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(2, 0),
            SampleCheck::Inconclusive { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(1, 0),
            SampleCheck::Inconclusive { .. }
        ));
        assert!(matches!(
            SampleCheck::classify(1, 1),
            SampleCheck::Confirmed { .. }
        ));
    }
}
