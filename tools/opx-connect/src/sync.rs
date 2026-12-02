use crate::{
    cli,
    error::{Error, Result},
    files, paths,
};
use clap::Subcommand;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

const SCHEMA_VERSION: u32 = 1;
const DEFAULT_SCAN_SECONDS: u64 = 30;
const MAX_SCAN_ENTRIES: usize = 100_000;

#[derive(Subcommand)]
pub enum SyncAction {
    List {
        server_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Add {
        server_id: String,
        #[arg(long)]
        name: String,
        #[arg(long, allow_hyphen_values = true)]
        local: PathBuf,
        #[arg(long, allow_hyphen_values = true)]
        remote: String,
        #[arg(long, default_value = "bidirectional")]
        direction: String,
        #[arg(long)]
        json: bool,
    },
    Plan {
        sync_id: String,
        #[arg(long)]
        json: bool,
    },
    Initialize {
        sync_id: String,
        #[arg(long)]
        confirm: bool,
        #[arg(long)]
        enable: bool,
        #[arg(long)]
        json: bool,
    },
    Status {
        sync_id: String,
        #[arg(long)]
        json: bool,
    },
    Run {
        sync_id: String,
        #[arg(long)]
        json: bool,
    },
    Pause {
        sync_id: String,
        #[arg(long)]
        json: bool,
    },
    Resume {
        sync_id: String,
        #[arg(long)]
        json: bool,
    },
    Remove {
        sync_id: String,
        #[arg(long)]
        confirm: bool,
        #[arg(long)]
        json: bool,
    },
}

impl SyncAction {
    pub fn output(&self) -> (&'static str, bool) {
        match self {
            Self::List { json, .. } => ("sync list", *json),
            Self::Add { json, .. } => ("sync add", *json),
            Self::Plan { json, .. } => ("sync plan", *json),
            Self::Initialize { json, .. } => ("sync initialize", *json),
            Self::Status { json, .. } => ("sync status", *json),
            Self::Run { json, .. } => ("sync run", *json),
            Self::Pause { json, .. } => ("sync pause", *json),
            Self::Resume { json, .. } => ("sync resume", *json),
            Self::Remove { json, .. } => ("sync remove", *json),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Bidirectional,
    LocalToRemote,
    RemoteToLocal,
}

impl Direction {
    fn label(&self) -> &'static str {
        match self {
            Self::Bidirectional => "bidirectional",
            Self::LocalToRemote => "local_to_remote",
            Self::RemoteToLocal => "remote_to_local",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SyncProfile {
    pub id: Uuid,
    pub server_id: Uuid,
    pub name: String,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub direction: Direction,
    pub enabled: bool,
    pub remote_scan_interval_seconds: u64,
    pub local_debounce_ms: u64,
    pub propagate_deletions: bool,
    pub created_at: String,
    #[serde(default)]
    pub initialized: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    preview_token: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) entry_type: EntryType,
    pub(crate) size_bytes: Option<u64>,
    pub(crate) modified_at: Option<i64>,
    pub(crate) sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EntryType {
    File,
    Directory,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SyncState {
    schema_version: u32,
    baseline: BTreeMap<String, Fingerprint>,
    missing: BTreeSet<String>,
    conflicts: BTreeSet<String>,
    last_successful_scan_at: Option<String>,
    last_successful_transfer_at: Option<String>,
    #[serde(default)]
    last_content_verification_at: Option<u64>,
    last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
enum Operation {
    Upload(String),
    Download(String),
    CreateRemoteDirectory(String),
    CreateLocalDirectory(String),
    Conflict(String),
    Missing(String),
    Identical(String),
}

#[derive(Clone, Debug, Default, Serialize)]
struct Plan {
    operations: Vec<Operation>,
    next_baseline: BTreeMap<String, Fingerprint>,
    conflicts: BTreeSet<String>,
    missing: BTreeSet<String>,
    case_collisions: BTreeSet<String>,
    local_files: usize,
    remote_files: usize,
    upload_bytes: u64,
    download_bytes: u64,
}

fn sync_error(code: &'static str, message: &'static str) -> Error {
    Error(36, code, message, None)
}

fn profile_file(root: &Path) -> Result<PathBuf> {
    let directory = paths::config_dir(root)?;
    Ok(directory.join("sync-profiles.json"))
}

fn state_file(root: &Path, id: Uuid) -> Result<PathBuf> {
    let sync_directory = root.join("sync");
    paths::directory(&sync_directory)?;
    let directory = sync_directory.join(id.to_string());
    paths::directory(&directory)?;
    Ok(directory.join("state.json"))
}

fn lock_profiles(root: &Path) -> Result<File> {
    let path = paths::config_dir(root)?.join("sync-profiles.lock");
    let file = match paths::create_private_file(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !paths::inspect(&path, false)? {
                return Err(Error::ACCESS);
            }
            OpenOptions::new().read(true).write(true).open(path)?
        }
        Err(error) => return Err(error.into()),
    };
    file.lock_exclusive().map_err(|_| {
        sync_error(
            "SYNC_CONFIG_LOCK_FAILED",
            "Could not lock synchronization profiles.",
        )
    })?;
    Ok(file)
}

fn read_profiles(root: &Path) -> Result<Vec<SyncProfile>> {
    let path = profile_file(root)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(Error::ACCESS)
        }
        Ok(_) => {
            paths::inspect(&path, false)?;
            let bytes = fs::read(path)?;
            #[derive(Deserialize)]
            struct Envelope {
                schema_version: u32,
                profiles: Vec<SyncProfile>,
            }
            let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| Error::INVALID)?;
            if envelope.schema_version != SCHEMA_VERSION {
                return Err(Error::VERSION);
            }
            Ok(envelope.profiles)
        }
    }
}

fn write_profiles(root: &Path, profiles: &[SyncProfile]) -> Result<()> {
    let path = profile_file(root)?;
    let parent = path.parent().ok_or(Error::ACCESS)?;
    let mut temporary = paths::private_temp(parent)?;
    serde_json::to_writer_pretty(
        &mut temporary,
        &json!({"schema_version":SCHEMA_VERSION,"profiles":profiles}),
    )
    .map_err(|_| {
        sync_error(
            "SYNC_CONFIG_WRITE_FAILED",
            "Could not write synchronization profiles.",
        )
    })?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&path)
        .map_err(|error| Error::from(error.error))?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn lock_state(root: &Path, id: Uuid) -> Result<File> {
    let path = state_file(root, id)?.with_file_name("state.lock");
    let file = match paths::create_private_file(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !paths::inspect(&path, false)? {
                return Err(Error::ACCESS);
            }
            OpenOptions::new().read(true).write(true).open(path)?
        }
        Err(error) => return Err(error.into()),
    };
    file.lock_exclusive().map_err(|_| {
        sync_error(
            "SYNC_STATE_LOCK_FAILED",
            "Could not lock synchronization state.",
        )
    })?;
    Ok(file)
}

fn read_state(root: &Path, id: Uuid) -> Result<SyncState> {
    let path = state_file(root, id)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SyncState {
            schema_version: SCHEMA_VERSION,
            ..SyncState::default()
        }),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(Error::ACCESS)
        }
        Ok(_) => {
            paths::inspect(&path, false)?;
            let state: SyncState =
                serde_json::from_slice(&fs::read(path)?).map_err(|_| Error::INVALID)?;
            if state.schema_version != SCHEMA_VERSION {
                return Err(Error::VERSION);
            }
            Ok(state)
        }
    }
}

fn write_state(root: &Path, id: Uuid, state: &SyncState) -> Result<()> {
    let path = state_file(root, id)?;
    let parent = path.parent().ok_or(Error::ACCESS)?;
    let mut temporary = paths::private_temp(parent)?;
    serde_json::to_writer_pretty(&mut temporary, state).map_err(|_| {
        sync_error(
            "SYNC_STATE_WRITE_FAILED",
            "Could not write synchronization state.",
        )
    })?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&path)
        .map_err(|error| Error::from(error.error))?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn resolve_local_root(path: &Path) -> Result<PathBuf> {
    let expanded = expand_tilde(path)?;
    let canonical = expanded.canonicalize().map_err(|_| {
        sync_error(
            "SYNC_LOCAL_DIRECTORY_INVALID",
            "The local synchronization directory must already exist and be accessible.",
        )
    })?;
    let metadata = fs::symlink_metadata(&canonical)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(sync_error(
            "SYNC_LOCAL_DIRECTORY_INVALID",
            "The local synchronization root must be a real directory, not a symbolic link.",
        ));
    }
    if canonical.components().any(|component| matches!(component, Component::Normal(name) if name == ".ssh" || name == ".opx")) {
        return Err(sync_error("SYNC_PROTECTED_DIRECTORY", "Synchronization roots inside .ssh or .opx directories are not allowed."));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default();
    let opx_root = paths::root().unwrap_or_default();
    if overlaps(&canonical, &home.join(".ssh")) || overlaps(&canonical, &opx_root) {
        return Err(sync_error(
            "SYNC_PROTECTED_DIRECTORY",
            "Synchronization roots may not include or overlap the local SSH credential or OPX Connect data directories.",
        ));
    }
    Ok(canonical)
}

fn expand_tilde(path: &Path) -> Result<PathBuf> {
    let text = path.to_str().ok_or_else(|| {
        sync_error(
            "SYNC_LOCAL_PATH_INVALID",
            "The local path must be valid UTF-8.",
        )
    })?;
    if text == "~" || text.starts_with("~/") {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .ok_or(Error::ACCESS)?;
        Ok(if text == "~" {
            home
        } else {
            home.join(&text[2..])
        })
    } else {
        Ok(path.to_path_buf())
    }
}

fn validate_remote_root(path: &str) -> Result<()> {
    if path.is_empty()
        || path.as_bytes().contains(&0)
        || path.starts_with('-')
        || path
            .split('/')
            .any(|part| part == ".." || part == ".ssh" || part == ".opx")
    {
        return Err(sync_error(
            "SYNC_REMOTE_PATH_INVALID",
            "The remote root must be a valid SFTP path without parent traversal.",
        ));
    }
    Ok(())
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn remote_within_root(root: &[u8], path: &[u8]) -> bool {
    path == root
        || (path.starts_with(root) && (root == b"/" || path.get(root.len()) == Some(&b'/')))
}

fn remote_overlaps(a: &str, b: &str) -> bool {
    let normalize = |path: &str| {
        let mut out = String::new();
        for part in path.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(part);
        }
        out
    };
    let a = normalize(a);
    let b = normalize(b);
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn check_cancelled(cancellation: Option<&AtomicBool>) -> Result<()> {
    if cancellation.is_some_and(|token| token.load(Ordering::Acquire)) {
        Err(sync_error(
            "SYNC_CANCELLED",
            "Synchronization was stopped before the operation completed.",
        ))
    } else {
        Ok(())
    }
}

fn fingerprint_local(
    path: &Path,
    metadata: &fs::Metadata,
    cancellation: Option<&AtomicBool>,
) -> Result<Fingerprint> {
    check_cancelled(cancellation)?;
    let modified_at = metadata.modified().ok().and_then(epoch_seconds);
    if metadata.is_dir() {
        return Ok(Fingerprint {
            entry_type: EntryType::Directory,
            size_bytes: None,
            modified_at,
            sha256: None,
        });
    }
    if !metadata.is_file() {
        return Err(sync_error(
            "SYNC_ENTRY_UNSUPPORTED",
            "Only regular files and directories can be synchronized; symbolic links and special files are skipped.",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut file = options.open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() != metadata.len() {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "A file changed during synchronization scanning; retry the scan.",
        ));
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancellation)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let after = file.metadata()?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "A file changed during synchronization scanning; retry the scan.",
        ));
    }
    Ok(Fingerprint {
        entry_type: EntryType::File,
        size_bytes: Some(after.len()),
        modified_at: after.modified().ok().and_then(epoch_seconds),
        sha256: Some(format!("{:x}", hasher.finalize())),
    })
}

fn epoch_seconds(time: SystemTime) -> Option<i64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn deep_verification_due(state: &SyncState) -> bool {
    state
        .last_content_verification_at
        .is_none_or(|last| now_epoch().saturating_sub(last) >= 300)
}

fn scan_local(
    root: &Path,
    known: &BTreeMap<String, Fingerprint>,
    deep: bool,
    cancellation: Option<&AtomicBool>,
) -> Result<BTreeMap<String, Fingerprint>> {
    let metadata = fs::symlink_metadata(root)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() || root.canonicalize()? != root {
        return Err(sync_error(
            "SYNC_LOCAL_PATH_CHANGED",
            "The local synchronization root is no longer the validated directory.",
        ));
    }
    let root = root.to_path_buf();
    let mut entries = BTreeMap::new();
    let mut pending = vec![(root.clone(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        check_cancelled(cancellation)?;
        let read = fs::read_dir(&directory)?;
        for entry in read {
            check_cancelled(cancellation)?;
            if entries.len() >= MAX_SCAN_ENTRIES {
                return Err(sync_error(
                    "SYNC_SCAN_LIMIT",
                    "The synchronization tree exceeds the configured 100,000-entry safety bound.",
                ));
            }
            let entry = entry?;
            let entry_path = entry.path();
            let metadata = fs::symlink_metadata(&entry_path)?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            let name = entry.file_name().into_string().map_err(|_| {
                sync_error(
                    "SYNC_FILENAME_UNSUPPORTED",
                    "A local filename is not valid UTF-8; the scan stopped without changing files.",
                )
            })?;
            if name == "."
                || name == ".."
                || name == ".ssh"
                || name == ".opx"
                || name.starts_with(".opx-sync-")
                || name.contains('/')
                || name.contains('\0')
            {
                continue;
            }
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if metadata.is_dir() {
                let canonical = entry_path.canonicalize()?;
                if !canonical.starts_with(&root) {
                    return Err(sync_error(
                        "SYNC_LOCAL_PATH_ESCAPE",
                        "A local directory resolved outside the configured synchronization root.",
                    ));
                }
                entries.insert(
                    relative.clone(),
                    fingerprint_local(&canonical, &metadata, cancellation)?,
                );
                pending.push((canonical, relative));
            } else if metadata.is_file() {
                let modified_at = metadata.modified().ok().and_then(epoch_seconds);
                if !deep
                    && let Some(previous) = known.get(&relative)
                    && previous.entry_type == EntryType::File
                    && previous.size_bytes == Some(metadata.len())
                    && previous.modified_at == modified_at
                    && previous.sha256.is_some()
                {
                    entries.insert(relative, previous.clone());
                } else {
                    entries.insert(
                        relative,
                        fingerprint_local(&entry_path, &metadata, cancellation)?,
                    );
                }
            }
        }
    }
    Ok(entries)
}

fn scan_remote(
    session: &mut files::SftpSession,
    profile: &SyncProfile,
    known: &BTreeMap<String, Fingerprint>,
    deep: bool,
    cancellation: Option<&AtomicBool>,
) -> Result<(BTreeMap<String, Fingerprint>, String)> {
    let requested = profile.remote_path.as_bytes();
    if requested.contains(&0) {
        return Err(sync_error(
            "SYNC_REMOTE_PATH_INVALID",
            "The remote path contains an invalid NUL byte.",
        ));
    }
    let resolved = session.realpath(requested)?;
    if resolved != requested {
        return Err(sync_error(
            "SYNC_REMOTE_PATH_CHANGED",
            "The configured remote synchronization root no longer resolves to its validated path.",
        ));
    }
    let root_path = String::from_utf8(resolved.clone()).map_err(|_| {
        sync_error(
            "SYNC_REMOTE_PATH_INVALID",
            "The resolved remote directory is not valid UTF-8.",
        )
    })?;
    let root_attrs = session.stat(&resolved, false)?;
    if root_attrs
        .mode
        .is_none_or(|mode| mode & 0o170000 != 0o040000)
    {
        return Err(sync_error(
            "SYNC_REMOTE_DIRECTORY_INVALID",
            "The configured remote root is not a directory.",
        ));
    }
    let mut entries = BTreeMap::new();
    let mut pending = vec![(resolved.clone(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        check_cancelled(cancellation)?;
        let (listed_directory, children) = session.list(&directory)?;
        if !remote_within_root(&resolved, &listed_directory) {
            return Err(sync_error(
                "SYNC_REMOTE_PATH_ESCAPE",
                "Remote directory resolution escaped the configured synchronization root.",
            ));
        }
        for entry in children {
            check_cancelled(cancellation)?;
            if entries.len() >= MAX_SCAN_ENTRIES {
                return Err(sync_error(
                    "SYNC_SCAN_LIMIT",
                    "The synchronization tree exceeds the configured 100,000-entry safety bound.",
                ));
            }
            if entry.name == ".ssh" || entry.name == ".opx" || entry.name.starts_with(".opx-sync-")
            {
                continue;
            }
            if entry.name.is_empty()
                || entry.name == "."
                || entry.name == ".."
                || entry.name.contains('/')
                || entry.name.as_bytes().contains(&0)
            {
                return Err(sync_error(
                    "SYNC_REMOTE_PATH_INVALID",
                    "The remote server returned a filename that cannot be safely represented.",
                ));
            }
            let kind = entry.attrs.mode.map(|mode| mode & 0o170000);
            let relative = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}/{}", entry.name)
            };
            match kind {
                Some(0o040000) => {
                    entries.insert(
                        relative.clone(),
                        Fingerprint {
                            entry_type: EntryType::Directory,
                            size_bytes: None,
                            modified_at: entry.attrs.mtime.map(i64::from),
                            sha256: None,
                        },
                    );
                    let mut full = directory.clone();
                    if !full.ends_with(b"/") {
                        full.push(b'/');
                    }
                    full.extend_from_slice(entry.name.as_bytes());
                    let current = session.stat(&full, false)?;
                    if current.mode.is_none_or(|mode| mode & 0o170000 != 0o040000) {
                        return Err(sync_error(
                            "SYNC_REMOTE_PATH_CHANGED",
                            "A remote directory changed type during scanning.",
                        ));
                    }
                    let canonical = session.realpath(&full)?;
                    if !remote_within_root(&resolved, &canonical) {
                        return Err(sync_error(
                            "SYNC_REMOTE_PATH_ESCAPE",
                            "A remote symbolic link resolved outside the configured synchronization root.",
                        ));
                    }
                    pending.push((canonical, relative));
                }
                Some(0o100000) => {
                    let mut full = directory.clone();
                    if !full.ends_with(b"/") {
                        full.push(b'/');
                    }
                    full.extend_from_slice(entry.name.as_bytes());
                    let lstat = session.stat(&full, false)?;
                    if lstat.mode.is_none_or(|mode| mode & 0o170000 != 0o100000) {
                        return Err(sync_error(
                            "SYNC_REMOTE_PATH_CHANGED",
                            "A remote file changed type during scanning.",
                        ));
                    }
                    let canonical = session.realpath(&full)?;
                    if !remote_within_root(&resolved, &canonical) {
                        return Err(sync_error(
                            "SYNC_REMOTE_PATH_ESCAPE",
                            "A remote file resolved outside the configured synchronization root.",
                        ));
                    }
                    let before = session.stat(&canonical, false)?;
                    let modified_at = before.mtime.map(i64::from);
                    if !deep
                        && let Some(previous) = known.get(&relative)
                        && previous.entry_type == EntryType::File
                        && previous.size_bytes == before.size
                        && previous.modified_at == modified_at
                        && previous.sha256.is_some()
                    {
                        entries.insert(relative, previous.clone());
                        continue;
                    }
                    let handle = session.open(&canonical, 1)?;
                    let mut hasher = Sha256::new();
                    let mut total = 0u64;
                    let read_result: Result<()> = (|| {
                        loop {
                            check_cancelled(cancellation)?;
                            let Some(chunk) = session.read_chunk(&handle, total, 32 * 1024)? else {
                                break;
                            };
                            if chunk.is_empty() {
                                return Err(sync_error(
                                    "SFTP_PROTOCOL_ERROR",
                                    "The SFTP server returned an empty file-data packet before EOF.",
                                ));
                            }
                            total = total.checked_add(chunk.len() as u64).ok_or_else(|| {
                                sync_error(
                                    "SYNC_TRANSFER_INCOMPLETE",
                                    "The remote file size exceeded supported limits.",
                                )
                            })?;
                            hasher.update(&chunk);
                        }
                        Ok(())
                    })();
                    let close_result = session.close_handle(&handle);
                    read_result?;
                    close_result?;
                    let after = session.stat(&canonical, false)?;
                    if before.size != after.size
                        || before.mtime != after.mtime
                        || after.size.is_some_and(|size| size != total)
                    {
                        return Err(sync_error(
                            "SYNC_SOURCE_CHANGED",
                            "A remote file changed during scanning; retry the synchronization pass.",
                        ));
                    }
                    entries.insert(
                        relative,
                        Fingerprint {
                            entry_type: EntryType::File,
                            size_bytes: Some(total),
                            modified_at: after.mtime.map(i64::from),
                            sha256: Some(format!("{:x}", hasher.finalize())),
                        },
                    );
                }
                Some(0o120000) | Some(_) => {}
                None => {}
            }
        }
    }
    Ok((entries, root_path))
}

fn fingerprint_remote(session: &mut files::SftpSession, path: &[u8]) -> Result<Fingerprint> {
    let before = session.stat(path, false)?;
    let kind = before.mode.map(|mode| mode & 0o170000);
    if kind == Some(0o040000) {
        return Ok(Fingerprint {
            entry_type: EntryType::Directory,
            size_bytes: None,
            modified_at: before.mtime.map(i64::from),
            sha256: None,
        });
    }
    if kind != Some(0o100000) {
        return Err(sync_error(
            "SYNC_ENTRY_UNSUPPORTED",
            "Only remote regular files and directories are synchronized; symbolic links and special files are skipped.",
        ));
    }
    let handle = session.open(path, 1)?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let read_result: Result<()> = (|| {
        while let Some(chunk) = session.read_chunk(&handle, total, 32 * 1024)? {
            if chunk.is_empty() {
                return Err(sync_error(
                    "SFTP_PROTOCOL_ERROR",
                    "The SFTP server returned an empty file-data packet before EOF.",
                ));
            }
            total = total.checked_add(chunk.len() as u64).ok_or_else(|| {
                sync_error(
                    "SYNC_TRANSFER_INCOMPLETE",
                    "The remote file exceeds the supported size limit.",
                )
            })?;
            hasher.update(&chunk);
        }
        Ok(())
    })();
    let close_result = session.close_handle(&handle);
    read_result?;
    close_result?;
    let after = session.stat(path, false)?;
    if before.size != after.size
        || before.mtime != after.mtime
        || after.size.is_some_and(|size| size != total)
    {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "A remote file changed while it was being fingerprinted.",
        ));
    }
    Ok(Fingerprint {
        entry_type: EntryType::File,
        size_bytes: Some(total),
        modified_at: after.mtime.map(i64::from),
        sha256: Some(format!("{:x}", hasher.finalize())),
    })
}

fn local_child(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(value) => path.push(value),
            _ => {
                return Err(sync_error(
                    "SYNC_PATH_INVALID",
                    "The synchronization planner produced an invalid relative path.",
                ));
            }
        }
    }
    if !path.starts_with(root) {
        return Err(sync_error(
            "SYNC_PATH_INVALID",
            "A local synchronization path escaped its configured root.",
        ));
    }
    Ok(path)
}

fn ensure_local_parent(root: &Path, path: &Path) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        sync_error(
            "SYNC_PATH_INVALID",
            "The local path has no parent directory.",
        )
    })?;
    let relative = parent.strip_prefix(root).map_err(|_| {
        sync_error(
            "SYNC_LOCAL_PATH_ESCAPE",
            "A local synchronization destination escaped its configured root.",
        )
    })?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(sync_error(
                "SYNC_PATH_INVALID",
                "A local synchronization parent contains an invalid component.",
            ));
        };
        current.push(name);
        let metadata = fs::symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(sync_error(
                "SYNC_SYMLINK_SKIPPED",
                "A local parent directory is a symbolic link or is not a directory.",
            ));
        }
        if !current.canonicalize()?.starts_with(root) {
            return Err(sync_error(
                "SYNC_LOCAL_PATH_ESCAPE",
                "A local synchronization parent resolved outside its configured root.",
            ));
        }
    }
    Ok(())
}

fn remote_child(root: &[u8], relative: &str) -> Result<Vec<u8>> {
    if relative.is_empty() || relative.starts_with('/') || relative.as_bytes().contains(&0) {
        return Err(sync_error(
            "SYNC_PATH_INVALID",
            "The synchronization planner produced an invalid remote relative path.",
        ));
    }
    let mut path = root.to_vec();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(sync_error(
                "SYNC_PATH_INVALID",
                "A remote synchronization path contained an unsafe component.",
            ));
        }
        if !path.ends_with(b"/") {
            path.push(b'/');
        }
        path.extend_from_slice(part.as_bytes());
    }
    Ok(path)
}

fn same_content(left: &Fingerprint, right: &Fingerprint) -> bool {
    left.entry_type == right.entry_type
        && (left.entry_type == EntryType::Directory || left.sha256 == right.sha256)
}

fn plan(
    direction: &Direction,
    local: &BTreeMap<String, Fingerprint>,
    remote: &BTreeMap<String, Fingerprint>,
    baseline: &BTreeMap<String, Fingerprint>,
) -> Plan {
    let mut result = Plan {
        local_files: local
            .values()
            .filter(|entry| entry.entry_type == EntryType::File)
            .count(),
        remote_files: remote
            .values()
            .filter(|entry| entry.entry_type == EntryType::File)
            .count(),
        ..Plan::default()
    };
    let paths: BTreeSet<_> = local
        .keys()
        .chain(remote.keys())
        .chain(baseline.keys())
        .cloned()
        .collect();
    for path in paths {
        let l = local.get(&path);
        let r = remote.get(&path);
        let b = baseline.get(&path);
        if let (Some(l), Some(r)) = (l, r) {
            if l.entry_type != r.entry_type {
                result.conflicts.insert(path.clone());
                result.operations.push(Operation::Conflict(path));
                continue;
            }
            if same_content(l, r) {
                result.next_baseline.insert(path.clone(), l.clone());
                result.operations.push(Operation::Identical(path));
                continue;
            }
            if l.entry_type == EntryType::Directory {
                if b.is_none() {
                    result.next_baseline.insert(path.clone(), l.clone());
                }
                continue;
            }
        }
        match (l, r, b) {
            (Some(local_value), None, None) => match direction {
                Direction::Bidirectional | Direction::LocalToRemote => {
                    if local_value.entry_type == EntryType::Directory {
                        result
                            .operations
                            .push(Operation::CreateRemoteDirectory(path));
                    } else {
                        result.upload_bytes += local_value.size_bytes.unwrap_or(0);
                        result.operations.push(Operation::Upload(path));
                    }
                }
                Direction::RemoteToLocal => {
                    result.operations.push(Operation::Missing(path));
                }
            },
            (None, Some(remote_value), None) => match direction {
                Direction::Bidirectional | Direction::RemoteToLocal => {
                    if remote_value.entry_type == EntryType::Directory {
                        result
                            .operations
                            .push(Operation::CreateLocalDirectory(path));
                    } else {
                        result.download_bytes += remote_value.size_bytes.unwrap_or(0);
                        result.operations.push(Operation::Download(path));
                    }
                }
                Direction::LocalToRemote => {
                    result.operations.push(Operation::Missing(path));
                }
            },
            (Some(local_value), Some(remote_value), None) => {
                if local_value.entry_type == EntryType::Directory
                    && remote_value.entry_type == EntryType::Directory
                {
                    result.next_baseline.insert(path, local_value.clone());
                } else {
                    result.conflicts.insert(path.clone());
                    result.operations.push(Operation::Conflict(path));
                }
            }
            (Some(local_value), Some(_), Some(previous)) => {
                let local_changed = !same_content(local_value, previous);
                let remote_changed = !r.is_some_and(|value| same_content(value, previous));
                if local_changed && !remote_changed && direction != &Direction::RemoteToLocal {
                    if local_value.entry_type == EntryType::Directory {
                        result
                            .operations
                            .push(Operation::CreateRemoteDirectory(path));
                    } else {
                        result.upload_bytes += local_value.size_bytes.unwrap_or(0);
                        result.operations.push(Operation::Upload(path));
                    }
                } else if remote_changed && !local_changed && direction != &Direction::LocalToRemote
                {
                    if remote
                        .get(&path)
                        .is_some_and(|value| value.entry_type == EntryType::Directory)
                    {
                        result
                            .operations
                            .push(Operation::CreateLocalDirectory(path));
                    } else {
                        result.download_bytes += remote_value_size(remote, &path);
                        result.operations.push(Operation::Download(path));
                    }
                } else if local_changed || remote_changed {
                    result.conflicts.insert(path.clone());
                    result.operations.push(Operation::Conflict(path));
                } else {
                    result.next_baseline.insert(path, previous.clone());
                }
            }
            (Some(local_value), None, Some(previous)) => {
                result.missing.insert(path.clone());
                result.operations.push(Operation::Missing(path.clone()));
                result.next_baseline.insert(path, previous.clone());
                let _ = local_value;
            }
            (None, Some(remote_value), Some(previous)) => {
                result.missing.insert(path.clone());
                result.operations.push(Operation::Missing(path.clone()));
                result.next_baseline.insert(path, previous.clone());
                let _ = remote_value;
            }
            (None, None, Some(previous)) => {
                result.missing.insert(path.clone());
                result.operations.push(Operation::Missing(path.clone()));
                result.next_baseline.insert(path, previous.clone());
            }
            (None, None, None) => {}
        }
    }
    result
}

fn path_collision_key(path: &str) -> String {
    path.nfd().flat_map(char::to_lowercase).collect()
}

fn apply_case_collisions(
    plan: &mut Plan,
    local: &BTreeMap<String, Fingerprint>,
    remote: &BTreeMap<String, Fingerprint>,
) {
    let mut groups: HashMap<String, BTreeSet<String>> = HashMap::new();
    for path in local.keys().chain(remote.keys()) {
        groups
            .entry(path_collision_key(path))
            .or_default()
            .insert(path.clone());
    }
    for paths in groups.into_values().filter(|paths| paths.len() > 1) {
        for path in paths {
            plan.case_collisions.insert(path.clone());
            plan.conflicts.insert(path.clone());
            plan.operations.retain(|operation| match operation {
                Operation::Upload(candidate)
                | Operation::Download(candidate)
                | Operation::CreateRemoteDirectory(candidate)
                | Operation::CreateLocalDirectory(candidate) => candidate != &path,
                _ => true,
            });
        }
    }
}

fn remote_value_size(remote: &BTreeMap<String, Fingerprint>, path: &str) -> u64 {
    remote
        .get(path)
        .and_then(|value| value.size_bytes)
        .unwrap_or(0)
}

fn plan_json(plan: &Plan) -> Value {
    let conflicts: Vec<_> = plan.conflicts.iter().cloned().collect();
    json!({
        "local_files": plan.local_files,
        "remote_files": plan.remote_files,
        "uploads": plan.operations.iter().filter(|op| matches!(op, Operation::Upload(_))).count(),
        "downloads": plan.operations.iter().filter(|op| matches!(op, Operation::Download(_))).count(),
        "directories_to_create": plan.operations.iter().filter(|op| matches!(op, Operation::CreateLocalDirectory(_) | Operation::CreateRemoteDirectory(_))).count(),
        "identical": plan.operations.iter().filter(|op| matches!(op, Operation::Identical(_))).count(),
        "missing_preserved": plan.missing.len(),
        "conflicts": conflicts,
        "case_collisions": plan.case_collisions,
        "estimated_upload_bytes": plan.upload_bytes,
        "estimated_download_bytes": plan.download_bytes,
        "deletions": 0
    })
}

fn validate_roots(profile: &SyncProfile, others: &[SyncProfile]) -> Result<()> {
    if profile.name.trim().is_empty()
        || profile.name.len() > 120
        || profile.name.chars().any(char::is_control)
    {
        return Err(sync_error(
            "SYNC_PROFILE_INVALID",
            "The synchronization name must be non-empty, at most 120 bytes, and contain no control characters.",
        ));
    }
    if profile.remote_scan_interval_seconds < 10 || profile.remote_scan_interval_seconds > 86_400 {
        return Err(sync_error(
            "SYNC_PROFILE_INVALID",
            "Remote scan interval must be between 10 seconds and 24 hours.",
        ));
    }
    validate_remote_root(&profile.remote_path)?;
    let canonical = resolve_local_root(&profile.local_path)?;
    if canonical != profile.local_path {
        return Err(sync_error(
            "SYNC_LOCAL_DIRECTORY_INVALID",
            "The local root must be stored as a canonical absolute path.",
        ));
    }
    for other in others.iter().filter(|other| other.id != profile.id) {
        if overlaps(&profile.local_path, &other.local_path) {
            return Err(sync_error(
                "SYNC_ROOTS_OVERLAP",
                "Local synchronization roots may not overlap.",
            ));
        }
        if profile.server_id == other.server_id
            && remote_overlaps(&profile.remote_path, &other.remote_path)
        {
            return Err(sync_error(
                "SYNC_ROOTS_OVERLAP",
                "Remote synchronization roots for one server may not overlap.",
            ));
        }
    }
    Ok(())
}

pub fn list(root: &Path, server: Option<&str>) -> Result<Value> {
    let profiles = read_profiles(root)?;
    let server_id = server
        .map(|selector| cli::find_profile(root, selector).map(|profile| profile.id))
        .transpose()?;
    let mut values = Vec::new();
    for profile in profiles
        .into_iter()
        .filter(|profile| server_id.is_none_or(|id| id == profile.server_id))
    {
        let state = read_state(root, profile.id)?;
        values.push(json!({
            "id": profile.id,
            "server_id": profile.server_id,
            "name": profile.name,
            "local_path": profile.local_path,
            "remote_path": profile.remote_path,
            "direction": profile.direction.label(),
            "enabled": profile.enabled,
            "paused": profile.paused,
            "initialized": profile.initialized,
            "status": if profile.paused { "paused" } else if !profile.initialized { "initializing" } else if !state.conflicts.is_empty() { "conflict" } else if state.last_error.is_some() { "error" } else { "up_to_date" },
            "tracked_files": state.baseline.values().filter(|entry| entry.entry_type == EntryType::File).count(),
            "conflicts": state.conflicts.len(),
            "last_successful_scan_at": state.last_successful_scan_at,
            "last_successful_transfer_at": state.last_successful_transfer_at,
            "last_error": state.last_error
        }));
    }
    Ok(json!({"profiles":values}))
}

pub fn add(
    root: &Path,
    server_selector: &str,
    name: String,
    local: PathBuf,
    remote: String,
    direction: Direction,
) -> Result<Value> {
    let server = cli::find_profile(root, server_selector)?;
    server.authentication.validate_selected_identity()?;
    let local_path = resolve_local_root(&local)?;
    if let Some(identity) = server.authentication.selected_identity_file() {
        let identity = identity.canonicalize().map_err(|_| {
            sync_error(
                "IDENTITY_UNAVAILABLE",
                "The selected SSH identity is unavailable.",
            )
        })?;
        if local_path.starts_with(&identity) || identity.starts_with(&local_path) {
            return Err(sync_error(
                "SYNC_PROTECTED_DIRECTORY",
                "The synchronization root may not include or overlap the selected SSH identity file.",
            ));
        }
    }
    validate_remote_root(&remote)?;
    let _lock = lock_profiles(root)?;
    let mut profiles = read_profiles(root)?;
    let (_, mut session) = files::open_session(root, &server.id.to_string())?;
    let resolved_remote = session.realpath(remote.as_bytes())?;
    let remote = String::from_utf8(resolved_remote.clone()).map_err(|_| {
        sync_error(
            "SYNC_REMOTE_PATH_INVALID",
            "The remote directory path is not valid UTF-8.",
        )
    })?;
    let remote_attrs = session.stat(&resolved_remote, false)?;
    if remote_attrs
        .mode
        .is_none_or(|mode| mode & 0o170000 != 0o040000)
    {
        return Err(sync_error(
            "SYNC_REMOTE_DIRECTORY_INVALID",
            "The configured remote synchronization root must already exist as a directory.",
        ));
    }
    let needs_remote_write = direction != Direction::RemoteToLocal;
    if needs_remote_write {
        let probe = remote_child(
            &resolved_remote,
            &format!(".opx-sync-probe-{}", Uuid::new_v4().simple()),
        )?;
        let handle = session.open(&probe, 2 | 8 | 32)?;
        if let Err(error) = session.close_handle(&handle) {
            let _ = session.remove(&probe, false);
            return Err(error);
        }
        session.remove(&probe, false)?;
    }
    if direction != Direction::LocalToRemote {
        let probe = tempfile::NamedTempFile::new_in(&local_path)?;
        drop(probe);
    }
    let profile = SyncProfile {
        id: Uuid::new_v4(),
        server_id: server.id,
        name,
        local_path,
        remote_path: remote,
        direction,
        enabled: false,
        remote_scan_interval_seconds: DEFAULT_SCAN_SECONDS,
        local_debounce_ms: 2_000,
        propagate_deletions: false,
        created_at: crate::config::now_timestamp(),
        initialized: false,
        paused: false,
        preview_token: None,
    };
    validate_roots(&profile, &profiles)?;
    profiles.push(profile.clone());
    write_profiles(root, &profiles)?;
    Ok(
        json!({"id":profile.id,"server_id":profile.server_id,"initialized":false,"enabled":false,"message":"Profile saved disabled; review and confirm its initial synchronization plan before enabling."}),
    )
}

pub fn status(root: &Path, selector: &str) -> Result<Value> {
    let profile = find_sync_profile(root, selector)?;
    let state = read_state(root, profile.id)?;
    Ok(json!({
        "id": profile.id,
        "server_id": profile.server_id,
        "name": profile.name,
        "direction": profile.direction.label(),
        "enabled": profile.enabled,
        "paused": profile.paused,
        "initialized": profile.initialized,
        "status": if profile.paused { "paused" } else if !profile.initialized { "initializing" } else if !state.conflicts.is_empty() { "conflict" } else if state.last_error.is_some() { "error" } else { "up_to_date" },
        "local_path": profile.local_path,
        "remote_path": profile.remote_path,
        "tracked_files": state.baseline.values().filter(|entry| entry.entry_type == EntryType::File).count(),
        "conflicts": state.conflicts.iter().cloned().collect::<Vec<_>>(),
        "missing_preserved": state.missing.iter().cloned().collect::<Vec<_>>(),
        "last_successful_scan_at": state.last_successful_scan_at,
        "last_successful_transfer_at": state.last_successful_transfer_at,
        "last_error": state.last_error
    }))
}

fn find_sync_profile(root: &Path, selector: &str) -> Result<SyncProfile> {
    let profiles = read_profiles(root)?;
    let found = Uuid::parse_str(selector)
        .ok()
        .and_then(|id| profiles.iter().find(|profile| profile.id == id).cloned())
        .or_else(|| {
            let matches: Vec<_> = profiles
                .iter()
                .filter(|profile| profile.name == selector)
                .cloned()
                .collect();
            (matches.len() == 1).then(|| matches[0].clone())
        });
    found.ok_or_else(|| {
        sync_error(
            "SYNC_PROFILE_NOT_FOUND",
            "No unambiguous synchronization profile matches that ID or exact name.",
        )
    })
}

type BuiltPlan = (
    BTreeMap<String, Fingerprint>,
    BTreeMap<String, Fingerprint>,
    String,
    SyncState,
    Plan,
    String,
);

fn build_plan(root: &Path, profile: &SyncProfile) -> Result<BuiltPlan> {
    let state = read_state(root, profile.id)?;
    let deep = deep_verification_due(&state);
    let local = scan_local(&profile.local_path, &state.baseline, deep, None)?;
    let (_, mut session) = files::open_session(root, &profile.server_id.to_string())?;
    let (remote, resolved) = scan_remote(&mut session, profile, &state.baseline, deep, None)?;
    let mut computed = plan(&profile.direction, &local, &remote, &state.baseline);
    apply_case_collisions(&mut computed, &local, &remote);
    let snapshot = serde_json::to_vec(&json!({"local":local,"remote":remote,"plan":computed}))
        .map_err(|_| {
            sync_error(
                "SYNC_PLAN_FAILED",
                "Could not encode the synchronization plan.",
            )
        })?;
    let token = format!("{:x}", Sha256::digest(snapshot));
    Ok((local, remote, resolved, state, computed, token))
}

pub fn plan_profile(root: &Path, selector: &str) -> Result<Value> {
    let profile = find_sync_profile(root, selector)?;
    let (_, _, resolved, _, computed, token) = build_plan(root, &profile)?;
    let _lock = lock_profiles(root)?;
    let mut profiles = read_profiles(root)?;
    let saved = profiles
        .iter_mut()
        .find(|item| item.id == profile.id)
        .ok_or_else(|| {
            sync_error(
                "SYNC_PROFILE_NOT_FOUND",
                "The synchronization profile was removed while its plan was calculated.",
            )
        })?;
    saved.preview_token = Some(token.clone());
    write_profiles(root, &profiles)?;
    Ok(
        json!({"id":profile.id,"server_id":profile.server_id,"remote_path":resolved,"initial":!profile.initialized,"plan_token":token,"plan":plan_json(&computed)}),
    )
}

fn local_current(path: &Path, cancellation: Option<&AtomicBool>) -> Result<Option<Fingerprint>> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() => Err(sync_error(
            "SYNC_SYMLINK_SKIPPED",
            "A synchronization destination is a symbolic link; OPX Connect will not follow or replace it.",
        )),
        Ok(metadata) => Ok(Some(fingerprint_local(path, &metadata, cancellation)?)),
    }
}

fn remote_current(session: &mut files::SftpSession, path: &[u8]) -> Result<Option<Fingerprint>> {
    match fingerprint_remote(session, path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.1 == "REMOTE_FILE_NOT_FOUND" => Ok(None),
        Err(error) => Err(error),
    }
}

fn remote_staging_path(destination: &[u8]) -> Vec<u8> {
    let parent_end = destination
        .iter()
        .rposition(|byte| *byte == b'/')
        .map_or(0, |index| index + 1);
    let mut value = destination[..parent_end].to_vec();
    value.extend_from_slice(format!(".opx-sync-{}", Uuid::new_v4().simple()).as_bytes());
    value
}

fn upload_one(
    session: &mut files::SftpSession,
    local_root: &Path,
    remote_root: &[u8],
    relative: &str,
    expected_source: &Fingerprint,
    expected_destination: Option<&Fingerprint>,
    cancellation: Option<&AtomicBool>,
) -> Result<()> {
    check_cancelled(cancellation)?;
    let local = local_child(local_root, relative)?;
    let remote = remote_child(remote_root, relative)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut source = options.open(&local)?;
    let before = source.metadata()?;
    if !before.is_file()
        || !same_content(
            &fingerprint_local(&local, &before, cancellation)?,
            expected_source,
        )
    {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "The local file changed after planning; no remote destination was replaced.",
        ));
    }
    let temporary = remote_staging_path(&remote);
    let handle = session.open(&temporary, 2 | 8 | 32)?;
    let transfer_result: Result<()> = (|| {
        let mut offset = 0u64;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 32 * 1024];
        loop {
            check_cancelled(cancellation)?;
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            session.write_chunk(&handle, offset, &buffer[..count])?;
            offset = offset.checked_add(count as u64).ok_or_else(|| {
                sync_error(
                    "SYNC_TRANSFER_INCOMPLETE",
                    "The upload size exceeded the supported limit.",
                )
            })?;
            hasher.update(&buffer[..count]);
        }
        if offset != before.len()
            || format!("{:x}", hasher.finalize()) != expected_source.sha256.as_deref().unwrap_or("")
        {
            return Err(sync_error(
                "SYNC_SOURCE_CHANGED",
                "The local file changed during upload; the staged remote file was not finalized.",
            ));
        }
        let after = source.metadata()?;
        if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
            return Err(sync_error(
                "SYNC_SOURCE_CHANGED",
                "The local file changed during upload; the staged remote file was not finalized.",
            ));
        }
        Ok(())
    })();
    if transfer_result.is_ok()
        && let Err(error) = session.fsync(&handle)
    {
        let _ = session.close_handle(&handle);
        let _ = session.remove(&temporary, false);
        return Err(error);
    }
    let close_result = session.close_handle(&handle);
    if let Err(error) = transfer_result {
        let _ = session.remove(&temporary, false);
        return Err(error);
    }
    close_result?;
    if let Err(error) = check_cancelled(cancellation) {
        let _ = session.remove(&temporary, false);
        return Err(error);
    }
    let current_destination = remote_current(session, &remote)?;
    if current_destination.as_ref().is_some_and(|current| {
        expected_destination.is_none_or(|expected| !same_content(current, expected))
    }) || current_destination.is_none() != expected_destination.is_none()
    {
        let _ = session.remove(&temporary, false);
        return Err(sync_error(
            "SYNC_DESTINATION_CHANGED",
            "The remote destination changed after planning; neither version was overwritten.",
        ));
    }
    let finalize = if current_destination.is_some() {
        session.rename_replace(&temporary, &remote)
    } else {
        session.rename(&temporary, &remote)
    };
    if let Err(error) = finalize {
        let _ = session.remove(&temporary, false);
        return Err(error);
    }
    Ok(())
}

fn download_one(
    session: &mut files::SftpSession,
    local_root: &Path,
    remote_root: &[u8],
    relative: &str,
    expected_source: &Fingerprint,
    expected_destination: Option<&Fingerprint>,
    cancellation: Option<&AtomicBool>,
) -> Result<()> {
    check_cancelled(cancellation)?;
    let remote = remote_child(remote_root, relative)?;
    let local = local_child(local_root, relative)?;
    let before = fingerprint_remote(session, &remote)?;
    if !same_content(&before, expected_source) {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "The remote file changed after planning; no local destination was replaced.",
        ));
    }
    let parent = local.parent().ok_or_else(|| {
        sync_error(
            "SYNC_PATH_INVALID",
            "The local destination has no parent directory.",
        )
    })?;
    ensure_local_parent(local_root, &local)?;
    let temp = tempfile::Builder::new()
        .prefix(".opx-sync-")
        .tempfile_in(parent)?;
    let mut output = temp.reopen()?;
    let handle = session.open(&remote, 1)?;
    let transfer_result: Result<()> = (|| {
        let mut hasher = Sha256::new();
        let mut offset = 0u64;
        loop {
            check_cancelled(cancellation)?;
            let Some(chunk) = session.read_chunk(&handle, offset, 32 * 1024)? else {
                break;
            };
            if chunk.is_empty() {
                return Err(sync_error(
                    "SFTP_PROTOCOL_ERROR",
                    "The SFTP server returned an empty file-data packet before EOF.",
                ));
            }
            output.write_all(&chunk)?;
            hasher.update(&chunk);
            offset = offset.checked_add(chunk.len() as u64).ok_or_else(|| {
                sync_error(
                    "SYNC_TRANSFER_INCOMPLETE",
                    "The download size exceeded the supported limit.",
                )
            })?;
        }
        if Some(offset) != before.size_bytes
            || format!("{:x}", hasher.finalize()) != expected_source.sha256.as_deref().unwrap_or("")
        {
            return Err(sync_error(
                "SYNC_SOURCE_CHANGED",
                "The remote file changed during download; the staged local file was discarded.",
            ));
        }
        output.flush()?;
        output.sync_all()?;
        Ok(())
    })();
    let close_result = session.close_handle(&handle);
    transfer_result?;
    close_result?;
    check_cancelled(cancellation)?;
    let after = fingerprint_remote(session, &remote)?;
    if !same_content(&after, expected_source) {
        return Err(sync_error(
            "SYNC_SOURCE_CHANGED",
            "The remote file changed before download finalization; the staged local file was discarded.",
        ));
    }
    let current_destination = local_current(&local, cancellation)?;
    if current_destination.as_ref().is_some_and(|current| {
        expected_destination.is_none_or(|expected| !same_content(current, expected))
    }) || current_destination.is_none() != expected_destination.is_none()
    {
        return Err(sync_error(
            "SYNC_DESTINATION_CHANGED",
            "The local destination changed after planning; neither version was overwritten.",
        ));
    }
    check_cancelled(cancellation)?;
    drop(output);
    if current_destination.is_some() {
        temp.persist(&local)
            .map_err(|error| Error::from(error.error))?;
    } else {
        temp.persist_noclobber(&local)
            .map_err(|error| Error::from(error.error))?;
    }
    Ok(())
}

fn execute_plan(
    session: &mut files::SftpSession,
    profile: &SyncProfile,
    remote_root: &[u8],
    local: &BTreeMap<String, Fingerprint>,
    remote: &BTreeMap<String, Fingerprint>,
    computed: &Plan,
    cancellation: Option<&AtomicBool>,
) -> Result<usize> {
    let mut completed = 0usize;
    for operation in &computed.operations {
        check_cancelled(cancellation)?;
        match operation {
            Operation::CreateLocalDirectory(relative) => {
                let destination = local_child(&profile.local_path, relative)?;
                ensure_local_parent(&profile.local_path, &destination)?;
                match fs::create_dir(&destination) {
                    Ok(()) => completed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        let metadata = fs::symlink_metadata(&destination)?;
                        if metadata.is_dir() && !metadata.file_type().is_symlink() {
                            continue;
                        }
                        return Err(sync_error(
                            "SYNC_DESTINATION_CHANGED",
                            "A local directory destination is not a real directory.",
                        ));
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Operation::CreateRemoteDirectory(relative) => {
                let destination = remote_child(remote_root, relative)?;
                match remote_current(session, &destination)? {
                    Some(value) if value.entry_type == EntryType::Directory => continue,
                    Some(_) => {
                        return Err(sync_error(
                            "SYNC_DESTINATION_CHANGED",
                            "A remote directory destination is occupied by a non-directory.",
                        ));
                    }
                    None => session.mkdir(&destination)?,
                }
                completed += 1;
            }
            Operation::Upload(relative) => {
                let Some(source) = local.get(relative) else {
                    continue;
                };
                upload_one(
                    session,
                    &profile.local_path,
                    remote_root,
                    relative,
                    source,
                    remote.get(relative),
                    cancellation,
                )?;
                completed += 1;
            }
            Operation::Download(relative) => {
                let Some(source) = remote.get(relative) else {
                    continue;
                };
                download_one(
                    session,
                    &profile.local_path,
                    remote_root,
                    relative,
                    source,
                    local.get(relative),
                    cancellation,
                )?;
                completed += 1;
            }
            Operation::Conflict(_) | Operation::Missing(_) | Operation::Identical(_) => {}
        }
    }
    Ok(completed)
}

fn run_pass(
    root: &Path,
    profile: &SyncProfile,
    allow_uninitialized: bool,
    expected_token: Option<&str>,
    cancellation: Option<&Arc<AtomicBool>>,
) -> Result<Value> {
    if !profile.initialized && !allow_uninitialized {
        return Err(sync_error(
            "SYNC_INITIALIZATION_REQUIRED",
            "Review and approve the initial synchronization plan before running this profile.",
        ));
    }
    let _state_lock = lock_state(root, profile.id)?;
    let cancellation_ref = cancellation.map(Arc::as_ref);
    check_cancelled(cancellation_ref)?;
    let state = read_state(root, profile.id)?;
    let deep = deep_verification_due(&state);
    let local = scan_local(&profile.local_path, &state.baseline, deep, cancellation_ref)?;
    let (_, mut session) = files::open_session_with_cancellation(
        root,
        &profile.server_id.to_string(),
        cancellation.cloned(),
    )?;
    let (remote, remote_root) = scan_remote(
        &mut session,
        profile,
        &state.baseline,
        deep,
        cancellation_ref,
    )?;
    let mut computed = plan(&profile.direction, &local, &remote, &state.baseline);
    apply_case_collisions(&mut computed, &local, &remote);
    if let Some(expected_token) = expected_token {
        let snapshot = serde_json::to_vec(&json!({"local":local,"remote":remote,"plan":computed}))
            .map_err(|_| {
                sync_error(
                    "SYNC_PLAN_FAILED",
                    "Could not encode the synchronization plan.",
                )
            })?;
        let current_token = format!("{:x}", Sha256::digest(snapshot));
        if current_token != expected_token {
            return Err(sync_error(
                "SYNC_PLAN_CHANGED",
                "The synchronization plan changed after review. Run sync plan again and explicitly approve the updated plan.",
            ));
        }
    }
    let operations = execute_plan(
        &mut session,
        profile,
        remote_root.as_bytes(),
        &local,
        &remote,
        &computed,
        cancellation_ref,
    )?;
    check_cancelled(cancellation_ref)?;
    let local_after = scan_local(&profile.local_path, &local, false, cancellation_ref)?;
    let (remote_after, _) = scan_remote(&mut session, profile, &remote, false, cancellation_ref)?;
    let mut actual = plan(
        &profile.direction,
        &local_after,
        &remote_after,
        &state.baseline,
    );
    apply_case_collisions(&mut actual, &local_after, &remote_after);
    let mut next = state;
    for (path, local_entry) in &local_after {
        if let Some(remote_entry) = remote_after.get(path)
            && !actual.case_collisions.contains(path)
            && same_content(local_entry, remote_entry)
        {
            next.baseline.insert(path.clone(), local_entry.clone());
        }
    }
    next.conflicts = actual.conflicts;
    next.missing = actual.missing;
    next.last_successful_scan_at = Some(crate::config::now_timestamp());
    if deep {
        next.last_content_verification_at = Some(now_epoch());
    }
    next.last_error = None;
    if operations > 0 {
        next.last_successful_transfer_at = Some(crate::config::now_timestamp());
    }
    write_state(root, profile.id, &next)?;
    Ok(
        json!({"id":profile.id,"operations_completed":operations,"conflicts":next.conflicts.iter().cloned().collect::<Vec<_>>(),"missing_preserved":next.missing.iter().cloned().collect::<Vec<_>>(),"last_successful_scan_at":next.last_successful_scan_at,"last_successful_transfer_at":next.last_successful_transfer_at}),
    )
}

pub fn initialize(root: &Path, selector: &str, confirm: bool, enable: bool) -> Result<Value> {
    let profile = find_sync_profile(root, selector)?;
    if profile.initialized {
        return Err(sync_error(
            "SYNC_ALREADY_INITIALIZED",
            "This synchronization profile already has an approved baseline.",
        ));
    }
    if !confirm {
        return Err(sync_error(
            "SYNC_CONFIRMATION_REQUIRED",
            "Review `sync plan` and repeat initialization with --confirm before any file transfers.",
        ));
    }
    let reviewed_token = profile.preview_token.as_deref().ok_or_else(|| {
        sync_error(
            "SYNC_CONFIRMATION_REQUIRED",
            "Run `sync plan` and review its output before confirming initialization.",
        )
    })?;
    let (_, _, _, _, _, current_token) = build_plan(root, &profile)?;
    if current_token != reviewed_token {
        return Err(sync_error(
            "SYNC_PLAN_CHANGED",
            "The synchronization plan changed after review. Run sync plan again and review the updated plan.",
        ));
    }
    let result = run_pass(root, &profile, true, Some(reviewed_token), None)?;
    let _lock = lock_profiles(root)?;
    let mut profiles = read_profiles(root)?;
    let saved = profiles
        .iter_mut()
        .find(|item| item.id == profile.id)
        .ok_or_else(|| {
            sync_error(
                "SYNC_PROFILE_NOT_FOUND",
                "The synchronization profile was removed during initialization.",
            )
        })?;
    saved.initialized = true;
    saved.enabled = enable;
    saved.preview_token = None;
    write_profiles(root, &profiles)?;
    Ok(json!({"initialized":true,"enabled":enable,"result":result}))
}

pub fn run_now(root: &Path, selector: &str) -> Result<Value> {
    let profile = find_sync_profile(root, selector)?;
    let (application, _) = crate::config::load(root)?;
    if application.background_manager.paused {
        return Err(sync_error(
            "SYNC_MANAGER_PAUSED",
            "The connection manager is globally paused; resume it before requesting synchronization.",
        ));
    }
    if profile.paused {
        return Err(sync_error(
            "SYNC_PROFILE_PAUSED",
            "Resume the synchronization profile before requesting a run.",
        ));
    }
    run_pass(root, &profile, false, None, None)
}

pub fn run(root: &Path, action: SyncAction) -> Result<Value> {
    match action {
        SyncAction::List { server_id, .. } => list(root, server_id.as_deref()),
        SyncAction::Add {
            server_id,
            name,
            local,
            remote,
            direction,
            ..
        } => {
            let direction = match direction.as_str() {
                "bidirectional" => Direction::Bidirectional,
                "local_to_remote" => Direction::LocalToRemote,
                "remote_to_local" => Direction::RemoteToLocal,
                _ => {
                    return Err(sync_error(
                        "SYNC_DIRECTION_INVALID",
                        "Direction must be bidirectional, local_to_remote, or remote_to_local.",
                    ));
                }
            };
            add(root, &server_id, name, local, remote, direction)
        }
        SyncAction::Plan { sync_id, .. } => plan_profile(root, &sync_id),
        SyncAction::Initialize {
            sync_id,
            confirm,
            enable,
            ..
        } => initialize(root, &sync_id, confirm, enable),
        SyncAction::Status { sync_id, .. } => status(root, &sync_id),
        SyncAction::Run { sync_id, .. } => run_now(root, &sync_id),
        SyncAction::Pause { sync_id, .. } => pause(root, &sync_id, true),
        SyncAction::Resume { sync_id, .. } => pause(root, &sync_id, false),
        SyncAction::Remove {
            sync_id, confirm, ..
        } => remove(root, &sync_id, confirm),
    }
}

pub fn manager_worker(root: PathBuf, stop: Arc<AtomicBool>) {
    let mut next_run: BTreeMap<Uuid, Instant> = BTreeMap::new();
    let mut backoff: BTreeMap<Uuid, Duration> = BTreeMap::new();
    let mut security_blocked = BTreeSet::new();
    while !stop.load(Ordering::Acquire) {
        if let Ok((application, _)) = crate::config::load(&root)
            && !application.background_manager.paused
            && let Ok(status) = crate::manager::manager_status(&root)
            && status.pointer("/manager/paused").and_then(Value::as_bool) != Some(true)
        {
            let server_states: BTreeMap<Uuid, &str> = status
                .get("servers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|server| {
                    Some((
                        Uuid::parse_str(server.get("id")?.as_str()?).ok()?,
                        server.pointer("/connection/state")?.as_str()?,
                    ))
                })
                .collect();
            if let Ok(profiles) = read_profiles(&root) {
                let current_ids: BTreeSet<_> = profiles.iter().map(|profile| profile.id).collect();
                next_run.retain(|id, _| current_ids.contains(id));
                backoff.retain(|id, _| current_ids.contains(id));
                security_blocked.retain(|id| current_ids.contains(id));
                for profile in profiles
                    .into_iter()
                    .filter(|profile| profile.enabled && profile.initialized && !profile.paused)
                {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if server_states.get(&profile.server_id).copied() != Some("connected")
                        || security_blocked.contains(&profile.id)
                    {
                        continue;
                    }
                    if next_run
                        .get(&profile.id)
                        .is_some_and(|due| *due > Instant::now())
                    {
                        continue;
                    }
                    match run_pass(&root, &profile, false, None, Some(&stop)) {
                        Ok(_) => {
                            backoff.remove(&profile.id);
                            next_run.insert(
                                profile.id,
                                Instant::now()
                                    + Duration::from_secs(profile.remote_scan_interval_seconds),
                            );
                        }
                        Err(error) => {
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                            if let Ok(mut state) = read_state(&root, profile.id) {
                                state.last_error = Some(error.1.to_owned());
                                let _ = write_state(&root, profile.id, &state);
                            }
                            if matches!(
                                error.1,
                                "HOST_KEY_CHANGED"
                                    | "HOST_KEY_UNTRUSTED"
                                    | "AUTHENTICATION_FAILED"
                                    | "IDENTITY_UNAVAILABLE"
                            ) {
                                security_blocked.insert(profile.id);
                            } else {
                                let delay =
                                    backoff.entry(profile.id).or_insert(Duration::from_secs(30));
                                next_run.insert(profile.id, Instant::now() + *delay);
                                *delay = (*delay * 2).min(Duration::from_secs(600));
                            }
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn apply_profile_operation(
    root: &Path,
    selector: &str,
    enabled: bool,
    paused: bool,
) -> Result<Value> {
    let _lock = lock_profiles(root)?;
    let mut profiles = read_profiles(root)?;
    let Some(profile) = profiles
        .iter_mut()
        .find(|profile| profile.id.to_string() == selector || profile.name == selector)
    else {
        return Err(sync_error(
            "SYNC_PROFILE_NOT_FOUND",
            "No synchronization profile matches that selector.",
        ));
    };
    if enabled && !profile.initialized {
        return Err(sync_error(
            "SYNC_INITIALIZATION_REQUIRED",
            "Review and explicitly confirm the initial plan before enabling automatic synchronization.",
        ));
    }
    profile.enabled = enabled;
    profile.paused = paused;
    let id = profile.id;
    write_profiles(root, &profiles)?;
    Ok(json!({"id":id,"enabled":enabled,"paused":paused}))
}

pub fn pause(root: &Path, selector: &str, paused: bool) -> Result<Value> {
    let profile = find_sync_profile(root, selector)?;
    apply_profile_operation(
        root,
        &profile.id.to_string(),
        if paused { profile.enabled } else { true },
        paused,
    )
}

pub fn remove(root: &Path, selector: &str, confirm: bool) -> Result<Value> {
    if !confirm {
        return Err(sync_error(
            "SYNC_CONFIRMATION_REQUIRED",
            "Removing a profile stops all future synchronization but preserves files on both sides; repeat with --confirm.",
        ));
    }
    let _lock = lock_profiles(root)?;
    let mut profiles = read_profiles(root)?;
    let before = profiles.len();
    profiles.retain(|profile| profile.id.to_string() != selector && profile.name != selector);
    if profiles.len() == before {
        return Err(sync_error(
            "SYNC_PROFILE_NOT_FOUND",
            "No synchronization profile matches that selector.",
        ));
    }
    write_profiles(root, &profiles)?;
    Ok(json!({"removed":true,"files_preserved":true,"state_retained":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(hash: &str, size: u64) -> Fingerprint {
        Fingerprint {
            entry_type: EntryType::File,
            size_bytes: Some(size),
            modified_at: Some(10),
            sha256: Some(hash.into()),
        }
    }

    #[test]
    fn planner_uploads_new_local_and_downloads_new_remote_bidirectionally() {
        let local = BTreeMap::from([("a".into(), fp("a", 1))]);
        let remote = BTreeMap::from([("b".into(), fp("b", 2))]);
        let p = plan(&Direction::Bidirectional, &local, &remote, &BTreeMap::new());
        assert!(p.operations.contains(&Operation::Upload("a".into())));
        assert!(p.operations.contains(&Operation::Download("b".into())));
    }

    #[test]
    fn differing_initial_files_conflict_without_transfer() {
        let local = BTreeMap::from([("a".into(), fp("local", 1))]);
        let remote = BTreeMap::from([("a".into(), fp("remote", 1))]);
        let p = plan(&Direction::Bidirectional, &local, &remote, &BTreeMap::new());
        assert_eq!(p.conflicts, BTreeSet::from(["a".into()]));
        assert!(
            !p.operations
                .iter()
                .any(|op| matches!(op, Operation::Upload(_) | Operation::Download(_)))
        );
    }

    #[test]
    fn simultaneous_changes_conflict_even_when_timestamps_match() {
        let previous = BTreeMap::from([("a".into(), fp("old", 3))]);
        let local = BTreeMap::from([("a".into(), fp("local", 4))]);
        let remote = BTreeMap::from([("a".into(), fp("remote", 5))]);
        let p = plan(&Direction::Bidirectional, &local, &remote, &previous);
        assert!(p.conflicts.contains("a"));
    }

    #[test]
    fn one_way_direction_never_overwrites_a_changed_destination() {
        let previous = BTreeMap::from([("a".into(), fp("old", 3))]);
        let local = BTreeMap::from([("a".into(), fp("new-local", 4))]);
        let remote = BTreeMap::from([("a".into(), fp("new-remote", 5))]);
        let p = plan(&Direction::LocalToRemote, &local, &remote, &previous);
        assert!(p.conflicts.contains("a"));
        assert!(!p.operations.contains(&Operation::Upload("a".into())));
    }

    #[test]
    fn deleted_paths_are_preserved_and_marked_missing() {
        let previous = BTreeMap::from([("a".into(), fp("old", 3))]);
        let p = plan(
            &Direction::Bidirectional,
            &BTreeMap::new(),
            &BTreeMap::from([("a".into(), fp("old", 3))]),
            &previous,
        );
        assert!(p.missing.contains("a"));
        assert!(
            !p.operations
                .iter()
                .any(|op| matches!(op, Operation::Upload(_) | Operation::Download(_)))
        );
    }

    #[test]
    fn remote_root_overlap_is_component_aware() {
        assert!(remote_overlaps("/home/user/a", "/home/user/a/b"));
        assert!(!remote_overlaps("/home/user/a", "/home/user/ab"));
    }
}
