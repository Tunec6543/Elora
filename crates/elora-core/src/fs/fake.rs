//! An in-memory filesystem with fault injection, for tests only.
//!
//! Model:
//! - *Devices* hold a tree. A device is *mounted* at a mount point (any path:
//!   `/m/usb`, `E:\`); a path belongs to the mount with the longest matching prefix.
//!   Moving a device to another mount point is a drive-letter reassignment;
//!   mounting another device at the same point is a different device on the same letter.
//! - Every call through the [`Fs`] trait is counted. *Rules* decide what happens to a
//!   call: fail it with an error, hang it until released, slow it down, or pull the
//!   device (all later calls on it fail). Rules can be limited to one operation, to a
//!   path prefix, to calls from the Nth on, and can skip the first few matches.
//! - Set-up methods (`mkdir`, `write`, ...) bypass rules and connection state.
//!
//! The fake is case-sensitive and has no permissions; faults stand in for those.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{FileId, FileKind, Fs, FsEntry, FsFile, FsMetadata};

/// An error to hand back: a plain kind, or a raw OS error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorSpec {
    Kind(io::ErrorKind),
    Raw(i32),
}

/// The code the fake returns for a lost device: the running OS's *definitive* device-loss code
/// (Linux `ENODEV`, Windows `ERROR_DEVICE_REMOVED`), so the scanner classifies it the same way
/// on both platforms.
#[cfg(windows)]
pub(crate) const DEVICE_GONE_CODE: i32 = 1617;
#[cfg(not(windows))]
pub(crate) const DEVICE_GONE_CODE: i32 = 19;

/// The running OS's *suspect* device-loss code (Linux `EIO`, Windows `ERROR_IO_DEVICE`).
#[cfg(windows)]
pub(crate) const SUSPECT_CODE: i32 = 1117;
#[cfg(not(windows))]
pub(crate) const SUSPECT_CODE: i32 = 5;

impl ErrorSpec {
    /// Definitive device loss on the running OS (see [`DEVICE_GONE_CODE`]).
    pub(crate) const DEVICE_GONE: Self = Self::Raw(DEVICE_GONE_CODE);
    /// Windows `ERROR_NOT_READY`.
    pub(crate) const NOT_READY: Self = Self::Raw(21);
    /// Suspect device loss on the running OS (see [`SUSPECT_CODE`]).
    pub(crate) const IO_ERROR: Self = Self::Raw(SUSPECT_CODE);
    pub(crate) const ACCESS_DENIED: Self = Self::Kind(io::ErrorKind::PermissionDenied);
    pub(crate) const NOT_FOUND: Self = Self::Kind(io::ErrorKind::NotFound);

    fn to_error(self) -> io::Error {
        match self {
            Self::Kind(kind) => io::Error::new(kind, "injected fault"),
            Self::Raw(code) => io::Error::from_raw_os_error(code),
        }
    }
}

/// The operations that are counted and can be targeted by rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Op {
    ReadDir,
    /// Fetching the next item of a directory listing.
    ReadDirNext,
    /// `symlink_metadata`.
    Metadata,
    Open,
    /// `metadata()` of an open file.
    FileMetadata,
    Read,
    FileId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceId(pub(crate) usize);

#[derive(Debug, Default)]
struct GateState {
    released: bool,
    blocked: usize,
}

#[derive(Debug, Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn block(&self) {
        let mut state = self.lock();
        state.blocked += 1;
        self.changed.notify_all();
        let mut state = self
            .changed
            .wait_while(state, |state| !state.released)
            .unwrap_or_else(PoisonError::into_inner);
        state.blocked -= 1;
        self.changed.notify_all();
    }

    fn release(&self) {
        self.lock().released = true;
        self.changed.notify_all();
    }
}

/// Releases hung calls when dropped, so a failing test cannot leave threads stuck.
#[derive(Debug)]
pub(crate) struct HangGuard(Arc<Gate>);

impl HangGuard {
    /// Waits until at least `count` calls are blocked; `false` on timeout.
    pub(crate) fn wait_until_blocked(&self, count: usize, timeout: Duration) -> bool {
        let state = self.0.lock();
        let (state, _) = self
            .0
            .changed
            .wait_timeout_while(state, timeout, |state| state.blocked < count)
            .unwrap_or_else(PoisonError::into_inner);
        state.blocked >= count
    }

    pub(crate) fn blocked(&self) -> usize {
        self.0.lock().blocked
    }

    pub(crate) fn release(&self) {
        self.0.release();
    }
}

impl Drop for HangGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[derive(Clone, Debug)]
enum Action {
    Fail(ErrorSpec),
    Hang(Arc<Gate>),
    Sleep(Duration),
    Disconnect(DeviceId),
}

/// What to do to which calls. Build with [`Rule::fail`] and friends, narrow with the builders.
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    op: Option<Op>,
    under: Option<PathBuf>,
    from_call: u64,
    skip: u64,
    times: Option<u64>,
    action: Action,
    seen: u64,
    fired: u64,
}

impl Rule {
    fn new(action: Action) -> Self {
        Self {
            op: None,
            under: None,
            from_call: 0,
            skip: 0,
            times: None,
            action,
            seen: 0,
            fired: 0,
        }
    }

    pub(crate) fn fail(spec: ErrorSpec) -> Self {
        Self::new(Action::Fail(spec))
    }

    pub(crate) fn sleep(duration: Duration) -> Self {
        Self::new(Action::Sleep(duration))
    }

    /// The device is pulled when the rule fires; that call and every later one on it fail.
    pub(crate) fn disconnect(device: DeviceId) -> Self {
        Self::new(Action::Disconnect(device))
    }

    /// A rule that blocks matching calls until the guard is released or dropped.
    pub(crate) fn hang() -> (Self, HangGuard) {
        let gate = Arc::new(Gate::default());
        (Self::new(Action::Hang(Arc::clone(&gate))), HangGuard(gate))
    }

    pub(crate) fn op(mut self, op: Op) -> Self {
        self.op = Some(op);
        self
    }

    pub(crate) fn under(mut self, path: impl Into<PathBuf>) -> Self {
        self.under = Some(path.into());
        self
    }

    /// Only calls whose global sequence number (1-based, all operations) is at least `n`.
    pub(crate) fn from_call(mut self, n: u64) -> Self {
        self.from_call = n;
        self
    }

    /// Lets the first `n` matching calls through.
    pub(crate) fn skip(mut self, n: u64) -> Self {
        self.skip = n;
        self
    }

    /// Fires at most `n` times (default: every matching call).
    pub(crate) fn times(mut self, n: u64) -> Self {
        self.times = Some(n);
        self
    }

    fn matches(&self, op: Op, path: &Path, call: u64) -> bool {
        self.op.is_none_or(|wanted| wanted == op)
            && self
                .under
                .as_ref()
                .is_none_or(|prefix| path.starts_with(prefix))
            && call >= self.from_call
    }
}

#[derive(Debug)]
struct FileData {
    inode: u64,
    content: Vec<u8>,
    modified: SystemTime,
}

#[derive(Clone, Debug)]
enum Node {
    Dir {
        children: BTreeMap<OsString, Node>,
        /// A Windows-style reparse point (junction): a directory that must not be followed.
        reparse: bool,
    },
    File(Arc<FileData>),
    Symlink,
}

impl Node {
    fn empty_dir() -> Self {
        Self::Dir {
            children: BTreeMap::new(),
            reparse: false,
        }
    }

    fn kind(&self) -> FileKind {
        match self {
            Self::Dir { .. } => FileKind::Dir,
            Self::File(_) => FileKind::File,
            Self::Symlink => FileKind::Symlink,
        }
    }

    fn metadata(&self) -> FsMetadata {
        match self {
            Self::Dir { reparse, .. } => FsMetadata {
                kind: FileKind::Dir,
                len: 0,
                modified: None,
                reparse_point: *reparse,
            },
            Self::File(data) => FsMetadata {
                kind: FileKind::File,
                len: data.content.len() as u64,
                modified: Some(data.modified),
                reparse_point: false,
            },
            Self::Symlink => FsMetadata {
                kind: FileKind::Symlink,
                len: 0,
                modified: None,
                reparse_point: false,
            },
        }
    }
}

#[derive(Debug)]
struct Device {
    root: Node,
    connected: bool,
}

#[derive(Debug, Default)]
struct State {
    devices: Vec<Device>,
    mounts: Vec<(PathBuf, DeviceId)>,
    rules: Vec<Rule>,
    calls: u64,
    counts: HashMap<Op, u64>,
    next_inode: u64,
}

impl State {
    /// The device mounted under `path` (longest mount prefix) and the path inside it.
    fn resolve(&self, path: &Path) -> Option<(DeviceId, Vec<OsString>)> {
        let (mount, device) = self
            .mounts
            .iter()
            .filter(|(mount, _)| path.starts_with(mount))
            .max_by_key(|(mount, _)| mount.components().count())?;
        let relative = path.strip_prefix(mount).ok()?;
        let components = relative
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => Some(name.to_os_string()),
                _ => None,
            })
            .collect();
        Some((*device, components))
    }
}

fn lookup<'a>(root: &'a Node, components: &[OsString]) -> Option<&'a Node> {
    let mut current = root;
    for name in components {
        let Node::Dir { children, .. } = current else {
            return None;
        };
        current = children.get(name)?;
    }
    Some(current)
}

/// The children of the directory at `components`, creating missing directories on the way.
fn ensure_dirs<'a>(
    root: &'a mut Node,
    components: &[OsString],
) -> &'a mut BTreeMap<OsString, Node> {
    let mut current = root;
    for name in components {
        let Node::Dir { children, .. } = current else {
            panic!("fake fs: a path component is not a directory");
        };
        current = children.entry(name.clone()).or_insert_with(Node::empty_dir);
    }
    match current {
        Node::Dir { children, .. } => children,
        _ => panic!("fake fs: not a directory"),
    }
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
}

/// A handle to the fake; clones share the same state (hand one to the `Index`, keep one).
#[derive(Clone, Debug)]
pub(crate) struct FakeFs(Arc<Inner>);

impl FakeFs {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                next_inode: 1,
                ..State::default()
            }),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ---- set-up (bypasses rules and connection state) ----

    pub(crate) fn add_device(&self) -> DeviceId {
        let mut state = self.lock();
        state.devices.push(Device {
            root: Node::empty_dir(),
            connected: true,
        });
        DeviceId(state.devices.len() - 1)
    }

    pub(crate) fn mount(&self, device: DeviceId, at: impl Into<PathBuf>) {
        let at = at.into();
        let mut state = self.lock();
        state.mounts.retain(|(mount, _)| *mount != at);
        state.mounts.push((at, device));
    }

    /// Removes the mount; the device keeps its content and can be mounted elsewhere.
    pub(crate) fn unmount(&self, at: impl AsRef<Path>) {
        self.lock().mounts.retain(|(mount, _)| mount != at.as_ref());
    }

    /// Cable pulled: every call on the device fails with a device error until `reconnect`.
    pub(crate) fn disconnect(&self, device: DeviceId) {
        self.lock().devices[device.0].connected = false;
    }

    pub(crate) fn reconnect(&self, device: DeviceId) {
        self.lock().devices[device.0].connected = true;
    }

    pub(crate) fn mkdir(&self, path: impl AsRef<Path>) {
        let mut state = self.lock();
        let (device, components) = state
            .resolve(path.as_ref())
            .expect("fake fs: path is not under a mount");
        ensure_dirs(&mut state.devices[device.0].root, &components);
    }

    /// Creates parent directories as needed. Modification time: a fixed instant.
    pub(crate) fn write(&self, path: impl AsRef<Path>, content: &[u8]) {
        self.write_at(path, content, 1_700_000_000);
    }

    pub(crate) fn write_at(&self, path: impl AsRef<Path>, content: &[u8], modified_unix: u64) {
        let mut state = self.lock();
        let inode = state.next_inode;
        state.next_inode += 1;
        let data = FileData {
            inode,
            content: content.to_vec(),
            modified: UNIX_EPOCH + Duration::from_secs(modified_unix),
        };
        Self::insert(&mut state, path.as_ref(), Node::File(Arc::new(data)));
    }

    /// A second name for the data of an existing file (same file id).
    pub(crate) fn hard_link(&self, existing: impl AsRef<Path>, new: impl AsRef<Path>) {
        let mut state = self.lock();
        let (device, components) = state
            .resolve(existing.as_ref())
            .expect("fake fs: path is not under a mount");
        let Some(Node::File(data)) = lookup(&state.devices[device.0].root, &components) else {
            panic!("fake fs: hard link source is not a file");
        };
        let node = Node::File(Arc::clone(data));
        Self::insert(&mut state, new.as_ref(), node);
    }

    pub(crate) fn symlink(&self, path: impl AsRef<Path>) {
        let mut state = self.lock();
        Self::insert(&mut state, path.as_ref(), Node::Symlink);
    }

    /// A directory that is a Windows reparse point (junction).
    pub(crate) fn junction(&self, path: impl AsRef<Path>) {
        let mut state = self.lock();
        let node = Node::Dir {
            children: BTreeMap::new(),
            reparse: true,
        };
        Self::insert(&mut state, path.as_ref(), node);
    }

    pub(crate) fn remove(&self, path: impl AsRef<Path>) {
        let mut state = self.lock();
        let (device, components) = state
            .resolve(path.as_ref())
            .expect("fake fs: path is not under a mount");
        let (name, parents) = components
            .split_last()
            .expect("fake fs: cannot remove a mount root");
        let children = ensure_dirs(&mut state.devices[device.0].root, parents);
        children.remove(name);
    }

    fn insert(state: &mut State, path: &Path, node: Node) {
        let (device, components) = state
            .resolve(path)
            .expect("fake fs: path is not under a mount");
        let (name, parents) = components
            .split_last()
            .expect("fake fs: cannot replace a mount root");
        let children = ensure_dirs(&mut state.devices[device.0].root, parents);
        children.insert(name.clone(), node);
    }

    // ---- faults and observation ----

    pub(crate) fn inject(&self, rule: Rule) {
        self.lock().rules.push(rule);
    }

    pub(crate) fn clear_rules(&self) {
        self.lock().rules.clear();
    }

    /// Calls made through the `Fs` trait so far (all operations).
    pub(crate) fn calls(&self) -> u64 {
        self.lock().calls
    }

    pub(crate) fn count(&self, op: Op) -> u64 {
        self.lock().counts.get(&op).copied().unwrap_or(0)
    }

    // ---- the call pipeline ----

    /// Counts the call, applies the rules, then runs `body` on the device the path belongs to.
    fn run<T>(
        &self,
        op: Op,
        path: &Path,
        body: impl FnOnce(&Device, &[OsString]) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut gates: Vec<Arc<Gate>> = Vec::new();
        let mut delay = Duration::ZERO;
        {
            let mut guard = self.lock();
            let state = &mut *guard;
            state.calls += 1;
            let call = state.calls;
            *state.counts.entry(op).or_default() += 1;
            for rule in &mut state.rules {
                if !rule.matches(op, path, call) {
                    continue;
                }
                rule.seen += 1;
                if rule.seen <= rule.skip || rule.times.is_some_and(|limit| rule.fired >= limit) {
                    continue;
                }
                rule.fired += 1;
                match &rule.action {
                    Action::Fail(spec) => return Err(spec.to_error()),
                    Action::Hang(gate) => gates.push(Arc::clone(gate)),
                    Action::Sleep(duration) => delay += *duration,
                    Action::Disconnect(device) => state.devices[device.0].connected = false,
                }
            }
        }
        for gate in gates {
            gate.block();
        }
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }

        let state = self.lock();
        let Some((device, components)) = state.resolve(path) else {
            return Err(ErrorSpec::NOT_FOUND.to_error());
        };
        let device = &state.devices[device.0];
        if !device.connected {
            return Err(ErrorSpec::DEVICE_GONE.to_error());
        }
        body(device, &components)
    }
}

impl Fs for FakeFs {
    fn read_dir(&self, path: &Path) -> io::Result<Box<dyn Iterator<Item = io::Result<FsEntry>>>> {
        let entries = self.run(Op::ReadDir, path, |device, components| {
            match lookup(&device.root, components) {
                Some(Node::Dir { children, .. }) => Ok(children
                    .iter()
                    .map(|(name, node)| {
                        FsEntry::fixed(
                            name.clone(),
                            path.join(name),
                            node.kind(),
                            Some(node.metadata()),
                        )
                    })
                    .collect::<Vec<_>>()),
                Some(_) => Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "not a directory",
                )),
                None => Err(ErrorSpec::NOT_FOUND.to_error()),
            }
        })?;
        Ok(Box::new(FakeReadDir {
            fs: self.clone(),
            directory: path.to_path_buf(),
            entries: entries.into_iter(),
        }))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<FsMetadata> {
        self.run(Op::Metadata, path, |device, components| {
            lookup(&device.root, components)
                .map(Node::metadata)
                .ok_or_else(|| ErrorSpec::NOT_FOUND.to_error())
        })
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        let data = self.run(Op::Open, path, |device, components| {
            match lookup(&device.root, components) {
                Some(Node::File(data)) => Ok(Arc::clone(data)),
                Some(Node::Dir { .. }) => Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    "is a directory",
                )),
                Some(Node::Symlink) | None => Err(ErrorSpec::NOT_FOUND.to_error()),
            }
        })?;
        Ok(Box::new(FakeFile {
            fs: self.clone(),
            path: path.to_path_buf(),
            data,
            position: 0,
        }))
    }

    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        let device_index = self.lock().resolve(path).map_or(0, |(device, _)| device.0);
        self.run(Op::FileId, path, |device, components| {
            match lookup(&device.root, components) {
                Some(Node::File(data)) => Ok(FileId::new_inode(device_index as u64, data.inode)),
                Some(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "not a file")),
                None => Err(ErrorSpec::NOT_FOUND.to_error()),
            }
        })
    }
}

struct FakeReadDir {
    fs: FakeFs,
    directory: PathBuf,
    entries: std::vec::IntoIter<FsEntry>,
}

impl Iterator for FakeReadDir {
    type Item = io::Result<FsEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        // The end of the listing is not a call: counts stay equal to the number of entries.
        if self.entries.as_slice().is_empty() {
            return None;
        }
        match self.fs.run(Op::ReadDirNext, &self.directory, |_, _| Ok(())) {
            Ok(()) => self.entries.next().map(Ok),
            // Like a real directory iterator, a failed item is lost: the next call moves on.
            Err(error) => {
                self.entries.next();
                Some(Err(error))
            }
        }
    }
}

struct FakeFile {
    fs: FakeFs,
    path: PathBuf,
    data: Arc<FileData>,
    position: u64,
}

impl Read for FakeFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.fs.run(Op::Read, &self.path, |_, _| Ok(()))?;
        let content = &self.data.content;
        let start = usize::try_from(self.position)
            .unwrap_or(usize::MAX)
            .min(content.len());
        let count = buffer.len().min(content.len() - start);
        buffer[..count].copy_from_slice(&content[start..start + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for FakeFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let length = self.data.content.len() as i128;
        let target = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => length + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start",
            ));
        }
        self.position = u64::try_from(target).unwrap_or(u64::MAX);
        Ok(self.position)
    }
}

impl FsFile for FakeFile {
    fn metadata(&self) -> io::Result<FsMetadata> {
        self.fs.run(Op::FileMetadata, &self.path, |_, _| Ok(()))?;
        Ok(Node::File(Arc::clone(&self.data)).metadata())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn names(fs: &FakeFs, dir: &str) -> Vec<(String, FileKind)> {
        fs.read_dir(Path::new(dir))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.name().to_string_lossy().into_owned(),
                    entry.file_type().unwrap(),
                )
            })
            .collect()
    }

    fn one_device(mount: &str) -> (FakeFs, DeviceId) {
        let fs = FakeFs::new();
        let device = fs.add_device();
        fs.mount(device, mount);
        (fs, device)
    }

    fn read_all(fs: &FakeFs, path: &str) -> Vec<u8> {
        let mut file = fs.open(Path::new(path)).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        content
    }

    #[test]
    fn lists_and_stats_a_tree_with_every_kind_of_entry() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a.txt", b"hello");
        fs.write("/m/usb/docs/b.bin", &[1, 2, 3]);
        fs.symlink("/m/usb/link");
        fs.junction("/m/usb/junction");

        assert_eq!(
            names(&fs, "/m/usb"),
            vec![
                ("a.txt".to_string(), FileKind::File),
                ("docs".to_string(), FileKind::Dir),
                ("junction".to_string(), FileKind::Dir),
                ("link".to_string(), FileKind::Symlink),
            ]
        );
        let metadata = fs.symlink_metadata(Path::new("/m/usb/a.txt")).unwrap();
        assert_eq!((metadata.kind, metadata.len), (FileKind::File, 5));
        assert!(metadata.modified.is_some());
        assert!(
            fs.symlink_metadata(Path::new("/m/usb/junction"))
                .unwrap()
                .reparse_point
        );
        assert!(
            !fs.symlink_metadata(Path::new("/m/usb/docs"))
                .unwrap()
                .reparse_point
        );
        assert_eq!(
            fs.symlink_metadata(Path::new("/m/usb/missing"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        // The mount root itself is a directory.
        assert_eq!(
            fs.symlink_metadata(Path::new("/m/usb")).unwrap().kind,
            FileKind::Dir
        );
    }

    #[test]
    fn reads_and_seeks_file_content_and_reports_its_metadata() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/data.bin", b"0123456789");

        assert_eq!(read_all(&fs, "/m/usb/data.bin"), b"0123456789");
        let mut file = fs.open(Path::new("/m/usb/data.bin")).unwrap();
        assert_eq!(file.metadata().unwrap().len, 10);
        file.seek(SeekFrom::Start(6)).unwrap();
        let mut tail = [0_u8; 8];
        assert_eq!(file.read(&mut tail).unwrap(), 4);
        assert_eq!(&tail[..4], b"6789");
        assert_eq!(file.read(&mut tail).unwrap(), 0);
        assert_eq!(file.seek(SeekFrom::End(-3)).unwrap(), 7);
        assert!(file.seek(SeekFrom::Current(-100)).is_err());
        assert_eq!(
            fs.open(Path::new("/m/usb")).err().map(|error| error.kind()),
            Some(io::ErrorKind::IsADirectory)
        );
    }

    #[test]
    fn hard_links_share_a_file_id_and_separate_files_do_not() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a", b"same");
        fs.hard_link("/m/usb/a", "/m/usb/dir/b");
        fs.write("/m/usb/c", b"same");

        let id = |path: &str| fs.file_id(Path::new(path)).unwrap();
        assert_eq!(id("/m/usb/a"), id("/m/usb/dir/b"));
        assert_ne!(id("/m/usb/a"), id("/m/usb/c"));
    }

    #[test]
    fn the_longest_mount_prefix_decides_which_device_a_path_is_on() {
        let (fs, _) = one_device("/m");
        let inner = fs.add_device();
        fs.mount(inner, "/m/inner");
        fs.write("/m/outer.txt", b"outer");
        fs.write("/m/inner/file.txt", b"inner");

        assert_eq!(read_all(&fs, "/m/inner/file.txt"), b"inner");
        assert_eq!(
            names(&fs, "/m"),
            vec![("outer.txt".to_string(), FileKind::File)]
        );
    }

    #[test]
    fn a_path_outside_every_mount_is_not_found() {
        let (fs, _) = one_device("/m/usb");
        assert_eq!(
            fs.symlink_metadata(Path::new("/elsewhere/x"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            fs.read_dir(Path::new("/elsewhere"))
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::NotFound)
        );
    }

    #[test]
    fn remounting_a_device_moves_its_content_to_the_new_mount_point() {
        let (fs, device) = one_device("/m/e");
        fs.write("/m/e/photo.jpg", b"jpeg");

        fs.unmount("/m/e");
        assert!(fs.symlink_metadata(Path::new("/m/e/photo.jpg")).is_err());
        fs.mount(device, "/m/f");
        assert_eq!(read_all(&fs, "/m/f/photo.jpg"), b"jpeg");
        assert!(fs.symlink_metadata(Path::new("/m/e/photo.jpg")).is_err());
    }

    #[test]
    fn a_different_device_on_the_same_mount_point_shows_different_content() {
        let (fs, _) = one_device("/m/e");
        fs.write("/m/e/mine.txt", b"mine");

        let other = fs.add_device();
        fs.unmount("/m/e");
        fs.mount(other, "/m/e");
        fs.write("/m/e/theirs.txt", b"theirs");

        assert_eq!(
            names(&fs, "/m/e"),
            vec![("theirs.txt".to_string(), FileKind::File)]
        );
    }

    #[test]
    fn a_disconnected_device_fails_every_call_with_a_device_error_until_reconnected() {
        let (fs, device) = one_device("/m/usb");
        fs.write("/m/usb/a.txt", b"data");
        let mut open_file = fs.open(Path::new("/m/usb/a.txt")).unwrap();

        fs.disconnect(device);
        let gone = |error: io::Error| error.raw_os_error() == Some(DEVICE_GONE_CODE);
        assert!(gone(
            fs.symlink_metadata(Path::new("/m/usb/a.txt")).unwrap_err()
        ));
        assert!(gone(fs.read_dir(Path::new("/m/usb")).err().unwrap()));
        assert!(gone(fs.open(Path::new("/m/usb/a.txt")).err().unwrap()));
        assert!(gone(fs.file_id(Path::new("/m/usb/a.txt")).unwrap_err()));
        // A file that was open before the cable was pulled fails on its next read.
        assert!(gone(open_file.read(&mut [0_u8; 4]).unwrap_err()));

        fs.reconnect(device);
        assert_eq!(read_all(&fs, "/m/usb/a.txt"), b"data");
    }

    #[test]
    fn every_call_from_the_nth_on_can_fail() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a", b"1");
        fs.inject(Rule::fail(ErrorSpec::IO_ERROR).from_call(3));

        assert!(fs.symlink_metadata(Path::new("/m/usb/a")).is_ok()); // call 1
        assert!(fs.symlink_metadata(Path::new("/m/usb/a")).is_ok()); // call 2
        for _ in 0..3 {
            let error = fs.symlink_metadata(Path::new("/m/usb/a")).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(SUSPECT_CODE));
        }
        assert_eq!(fs.calls(), 5);
    }

    #[test]
    fn a_rule_can_target_one_operation_and_path_prefix_skip_matches_and_fire_a_limited_number_of_times()
     {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/locked/a", b"1");
        fs.write("/m/usb/open/b", b"2");
        fs.inject(
            Rule::fail(ErrorSpec::ACCESS_DENIED)
                .op(Op::ReadDir)
                .under("/m/usb/locked")
                .skip(1)
                .times(2),
        );

        let list = |path: &str| {
            fs.read_dir(Path::new(path))
                .map(|_| ())
                .map_err(|error| error.kind())
        };
        assert_eq!(list("/m/usb/open"), Ok(())); // other path
        assert_eq!(list("/m/usb/locked"), Ok(())); // first match skipped
        assert_eq!(list("/m/usb/locked"), Err(io::ErrorKind::PermissionDenied));
        assert_eq!(list("/m/usb/locked"), Err(io::ErrorKind::PermissionDenied));
        assert_eq!(list("/m/usb/locked"), Ok(())); // fired twice already
        // Other operations on the same path are untouched.
        assert!(fs.symlink_metadata(Path::new("/m/usb/locked")).is_ok());
        assert_eq!(fs.count(Op::ReadDir), 5);
        assert_eq!(fs.count(Op::Metadata), 1);
    }

    #[test]
    fn a_wrong_error_kind_is_delivered_exactly_as_specified() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a", b"1");
        // The file exists, yet the device reports "not found": firmware that lies.
        fs.inject(Rule::fail(ErrorSpec::NOT_FOUND).op(Op::Open));
        assert_eq!(
            fs.open(Path::new("/m/usb/a")).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
        fs.clear_rules();
        fs.inject(Rule::fail(ErrorSpec::NOT_READY).op(Op::Open));
        assert_eq!(
            fs.open(Path::new("/m/usb/a")).err().unwrap().raw_os_error(),
            Some(21)
        );
    }

    #[test]
    fn a_hung_call_blocks_until_the_guard_is_released_or_dropped() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a", b"1");
        let (rule, guard) = Rule::hang();
        fs.inject(rule.op(Op::ReadDir));

        let worker = {
            let fs = fs.clone();
            std::thread::spawn(move || fs.read_dir(Path::new("/m/usb")).map(|_| ()).is_ok())
        };
        assert!(guard.wait_until_blocked(1, Duration::from_secs(5)));
        assert_eq!(guard.blocked(), 1);
        assert!(!worker.is_finished());

        // Other operations are not blocked.
        assert!(fs.symlink_metadata(Path::new("/m/usb/a")).is_ok());

        drop(guard); // releases
        assert!(worker.join().unwrap());
    }

    #[test]
    fn a_slow_call_takes_at_least_the_configured_delay() {
        let (fs, _) = one_device("/m/usb");
        fs.write("/m/usb/a", b"1");
        fs.inject(Rule::sleep(Duration::from_millis(60)).op(Op::Metadata));

        let started = Instant::now();
        fs.symlink_metadata(Path::new("/m/usb/a")).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(60));
    }

    #[test]
    fn a_directory_listing_can_lose_an_item_midway_and_the_end_is_not_a_call() {
        let (fs, _) = one_device("/m/usb");
        for name in ["a", "b", "c"] {
            fs.write(format!("/m/usb/{name}"), b"x");
        }
        fs.inject(
            Rule::fail(ErrorSpec::IO_ERROR)
                .op(Op::ReadDirNext)
                .skip(1)
                .times(1),
        );

        let items: Vec<bool> = fs
            .read_dir(Path::new("/m/usb"))
            .unwrap()
            .map(|item| item.is_ok())
            .collect();
        // The second item fails and is lost; the listing continues with the third.
        assert_eq!(items, vec![true, false, true]);
        assert_eq!(fs.count(Op::ReadDirNext), 3);
        assert_eq!(fs.count(Op::ReadDir), 1);
    }

    #[test]
    fn a_disconnect_rule_pulls_the_device_when_it_fires() {
        let (fs, device) = one_device("/m/usb");
        fs.write("/m/usb/a", b"1");
        fs.inject(Rule::disconnect(device).op(Op::Metadata).skip(1));

        assert!(fs.symlink_metadata(Path::new("/m/usb/a")).is_ok());
        let error = fs.symlink_metadata(Path::new("/m/usb/a")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(DEVICE_GONE_CODE));
        assert!(fs.read_dir(Path::new("/m/usb")).is_err());
    }
}
