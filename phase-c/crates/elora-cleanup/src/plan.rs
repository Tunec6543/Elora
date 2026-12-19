//! Explicit selection -> deterministic cleanup plan (pure: no filesystem access).
//!
//! The caller picks items from existing engine results; nothing is ever selected automatically.
//! Every selection becomes an item. An item that fails any selection-time check is kept in the plan
//! as `Blocked` with its reason, so nothing is dropped silently and a run can report it.
//!
//! Duplicate copies are cross-checked between the engine's [`DuplicatePlan`] and the
//! [`DuplicateReport`] it was made from: the report carries the per-copy modification time that the
//! plan model does not, and any disagreement blocks the item.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use elora_core::duplicates::{DuplicateFile, DuplicateGroup, DuplicateReport};
use elora_core::volume::{VolumeId, VolumeInfo};
use elora_engine::{
    DuplicateAction, DuplicatePlan, DuplicatePlanStatus, Evidence, ProtectionPolicy,
    ProtectionVerdict, RULE_LARGE_DIRECTORY, RULE_LARGE_FILE, RULE_OLD_LARGE_FILE, Recommendation,
    SkipReason, map_to_volume_relative,
};

use crate::model::{
    BlockReason, CleanupPlan, DeletionMode, ExpectedFile, ItemId, ItemOrigin, ItemStatus, PlanItem,
    PlanKeeper, PlanPath, PlanStatus,
};

/// Builds a [`CleanupPlan`] from explicit selections.
#[derive(Debug)]
pub struct PlanBuilder {
    volume_id: VolumeId,
    mount_point: PathBuf,
    index_generation: u64,
    mode: DeletionMode,
    protection: ProtectionPolicy,
    status: PlanStatus,
    items: Vec<PlanItem>,
    scopes: Vec<PathBuf>,
    scope_unknown: bool,
}

impl PlanBuilder {
    /// Starts a plan for `volume`, whose live mount point is `mount_point`. The volume's
    /// `index_generation` is the generation the selected source data must come from. An offline
    /// or read-only volume yields a plan that is not executable.
    pub fn new(volume: &VolumeInfo, mount_point: impl Into<PathBuf>) -> Self {
        let status = if !volume.online {
            PlanStatus::Skipped(SkipReason::Offline)
        } else if volume.read_only {
            PlanStatus::Skipped(SkipReason::ReadOnly)
        } else {
            PlanStatus::Ready
        };
        Self {
            volume_id: volume.id,
            mount_point: mount_point.into(),
            index_generation: volume.index_generation,
            mode: DeletionMode::default(),
            protection: ProtectionPolicy::new(),
            status,
            items: Vec::new(),
            scopes: Vec::new(),
            scope_unknown: false,
        }
    }

    /// Declares a cleanup scope (a volume-relative directory, e.g. the scanned root's scope) that the
    /// selections come from. Needed for recommendations, which do not carry their root's scope;
    /// without it their scope is the whole volume.
    pub fn scope(&mut self, relative: &str) -> &mut Self {
        let path = self.mount_point.join(relative);
        if !self.scopes.contains(&path) {
            self.scopes.push(path);
        }
        self
    }

    /// Sets the removal mode (default: Recycle Bin).
    #[must_use]
    pub fn mode(mut self, mode: DeletionMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the protected-path policy applied to every selection and again at execution. The
    /// built-in prefixes are always part of a [`ProtectionPolicy`].
    #[must_use]
    pub fn protection(mut self, protection: ProtectionPolicy) -> Self {
        self.protection = protection;
        self
    }

    fn push(
        &mut self,
        origin: ItemOrigin,
        paths: Vec<PlanPath>,
        expected: Option<ExpectedFile>,
        content_hash: Option<String>,
        keeper: Option<PlanKeeper>,
        status: ItemStatus,
    ) -> ItemId {
        let id = ItemId(self.items.len());
        self.items.push(PlanItem {
            id,
            origin,
            paths,
            expected,
            content_hash,
            keeper,
            status,
        });
        id
    }

    fn blocked(&mut self, origin: ItemOrigin, path: &Path, reason: BlockReason) -> ItemId {
        let paths = vec![PlanPath {
            relative: PathBuf::new(),
            absolute: path.to_path_buf(),
        }];
        self.push(origin, paths, None, None, None, ItemStatus::Blocked(reason))
    }

    fn plan_path(&self, relative: PathBuf) -> PlanPath {
        PlanPath {
            absolute: self.mount_point.join(&relative),
            relative,
        }
    }

    /// Selects one extra physical copy (with all its hard-link aliases) of a duplicate group for
    /// removal. `copy_path` is any path of that copy. Only `Delete` actions can be selected.
    pub fn select_duplicate_copy(
        &mut self,
        plan: &DuplicatePlan,
        report: &DuplicateReport,
        group_hash: &str,
        copy_path: &Path,
    ) -> ItemId {
        let origin = ItemOrigin::DuplicateCopy {
            group_hash: group_hash.to_string(),
        };
        match self.duplicate_item(plan, report, group_hash, copy_path) {
            Ok((paths, expected, hash, keeper)) => {
                let scope = self.mount_point.join(&plan.root_scope);
                if !self.scopes.contains(&scope) {
                    self.scopes.push(scope);
                }
                self.push(
                    origin,
                    paths,
                    Some(expected),
                    Some(hash),
                    Some(keeper),
                    ItemStatus::Selected,
                )
            }
            Err(reason) => self.blocked(origin, copy_path, reason),
        }
    }

    fn duplicate_item(
        &self,
        plan: &DuplicatePlan,
        report: &DuplicateReport,
        group_hash: &str,
        copy_path: &Path,
    ) -> Result<(Vec<PlanPath>, ExpectedFile, String, PlanKeeper), BlockReason> {
        if plan.volume_id != self.volume_id
            || plan.mount_point != self.mount_point
            || plan.index_generation != self.index_generation
        {
            return Err(BlockReason::VolumeMismatch);
        }
        if plan.status != DuplicatePlanStatus::Ready {
            return Err(BlockReason::PlanNotReady);
        }
        let plan_group = plan
            .groups
            .iter()
            .find(|group| group.hash == group_hash)
            .ok_or(BlockReason::InconsistentSource)?;
        let report_group: &DuplicateGroup = report
            .groups
            .iter()
            .find(|group| group.hash == group_hash)
            .ok_or(BlockReason::InconsistentSource)?;
        if plan_group.size != report_group.size {
            return Err(BlockReason::InconsistentSource);
        }
        let action = plan_group
            .actions
            .iter()
            .find(|action| action_paths(action).iter().any(|path| path == copy_path))
            .ok_or(BlockReason::InconsistentSource)?;
        let DuplicateAction::Delete { paths } = action else {
            return Err(BlockReason::UnsupportedAction);
        };
        let keeper_path = plan_group
            .keeper
            .as_ref()
            .ok_or(BlockReason::InconsistentSource)?;

        // The report copy must be exactly the action's path set.
        let wanted: HashSet<&PathBuf> = paths.iter().collect();
        let copy: &DuplicateFile = report_group
            .files
            .iter()
            .find(|file| {
                let have: HashSet<&PathBuf> = std::iter::once(&file.path)
                    .chain(file.also_linked.iter())
                    .collect();
                have == wanted
            })
            .ok_or(BlockReason::InconsistentSource)?;
        let keeper_file = report_group
            .files
            .iter()
            .find(|file| &file.path == keeper_path)
            .ok_or(BlockReason::InconsistentSource)?;
        let (Some(copy_modified), Some(keeper_modified)) = (copy.modified, keeper_file.modified)
        else {
            return Err(BlockReason::MissingExpectedMetadata);
        };

        let map = |absolute: &Path| -> Result<PathBuf, BlockReason> {
            let relative = map_to_volume_relative(absolute, &plan.mount_point, &plan.root_scope)
                .ok_or(BlockReason::UnverifiedPath)?;
            match self
                .protection
                .verdict_mapped_file(absolute, &plan.mount_point, &plan.root_scope)
            {
                ProtectionVerdict::Safe => Ok(relative),
                ProtectionVerdict::Protected => Err(BlockReason::Protected),
                ProtectionVerdict::Unverified => Err(BlockReason::UnverifiedPath),
            }
        };
        let mut plan_paths = Vec::with_capacity(paths.len());
        for path in paths {
            plan_paths.push(self.plan_path(map(path)?));
        }
        let keeper_relative = map(keeper_path)?;
        let keeper_key = path_key(&keeper_relative);
        if plan_paths
            .iter()
            .any(|path| path_key(&path.relative) == keeper_key)
        {
            return Err(BlockReason::KeeperInDeletePaths);
        }
        if plan_group.hash.is_empty() || report_group.hash != plan_group.hash {
            return Err(BlockReason::InconsistentSource);
        }
        Ok((
            plan_paths,
            ExpectedFile {
                size: plan_group.size,
                modified: copy_modified,
            },
            plan_group.hash.clone(),
            PlanKeeper {
                path: self.plan_path(keeper_relative),
                expected: ExpectedFile {
                    size: plan_group.size,
                    modified: keeper_modified,
                },
            },
        ))
    }

    /// Selects one file recommendation (`large_file` or `old_large_file`) for removal. Directory
    /// and duplicate recommendations cannot be selected this way.
    pub fn select_recommendation(&mut self, recommendation: &Recommendation) -> ItemId {
        let origin = ItemOrigin::Recommendation {
            rule_id: recommendation.rule_id.to_string(),
        };
        let absolute = self.mount_point.join(&recommendation.path);
        match self.recommendation_item(recommendation) {
            Ok((path, expected)) => {
                self.scope_unknown = true;
                self.push(
                    origin,
                    vec![path],
                    Some(expected),
                    None,
                    None,
                    ItemStatus::Selected,
                )
            }
            Err(reason) => self.blocked(origin, &absolute, reason),
        }
    }

    fn recommendation_item(
        &self,
        recommendation: &Recommendation,
    ) -> Result<(PlanPath, ExpectedFile), BlockReason> {
        if recommendation.volume_id != self.volume_id {
            return Err(BlockReason::VolumeMismatch);
        }
        match recommendation.rule_id {
            RULE_LARGE_FILE | RULE_OLD_LARGE_FILE => {}
            RULE_LARGE_DIRECTORY => return Err(BlockReason::Directory),
            _ => return Err(BlockReason::UnsupportedRule),
        }
        if !recommendation.related_paths.is_empty() || recommendation.duplicate_hash.is_some() {
            return Err(BlockReason::InconsistentSource);
        }
        let size = recommendation
            .evidence
            .iter()
            .find_map(|evidence| match evidence {
                Evidence::SizeBytes(bytes) => Some(*bytes),
                _ => None,
            });
        let modified = recommendation
            .evidence
            .iter()
            .find_map(|evidence| match evidence {
                Evidence::ModifiedAt(seconds) => Some(*seconds),
                _ => None,
            });
        let (Some(size), Some(modified)) = (size, modified) else {
            return Err(BlockReason::MissingExpectedMetadata);
        };
        let path = self.plan_path(recommendation.path.clone());
        let verdicts = [
            self.protection.verdict_relative_file(&path.relative),
            self.protection.verdict_absolute_file(&path.absolute),
        ];
        if verdicts.contains(&ProtectionVerdict::Unverified) {
            return Err(BlockReason::UnverifiedPath);
        }
        if verdicts.contains(&ProtectionVerdict::Protected) {
            return Err(BlockReason::Protected);
        }
        Ok((path, ExpectedFile { size, modified }))
    }

    /// Finishes the plan. Cross-item safety is applied here: a path selected twice, and any path
    /// that is the keeper of another selected group, blocks the later/offending item.
    pub fn build(mut self) -> CleanupPlan {
        let keepers: HashSet<String> = self
            .items
            .iter()
            .filter(|item| item.status == ItemStatus::Selected)
            .filter_map(|item| item.keeper.as_ref())
            .map(|keeper| path_key(&keeper.path.relative))
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        for item in &mut self.items {
            if item.status != ItemStatus::Selected {
                continue;
            }
            let keys: Vec<String> = item
                .paths
                .iter()
                .map(|path| path_key(&path.relative))
                .collect();
            if keys.iter().any(|key| keepers.contains(key)) {
                item.status = ItemStatus::Blocked(BlockReason::KeeperInDeletePaths);
                continue;
            }
            if keys.iter().any(|key| seen.contains(key)) {
                item.status = ItemStatus::Blocked(BlockReason::DuplicateSelection);
                continue;
            }
            seen.extend(keys);
        }
        // A recommendation does not name its root: unless the caller declared scopes, the whole
        // volume counts as the cleanup scope (fail closed for the audit placement rule).
        if self.scope_unknown && self.scopes.is_empty() {
            self.scopes.push(self.mount_point.clone());
        }
        CleanupPlan {
            scopes: self.scopes,
            volume_id: self.volume_id,
            mount_point: self.mount_point,
            index_generation: self.index_generation,
            mode: self.mode,
            protection: self.protection,
            status: self.status,
            items: self.items,
        }
    }
}

fn action_paths(action: &DuplicateAction) -> &[PathBuf] {
    match action {
        DuplicateAction::Delete { paths }
        | DuplicateAction::HardLink { paths, .. }
        | DuplicateAction::Leave { paths, .. } => paths,
    }
}

/// Case- and separator-insensitive key: two paths that could be the same file never compare
/// different (conservative on every platform).
pub(crate) fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    // `\\?\C:\x` (verbatim, as `canonicalize` returns on Windows) names the same file as `C:\x`.
    if let Some(rest) = text.strip_prefix("//?/unc/") {
        return format!("//{rest}");
    }
    match text.strip_prefix("//?/") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::path_key;

    #[test]
    fn verbatim_windows_prefixes_compare_equal_to_the_plain_path() {
        assert_eq!(
            path_key(Path::new("\\\\?\\C:\\Data\\A.bin")),
            path_key(Path::new("c:/data/a.bin"))
        );
        assert_eq!(
            path_key(Path::new("//?/UNC/srv/share/x")),
            path_key(Path::new("\\\\srv\\share\\x"))
        );
        assert_ne!(
            path_key(Path::new("C:\\data\\a")),
            path_key(Path::new("C:\\data\\b"))
        );
        assert_eq!(
            path_key(Path::new("/vol/Data")),
            "/vol/data",
            "posix paths keep their root"
        );
    }
}
