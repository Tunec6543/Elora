use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct SearchResult {
    pub name: String,
    pub path: PathBuf,
    pub extension: Option<String>,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub drive: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultSort {
    #[default]
    Name,
    Size,
    Modified,
}

pub struct ScanReport {
    pub matched_count: usize,
    pub visited_count: usize,
    pub cancelled: bool,
    pub truncated: bool,
    pub disconnected_drives: Vec<PathBuf>,
    pub inaccessible_paths: Vec<PathBuf>,
    pub access_error_count: usize,
}

pub fn sort_results(results: &mut [SearchResult], key: ResultSort, ascending: bool) {
    results.sort_by(|left, right| {
        let order = match key {
            ResultSort::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
            ResultSort::Size => left.size.cmp(&right.size),
            ResultSort::Modified => left.modified.cmp(&right.modified),
        }
        .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        .then_with(|| left.path.cmp(&right.path));

        if ascending { order } else { order.reverse() }
    });
}

impl ScanReport {
    pub fn empty() -> Self {
        Self {
            matched_count: 0,
            visited_count: 0,
            cancelled: false,
            truncated: false,
            disconnected_drives: Vec::new(),
            inaccessible_paths: Vec::new(),
            access_error_count: 0,
        }
    }

    pub fn has_access_errors(&self) -> bool {
        self.access_error_count > 0
    }
}
