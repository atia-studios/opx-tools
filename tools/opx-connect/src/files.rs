use crate::{
    cli, connectivity,
    error::{Error, Result},
    ssh,
};
use clap::Subcommand;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const MAX_PACKET: usize = 2 * 1024 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 10_000;
const MAX_DIRECTORY_BYTES: usize = 16 * 1024 * 1024;
const IO_CHUNK: usize = 32 * 1024;
const JSON_READ_LIMIT: usize = 1024 * 1024;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const SFTP_INIT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Subcommand)]
pub enum FileAction {
    /// List a remote directory using SFTP metadata.
    List {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Retrieve SFTP metadata for a remote path.
    Stat {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Stream a remote file to stdout, or return bounded UTF-8 JSON with --json.
    Read {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Upload a regular local file. Existing remote files are rejected unless --overwrite is set.
    Upload {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        local_path: PathBuf,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        overwrite: bool,
        #[arg(long)]
        staged: bool,
        #[arg(long)]
        progress: bool,
        #[arg(long)]
        cancel_file: Option<PathBuf>,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Download a remote file. Existing local paths are rejected unless --overwrite is set.
    Download {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(allow_hyphen_values = true)]
        local_path: PathBuf,
        #[arg(long)]
        overwrite: bool,
        #[arg(long)]
        staged: bool,
        #[arg(long)]
        progress: bool,
        #[arg(long)]
        cancel_file: Option<PathBuf>,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Create one remote directory.
    Mkdir {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Delete a remote file or an empty directory (never recursive).
    Delete {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        remote_path: String,
        #[arg(long)]
        storage_root: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Rename or move one remote file/directory without replacing an existing destination.
    Rename {
        server_id: String,
        #[arg(allow_hyphen_values = true)]
        source_path: String,
        #[arg(allow_hyphen_values = true)]
        destination_path: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct Attrs {
    pub(crate) size: Option<u64>,
    pub(crate) mode: Option<u32>,
    pub(crate) mtime: Option<u32>,
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) attrs: Attrs,
}

fn err(code: &'static str, message: &'static str, exit: u8) -> Error {
    Error(exit, code, message, None)
}

fn invalid_remote_path() -> Error {
    err(
        "REMOTE_PATH_INVALID",
        "The remote path is invalid or cannot be represented as a UTF-8 SFTP path.",
        8,
    )
}

fn remote_path(path: &str) -> Result<Vec<u8>> {
    if path.as_bytes().contains(&0) {
        return Err(invalid_remote_path());
    }
    Ok(path.as_bytes().to_vec())
}

fn storage_path_error(code: &'static str, message: &'static str) -> Error {
    err(code, message, 33)
}

fn has_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn valid_scoped_root(root: &str) -> bool {
    if root.is_empty()
        || has_drive_prefix(root)
        || root.as_bytes().contains(&0)
        || root.contains('\\')
    {
        return false;
    }
    if root == "." || root == "/" {
        return true;
    }
    let components = root.strip_prefix('/').unwrap_or(root);
    !root.ends_with('/')
        && components
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn valid_scoped_relative(relative: &str) -> bool {
    !relative.is_empty()
        && !has_drive_prefix(relative)
        && !relative.starts_with('/')
        && !relative.contains('\\')
        && !relative.as_bytes().contains(&0)
        && (relative == "."
            || !relative
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".."))
}

fn append_remote(parent: &[u8], component: &str) -> Vec<u8> {
    let mut path = parent.to_vec();
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(component.as_bytes());
    path
}

fn scoped_remote_path(
    session: &mut SftpSession,
    root: &str,
    relative: &str,
    allow_missing_final: bool,
) -> Result<Vec<u8>> {
    if !valid_scoped_root(root) {
        return Err(storage_path_error(
            "APP_STORAGE_ROOT_INVALID",
            "The approved storage root is invalid.",
        ));
    }
    if !valid_scoped_relative(relative) {
        return Err(storage_path_error(
            "APP_STORAGE_PATH_INVALID",
            "Storage paths must be strict relative POSIX paths without traversal.",
        ));
    }

    let root_start = if root.starts_with('/') {
        b"/".to_vec()
    } else {
        session.realpath(b".")?
    };
    let root_parts = root.trim_start_matches('/');
    let mut candidate = root_start;
    if root_parts != "." && !root_parts.is_empty() {
        let parts: Vec<&str> = root_parts.split('/').collect();
        for part in parts.iter() {
            candidate = append_remote(&candidate, part);
            let attrs = session.stat(&candidate, false).map_err(|_| {
                storage_path_error(
                    "APP_STORAGE_ROOT_INVALID",
                    "The approved storage root does not exist or cannot be inspected.",
                )
            })?;
            let mode = attrs.mode.ok_or_else(|| storage_path_error("APP_STORAGE_TYPE_UNSUPPORTED", "The SFTP server did not provide enough metadata to reject symbolic links safely."))?;
            if mode & 0o170000 == 0o120000 {
                return Err(storage_path_error(
                    "APP_STORAGE_SYMLINK_REJECTED",
                    "Storage operations do not follow remote symbolic links.",
                ));
            }
            if mode & 0o170000 != 0o040000 {
                return Err(storage_path_error(
                    "APP_STORAGE_ROOT_INVALID",
                    "A storage-root component is not a directory.",
                ));
            }
        }
    }
    let root_bytes = remote_path(root)?;
    let root_attrs = session.stat(&root_bytes, false).map_err(|_| {
        storage_path_error(
            "APP_STORAGE_ROOT_INVALID",
            "The approved storage root does not exist or cannot be inspected.",
        )
    })?;
    if root_attrs
        .mode
        .is_none_or(|mode| mode & 0o170000 != 0o040000)
    {
        return Err(storage_path_error(
            "APP_STORAGE_ROOT_INVALID",
            "The approved storage root is not a verifiable directory.",
        ));
    }
    let canonical_root = session.realpath(&root_bytes)?;
    if canonical_root != candidate {
        return Err(storage_path_error(
            "APP_STORAGE_ROOT_INVALID",
            "The approved storage root did not resolve canonically.",
        ));
    }
    if relative == "." {
        return Ok(canonical_root);
    }

    let components: Vec<&str> = relative.split('/').collect();
    let mut target = canonical_root.clone();
    let mut target_missing = false;
    for (index, part) in components.iter().enumerate() {
        target = append_remote(&target, part);
        match session.stat(&target, false) {
            Ok(attrs) => {
                let mode = attrs.mode.ok_or_else(|| storage_path_error("APP_STORAGE_TYPE_UNSUPPORTED", "The SFTP server did not provide enough metadata to reject symbolic links safely."))?;
                if mode & 0o170000 == 0o120000 {
                    return Err(storage_path_error(
                        "APP_STORAGE_SYMLINK_REJECTED",
                        "Storage operations do not follow remote symbolic links.",
                    ));
                }
                if index + 1 < components.len() && mode & 0o170000 != 0o040000 {
                    return Err(storage_path_error(
                        "APP_STORAGE_PATH_INVALID",
                        "A storage path parent is not a directory.",
                    ));
                }
            }
            Err(error)
                if allow_missing_final
                    && index + 1 == components.len()
                    && error.1 == "REMOTE_FILE_NOT_FOUND" =>
            {
                target_missing = true
            }
            Err(error) => return Err(error),
        }
    }
    if !target_missing {
        let canonical_target = session.realpath(&target)?;
        let mut prefix = canonical_root.clone();
        if !prefix.ends_with(b"/") {
            prefix.push(b'/');
        }
        if canonical_target != canonical_root && !canonical_target.starts_with(&prefix) {
            return Err(storage_path_error(
                "APP_STORAGE_PATH_OUTSIDE_ROOT",
                "The resolved storage path is outside the approved root.",
            ));
        }
    }
    Ok(target)
}

fn sftp_error(code: u32) -> Error {
    match code {
        2 => err(
            "REMOTE_FILE_NOT_FOUND",
            "The remote path does not exist.",
            31,
        ),
        3 => err(
            "REMOTE_PERMISSION_DENIED",
            "The remote user does not have permission for this file operation.",
            32,
        ),
        8 => err(
            "FILE_OPERATION_UNSUPPORTED",
            "The remote SFTP server does not support this operation.",
            36,
        ),
        4 => err(
            "SFTP_PROTOCOL_ERROR",
            "The remote SFTP server rejected the operation.",
            35,
        ),
        _ => err(
            "SFTP_PROTOCOL_ERROR",
            "The remote SFTP server returned an unexpected status.",
            35,
        ),
    }
}

pub(crate) struct SftpSession {
    child: Child,
    stdin: ChildStdin,
    receiver: Receiver<io::Result<Vec<u8>>>,
    buffered: Vec<u8>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    next_id: u32,
    posix_rename: bool,
    fsync_extension: bool,
    cancellation: Option<Arc<AtomicBool>>,
}

impl SftpSession {
    fn connect_with_cancellation(
        profile: &crate::config::Profile,
        cancellation: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        profile.authentication.validate_selected_identity()?;
        ssh::validate_identity_file(profile.authentication.selected_identity_file())?;
        let fingerprint = profile.verification.host_key_fingerprint.as_deref().ok_or_else(|| {
            err("HOST_KEY_UNTRUSTED", "This server has no saved, verified SSH host identity. Verify it in OPX Connect before using file access.", 17)
        })?;
        let details = profile.details();
        connectivity::validate(&details)?;
        let trust = ssh::manager_trust_store(&details, Some(fingerprint))?;
        let args = ssh::sftp_args(
            &details,
            &trust,
            profile.authentication.selected_identity_file(),
        );
        let mut child = Command::new("ssh")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| {
                err(
                    "SSH_NOT_AVAILABLE",
                    "The native OpenSSH client could not be started.",
                    14,
                )
            })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            err(
                "SFTP_PROTOCOL_ERROR",
                "Could not open the SFTP input channel.",
                35,
            )
        })?;
        let mut stdout = child.stdout.take().ok_or_else(|| {
            err(
                "SFTP_PROTOCOL_ERROR",
                "Could not open the SFTP output channel.",
                35,
            )
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| {
            err(
                "SFTP_PROTOCOL_ERROR",
                "Could not capture OpenSSH diagnostics.",
                35,
            )
        })?;
        let (sender, receiver) = mpsc::sync_channel(4);
        let stdout_reader = thread::spawn(move || {
            loop {
                let mut bytes = vec![0; 4096];
                match stdout.read(&mut bytes) {
                    Ok(0) => {
                        let _ = sender.send(Ok(Vec::new()));
                        break;
                    }
                    Ok(count) => {
                        bytes.truncate(count);
                        if sender.send(Ok(bytes)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        break;
                    }
                }
            }
        });
        let stderr_buffer = Arc::new(Mutex::new(Vec::new()));
        let stderr_copy = Arc::clone(&stderr_buffer);
        let stderr_reader = thread::spawn(move || {
            let mut chunk = [0; 2048];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        if let Ok(mut saved) = stderr_copy.lock() {
                            let remaining = 16 * 1024usize.saturating_sub(saved.len());
                            saved.extend_from_slice(&chunk[..count.min(remaining)]);
                        }
                    }
                }
            }
        });
        let mut session = Self {
            child,
            stdin,
            receiver,
            buffered: Vec::new(),
            stderr: stderr_buffer,
            stdout_reader: Some(stdout_reader),
            stderr_reader: Some(stderr_reader),
            next_id: 1,
            posix_rename: false,
            fsync_extension: false,
            cancellation,
        };
        session.write_packet(&[1, 0, 0, 0, 3])?;
        let (kind, payload) = session.read_packet(SFTP_INIT_TIMEOUT)?;
        if kind != 2 || payload.len() < 4 {
            return Err(session.classify_failure("The server did not negotiate the SFTP protocol."));
        }
        let version = u32::from_be_bytes(payload[..4].try_into().unwrap());
        let mut extension_offset = 4;
        while extension_offset < payload.len() {
            let (name, next) = parse_string(&payload, extension_offset)?;
            let (value, next) = parse_string(&payload, next)?;
            if name == b"posix-rename@openssh.com" && value == b"1" {
                session.posix_rename = true;
            }
            if name == b"fsync@openssh.com" && value == b"1" {
                session.fsync_extension = true;
            }
            extension_offset = next;
        }
        if version < 3 {
            return Err(err(
                "SFTP_UNAVAILABLE",
                "The server's SFTP protocol version is unsupported; version 3 or newer is required.",
                34,
            ));
        }
        Ok(session)
    }

    fn failure_diagnostic(&self) -> String {
        self.stderr
            .lock()
            .map(|s| String::from_utf8_lossy(&s).to_ascii_lowercase())
            .unwrap_or_default()
    }

    fn classify_failure(&self, fallback: &'static str) -> Error {
        let diagnostic = self.failure_diagnostic();
        if diagnostic.contains("permission denied")
            || diagnostic.contains("too many authentication failures")
        {
            err(
                "AUTHENTICATION_FAILED",
                "Noninteractive SSH authentication failed. Check the registered username, selected key availability, and unlock a protected key through the existing SSH agent before retrying.",
                19,
            )
        } else if diagnostic.contains("host key verification failed")
            || diagnostic.contains("remote host identification has changed")
        {
            err(
                "HOST_KEY_CHANGED",
                "The SSH host identity changed or no longer matches saved trust; file access was refused.",
                18,
            )
        } else if diagnostic.contains("subsystem request failed")
            || diagnostic.contains("subsystem 'sftp'")
        {
            err(
                "SFTP_UNAVAILABLE",
                "The registered SSH server does not provide an SFTP subsystem.",
                34,
            )
        } else if diagnostic.contains("could not resolve hostname")
            || diagnostic.contains("name or service not known")
        {
            err(
                "HOST_RESOLUTION_FAILED",
                "The registered server hostname could not be resolved.",
                9,
            )
        } else if diagnostic.contains("connection timed out")
            || diagnostic.contains("operation timed out")
        {
            err(
                "TRANSFER_TIMEOUT",
                "SSH/SFTP connection establishment timed out.",
                37,
            )
        } else if diagnostic.contains("connection refused") {
            err(
                "CONNECTION_REFUSED",
                "The registered server refused the SSH connection.",
                11,
            )
        } else if diagnostic.contains("no route to host")
            || diagnostic.contains("network is unreachable")
        {
            err(
                "NETWORK_UNREACHABLE",
                "The registered server network is unreachable.",
                12,
            )
        } else if diagnostic.contains("connection reset")
            || diagnostic.contains("connection closed")
        {
            err(
                "TRANSFER_INTERRUPTED",
                "The SSH/SFTP connection closed before the operation completed.",
                38,
            )
        } else {
            err("SFTP_PROTOCOL_ERROR", fallback, 35)
        }
    }

    fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        if packet.len() > MAX_PACKET {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "An SFTP request exceeded the configured packet bound.",
                35,
            ));
        }
        self.stdin
            .write_all(&(packet.len() as u32).to_be_bytes())
            .and_then(|_| self.stdin.write_all(packet))
            .and_then(|_| self.stdin.flush())
            .map_err(|_| self.classify_failure("Writing to the SSH/SFTP session failed."))
    }

    fn read_exact_timeout(&mut self, size: usize, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        while self.buffered.len() < size {
            if self
                .cancellation
                .as_ref()
                .is_some_and(|token| token.load(Ordering::Acquire))
            {
                return Err(err(
                    "SYNC_CANCELLED",
                    "Synchronization was stopped before the SFTP operation completed.",
                    38,
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(err(
                    "TRANSFER_TIMEOUT",
                    "The SFTP server stopped responding; the operation was terminated.",
                    37,
                ));
            }
            match self
                .receiver
                .recv_timeout(remaining.min(Duration::from_millis(100)))
            {
                Ok(Ok(bytes)) if bytes.is_empty() => {
                    return Err(self.classify_failure(
                        "The SSH/SFTP subprocess closed before the operation completed.",
                    ));
                }
                Ok(Ok(bytes)) => self.buffered.extend_from_slice(&bytes),
                Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(
                        self.classify_failure("The SSH/SFTP subprocess stopped unexpectedly.")
                    );
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(err(
                        "TRANSFER_TIMEOUT",
                        "The SFTP server stopped responding; the operation was terminated.",
                        37,
                    ));
                }
            }
        }
        Ok(self.buffered.drain(..size).collect())
    }

    fn read_packet(&mut self, timeout: Duration) -> Result<(u8, Vec<u8>)> {
        let length =
            u32::from_be_bytes(self.read_exact_timeout(4, timeout)?.try_into().unwrap()) as usize;
        if length == 0 || length > MAX_PACKET {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned an invalid or oversized packet.",
                35,
            ));
        }
        let data = self.read_exact_timeout(length, timeout)?;
        Ok((data[0], data[1..].to_vec()))
    }

    fn request(&mut self, kind: u8, body: &[u8]) -> Result<(u8, Vec<u8>)> {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        let mut packet = Vec::with_capacity(5 + body.len());
        packet.push(kind);
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(body);
        self.write_packet(&packet)?;
        let (kind, payload) = self.read_packet(RESPONSE_TIMEOUT)?;
        if payload.len() < 4 || u32::from_be_bytes(payload[..4].try_into().unwrap()) != id {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned a mismatched request identifier.",
                35,
            ));
        }
        Ok((kind, payload[4..].to_vec()))
    }

    fn expect_handle(&mut self, kind: u8, body: &[u8]) -> Result<Vec<u8>> {
        let (response, payload) = self.request(kind, body)?;
        if response == 102 {
            return parse_string(&payload, 0).map(|(handle, _)| handle.to_vec());
        }
        Err(self.status_error(response, &payload))
    }

    fn expect_ok(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        let (response, payload) = self.request(kind, body)?;
        if response == 101 {
            let (code, _) = parse_status(&payload)?;
            if code == 0 {
                return Ok(());
            }
            return Err(sftp_error(code));
        }
        Err(err(
            "SFTP_PROTOCOL_ERROR",
            "The SFTP server returned an unexpected response type.",
            35,
        ))
    }

    fn status_error(&self, response: u8, payload: &[u8]) -> Error {
        if response != 101 || payload.len() < 4 {
            return err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned an unexpected response type.",
                35,
            );
        }
        match parse_status(payload) {
            Ok((code, _)) if code == 4 => {
                let message = parse_string(payload, 4)
                    .ok()
                    .map(|(message, _)| String::from_utf8_lossy(message).to_ascii_lowercase())
                    .unwrap_or_default();
                if message.contains("directory not empty") || message.contains("not empty") {
                    err(
                        "REMOTE_DIRECTORY_NOT_EMPTY",
                        "The remote directory is not empty; OPX Files never deletes directories recursively.",
                        33,
                    )
                } else if message.contains("already exists") || message.contains("file exists") {
                    err(
                        "REMOTE_FILE_ALREADY_EXISTS",
                        "The remote destination already exists; no item was replaced.",
                        31,
                    )
                } else if message.contains("not a directory") {
                    err(
                        "REMOTE_NOT_A_DIRECTORY",
                        "The remote path is not a directory.",
                        33,
                    )
                } else if message.contains("is a directory") {
                    err(
                        "REMOTE_NOT_A_FILE",
                        "The remote path is a directory, not a file.",
                        33,
                    )
                } else {
                    sftp_error(code)
                }
            }
            Ok((code, _)) => sftp_error(code),
            Err(error) => error,
        }
    }

    pub(crate) fn realpath(&mut self, path: &[u8]) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        put_string(&mut body, path)?;
        let (kind, payload) = self.request(16, &body)?;
        if kind == 101 {
            return Err(self.status_error(kind, &payload));
        }
        if kind != 104 {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned an invalid REALPATH response.",
                35,
            ));
        }
        let (count, offset) = parse_u32(&payload, 0)?;
        if count == 0 {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned no REALPATH result.",
                35,
            ));
        }
        let (name, offset) = parse_string(&payload, offset)?;
        let (_, offset) = parse_string(&payload, offset)?;
        let _ = parse_attrs(&payload, offset)?;
        Ok(name.to_vec())
    }

    pub(crate) fn stat(&mut self, path: &[u8], follow: bool) -> Result<Attrs> {
        let mut body = Vec::new();
        put_string(&mut body, path)?;
        let (kind, payload) = self.request(if follow { 17 } else { 7 }, &body)?;
        if kind == 101 {
            return Err(self.status_error(kind, &payload));
        }
        if kind != 105 {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned an invalid ATTRS response.",
                35,
            ));
        }
        parse_attrs(&payload, 0).map(|(attrs, _)| attrs)
    }

    pub(crate) fn list(&mut self, path: &[u8]) -> Result<(Vec<u8>, Vec<Entry>)> {
        let resolved = self.realpath(path)?;
        let mut request = Vec::new();
        put_string(&mut request, &resolved)?;
        let handle = self.expect_handle(11, &request)?;
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        let outcome = 'listing: loop {
            let mut body = Vec::new();
            put_string(&mut body, &handle)?;
            let (kind, payload) = self.request(12, &body)?;
            if kind == 101 {
                let (code, _) = parse_status(&payload)?;
                if code == 1 {
                    break 'listing Ok(());
                }
                break 'listing Err(sftp_error(code));
            }
            if kind != 104 {
                break 'listing Err(err(
                    "SFTP_PROTOCOL_ERROR",
                    "The SFTP server returned an invalid directory-entry response.",
                    35,
                ));
            }
            let (count, mut offset) = parse_u32(&payload, 0)?;
            for _ in 0..count {
                let (name, next) = parse_string(&payload, offset)?;
                offset = next;
                let (_, next) = parse_string(&payload, offset)?;
                offset = next;
                let (attrs, next) = parse_attrs(&payload, offset)?;
                offset = next;
                bytes = bytes.saturating_add(name.len() + 128);
                if bytes > MAX_DIRECTORY_BYTES || entries.len() >= MAX_DIRECTORY_ENTRIES {
                    break 'listing Err(err(
                        "FILE_OPERATION_LIMIT",
                        "The directory exceeds the configured SFTP entry or metadata limit; no partial listing was returned.",
                        36,
                    ));
                }
                if name == b"." || name == b".." {
                    continue;
                }
                let name = String::from_utf8(name.to_vec()).map_err(|_| err("REMOTE_PATH_INVALID", "A remote filename is not valid UTF-8 and cannot be represented losslessly in this JSON API.", 33))?;
                entries.push(Entry { name, attrs });
            }
        };
        let mut close = Vec::new();
        put_string(&mut close, &handle)?;
        let close_result = self.expect_ok(4, &close);
        outcome?;
        close_result?;
        entries.sort_by(|a, b| {
            entry_rank(&a.attrs)
                .cmp(&entry_rank(&b.attrs))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok((resolved, entries))
    }

    pub(crate) fn open(&mut self, path: &[u8], flags: u32) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        put_string(&mut body, path)?;
        body.extend_from_slice(&flags.to_be_bytes());
        body.extend_from_slice(&4u32.to_be_bytes());
        body.extend_from_slice(&0o666u32.to_be_bytes());
        self.expect_handle(3, &body)
    }

    pub(crate) fn read_chunk(
        &mut self,
        handle: &[u8],
        offset: u64,
        length: u32,
    ) -> Result<Option<Vec<u8>>> {
        let mut body = Vec::new();
        put_string(&mut body, handle)?;
        body.extend_from_slice(&offset.to_be_bytes());
        body.extend_from_slice(&length.to_be_bytes());
        let (kind, payload) = self.request(5, &body)?;
        if kind == 103 {
            return parse_string(&payload, 0).map(|(data, _)| Some(data.to_vec()));
        }
        if kind == 101 {
            let (code, _) = parse_status(&payload)?;
            if code == 1 {
                return Ok(None);
            }
            return Err(sftp_error(code));
        }
        Err(err(
            "SFTP_PROTOCOL_ERROR",
            "The SFTP server returned an invalid file-data response.",
            35,
        ))
    }

    pub(crate) fn write_chunk(&mut self, handle: &[u8], offset: u64, data: &[u8]) -> Result<()> {
        let mut body = Vec::new();
        put_string(&mut body, handle)?;
        body.extend_from_slice(&offset.to_be_bytes());
        put_string(&mut body, data)?;
        self.expect_ok(6, &body)
    }

    pub(crate) fn remove(&mut self, path: &[u8], directory: bool) -> Result<()> {
        let mut body = Vec::new();
        put_string(&mut body, path)?;
        self.expect_ok(if directory { 15 } else { 13 }, &body)
    }

    pub(crate) fn fsync(&mut self, handle: &[u8]) -> Result<()> {
        if !self.fsync_extension {
            return Err(err(
                "FILE_OPERATION_UNSUPPORTED",
                "Safe synchronization finalization requires the server's fsync@openssh.com SFTP extension.",
                36,
            ));
        }
        let mut body = Vec::new();
        put_string(&mut body, b"fsync@openssh.com")?;
        put_string(&mut body, handle)?;
        self.expect_ok(200, &body)
    }

    pub(crate) fn rename(&mut self, source: &[u8], destination: &[u8]) -> Result<()> {
        let mut body = Vec::new();
        put_string(&mut body, source)?;
        put_string(&mut body, destination)?;
        self.expect_ok(18, &body)
    }

    pub(crate) fn rename_replace(&mut self, source: &[u8], destination: &[u8]) -> Result<()> {
        if !self.posix_rename {
            return Err(err(
                "FILE_OPERATION_UNSUPPORTED",
                "Safe replacement requires the server's posix-rename@openssh.com SFTP extension.",
                36,
            ));
        }
        let mut body = Vec::new();
        put_string(&mut body, b"posix-rename@openssh.com")?;
        put_string(&mut body, source)?;
        put_string(&mut body, destination)?;
        self.expect_ok(200, &body)
    }

    pub(crate) fn mkdir(&mut self, path: &[u8]) -> Result<()> {
        let mut body = Vec::new();
        put_string(&mut body, path)?;
        body.extend_from_slice(&0u32.to_be_bytes());
        self.expect_ok(14, &body)
    }

    pub(crate) fn close_handle(&mut self, handle: &[u8]) -> Result<()> {
        let mut body = Vec::new();
        put_string(&mut body, handle)?;
        self.expect_ok(4, &body)
    }
}

impl Drop for SftpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Detach the pipe readers: dropping the receiver below unblocks a reader
        // waiting on the bounded channel, including during abrupt cancellation.
        self.stdout_reader.take();
        self.stderr_reader.take();
    }
}

fn put_string(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let length = u32::try_from(bytes.len()).map_err(|_| {
        err(
            "REMOTE_PATH_INVALID",
            "An SFTP string exceeds the protocol limit.",
            8,
        )
    })?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn parse_u32(input: &[u8], offset: usize) -> Result<(u32, usize)> {
    let bytes = input.get(offset..offset + 4).ok_or_else(|| {
        err(
            "SFTP_PROTOCOL_ERROR",
            "The SFTP server returned a truncated packet.",
            35,
        )
    })?;
    Ok((u32::from_be_bytes(bytes.try_into().unwrap()), offset + 4))
}
fn parse_u64(input: &[u8], offset: usize) -> Result<(u64, usize)> {
    let bytes = input.get(offset..offset + 8).ok_or_else(|| {
        err(
            "SFTP_PROTOCOL_ERROR",
            "The SFTP server returned truncated metadata.",
            35,
        )
    })?;
    Ok((u64::from_be_bytes(bytes.try_into().unwrap()), offset + 8))
}
fn parse_string(input: &[u8], offset: usize) -> Result<(&[u8], usize)> {
    let (length, start) = parse_u32(input, offset)?;
    let end = start
        .checked_add(length as usize)
        .filter(|end| *end <= input.len())
        .ok_or_else(|| {
            err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned an invalid string length.",
                35,
            )
        })?;
    Ok((&input[start..end], end))
}
fn parse_status(payload: &[u8]) -> Result<(u32, usize)> {
    let (code, offset) = parse_u32(payload, 0)?;
    let (_, offset) = parse_string(payload, offset)?;
    let (_, offset) = parse_string(payload, offset)?;
    Ok((code, offset))
}
fn parse_attrs(input: &[u8], offset: usize) -> Result<(Attrs, usize)> {
    let (flags, mut offset) = parse_u32(input, offset)?;
    let mut attrs = Attrs {
        size: None,
        mode: None,
        mtime: None,
    };
    if flags & 1 != 0 {
        let (size, next) = parse_u64(input, offset)?;
        attrs.size = Some(size);
        offset = next;
    }
    if flags & 2 != 0 {
        let (_, next) = parse_u32(input, offset)?;
        let (_, next) = parse_u32(input, next)?;
        offset = next;
    }
    if flags & 4 != 0 {
        let (mode, next) = parse_u32(input, offset)?;
        attrs.mode = Some(mode);
        offset = next;
    }
    if flags & 8 != 0 {
        let (_, next) = parse_u32(input, offset)?;
        let (mtime, next) = parse_u32(input, next)?;
        attrs.mtime = Some(mtime);
        offset = next;
    }
    if flags & 0x8000_0000 != 0 {
        let (count, next) = parse_u32(input, offset)?;
        offset = next;
        if count > 1024 {
            return Err(err(
                "SFTP_PROTOCOL_ERROR",
                "The SFTP server returned excessive extended attributes.",
                35,
            ));
        }
        for _ in 0..count {
            let (_, next) = parse_string(input, offset)?;
            let (_, next) = parse_string(input, next)?;
            offset = next;
        }
    }
    Ok((attrs, offset))
}

fn entry_rank(attrs: &Attrs) -> u8 {
    match attrs.mode.map(|mode| mode & 0o170000) {
        Some(0o040000) => 0,
        Some(0o100000) => 1,
        Some(0o120000) => 2,
        Some(_) => 3,
        None => 4,
    }
}
fn file_type(attrs: &Attrs) -> &'static str {
    match attrs.mode.map(|mode| mode & 0o170000) {
        Some(0o100000) => "file",
        Some(0o040000) => "directory",
        Some(0o120000) => "symlink",
        Some(_) => "other",
        None => "unknown",
    }
}
fn metadata(attrs: &Attrs) -> Value {
    json!({"type":file_type(attrs),"size_bytes":attrs.size,"modified_at":attrs.mtime.map(|time| format_timestamp(time as i64)),"permissions":attrs.mode.map(|mode| format!("{:04o}", mode & 0o7777))})
}
fn format_timestamp(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3600,
        day_seconds % 3600 / 60,
        day_seconds % 60
    )
}
fn join_remote(parent: &[u8], name: &str) -> Result<String> {
    let name = name.as_bytes();
    if name.contains(&0) {
        return Err(invalid_remote_path());
    }
    let mut full = parent.to_vec();
    if !full.ends_with(b"/") {
        full.push(b'/');
    }
    full.extend_from_slice(name);
    String::from_utf8(full).map_err(|_| invalid_remote_path())
}
fn protected_path_component(path: &str) -> bool {
    matches!(
        path.trim_end_matches('/').rsplit('/').next(),
        Some("." | "..")
    )
}

fn remote_parent(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((parent, _)) => parent,
        None => ".",
    }
}

pub(crate) fn open_session(
    root: &Path,
    selector: &str,
) -> Result<(crate::config::Profile, SftpSession)> {
    open_session_with_cancellation(root, selector, None)
}

pub(crate) fn open_session_with_cancellation(
    root: &Path,
    selector: &str,
    cancellation: Option<Arc<AtomicBool>>,
) -> Result<(crate::config::Profile, SftpSession)> {
    let profile = cli::find_profile(root, selector)?;
    let session = SftpSession::connect_with_cancellation(&profile, cancellation)?;
    Ok((profile, session))
}
fn local_path_text(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        err(
            "LOCAL_PATH_INVALID",
            "A local path cannot be represented losslessly in the JSON response.",
            30,
        )
    })
}

fn local_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => err(
            "LOCAL_FILE_NOT_FOUND",
            "The local file or destination directory does not exist.",
            30,
        ),
        io::ErrorKind::AlreadyExists => err(
            "LOCAL_FILE_ALREADY_EXISTS",
            "The local destination already exists; use --overwrite to replace it.",
            31,
        ),
        io::ErrorKind::PermissionDenied => err(
            "LOCAL_PERMISSION_DENIED",
            "The local file operation was denied by the operating system.",
            32,
        ),
        _ => err("LOCAL_FILE_IO", "A local file operation failed.", 30),
    }
}
fn validate_local_destination(path: &Path, overwrite: bool) -> Result<()> {
    if path.file_name().is_none() {
        return Err(err(
            "LOCAL_FILE_INVALID",
            "The local download destination must name a file.",
            30,
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !fs::metadata(parent).map_err(local_error)?.is_dir() {
        return Err(err(
            "LOCAL_FILE_INVALID",
            "The local download parent path is not a directory.",
            30,
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !overwrite {
                return Err(err(
                    "LOCAL_FILE_ALREADY_EXISTS",
                    "The local destination already exists; use --overwrite to replace it.",
                    31,
                ));
            }
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                return Err(err(
                    "LOCAL_FILE_INVALID",
                    "The local download destination is a directory, not a file.",
                    30,
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(local_error(error)),
    }
    Ok(())
}

fn duration_ms(start: Instant) -> u128 {
    start.elapsed().as_millis()
}

fn check_cancel_file(path: Option<&Path>) -> Result<bool> {
    let Some(path) = path else {
        return Ok(false);
    };
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(err(
            "TRANSFER_CANCEL_CONTROL_INVALID",
            "The transfer cancellation marker is not a regular file.",
            38,
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(err(
            "TRANSFER_CANCEL_CONTROL_INVALID",
            "The transfer cancellation marker could not be inspected.",
            38,
        )),
    }
}

fn report_progress(enabled: bool, transferred: u64, total: Option<u64>) {
    if enabled {
        eprintln!(
            "OPX_PROGRESS {}",
            json!({"bytes_transferred":transferred,"total_bytes":total})
        );
    }
}

fn upload_staged(
    session: &mut SftpSession,
    source: &mut fs::File,
    destination: &[u8],
    progress: bool,
    cancel_file: Option<&Path>,
    total: Option<u64>,
) -> Result<(u64, String)> {
    let stage = append_remote(
        remote_parent(std::str::from_utf8(destination).map_err(|_| invalid_remote_path())?)
            .as_bytes(),
        &format!(".opx-transfer-{}.part", uuid::Uuid::new_v4()),
    );
    let stage_handle = session.open(&stage, 2 | 8 | 32)?;
    let transfer: Result<(u64, String)> = (|| {
        let mut count = 0u64;
        let mut digest = Sha256::new();
        let mut buffer = vec![0; IO_CHUNK];
        if check_cancel_file(cancel_file)? {
            return Err(err(
                "TRANSFER_CANCELLED",
                "The transfer was cancelled; operation-owned staging will be removed.",
                38,
            ));
        }
        loop {
            if check_cancel_file(cancel_file)? {
                return Err(err(
                    "TRANSFER_CANCELLED",
                    "The transfer was cancelled; operation-owned staging will be removed.",
                    38,
                ));
            }
            let size = source.read(&mut buffer).map_err(|_| {
                err(
                    "LOCAL_FILE_IO",
                    "Reading the local upload source failed.",
                    30,
                )
            })?;
            if size == 0 {
                break;
            }
            session.write_chunk(&stage_handle, count, &buffer[..size])?;
            digest.update(&buffer[..size]);
            count = count.checked_add(size as u64).ok_or_else(|| {
                err(
                    "TRANSFER_INCOMPLETE",
                    "The transferred byte count overflowed.",
                    38,
                )
            })?;
            report_progress(progress, count, total);
        }
        if total.is_some_and(|expected_size| expected_size != count) {
            return Err(err(
                "LOCAL_FILE_CHANGED",
                "The local upload source changed while it was being transferred.",
                38,
            ));
        }
        session.fsync(&stage_handle)?;
        session.close_handle(&stage_handle)?;
        let expected = format!("{:x}", digest.finalize());
        let verify_handle = session.open(&stage, 1)?;
        let verified = (|| {
            let mut offset = 0u64;
            let mut digest = Sha256::new();
            while let Some(chunk) = session.read_chunk(&verify_handle, offset, IO_CHUNK as u32)? {
                if chunk.is_empty() {
                    return Err(err(
                        "SFTP_PROTOCOL_ERROR",
                        "The SFTP server returned an empty data packet before EOF.",
                        35,
                    ));
                }
                if check_cancel_file(cancel_file)? {
                    return Err(err(
                        "TRANSFER_CANCELLED",
                        "The transfer was cancelled; operation-owned staging will be removed.",
                        38,
                    ));
                }
                digest.update(&chunk);
                offset = offset.checked_add(chunk.len() as u64).ok_or_else(|| {
                    err(
                        "TRANSFER_INCOMPLETE",
                        "The verified byte count overflowed.",
                        38,
                    )
                })?;
            }
            if offset != count || format!("{:x}", digest.finalize()) != expected {
                return Err(err(
                    "TRANSFER_VERIFICATION_FAILED",
                    "The staged remote upload did not match its source SHA-256 digest.",
                    38,
                ));
            }
            Ok(())
        })();
        let close_result = session.close_handle(&verify_handle);
        verified?;
        close_result?;
        match session.stat(destination, false) {
            Ok(_) => {
                return Err(err(
                    "REMOTE_FILE_ALREADY_EXISTS",
                    "The remote destination already exists; verified staged transfers never overwrite it.",
                    31,
                ));
            }
            Err(error) if error.1 == "REMOTE_FILE_NOT_FOUND" => {}
            Err(error) => return Err(error),
        }
        session.rename(&stage, destination)?;
        Ok((count, expected))
    })();
    if transfer.is_err() {
        let _ = session.close_handle(&stage_handle);
        let _ = session.remove(&stage, false);
    }
    transfer
}

pub fn run(root: &Path, action: FileAction) -> Result<Value> {
    match action {
        FileAction::List {
            server_id,
            remote_path: path,
            storage_root,
            ..
        } => {
            let started = Instant::now();
            let (profile, mut session) = open_session(root, &server_id)?;
            let path_bytes = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &path, false)?
            } else {
                remote_path(&path)?
            };
            let (resolved, entries) = session.list(&path_bytes)?;
            let resolved = String::from_utf8(resolved).map_err(|_| invalid_remote_path())?;
            let entries: Vec<_> = entries
                .into_iter()
                .map(|entry| {
                    let full_path = join_remote(resolved.as_bytes(), &entry.name)?;
                    let mut data = metadata(&entry.attrs);
                    data["name"] = json!(entry.name);
                    data["path"] = json!(full_path);
                    Ok(data)
                })
                .collect::<Result<_>>()?;
            Ok(
                json!({"server_id":profile.id,"path":resolved,"connection_mode":"direct","entries":entries,"duration_ms":duration_ms(started)}),
            )
        }
        FileAction::Stat {
            server_id,
            remote_path: path,
            storage_root,
            ..
        } => {
            let (profile, mut session) = open_session(root, &server_id)?;
            let path = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &path, false)?
            } else {
                remote_path(&path)?
            };
            let attrs = session.stat(&path, false)?;
            let mut result = metadata(&attrs);
            result["server_id"] = json!(profile.id);
            result["path"] = json!(String::from_utf8(path).map_err(|_| invalid_remote_path())?);
            result["connection_mode"] = json!("direct");
            Ok(result)
        }
        FileAction::Read {
            server_id,
            remote_path: path,
            storage_root,
            json: json_mode,
        } => {
            let (_, mut session) = open_session(root, &server_id)?;
            let path = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &path, false)?
            } else {
                remote_path(&path)?
            };
            let handle = session.open(&path, 1)?;
            let outcome = if json_mode {
                let mut bytes = Vec::new();
                let mut offset = 0u64;
                loop {
                    let remaining = JSON_READ_LIMIT
                        .saturating_add(1)
                        .saturating_sub(bytes.len());
                    if remaining == 0 {
                        break Err(err(
                            "FILE_TOO_LARGE_FOR_JSON",
                            "This file exceeds the 1 MiB JSON read limit; use raw streaming or files download.",
                            36,
                        ));
                    }
                    let chunk =
                        session.read_chunk(&handle, offset, remaining.min(IO_CHUNK) as u32)?;
                    let Some(chunk) = chunk else {
                        break Ok(bytes);
                    };
                    if chunk.is_empty() {
                        break Err(err(
                            "SFTP_PROTOCOL_ERROR",
                            "The SFTP server returned an empty data packet before EOF.",
                            35,
                        ));
                    }
                    offset = offset.checked_add(chunk.len() as u64).ok_or_else(|| {
                        err(
                            "SFTP_PROTOCOL_ERROR",
                            "The remote file offset overflowed.",
                            35,
                        )
                    })?;
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > JSON_READ_LIMIT {
                        break Err(err(
                            "FILE_TOO_LARGE_FOR_JSON",
                            "This file exceeds the 1 MiB JSON read limit; use raw streaming or files download.",
                            36,
                        ));
                    }
                }
            } else {
                let mut offset = 0u64;
                loop {
                    let chunk = session.read_chunk(&handle, offset, IO_CHUNK as u32)?;
                    let Some(chunk) = chunk else {
                        break Ok(Vec::new());
                    };
                    if chunk.is_empty() {
                        break Err(err(
                            "SFTP_PROTOCOL_ERROR",
                            "The SFTP server returned an empty data packet before EOF.",
                            35,
                        ));
                    }
                    io::stdout().write_all(&chunk).map_err(|_| {
                        err(
                            "TRANSFER_INTERRUPTED",
                            "Writing remote file bytes to stdout failed; output may be partial.",
                            38,
                        )
                    })?;
                    offset = offset.checked_add(chunk.len() as u64).ok_or_else(|| {
                        err(
                            "SFTP_PROTOCOL_ERROR",
                            "The remote file offset overflowed.",
                            35,
                        )
                    })?;
                }
            };
            let close_result = session.close_handle(&handle);
            let bytes = outcome?;
            close_result?;
            if json_mode {
                let content = String::from_utf8(bytes.clone()).map_err(|_| {
                    err(
                        "FILE_NOT_UTF8",
                        "The remote file is not valid UTF-8; use raw mode or files download.",
                        36,
                    )
                })?;
                Ok(
                    json!({"path":String::from_utf8(path).map_err(|_| invalid_remote_path())?,"size_bytes":bytes.len(),"encoding":"utf-8","content":content,"connection_mode":"direct"}),
                )
            } else {
                Ok(Value::Null)
            }
        }
        FileAction::Upload {
            server_id,
            local_path,
            remote_path: remote,
            overwrite,
            staged,
            progress,
            cancel_file,
            storage_root,
            ..
        } => {
            let started = Instant::now();
            let local_path_display = local_path_text(&local_path)?;
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
            }
            let mut source = options.open(&local_path).map_err(local_error)?;
            let meta = source.metadata().map_err(local_error)?;
            if !meta.is_file() {
                return Err(err(
                    "LOCAL_FILE_INVALID",
                    "Upload source must be a regular local file; recursive directory uploads are not supported.",
                    30,
                ));
            }
            if staged && overwrite {
                return Err(err(
                    "TRANSFER_OVERWRITE_UNSUPPORTED",
                    "Verified staged transfers do not overwrite existing destinations; no remote file was changed.",
                    36,
                ));
            }
            let (profile, mut session) = open_session(root, &server_id)?;
            let remote_bytes = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &remote, true)?
            } else {
                remote_path(&remote)?
            };
            let (bytes, digest) = if staged {
                let (bytes, digest) = upload_staged(
                    &mut session,
                    &mut source,
                    &remote_bytes,
                    progress,
                    cancel_file.as_deref(),
                    Some(meta.len()),
                )?;
                (bytes, Some(digest))
            } else {
                let flags = 2 | 8 | if overwrite { 16 } else { 32 };
                let handle = match session.open(&remote_bytes, flags) {
                    Ok(handle) => handle,
                    Err(error) if !overwrite && error.1 == "SFTP_PROTOCOL_ERROR" => {
                        if session.stat(&remote_bytes, false).is_ok() {
                            return Err(err(
                                "REMOTE_FILE_ALREADY_EXISTS",
                                "The remote destination already exists; use --overwrite to replace it.",
                                31,
                            ));
                        }
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                };
                let result: Result<u64> = (|| {
                    let mut count = 0u64;
                    let mut buffer = vec![0; IO_CHUNK];
                    loop {
                        let n = source.read(&mut buffer).map_err(|_| err("LOCAL_FILE_IO", "Reading the local upload source failed; the remote file may be partial.", 30))?;
                        if n == 0 {
                            break;
                        }
                        session.write_chunk(&handle, count, &buffer[..n])?;
                        count = count.checked_add(n as u64).ok_or_else(|| {
                            err(
                                "TRANSFER_INCOMPLETE",
                                "The transferred byte count overflowed.",
                                38,
                            )
                        })?;
                    }
                    Ok(count)
                })();
                let close_result = session.close_handle(&handle);
                let bytes = result?;
                close_result?;
                (bytes, None)
            };
            let mut result = json!({"server_id":profile.id,"local_path":local_path_display,"remote_path":remote,"bytes_transferred":bytes,"connection_mode":"direct","duration_ms":duration_ms(started)});
            if let Some(digest) = digest {
                result["sha256"] = json!(digest);
                result["verified"] = json!(true);
            }
            Ok(result)
        }
        FileAction::Download {
            server_id,
            remote_path: remote,
            local_path,
            overwrite,
            staged,
            progress,
            cancel_file,
            storage_root,
            ..
        } => {
            let started = Instant::now();
            let local_path_display = local_path_text(&local_path)?;
            if staged && overwrite {
                return Err(err(
                    "TRANSFER_OVERWRITE_UNSUPPORTED",
                    "Verified staged transfers do not overwrite existing destinations; no local file was changed.",
                    36,
                ));
            }
            validate_local_destination(&local_path, overwrite)?;
            let (profile, mut session) = open_session(root, &server_id)?;
            let remote_bytes = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &remote, false)?
            } else {
                remote_path(&remote)?
            };
            let before = session.stat(&remote_bytes, false)?;
            if before.mode.is_some_and(|mode| mode & 0o170000 == 0o040000) {
                return Err(err(
                    "REMOTE_NOT_A_FILE",
                    "The remote path is a directory, not a regular file.",
                    33,
                ));
            }
            let handle = session.open(&remote_bytes, 1)?;
            let parent = local_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let temp = NamedTempFile::new_in(parent).map_err(local_error)?;
            let mut output = temp.reopen().map_err(local_error)?;
            let result = (|| {
                let mut count = 0u64;
                let mut digest = Sha256::new();
                if check_cancel_file(cancel_file.as_deref())? {
                    return Err(err(
                        "TRANSFER_CANCELLED",
                        "The transfer was cancelled; local operation-owned staging will be discarded.",
                        38,
                    ));
                }
                while let Some(chunk) = session.read_chunk(&handle, count, IO_CHUNK as u32)? {
                    if chunk.is_empty() {
                        return Err(err(
                            "SFTP_PROTOCOL_ERROR",
                            "The SFTP server returned an empty data packet before EOF.",
                            35,
                        ));
                    }
                    if check_cancel_file(cancel_file.as_deref())? {
                        return Err(err(
                            "TRANSFER_CANCELLED",
                            "The transfer was cancelled; local operation-owned staging will be discarded.",
                            38,
                        ));
                    }
                    output.write_all(&chunk).map_err(|_| {
                        err(
                            "LOCAL_FILE_IO",
                            "Writing the local download staging file failed.",
                            30,
                        )
                    })?;
                    digest.update(&chunk);
                    count = count.checked_add(chunk.len() as u64).ok_or_else(|| {
                        err(
                            "TRANSFER_INCOMPLETE",
                            "The transferred byte count overflowed.",
                            38,
                        )
                    })?;
                    report_progress(progress, count, before.size);
                }
                if before.size.is_some_and(|size| size != count) {
                    return Err(err(
                        "TRANSFER_INCOMPLETE",
                        "The remote file size changed or the download was incomplete; the staged file was discarded.",
                        38,
                    ));
                }
                output.flush().map_err(|_| {
                    err(
                        "LOCAL_FILE_IO",
                        "Flushing the local download staging file failed.",
                        30,
                    )
                })?;
                output.sync_all().map_err(|_| {
                    err(
                        "LOCAL_FILE_IO",
                        "Syncing the local download staging file failed.",
                        30,
                    )
                })?;
                let expected = format!("{:x}", digest.finalize());
                let mut verify = temp.reopen().map_err(local_error)?;
                let mut verify_digest = Sha256::new();
                let mut verify_buffer = vec![0; IO_CHUNK];
                loop {
                    let size = verify.read(&mut verify_buffer).map_err(local_error)?;
                    if size == 0 {
                        break;
                    }
                    verify_digest.update(&verify_buffer[..size]);
                }
                if format!("{:x}", verify_digest.finalize()) != expected {
                    return Err(err(
                        "TRANSFER_VERIFICATION_FAILED",
                        "The local download staging file did not match its streamed SHA-256 digest.",
                        38,
                    ));
                }
                Ok((count, expected))
            })();
            let close_result = session.close_handle(&handle);
            let (bytes, digest) = result?;
            close_result?;
            drop(output);
            if overwrite {
                temp.persist(&local_path)
                    .map_err(|error| local_error(error.error))?;
            } else {
                temp.persist_noclobber(&local_path)
                    .map_err(|error| local_error(error.error))?;
            }
            let mut response = json!({"server_id":profile.id,"local_path":local_path_display,"remote_path":remote,"bytes_transferred":bytes,"connection_mode":"direct","duration_ms":duration_ms(started)});
            if staged {
                response["sha256"] = json!(digest);
                response["verified"] = json!(true);
            }
            Ok(response)
        }
        FileAction::Mkdir {
            server_id,
            remote_path: path,
            storage_root,
            ..
        } => {
            let (profile, mut session) = open_session(root, &server_id)?;
            let path_bytes = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &path, true)?
            } else {
                remote_path(&path)?
            };
            let mut body = Vec::new();
            put_string(&mut body, &path_bytes)?;
            body.extend_from_slice(&4u32.to_be_bytes());
            body.extend_from_slice(&0o777u32.to_be_bytes());
            match session.expect_ok(14, &body) {
                Ok(()) => Ok(
                    json!({"server_id":profile.id,"path":path,"connection_mode":"direct","created":true}),
                ),
                Err(error) if error.1 == "SFTP_PROTOCOL_ERROR" => {
                    match session.stat(&path_bytes, false) {
                        Ok(attrs) if attrs.mode.is_some_and(|mode| mode & 0o170000 == 0o040000) => {
                            Err(err(
                                "REMOTE_FILE_ALREADY_EXISTS",
                                "The remote directory already exists.",
                                31,
                            ))
                        }
                        _ => Err(error),
                    }
                }
                Err(error) => Err(error),
            }
        }
        FileAction::Delete {
            server_id,
            remote_path: path,
            storage_root,
            ..
        } => {
            if path.trim_end_matches('/').is_empty() || protected_path_component(&path) {
                return Err(err(
                    "REMOTE_PATH_INVALID",
                    "The remote root, current directory, or parent directory cannot be deleted directly.",
                    33,
                ));
            }
            let (profile, mut session) = open_session(root, &server_id)?;
            let path_bytes = if let Some(storage_root) = storage_root.as_deref() {
                scoped_remote_path(&mut session, storage_root, &path, false)?
            } else {
                remote_path(&path)?
            };
            let attrs = session.stat(&path_bytes, false)?;
            let directory = attrs.mode.is_some_and(|mode| mode & 0o170000 == 0o040000);
            if directory {
                let (_, entries) = session.list(&path_bytes)?;
                if !entries.is_empty() {
                    return Err(err(
                        "REMOTE_DIRECTORY_NOT_EMPTY",
                        "The remote directory is not empty; OPX Files never deletes directories recursively.",
                        33,
                    ));
                }
                let resolved = session.realpath(&path_bytes)?;
                let home = session.realpath(b".")?;
                if resolved == b"/" || resolved == home {
                    return Err(err(
                        "REMOTE_PATH_INVALID",
                        "The remote filesystem root and account home directory are protected from deletion.",
                        33,
                    ));
                }
            }
            session.remove(&path_bytes, directory)?;
            Ok(
                json!({"server_id":profile.id,"path":path,"type":file_type(&attrs),"connection_mode":"direct","deleted":true}),
            )
        }
        FileAction::Rename {
            server_id,
            source_path,
            destination_path,
            ..
        } => {
            if source_path == destination_path
                || source_path.trim_end_matches('/').is_empty()
                || destination_path.trim_end_matches('/').is_empty()
                || protected_path_component(&source_path)
                || protected_path_component(&destination_path)
            {
                return Err(err(
                    "REMOTE_PATH_INVALID",
                    "Choose distinct remote item paths; root, current-directory, and parent-directory paths cannot be renamed.",
                    33,
                ));
            }
            let (profile, mut session) = open_session(root, &server_id)?;
            let source = remote_path(&source_path)?;
            let destination = remote_path(&destination_path)?;
            let attrs = session.stat(&source, false)?;
            if attrs.mode.is_some_and(|mode| mode & 0o170000 == 0o040000) {
                let resolved_source = session.realpath(&source)?;
                let home = session.realpath(b".")?;
                if resolved_source == b"/" || resolved_source == home {
                    return Err(err(
                        "REMOTE_PATH_INVALID",
                        "The remote filesystem root and account home directory are protected from renaming.",
                        33,
                    ));
                }
                let resolved_parent =
                    session.realpath(&remote_path(remote_parent(&destination_path))?)?;
                let mut child_prefix = resolved_source.clone();
                if !child_prefix.ends_with(b"/") {
                    child_prefix.push(b'/');
                }
                if resolved_parent == resolved_source || resolved_parent.starts_with(&child_prefix)
                {
                    return Err(err(
                        "REMOTE_PATH_INVALID",
                        "A directory cannot be moved into itself or one of its descendants.",
                        33,
                    ));
                }
            }
            match session.stat(&destination, false) {
                Ok(_) => {
                    return Err(err(
                        "REMOTE_FILE_ALREADY_EXISTS",
                        "The rename or move destination already exists; no item was replaced.",
                        31,
                    ));
                }
                Err(error) if error.1 == "REMOTE_FILE_NOT_FOUND" => {}
                Err(error) => return Err(error),
            }
            session.rename(&source, &destination)?;
            Ok(
                json!({"server_id":profile.id,"source_path":source_path,"destination_path":destination_path,"type":file_type(&attrs),"connection_mode":"direct","renamed":true}),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_scope_paths_are_strict_relative_paths() {
        assert!(valid_scoped_root("/home/user/OPX"));
        assert!(valid_scoped_root("Documents"));
        assert!(!valid_scoped_root("../outside"));
        assert!(!valid_scoped_root("/home//user"));
        assert!(!valid_scoped_root("C:/outside"));
        assert!(valid_scoped_relative("Documents/客户 01.pdf"));
        assert!(valid_scoped_relative("."));
        assert!(!valid_scoped_relative("/etc/passwd"));
        assert!(!valid_scoped_relative("../outside"));
        assert!(!valid_scoped_relative("a//b"));
        assert!(!valid_scoped_relative("a/./b"));
        assert!(!valid_scoped_relative("a\\\\b"));
        assert!(!valid_scoped_relative("C:/outside"));
        assert!(!valid_scoped_relative("a\\0b"));
    }

    #[test]
    fn parses_sftp_attributes_and_path_types() {
        let mut data = Vec::new();
        data.extend_from_slice(&13u32.to_be_bytes());
        data.extend_from_slice(&42u64.to_be_bytes());
        data.extend_from_slice(&0o100644u32.to_be_bytes());
        data.extend_from_slice(&1_699_999_900u32.to_be_bytes());
        data.extend_from_slice(&1_700_000_000u32.to_be_bytes());
        let (attrs, offset) = parse_attrs(&data, 0).unwrap();
        assert_eq!(offset, data.len());
        assert_eq!(attrs.size, Some(42));
        assert_eq!(file_type(&attrs), "file");
        assert_eq!(metadata(&attrs)["permissions"], "0644");
        assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn remote_strings_preserve_spaces_unicode_quotes_and_metacharacters() {
        let path = "/home/user/space '雪' * [x]";
        assert_eq!(String::from_utf8(remote_path(path).unwrap()).unwrap(), path);
        assert!(remote_path("bad\0path").is_err());
        assert_eq!(
            join_remote(b"/home/user", "a b-雪.txt").unwrap(),
            "/home/user/a b-雪.txt"
        );
    }

    #[test]
    fn parses_bounded_protocol_strings() {
        let mut value = Vec::new();
        put_string(&mut value, b"hello").unwrap();
        assert_eq!(
            parse_string(&value, 0).unwrap(),
            (&b"hello"[..], value.len())
        );
        assert!(parse_string(&value[..3], 0).is_err());
    }
}
