use crate::{
    config,
    error::{Error, Result},
    ssh,
};
use clap::Subcommand;
use opx_connect_protocol::{Operation, Request, Response, VERSION, read_frame, write_frame};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Instant,
};
use uuid::Uuid;

const BUFFER_SIZE: usize = 256 * 1024;
const MAX_STDERR: u64 = 64 * 1024;

#[derive(Subcommand)]
pub enum ManagedAction {
    Capabilities {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Open {
        server_id: String,
        app_id: String,
        #[arg(long)]
        storage_class: Option<String>,
        #[arg(long)]
        json: bool,
    },
    List {
        server_id: String,
        app_id: String,
        #[arg(long)]
        after_name: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
        #[arg(long)]
        json: bool,
    },
    Stat {
        server_id: String,
        app_id: String,
        name: String,
        #[arg(long)]
        json: bool,
    },
    Upload {
        server_id: String,
        app_id: String,
        name: String,
        local_path: PathBuf,
        #[arg(long)]
        storage_class: Option<String>,
        #[arg(long)]
        expected_sha256: Option<String>,
        #[arg(long)]
        progress: bool,
        #[arg(long)]
        cancel_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Download {
        server_id: String,
        app_id: String,
        name: String,
        local_path: PathBuf,
        #[arg(long)]
        progress: bool,
        #[arg(long)]
        cancel_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Delete {
        server_id: String,
        app_id: String,
        name: String,
        #[arg(long)]
        json: bool,
    },
    TransferStatus {
        server_id: String,
        app_id: String,
        transfer_id: Uuid,
        #[arg(long)]
        json: bool,
    },
    Diagnostics {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
}

impl ManagedAction {
    pub fn output(&self) -> (&'static str, bool) {
        match self {
            Self::Capabilities { json, .. } => ("storage managed capabilities", *json),
            Self::Open { json, .. } => ("storage managed open", *json),
            Self::List { json, .. } => ("storage managed list", *json),
            Self::Stat { json, .. } => ("storage managed stat", *json),
            Self::Upload { json, .. } => ("storage managed upload", *json),
            Self::Download { json, .. } => ("storage managed download", *json),
            Self::Delete { json, .. } => ("storage managed delete", *json),
            Self::TransferStatus { json, .. } => ("storage managed transfer-status", *json),
            Self::Diagnostics { json, .. } => ("storage managed diagnostics", *json),
        }
    }
}

pub fn run(root: &Path, action: ManagedAction) -> Result<Value> {
    let (command, _) = action.output();
    let (server_id, operation, upload, download, progress, cancel) = match action {
        ManagedAction::Capabilities { server_id, .. } => {
            (server_id, Operation::Capabilities, None, None, false, None)
        }
        ManagedAction::Open {
            server_id,
            app_id,
            storage_class,
            ..
        } => (
            server_id,
            Operation::OpenNamespace {
                app_id,
                storage_class,
            },
            None,
            None,
            false,
            None,
        ),
        ManagedAction::List {
            server_id,
            app_id,
            after_name,
            limit,
            ..
        } => (
            server_id,
            Operation::List {
                app_id,
                after_name,
                limit,
            },
            None,
            None,
            false,
            None,
        ),
        ManagedAction::Stat {
            server_id,
            app_id,
            name,
            ..
        } => (
            server_id,
            Operation::Stat { app_id, name },
            None,
            None,
            false,
            None,
        ),
        ManagedAction::Upload {
            server_id,
            app_id,
            name,
            local_path,
            storage_class,
            expected_sha256,
            progress,
            cancel_file,
            ..
        } => {
            let metadata = fs::symlink_metadata(&local_path).map_err(|_| {
                local_error(
                    "OPX_STORAGE_LOCAL_FILE_INVALID",
                    "The upload source could not be inspected.",
                )
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(local_error(
                    "OPX_STORAGE_LOCAL_FILE_INVALID",
                    "Upload source must be a regular, non-symlink file.",
                ));
            }
            let size_bytes = metadata.len();
            let transfer_id = Uuid::new_v4();
            (
                server_id,
                Operation::Upload {
                    app_id,
                    name,
                    storage_class,
                    transfer_id,
                    size_bytes,
                    expected_sha256,
                },
                Some(local_path),
                None,
                progress,
                cancel_file,
            )
        }
        ManagedAction::Download {
            server_id,
            app_id,
            name,
            local_path,
            progress,
            cancel_file,
            ..
        } => (
            server_id,
            Operation::Download { app_id, name },
            None,
            Some(local_path),
            progress,
            cancel_file,
        ),
        ManagedAction::Delete {
            server_id,
            app_id,
            name,
            ..
        } => (
            server_id,
            Operation::Delete { app_id, name },
            None,
            None,
            false,
            None,
        ),
        ManagedAction::TransferStatus {
            server_id,
            app_id,
            transfer_id,
            ..
        } => (
            server_id,
            Operation::TransferStatus {
                app_id,
                transfer_id,
            },
            None,
            None,
            false,
            None,
        ),
        ManagedAction::Diagnostics { server_id, .. } => {
            (server_id, Operation::Diagnostics, None, None, false, None)
        }
    };
    let (profile, trust) = trusted_profile(root, &server_id)?;
    let identity = profile.authentication.selected_identity_file();
    let args = ssh::managed_storage_args(&profile.details(), &trust, identity);
    let request = Request {
        version: VERSION,
        request_id: Uuid::new_v4(),
        operation,
    };
    invoke_subsystem(
        &args,
        request,
        upload.as_deref(),
        download.as_deref(),
        cancel.as_deref(),
        progress,
    )
    .map_err(|error| map_error(error, command))
}

fn trusted_profile<'a>(root: &Path, server_id: &str) -> Result<(config::Profile, ssh::TrustStore)> {
    let id = Uuid::parse_str(server_id)
        .map_err(|_| local_error("SERVER_ID_INVALID", "Use a registered server UUID."))?;
    let (_, registry) = config::load(root)?;
    let profile = registry
        .servers
        .into_iter()
        .find(|profile| profile.id == id)
        .ok_or_else(|| {
            local_error(
                "SERVER_NOT_FOUND",
                "The selected server is not currently registered in OPX Connect.",
            )
        })?;
    profile.authentication.validate_selected_identity()?;
    if profile.verification.status != "verified" {
        return Err(local_error(
            "HOST_KEY_UNTRUSTED",
            "Verify and approve this server's SSH host key before using managed storage.",
        ));
    }
    let fingerprint = profile
        .verification
        .host_key_fingerprint
        .as_deref()
        .ok_or_else(|| {
            local_error(
                "HOST_KEY_UNTRUSTED",
                "The registered server has no saved approved host-key fingerprint.",
            )
        })?;
    let trust = ssh::manager_trust_store(&profile.details(), Some(fingerprint))?;
    Ok((profile, trust))
}

fn invoke_subsystem(
    args: &[String],
    request: Request,
    upload_path: Option<&Path>,
    download_path: Option<&Path>,
    cancel_file: Option<&Path>,
    progress: bool,
) -> Result<Value> {
    let mut command = Command::new("ssh");
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let diagnostics = tempfile::tempfile()?;
    command.stderr(Stdio::from(diagnostics.try_clone()?));
    let mut child = command.spawn().map_err(|_| {
        local_error(
            "SSH_NOT_AVAILABLE",
            "The OpenSSH client could not be started.",
        )
    })?;
    let request_id = request.request_id;
    let mut stdout = child.stdout.take().ok_or_else(|| {
        local_error(
            "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
            "Could not read the managed-storage subsystem response.",
        )
    })?;
    let mut stdin = child.stdin.take().ok_or_else(|| {
        local_error(
            "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
            "Could not write the managed-storage subsystem request.",
        )
    })?;
    let mut diagnostics = diagnostics;
    let writer = if let Some(path) = upload_path {
        let metadata = fs::symlink_metadata(path).map_err(|_| {
            local_error(
                "OPX_STORAGE_LOCAL_FILE_INVALID",
                "The upload source could not be inspected.",
            )
        })?;
        #[cfg(unix)]
        let source = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|_| {
                local_error(
                    "OPX_STORAGE_LOCAL_FILE_INVALID",
                    "The upload source could not be opened safely.",
                )
            })?;
        #[cfg(not(unix))]
        let source = OpenOptions::new().read(true).open(path).map_err(|_| {
            local_error(
                "OPX_STORAGE_LOCAL_FILE_INVALID",
                "The upload source could not be opened safely.",
            )
        })?;
        if !source.metadata()?.is_file() || source.metadata()?.len() != metadata.len() {
            return Err(local_error(
                "OPX_STORAGE_LOCAL_FILE_CHANGED",
                "The upload source changed before transfer began.",
            ));
        }
        let cancellation = cancel_file.map(Path::to_path_buf);
        Some(thread::spawn(move || {
            write_upload(
                &mut stdin,
                &request,
                source,
                metadata.len(),
                cancellation.as_deref(),
                progress,
            )
        }))
    } else {
        write_frame(&mut stdin, &request)?;
        drop(stdin);
        None
    };

    let response_frame = read_frame(&mut stdout).map_err(|_| {
        let status = child.wait().ok();
        let message = read_diagnostics(&mut diagnostics);
        if message
            .to_ascii_lowercase()
            .contains("subsystem request failed")
            || message.to_ascii_lowercase().contains("not found")
        {
            local_error(
                "OPX_MANAGED_STORAGE_UNSUPPORTED",
                "This server does not offer the OPX managed-storage SSH subsystem.",
            )
        } else if status.is_some_and(|status| !status.success()) {
            local_error(
                "OPX_MANAGED_STORAGE_CONNECTION_FAILED",
                "SSH could not establish the managed-storage subsystem channel.",
            )
        } else {
            local_error(
                "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
                "The server did not return a valid managed-storage protocol frame.",
            )
        }
    })?;
    let response: Response = serde_json::from_slice(&response_frame).map_err(|_| {
        local_error(
            "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
            "The server returned malformed managed-storage protocol data.",
        )
    })?;
    if response.version != VERSION || response.request_id != request_id {
        let _ = child.kill();
        return Err(local_error(
            "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
            "The server returned an incompatible or mismatched protocol response.",
        ));
    }
    if let Some(error) = response.error {
        let _ = child.kill();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        let _ = child.wait();
        return Err(protocol_error(&error.code, &error.message));
    }
    let data = response.data.ok_or_else(|| {
        local_error(
            "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
            "The server omitted the managed-storage response data.",
        )
    })?;
    if let Some(writer) = writer {
        let written = writer
            .join()
            .map_err(|_| local_error("OPX_STORAGE_TRANSFER_FAILED", "The upload worker failed."))?;
        let (bytes, checksum) = written.map_err(|_| {
            local_error(
                "OPX_STORAGE_TRANSFER_CANCELLED",
                "Managed-storage upload was interrupted or cancelled.",
            )
        })?;
        let expected = data.get("size_bytes").and_then(Value::as_u64);
        let expected_sha = data.get("sha256").and_then(Value::as_str);
        if expected != Some(bytes) || expected_sha != Some(checksum.as_str()) {
            let _ = child.kill();
            return Err(local_error(
                "OPX_STORAGE_INTEGRITY_ERROR",
                "The server's committed upload metadata did not match the streamed bytes.",
            ));
        }
    }
    if let Some(path) = download_path {
        let expected_size = data
            .get("size_bytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                local_error(
                    "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
                    "Download response omitted the object size.",
                )
            })?;
        let expected_sha = data
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                local_error(
                    "OPX_MANAGED_STORAGE_PROTOCOL_ERROR",
                    "Download response omitted the object checksum.",
                )
            })?
            .to_owned();
        download_to_path(
            &mut stdout,
            path,
            expected_size,
            &expected_sha,
            cancel_file,
            progress,
        )?;
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(local_error(
            "OPX_MANAGED_STORAGE_CONNECTION_FAILED",
            "The SSH managed-storage channel ended unsuccessfully.",
        ));
    }
    Ok(data)
}

fn write_upload(
    stdin: &mut impl Write,
    request: &Request,
    mut source: File,
    total: u64,
    cancel: Option<&Path>,
    progress: bool,
) -> io::Result<(u64, String)> {
    write_frame(stdin, request)?;
    let mut hasher = Sha256::new();
    let mut copied = 0u64;
    let mut buffer = vec![0u8; BUFFER_SIZE];
    let start = Instant::now();
    while copied < total {
        if cancel.is_some_and(Path::exists) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "transfer cancelled",
            ));
        }
        let wanted = ((total - copied) as usize).min(BUFFER_SIZE);
        let count = source.read(&mut buffer[..wanted])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "upload source became shorter",
            ));
        }
        stdin.write_all(&buffer[..count])?;
        hasher.update(&buffer[..count]);
        copied += count as u64;
        if progress {
            report_progress(copied, Some(total), start);
        }
    }
    if source.read(&mut buffer[..1])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "upload source grew during transfer",
        ));
    }
    stdin.flush()?;
    Ok((copied, hex_digest(hasher.finalize().as_slice())))
}

fn download_to_path(
    stdout: &mut impl Read,
    path: &Path,
    total: u64,
    expected_sha: &str,
    cancel: Option<&Path>,
    progress: bool,
) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut hasher = Sha256::new();
    let mut copied = 0u64;
    let mut buffer = vec![0u8; BUFFER_SIZE];
    let start = Instant::now();
    while copied < total {
        if cancel.is_some_and(Path::exists) {
            return Err(local_error(
                "OPX_STORAGE_TRANSFER_CANCELLED",
                "Managed-storage download was cancelled.",
            ));
        }
        let wanted = ((total - copied) as usize).min(buffer.len());
        stdout.read_exact(&mut buffer[..wanted]).map_err(|_| {
            local_error(
                "OPX_STORAGE_TRANSFER_INTERRUPTED",
                "The download stream ended before the declared object size.",
            )
        })?;
        temporary.write_all(&buffer[..wanted])?;
        hasher.update(&buffer[..wanted]);
        copied += wanted as u64;
        if progress {
            report_progress(copied, Some(total), start);
        }
    }
    let checksum = hex_digest(hasher.finalize().as_slice());
    if checksum != expected_sha {
        return Err(local_error(
            "OPX_STORAGE_INTEGRITY_ERROR",
            "Downloaded bytes failed SHA-256 verification.",
        ));
    }
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path).map_err(|_| {
        local_error(
            "OPX_STORAGE_LOCAL_DESTINATION_CONFLICT",
            "The download destination already exists or cannot be created; it was not overwritten.",
        )
    })?;
    Ok(())
}

fn report_progress(bytes: u64, total: Option<u64>, start: Instant) {
    let elapsed = start.elapsed().as_millis().max(1) as u64;
    eprintln!(
        "OPX_PROGRESS {}",
        json!({"bytes_transferred":bytes,"total_bytes":total,"elapsed_ms":elapsed})
    );
}
fn read_diagnostics(file: &mut File) -> String {
    let _ = file.seek(SeekFrom::Start(0));
    let mut bytes = Vec::new();
    let _ = file.take(MAX_STDERR).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}
fn hex_digest(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn map_error(error: Error, _command: &str) -> Error {
    error
}
fn local_error(code: &'static str, message: &'static str) -> Error {
    Error(31, code, message, None)
}
fn protocol_error(server_code: &str, server_message: &str) -> Error {
    let (exit, code, message) = match server_code {
        "OPX_STORAGE_AUTHORIZATION_DENIED" => (
            32,
            "OPX_STORAGE_AUTHORIZATION_DENIED",
            "The authenticated SSH principal is not authorized for this storage operation.",
        ),
        "OPX_STORAGE_VOLUME_UNAVAILABLE" => (
            33,
            "OPX_STORAGE_VOLUME_UNAVAILABLE",
            "The registered volume for this operation is unavailable; existing objects were not redirected.",
        ),
        "OPX_STORAGE_INSUFFICIENT_STORAGE" | "OPX_STORAGE_INSUFFICIENT_CAPACITY" => (
            34,
            "OPX_STORAGE_INSUFFICIENT_STORAGE",
            "No eligible registered volume has enough available capacity.",
        ),
        "OPX_STORAGE_CLASS_UNAVAILABLE" => (
            35,
            "OPX_STORAGE_CLASS_UNAVAILABLE",
            "The requested storage class is not currently available on this server.",
        ),
        "OPX_STORAGE_OBJECT_NOT_FOUND" => (
            36,
            "OPX_STORAGE_OBJECT_NOT_FOUND",
            "No object matches the requested logical name.",
        ),
        "OPX_STORAGE_OBJECT_CONFLICT" | "OPX_STORAGE_TRANSFER_CONFLICT" => (
            37,
            "OPX_STORAGE_OBJECT_CONFLICT",
            "An object with this logical name already exists or is being created.",
        ),
        "OPX_STORAGE_TRANSFER_INTERRUPTED" => (
            38,
            "OPX_STORAGE_TRANSFER_INTERRUPTED",
            "The upload ended before all declared bytes were received.",
        ),
        "OPX_STORAGE_CHECKSUM_MISMATCH" | "OPX_STORAGE_INTEGRITY_ERROR" => (
            39,
            "OPX_STORAGE_INTEGRITY_ERROR",
            "Managed-storage integrity verification failed.",
        ),
        "OPX_STORAGE_OBJECT_UNAVAILABLE" => (
            40,
            "OPX_STORAGE_OBJECT_UNAVAILABLE",
            "The stored object is not currently available.",
        ),
        _ => (
            31,
            "OPX_MANAGED_STORAGE_FAILED",
            "The OPX Connect Server rejected the managed-storage operation.",
        ),
    };
    let details = Some(json!({"server_code":server_code,"server_message":server_message}));
    Error(exit, code, message, details)
}
