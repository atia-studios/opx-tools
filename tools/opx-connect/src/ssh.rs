use crate::{
    connectivity::{AUTH_TIMEOUT, ConnectionError, INFO_TIMEOUT, SSH_TIMEOUT, ServerDetails},
    server_info,
};
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const OUTPUT_LIMIT: usize = 65_536;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const REMOTE_INFO_COMMAND: &str = "printf 'OPX1\\n'; printf 'hostname\\t'; hostname 2>/dev/null || true; printf 'os_name\\t'; awk -F= '$1==\"NAME\" {gsub(/^\\\"|\\\"$/, \"\", $2); print $2; exit}' /etc/os-release 2>/dev/null; printf 'os_version\\t'; awk -F= '$1==\"VERSION_ID\" {gsub(/^\\\"|\\\"$/, \"\", $2); print $2; exit}' /etc/os-release 2>/dev/null; printf 'architecture\\t'; uname -m 2>/dev/null; printf 'cpu_cores\\t'; getconf _NPROCESSORS_ONLN 2>/dev/null; printf 'memory_kib\\t'; awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null; printf 'root_total_kib\\t'; df -Pk / 2>/dev/null | awk 'NR==2 {print $2}'; printf 'root_available_kib\\t'; df -Pk / 2>/dev/null | awk 'NR==2 {print $4}'; printf 'username\\t'; id -un 2>/dev/null";
const MANAGED_READY_COMMAND: &str = "printf 'OPX_CONNECT_READY\\n'; exec cat >/dev/null";

#[derive(Debug)]
pub struct HostKey {
    pub key_type: String,
    pub fingerprint: String,
    key_line: String,
}

#[derive(Debug)]
pub enum HostIdentity {
    Trusted(HostKey),
    Unknown(HostKey),
}

pub struct TrustStore {
    _directory: TempDir,
    path: PathBuf,
}

impl TrustStore {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug)]
struct ProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
}

fn failed(code: &'static str, message: &'static str, exit: u8) -> ConnectionError {
    ConnectionError::new(code, message, exit)
}

fn run_bounded(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<ProcessOutput, ConnectionError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| {
            failed(
                "SSH_NOT_AVAILABLE",
                "OpenSSH utilities are unavailable. Install the operating system's OpenSSH client and try again.",
                14,
            )
        })?;
    let mut stdout = child.stdout.take().ok_or_else(|| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not capture OpenSSH output.",
            13,
        )
    })?;
    let mut stderr = child.stderr.take().ok_or_else(|| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not capture OpenSSH diagnostics.",
            13,
        )
    })?;
    let stdout_reader = thread::spawn(move || drain_limited(&mut stdout));
    let stderr_reader = thread::spawn(move || drain_limited(&mut stderr));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(failed(
                    "SSH_OPERATION_TIMEOUT",
                    "An OpenSSH operation timed out and was terminated.",
                    15,
                ));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(failed(
                    "UNKNOWN_CONNECTION_ERROR",
                    "The OpenSSH operation could not be monitored.",
                    13,
                ));
            }
        }
    };
    let (stdout, stdout_truncated) = stdout_reader.join().unwrap_or_default();
    let (stderr, _) = stderr_reader.join().unwrap_or_default();
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
        stdout_truncated,
    })
}

fn drain_limited(reader: &mut impl Read) -> (Vec<u8>, bool) {
    let mut output = Vec::new();
    let mut truncated = false;
    let mut buffer = [0; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let remaining = OUTPUT_LIMIT.saturating_sub(output.len());
                if count > remaining {
                    truncated = true;
                }
                output.extend_from_slice(&buffer[..count.min(remaining)]);
            }
        }
    }
    (output, truncated)
}

pub fn scan_keys(details: &ServerDetails) -> Result<Vec<String>, ConnectionError> {
    let output = run_bounded(
        "ssh-keyscan",
        &[
            "-T".into(),
            "5".into(),
            "-p".into(),
            details.port.to_string(),
            details.host.clone(),
        ],
        SSH_TIMEOUT,
    )
    .map_err(|error| {
        if error.code == "SSH_OPERATION_TIMEOUT" {
            failed(
                "CONNECTION_TIMEOUT",
                "The SSH handshake timed out. Check server availability, network policy and the configured SSH port.",
                10,
            )
        } else {
            error
        }
    })?;
    if output.stdout_truncated {
        return Err(failed(
            "SSH_PROTOCOL_ERROR",
            "The SSH server returned oversized host-key data.",
            16,
        ));
    }
    let keys: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            fields.len() >= 3
                && (fields[1].starts_with("ssh-")
                    || fields[1].starts_with("ecdsa-")
                    || fields[1].starts_with("sk-"))
        })
        .map(str::to_owned)
        .collect();
    if keys.is_empty() {
        let diagnostic = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if diagnostic.contains("resolve") || diagnostic.contains("name or service") {
            return Err(failed(
                "HOST_RESOLUTION_FAILED",
                "The hostname could not be resolved by OpenSSH. Verify the hostname and network DNS settings.",
                9,
            ));
        }
        if diagnostic.contains("timed out") {
            return Err(failed(
                "CONNECTION_TIMEOUT",
                "The SSH handshake timed out. Check server availability, network policy and the configured SSH port.",
                10,
            ));
        }
        if diagnostic.contains("connection refused") {
            return Err(failed(
                "CONNECTION_REFUSED",
                "The server refused the connection. Verify that SSH is listening on the configured port.",
                11,
            ));
        }
        if diagnostic.contains("no route to host") || diagnostic.contains("network is unreachable")
        {
            return Err(failed(
                "NETWORK_UNREACHABLE",
                "The server network is unreachable. Check the network route and firewall settings.",
                12,
            ));
        }
        return Err(failed(
            "SSH_PROTOCOL_ERROR",
            "The TCP port is reachable, but an SSH server identity could not be read. Verify the service and configured port.",
            16,
        ));
    }
    Ok(keys)
}

fn host_label(details: &ServerDetails) -> String {
    if details.port == 22 {
        details.host.clone()
    } else {
        format!("[{}]:{}", details.host, details.port)
    }
}

fn default_known_hosts() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return vec![];
    };
    let ssh = PathBuf::from(home).join(".ssh");
    vec![ssh.join("known_hosts"), ssh.join("known_hosts2")]
}

fn fingerprint(key_line: &str) -> Result<(String, String), ConnectionError> {
    let temp = tempfile::NamedTempFile::new().map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare SSH host-key verification.",
            13,
        )
    })?;
    fs::write(temp.path(), format!("{key_line}\n")).map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare SSH host-key verification.",
            13,
        )
    })?;
    let output = run_bounded(
        "ssh-keygen",
        &[
            "-lf".into(),
            temp.path().to_string_lossy().into_owned(),
            "-E".into(),
            "sha256".into(),
        ],
        Duration::from_secs(3),
    )
    .map_err(|error| {
        if error.code == "SSH_OPERATION_TIMEOUT" {
            failed(
                "SSH_PROTOCOL_ERROR",
                "OpenSSH could not complete host-key fingerprint verification.",
                16,
            )
        } else {
            error
        }
    })?;
    if !output.status.success() {
        return Err(failed(
            "SSH_PROTOCOL_ERROR",
            "OpenSSH could not validate the received host key.",
            16,
        ));
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<_> = line.split_whitespace().collect();
    let Some(fingerprint) = fields.get(1).filter(|v| v.starts_with("SHA256:")) else {
        return Err(failed(
            "SSH_PROTOCOL_ERROR",
            "OpenSSH returned an invalid host-key fingerprint.",
            16,
        ));
    };
    let key_type = fields.last().unwrap_or(&"unknown").trim_matches(['(', ')']);
    Ok((key_type.to_owned(), (*fingerprint).to_owned()))
}

fn matching_known_keys_from(
    host: &str,
    port: u16,
    paths: &[PathBuf],
) -> Result<(Vec<u8>, Vec<String>), ConnectionError> {
    let mut contents = Vec::new();
    let mut matching_lines = Vec::new();
    let host_label = if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    };
    for path in paths {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(failed(
                    "HOST_KEY_UNTRUSTED",
                    "The local OpenSSH known_hosts file could not be read safely.",
                    17,
                ));
            }
        };
        contents.extend_from_slice(&data);
        if !data.ends_with(b"\n") {
            contents.push(b'\n');
        }
        let output = run_bounded(
            "ssh-keygen",
            &[
                "-F".into(),
                host_label.clone(),
                "-f".into(),
                path.to_string_lossy().into_owned(),
            ],
            Duration::from_secs(3),
        )
        .map_err(|error| {
            if error.code == "SSH_OPERATION_TIMEOUT" {
                failed(
                    "HOST_KEY_UNTRUSTED",
                    "OpenSSH could not safely inspect the local known_hosts entries.",
                    17,
                )
            } else {
                error
            }
        })?;
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if !line.starts_with('#') && !line.trim().is_empty() {
                matching_lines.push(line.to_owned());
            }
        }
    }
    Ok((contents, matching_lines))
}

fn key_material(line: &str) -> Option<(&str, &str)> {
    let fields: Vec<_> = line.split_whitespace().collect();
    let offset = usize::from(fields.first().is_some_and(|field| field.starts_with('@')));
    Some((*fields.get(offset + 1)?, *fields.get(offset + 2)?))
}

pub fn approved_host_key(
    details: &ServerDetails,
    expected_fingerprint: &str,
) -> Result<HostKey, ConnectionError> {
    approved_host_key_from(details, expected_fingerprint, &default_known_hosts())
}

fn approved_host_key_from(
    details: &ServerDetails,
    expected_fingerprint: &str,
    known_hosts: &[PathBuf],
) -> Result<HostKey, ConnectionError> {
    let (_, entries) = matching_known_keys_from(&details.host, details.port, known_hosts)?;
    if entries.iter().any(|entry| entry.starts_with("@revoked ")) {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server identity is revoked in known_hosts. Verify it independently before reconnecting.",
            18,
        ));
    }
    entries
        .iter()
        .filter(|entry| !entry.starts_with('@'))
        .find_map(|entry| {
            let (key_type, fingerprint) = fingerprint(entry).ok()?;
            (fingerprint == expected_fingerprint).then(|| HostKey {
                key_type,
                fingerprint,
                key_line: entry.clone(),
            })
        })
        .ok_or_else(|| {
            if entries.is_empty() {
                failed(
                    "HOST_KEY_UNTRUSTED",
                    "No previously approved host-key material is available. Verify the server identity interactively before connecting.",
                    17,
                )
            } else {
                failed(
                    "HOST_KEY_CHANGED",
                    "The saved host-key fingerprint does not match the approved known_hosts material.",
                    18,
                )
            }
        })
}

pub fn inspect_identity(
    details: &ServerDetails,
    scanned: &[String],
) -> Result<HostIdentity, ConnectionError> {
    inspect_identity_from(details, scanned, &default_known_hosts())
}

fn inspect_identity_from(
    details: &ServerDetails,
    scanned: &[String],
    known_hosts: &[PathBuf],
) -> Result<HostIdentity, ConnectionError> {
    let Some(candidate) = scanned.first() else {
        return Err(failed(
            "SSH_PROTOCOL_ERROR",
            "No SSH host key was received.",
            16,
        ));
    };
    let (key_type, candidate_fingerprint) = fingerprint(candidate)?;
    let (_, existing) = matching_known_keys_from(&details.host, details.port, known_hosts)?;
    if existing.iter().any(|line| line.starts_with("@revoked ")) {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server presents a revoked SSH host key. Do not continue until its identity is independently verified.",
            18,
        ));
    }
    if existing.is_empty() {
        return Ok(HostIdentity::Unknown(HostKey {
            key_type,
            fingerprint: candidate_fingerprint,
            key_line: candidate.clone(),
        }));
    }
    let scanned_material: Vec<_> = scanned
        .iter()
        .filter_map(|line| key_material(line))
        .collect();
    let matched = existing
        .iter()
        .any(|line| key_material(line).is_some_and(|key| scanned_material.contains(&key)));
    if !matched {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server's SSH identity differs from the previously trusted key. It may have been reinstalled or the connection may be intercepted. Verify it independently before continuing.",
            18,
        ));
    }
    let trusted = scanned
        .iter()
        .find(|line| {
            existing
                .iter()
                .any(|known| key_material(known) == key_material(line))
        })
        .unwrap_or(candidate);
    let (key_type, fingerprint) = fingerprint(trusted)?;
    Ok(HostIdentity::Trusted(HostKey {
        key_type,
        fingerprint,
        key_line: trusted.clone(),
    }))
}

pub fn trust_store(details: &ServerDetails, key: &HostKey) -> Result<TrustStore, ConnectionError> {
    trust_store_from(details, key, &default_known_hosts())
}

pub fn manager_trust_store(
    details: &ServerDetails,
    expected_fingerprint: Option<&str>,
) -> Result<TrustStore, ConnectionError> {
    let (_, entries) =
        matching_known_keys_from(&details.host, details.port, &default_known_hosts())?;
    if entries.iter().any(|entry| entry.starts_with("@revoked ")) {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server identity is revoked in known_hosts; the background manager will not connect.",
            18,
        ));
    }
    let trusted = entries
        .iter()
        .filter(|entry| !entry.starts_with('@'))
        .find_map(|entry| {
            let (key_type, fingerprint) = fingerprint(entry).ok()?;
            if expected_fingerprint.is_some_and(|expected| expected != fingerprint) {
                return None;
            }
            Some(HostKey {
                key_type,
                fingerprint,
                key_line: entry.clone(),
            })
        })
        .ok_or_else(|| {
            failed(
                "HOST_KEY_UNTRUSTED",
                "No matching, previously approved host key is available in known_hosts. Verify the server identity interactively before connecting.",
                17,
            )
        })?;
    trust_store(details, &trusted)
}

struct ReadinessMonitor {
    receiver: Receiver<io::Result<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

pub struct ManagedSsh {
    child: std::process::Child,
    reaper: std::process::Child,
    reaper_stdin: Option<std::process::ChildStdin>,
    cleaned: bool,
    _trust: TrustStore,
    control_path: PathBuf,
    diagnostics: File,
    trusted_hosts_path: PathBuf,
    readiness: ReadinessMonitor,
    readiness_observed: bool,
}

impl ManagedSsh {
    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    pub fn trusted_hosts_path(&self) -> &Path {
        &self.trusted_hosts_path
    }

    pub fn reusable_control_path(&mut self, details: &ServerDetails) -> Option<&Path> {
        if !self.connection_ready(details) {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let metadata = fs::symlink_metadata(&self.control_path).ok()?;
            if !metadata.file_type().is_socket()
                || metadata.uid() != rustix::process::geteuid().as_raw()
            {
                return None;
            }
            Some(&self.control_path)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    pub fn connection_ready(&mut self, details: &ServerDetails) -> bool {
        if !self.readiness_observed {
            match self.readiness.receiver.try_recv() {
                Ok(Ok(output)) if output == b"OPX_CONNECT_READY\n" => {
                    self.readiness_observed = true;
                    if let Some(reader) = self.readiness.reader.take() {
                        let _ = reader.join();
                    }
                }
                Ok(_) | Err(TryRecvError::Disconnected) => return false,
                Err(TryRecvError::Empty) => return false,
            }
        }
        if !self.child.try_wait().is_ok_and(|status| status.is_none()) {
            return false;
        }
        let control_check = [
            "-F".to_owned(),
            "none".to_owned(),
            "-S".to_owned(),
            self.control_path.to_string_lossy().into_owned(),
            "-O".to_owned(),
            "check".to_owned(),
            "-p".to_owned(),
            details.port.to_string(),
            "-l".to_owned(),
            details.username.clone(),
            details.host.clone(),
        ];
        run_bounded("ssh", &control_check, Duration::from_secs(2))
            .is_ok_and(|output| output.status.success())
    }

    pub fn startup_error(&mut self) -> ConnectionError {
        let mut text = Vec::new();
        let _ = self.diagnostics.seek(SeekFrom::Start(0));
        let _ = self.diagnostics.by_ref().take(4096).read_to_end(&mut text);
        let text = String::from_utf8_lossy(&text).to_ascii_lowercase();
        if text.contains("permission denied") || text.contains("too many authentication failures") {
            failed(
                "AUTHENTICATION_FAILED",
                "The selected SSH identity was not accepted by the server. Unlock or select the configured identity, then retry.",
                19,
            )
        } else if text.contains("remote host identification has changed")
            || text.contains("host key verification failed")
        {
            failed(
                "HOST_KEY_CHANGED",
                "The server identity no longer matches the approved host key. Verify it independently before reconnecting.",
                18,
            )
        } else {
            failed(
                "CONNECTION_NOT_READY",
                "The OpenSSH transport did not complete authenticated connection setup.",
                27,
            )
        }
    }

    pub fn stop(&mut self, _details: &ServerDetails) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaper_stdin.take();
        let _ = self.reaper.kill();
        let _ = self.reaper.wait();
        if let Some(reader) = self.readiness.reader.take() {
            let _ = reader.join();
        }
        let _ = fs::remove_file(&self.control_path);
    }
}

impl Drop for ManagedSsh {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn spawn_readiness_reader(mut stdout: std::process::ChildStdout) -> io::Result<ReadinessMonitor> {
    let (sender, receiver) = mpsc::channel();
    let reader = thread::Builder::new()
        .name("opx-ssh-readiness".into())
        .spawn(move || {
            let mut output = Vec::with_capacity(32);
            let result = loop {
                let mut byte = [0];
                match stdout.read(&mut byte) {
                    Ok(0) => {
                        break Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "SSH readiness command ended before its marker.",
                        ));
                    }
                    Ok(_) => {
                        output.push(byte[0]);
                        if byte[0] == b'\n' {
                            break Ok(output);
                        }
                        if output.len() > 64 {
                            break Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "SSH readiness output exceeded its limit.",
                            ));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => break Err(error),
                }
            };
            let _ = sender.send(result);
        })?;
    Ok(ReadinessMonitor {
        receiver,
        reader: Some(reader),
    })
}

pub fn launch_managed_ssh(
    details: &ServerDetails,
    identity_file: Option<&Path>,
    expected_host_fingerprint: Option<&str>,
    control_path: &Path,
    keepalive_seconds: u32,
) -> Result<ManagedSsh, ConnectionError> {
    validate_identity_file(identity_file)?;
    let trust = manager_trust_store(details, expected_host_fingerprint)?;
    let mut args = ssh_args(details, &trust, MANAGED_READY_COMMAND, identity_file, false);
    let remote_command = args.pop().ok_or_else(|| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare the SSH manager command.",
            13,
        )
    })?;
    let host = args.pop().ok_or_else(|| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare the SSH manager command.",
            13,
        )
    })?;
    for option in &mut args {
        if option == "ControlMaster=no" {
            *option = "ControlMaster=yes".into();
        } else if option == "ControlPath=none" {
            *option = format!("ControlPath={}", control_path.display());
        }
    }
    args.extend([
        "-T".into(),
        "-o".into(),
        format!("ControlPath={}", control_path.display()),
        "-o".into(),
        "ControlPersist=no".into(),
        "-o".into(),
        format!("ServerAliveInterval={}", keepalive_seconds.clamp(1, 300)),
        "-o".into(),
        "ServerAliveCountMax=3".into(),
        host,
        remote_command,
    ]);
    let diagnostics = tempfile::tempfile().map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare private SSH diagnostics.",
            13,
        )
    })?;
    let child_stderr = diagnostics.try_clone().map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare private SSH diagnostics.",
            13,
        )
    })?;
    let mut command = Command::new("ssh");
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(child_stderr));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|_| {
        failed(
            "SSH_NOT_AVAILABLE",
            "OpenSSH is unavailable to start the managed connection.",
            14,
        )
    })?;
    let process_group = child.id().to_string();
    let reaper_script = "IFS= read -r _ || :; kill -TERM -- -\"$1\" 2>/dev/null || :; kill -KILL -- -\"$1\" 2>/dev/null || :";
    let mut reaper = match Command::new("/bin/sh")
        .args(["-c", reaper_script, "opx-connect-reaper", &process_group])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(reaper) => reaper,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed(
                "SSH_SUPERVISION_UNAVAILABLE",
                "A process guardian could not be started for the persistent SSH transport.",
                27,
            ));
        }
    };
    let reaper_stdin = reaper.stdin.take();
    if reaper_stdin.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        let mut reaper = reaper;
        let _ = reaper.kill();
        let _ = reaper.wait();
        return Err(failed(
            "SSH_SUPERVISION_UNAVAILABLE",
            "The process guardian did not retain its supervision channel.",
            27,
        ));
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        drop(reaper_stdin);
        let _ = reaper.kill();
        let _ = reaper.wait();
        return Err(failed(
            "SSH_SUPERVISION_UNAVAILABLE",
            "The managed SSH process did not provide readiness output.",
            27,
        ));
    };
    let readiness = match spawn_readiness_reader(stdout) {
        Ok(readiness) => readiness,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            drop(reaper_stdin);
            let _ = reaper.kill();
            let _ = reaper.wait();
            return Err(failed(
                "SSH_SUPERVISION_UNAVAILABLE",
                "Could not monitor authenticated readiness from the managed SSH transport.",
                27,
            ));
        }
    };
    let trusted_hosts_path = trust.path().to_path_buf();
    Ok(ManagedSsh {
        child,
        reaper,
        reaper_stdin,
        cleaned: false,
        _trust: trust,
        control_path: control_path.to_path_buf(),
        diagnostics,
        trusted_hosts_path,
        readiness,
        readiness_observed: false,
    })
}

pub fn trust_approved_key(
    details: &ServerDetails,
    key: &HostKey,
) -> Result<TrustStore, ConnectionError> {
    append_approved_key(details, key)?;
    trust_store(details, key)
}

fn append_approved_key(details: &ServerDetails, key: &HostKey) -> Result<(), ConnectionError> {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return Err(failed(
            "HOST_KEY_UNTRUSTED",
            "The approved SSH host key could not be saved because the home directory is unavailable.",
            17,
        ));
    };
    append_approved_key_at(&PathBuf::from(home).join(".ssh"), details, key)
}

fn append_approved_key_at(
    ssh_directory: &Path,
    details: &ServerDetails,
    key: &HostKey,
) -> Result<(), ConnectionError> {
    use std::io::Write;
    match fs::symlink_metadata(ssh_directory) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(failed(
                "HOST_KEY_UNTRUSTED",
                "The local .ssh path is not a safe directory.",
                17,
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(ssh_directory).map_err(|_| failed(
                    "HOST_KEY_UNTRUSTED",
                    "Could not create the local OpenSSH directory to save the explicitly approved host key.",
                    17,
                ))?;
            }
            #[cfg(not(unix))]
            fs::create_dir(&ssh_directory).map_err(|_| failed(
                "HOST_KEY_UNTRUSTED",
                "Could not create the local OpenSSH directory to save the explicitly approved host key.",
                17,
            ))?;
        }
        Err(_) => {
            return Err(failed(
                "HOST_KEY_UNTRUSTED",
                "The local .ssh directory could not be checked safely.",
                17,
            ));
        }
    }
    let path = ssh_directory.join("known_hosts");
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && !metadata.file_type().is_file()
    {
        return Err(failed(
            "HOST_KEY_UNTRUSTED",
            "The local known_hosts path is not a regular file.",
            17,
        ));
    }
    let (key_type, encoded_key) = key_material(&key.key_line).ok_or_else(|| {
        failed(
            "SSH_PROTOCOL_ERROR",
            "The SSH host key format was invalid.",
            16,
        )
    })?;
    let (_, current_keys) =
        matching_known_keys_from(&details.host, details.port, std::slice::from_ref(&path))?;
    if current_keys
        .iter()
        .any(|line| line.starts_with("@revoked "))
    {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server presents a revoked SSH host key. Do not continue until its identity is independently verified.",
            18,
        ));
    }
    if !current_keys.is_empty()
        && !current_keys
            .iter()
            .any(|line| key_material(line) == Some((key_type, encoded_key)))
    {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The server identity changed while approval was pending. Do not continue until its identity is independently verified.",
            18,
        ));
    }
    let host_label = host_label(details);
    if current_keys
        .iter()
        .any(|line| key_material(line) == Some((key_type, encoded_key)))
    {
        return Ok(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|_| {
        failed(
            "HOST_KEY_UNTRUSTED",
            "Could not save the SSH host key that you explicitly approved.",
            17,
        )
    })?;
    let current_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if current_len > 0 {
        let contents = fs::read(ssh_directory.join("known_hosts")).map_err(|_| {
            failed(
                "HOST_KEY_UNTRUSTED",
                "The local OpenSSH known_hosts file could not be read safely.",
                17,
            )
        })?;
        if !contents.ends_with(b"\n") {
            file.write_all(b"\n").map_err(|_| {
                failed(
                    "HOST_KEY_UNTRUSTED",
                    "Could not update the local OpenSSH known_hosts file.",
                    17,
                )
            })?;
        }
    }
    writeln!(file, "{host_label} {key_type} {encoded_key}").map_err(|_| {
        failed(
            "HOST_KEY_UNTRUSTED",
            "Could not save the SSH host key that you explicitly approved.",
            17,
        )
    })?;
    Ok(())
}

fn trust_store_from(
    details: &ServerDetails,
    key: &HostKey,
    known_hosts: &[PathBuf],
) -> Result<TrustStore, ConnectionError> {
    let (_, existing) = matching_known_keys_from(&details.host, details.port, known_hosts)?;
    let (key_algorithm, encoded_key) = key_material(&key.key_line)
        .map(|(algorithm, encoded)| (algorithm.to_owned(), encoded.to_owned()))
        .ok_or_else(|| {
            failed(
                "SSH_PROTOCOL_ERROR",
                "The SSH host key format was invalid.",
                16,
            )
        })?;
    if !existing.is_empty()
        && !existing.iter().any(|line| {
            key_material(line).is_some_and(|(algorithm, encoded)| {
                algorithm == key_algorithm && encoded == encoded_key
            })
        })
    {
        return Err(failed(
            "HOST_KEY_CHANGED",
            "The SSH host key no longer matches the approved identity.",
            18,
        ));
    }
    let directory = tempfile::tempdir().map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare a temporary trusted-host file.",
            13,
        )
    })?;
    let path = directory.path().join("known_hosts");
    if path.to_string_lossy().chars().any(char::is_control) {
        return Err(failed(
            "UNKNOWN_CONNECTION_ERROR",
            "The temporary SSH trust path contains unsupported characters.",
            13,
        ));
    }
    let contents = format!(
        "{} {} {}\n",
        host_label(details),
        key_algorithm,
        encoded_key
    );
    fs::write(&path, contents).map_err(|_| {
        failed(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not prepare a temporary trusted-host file.",
            13,
        )
    })?;
    Ok(TrustStore {
        _directory: directory,
        path,
    })
}

fn quote_config_value(path: &Path) -> String {
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('%', "%%")
        .replace('"', "\\\"");
    format!("UserKnownHostsFile=\"{text}\"")
}

pub fn validate_identity_file(identity_file: Option<&Path>) -> Result<(), ConnectionError> {
    if let Some(path) = identity_file {
        let valid = fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink());
        if !valid {
            return Err(failed(
                "SSH_IDENTITY_UNAVAILABLE",
                "The explicitly selected SSH identity file is missing or unsafe. Re-select an available key.",
                29,
            ));
        }
    }
    Ok(())
}

fn ssh_args(
    details: &ServerDetails,
    trust: &TrustStore,
    remote_command: &str,
    identity_file: Option<&Path>,
    password_auth: bool,
) -> Vec<String> {
    let known_hosts = trust.path();
    let mut args = vec![
        "-F".into(),
        "none".into(),
        "-o".into(),
        if password_auth {
            "BatchMode=no".into()
        } else {
            "BatchMode=yes".into()
        },
        "-o".into(),
        "StrictHostKeyChecking=yes".into(),
        "-o".into(),
        quote_config_value(known_hosts),
        "-o".into(),
        "GlobalKnownHostsFile=none".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        "-o".into(),
        if password_auth {
            "PreferredAuthentications=password".into()
        } else {
            "PreferredAuthentications=publickey".into()
        },
        "-o".into(),
        if password_auth {
            "PasswordAuthentication=yes".into()
        } else {
            "PasswordAuthentication=no".into()
        },
        "-o".into(),
        "KbdInteractiveAuthentication=no".into(),
        "-o".into(),
        if password_auth {
            "PubkeyAuthentication=no".into()
        } else {
            "PubkeyAuthentication=yes".into()
        },
        "-o".into(),
        "NumberOfPasswordPrompts=1".into(),
        "-o".into(),
        "ForwardAgent=no".into(),
        "-o".into(),
        "ClearAllForwardings=yes".into(),
        "-o".into(),
        "ProxyCommand=none".into(),
        "-o".into(),
        "ProxyJump=none".into(),
        "-o".into(),
        "PermitLocalCommand=no".into(),
        "-o".into(),
        "ControlMaster=no".into(),
        "-o".into(),
        "ControlPath=none".into(),
        "-p".into(),
        details.port.to_string(),
        "-l".into(),
        details.username.clone(),
    ];
    if let Some(identity_file) = identity_file {
        args.splice(
            0..0,
            [
                "-o".into(),
                "IdentityFile=none".into(),
                "-o".into(),
                "IdentitiesOnly=yes".into(),
                "-i".into(),
                identity_file.as_os_str().to_string_lossy().into_owned(),
            ],
        );
    }
    args.push(details.host.clone());
    args.push(remote_command.to_owned());
    args
}

fn classify_ssh_error(output: &ProcessOutput, operation: &'static str) -> ConnectionError {
    let diagnostic = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if diagnostic.contains("permission denied")
        || diagnostic.contains("too many authentication failures")
    {
        return failed(
            "AUTHENTICATION_FAILED",
            "SSH public-key authentication was unsuccessful. Verify the username and available SSH credentials.",
            19,
        );
    }
    if diagnostic.contains("connection timed out") || diagnostic.contains("operation timed out") {
        return match operation {
            "authentication" => failed(
                "AUTHENTICATION_TIMEOUT",
                "SSH authentication timed out. Check server availability, network policy and SSH credentials.",
                20,
            ),
            "information" => failed(
                "REMOTE_INFO_FAILED",
                "Retrieving read-only server information timed out.",
                21,
            ),
            _ => failed(
                "REMOTE_COMMAND_FAILED",
                "The fixed remote verification command timed out.",
                22,
            ),
        };
    }
    if diagnostic.contains("could not resolve hostname")
        || diagnostic.contains("name or service not known")
        || diagnostic.contains("temporary failure in name resolution")
    {
        return failed(
            "HOST_RESOLUTION_FAILED",
            "The hostname could not be resolved by OpenSSH. Verify the hostname and network DNS settings.",
            9,
        );
    }
    if diagnostic.contains("connection refused") {
        return failed(
            "CONNECTION_REFUSED",
            "The server refused the connection. Verify that SSH is listening on the configured port.",
            11,
        );
    }
    if diagnostic.contains("no route to host") || diagnostic.contains("network is unreachable") {
        return failed(
            "NETWORK_UNREACHABLE",
            "The server network is unreachable. Check the network route and firewall settings.",
            12,
        );
    }
    if diagnostic.contains("no matching host key type found")
        || diagnostic.contains("no matching key exchange method found")
        || diagnostic.contains("kex_exchange_identification")
    {
        return failed(
            "SSH_PROTOCOL_ERROR",
            "The reachable service could not complete a compatible SSH protocol handshake.",
            16,
        );
    }
    if diagnostic.contains("host key verification failed")
        || diagnostic.contains("remote host identification has changed")
        || (diagnostic.contains(" host key is known") && diagnostic.starts_with("no "))
    {
        return failed(
            "HOST_KEY_CHANGED",
            "The SSH host identity changed during verification. Stop and verify the fingerprint independently.",
            18,
        );
    }
    match operation {
        "authentication" => failed(
            "UNKNOWN_CONNECTION_ERROR",
            "The SSH authentication attempt failed for an unclassified reason. Verify server availability and retry.",
            13,
        ),
        "information" => failed(
            "REMOTE_INFO_FAILED",
            "SSH authentication succeeded, but read-only server information could not be retrieved.",
            21,
        ),
        _ => failed(
            "REMOTE_COMMAND_FAILED",
            "SSH authentication succeeded, but the fixed verification command did not return the expected response.",
            22,
        ),
    }
}

#[cfg(unix)]
fn reuse_ssh_args(
    details: &ServerDetails,
    control_path: &Path,
    trusted_hosts_path: &Path,
    identity_file: Option<&Path>,
    command: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "-F".into(),
        "none".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ControlMaster=no".into(),
        "-o".into(),
        format!("ControlPath={}", control_path.display()),
        "-S".into(),
        control_path.to_string_lossy().into_owned(),
        "-o".into(),
        "ProxyCommand=/usr/bin/false".into(),
        "-o".into(),
        "ProxyJump=none".into(),
        "-o".into(),
        "ForwardAgent=no".into(),
        "-o".into(),
        "ClearAllForwardings=yes".into(),
        "-o".into(),
        "PermitLocalCommand=no".into(),
        "-o".into(),
        "StrictHostKeyChecking=yes".into(),
        "-o".into(),
        quote_config_value(trusted_hosts_path),
        "-o".into(),
        "GlobalKnownHostsFile=none".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        "-o".into(),
        "PreferredAuthentications=publickey".into(),
        "-o".into(),
        "PasswordAuthentication=no".into(),
        "-o".into(),
        "KbdInteractiveAuthentication=no".into(),
        "-o".into(),
        "PubkeyAuthentication=yes".into(),
        "-o".into(),
        "NumberOfPasswordPrompts=1".into(),
        "-p".into(),
        details.port.to_string(),
        "-l".into(),
        details.username.clone(),
        details.host.clone(),
    ];
    if let Some(command) = command {
        args.push(command.to_owned());
    }
    if let Some(identity_file) = identity_file {
        args.splice(
            2..2,
            [
                "-o".into(),
                "IdentityFile=none".into(),
                "-o".into(),
                "IdentitiesOnly=yes".into(),
                "-i".into(),
                identity_file.to_string_lossy().into_owned(),
            ],
        );
    }
    args
}

#[cfg(unix)]
fn reuse_transport_failure(stderr: &[u8]) -> bool {
    let diagnostic = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    [
        "control socket connect",
        "stdio forwarding failed",
        "proxycommand",
        "kex_exchange_identification",
        "connection closed by unknown port 65535",
    ]
    .iter()
    .any(|needle| diagnostic.contains(needle))
}

#[cfg(unix)]
fn run_reused_command(
    details: &ServerDetails,
    control_path: &Path,
    trusted_hosts_path: &Path,
    identity_file: Option<&Path>,
    command: &str,
    timeout: Duration,
) -> Result<ProcessOutput, ConnectionError> {
    let args = reuse_ssh_args(
        details,
        control_path,
        trusted_hosts_path,
        identity_file,
        Some(command),
    );
    let output = run_bounded("ssh", &args, timeout)?;
    if !output.status.success() && reuse_transport_failure(&output.stderr) {
        return Err(failed(
            "CONNECTION_REUSE_UNAVAILABLE",
            "The managed SSH transport disappeared before the operation could attach. No direct SSH fallback was attempted.",
            27,
        ));
    }
    Ok(output)
}

#[cfg(unix)]
pub fn retrieve_info_reusing(
    details: &ServerDetails,
    control_path: &Path,
    trusted_hosts_path: &Path,
    identity_file: Option<&Path>,
) -> Result<server_info::ServerInfo, ConnectionError> {
    let output = run_reused_command(
        details,
        control_path,
        trusted_hosts_path,
        identity_file,
        REMOTE_INFO_COMMAND,
        INFO_TIMEOUT,
    )?;
    if !output.status.success() || output.stdout_truncated {
        return Err(classify_ssh_error(&output, "information"));
    }
    server_info::parse(&output.stdout).map_err(|_| {
        failed(
            "REMOTE_INFO_FAILED",
            "The remote server returned malformed or incomplete information.",
            21,
        )
    })
}

pub fn authenticate(details: &ServerDetails, trust: &TrustStore) -> Result<(), ConnectionError> {
    authenticate_with_identity(details, trust, None)
}

pub fn authenticate_with_identity(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
) -> Result<(), ConnectionError> {
    validate_identity_file(identity_file)?;
    let output = run_bounded(
        "ssh",
        &ssh_args(
            details,
            trust,
            "printf 'OPX_CONNECT_OK\\n'",
            identity_file,
            false,
        ),
        AUTH_TIMEOUT,
    )
    .map_err(|error| {
        if error.code == "SSH_OPERATION_TIMEOUT" {
            failed(
                "AUTHENTICATION_TIMEOUT",
                "SSH authentication timed out and the process was terminated.",
                20,
            )
        } else {
            error
        }
    })?;
    if output.status.success() && output.stdout == b"OPX_CONNECT_OK\n" {
        Ok(())
    } else {
        Err(classify_ssh_error(&output, "authentication"))
    }
}

const AUTHORIZE_KEY_COMMAND: &str = r#"umask 077
alg=${key%% *}
blob=${key#* }
case "$alg" in ssh-*|ecdsa-*|sk-*) ;; *) exit 31 ;; esac
case "$blob" in ''|*[!A-Za-z0-9+/=]*) exit 31 ;; esac
d=$HOME/.ssh
f=$d/authorized_keys
[ ! -L "$d" ] || exit 32
if [ ! -d "$d" ]; then mkdir -m 700 "$d" || exit 33; fi
[ ! -L "$f" ] || exit 32
if [ ! -e "$f" ]; then (umask 077; : > "$f") || exit 33; fi
[ -f "$f" ] || exit 32
lock=$d/.opx-connect-authorized-keys.lock
n=0
while ! mkdir "$lock" 2>/dev/null; do n=$((n+1)); [ "$n" -lt 10 ] || exit 34; sleep 1; done
trap 'status=$?; rmdir "$lock" 2>/dev/null; exit "$status"' EXIT
trap 'exit 35' HUP INT TERM
if awk -v a="$alg" -v k="$blob" '{ for (i=1; i<NF; i++) if ($i==a && $(i+1)==k) { found=1; exit } } END { exit !found }' "$f"; then
  exit 40
else
  printf '%s\n' "$key" >> "$f" || exit 33
  exit 0
fi"#;

pub fn authorize_public_key_with_password(
    details: &ServerDetails,
    trust: &TrustStore,
    public_key_line: &str,
) -> Result<bool, ConnectionError> {
    if !io::stdin().is_terminal() {
        return Err(failed(
            "INTERACTIVE_TERMINAL_REQUIRED",
            "Password-based key authorization requires a terminal so OpenSSH can securely prompt for the server password.",
            2,
        ));
    }
    let Some((algorithm, encoded, _)) = crate::keys::parse_public_key(public_key_line) else {
        return Err(failed(
            "SSH_IDENTITY_INVALID",
            "The selected public key is malformed.",
            29,
        ));
    };
    let key = format!("{algorithm} {encoded}");
    let remote_command = format!("key='{key}'; {AUTHORIZE_KEY_COMMAND}");
    let args = ssh_args(details, trust, &remote_command, None, true);
    eprintln!(
        "Enter your server password only in the native OpenSSH prompt. OPX does not receive or store it."
    );
    let mut child = Command::new("ssh")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|_| {
            failed(
                "SSH_NOT_AVAILABLE",
                "The OpenSSH client could not be started.",
                14,
            )
        })?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < Duration::from_secs(120) => {
                thread::sleep(POLL_INTERVAL)
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(
                    "AUTHENTICATION_TIMEOUT",
                    "Password-based SSH authorization timed out and was terminated.",
                    20,
                ));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(
                    "UNKNOWN_CONNECTION_ERROR",
                    "The SSH authorization process could not be monitored.",
                    13,
                ));
            }
        }
    };
    if status.success() {
        Ok(false)
    } else if status.code() == Some(40) {
        Ok(true)
    } else {
        Err(failed(
            "REMOTE_AUTHORIZATION_FAILED",
            "OpenSSH could not authorize the selected key. Password authentication may be disabled, the password may be incorrect, or the remote account may not permit key installation.",
            30,
        ))
    }
}

pub fn verify_remote_command(
    details: &ServerDetails,
    trust: &TrustStore,
) -> Result<(), ConnectionError> {
    verify_remote_command_with_identity(details, trust, None)
}

pub fn verify_remote_command_with_identity(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
) -> Result<(), ConnectionError> {
    validate_identity_file(identity_file)?;
    let output = run_bounded(
        "ssh",
        &ssh_args(
            details,
            trust,
            "printf 'OPX_REMOTE_COMMAND_OK\\n'",
            identity_file,
            false,
        ),
        INFO_TIMEOUT,
    )
    .map_err(|error| {
        if error.code == "SSH_OPERATION_TIMEOUT" {
            failed(
                "REMOTE_COMMAND_FAILED",
                "The remote verification command timed out and the SSH process was terminated.",
                22,
            )
        } else {
            error
        }
    })?;
    if output.status.success() && output.stdout == b"OPX_REMOTE_COMMAND_OK\n" {
        Ok(())
    } else {
        Err(classify_ssh_error(&output, "command"))
    }
}

fn interactive_ssh_args(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
) -> Vec<String> {
    let mut args = ssh_args(details, trust, "", identity_file, false);
    args.pop();
    args.splice(0..0, ["-tt".into(), "-e".into(), "~".into()]);
    args
}

pub fn interactive_session(
    details: &ServerDetails,
    trust: &TrustStore,
) -> Result<std::process::ExitStatus, ConnectionError> {
    interactive_session_with_identity(details, trust, None)
}

pub fn interactive_session_with_identity(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    interactive_session_with_control(details, trust, identity_file, None)
}

#[cfg(unix)]
pub fn interactive_session_reusing(
    details: &ServerDetails,
    control_path: &Path,
    trusted_hosts_path: &Path,
    identity_file: Option<&Path>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    let mut args = reuse_ssh_args(
        details,
        control_path,
        trusted_hosts_path,
        identity_file,
        None,
    );
    let host = args.pop().unwrap_or_else(|| details.host.clone());
    args.extend(["-tt".into(), "-e".into(), "~".into(), host]);
    run_interactive_ssh_args(&args).map_err(|_| {
        failed(
            "CONNECTION_REUSE_UNAVAILABLE",
            "The managed SSH transport disappeared before the terminal could attach. No direct SSH fallback was attempted; retry or start a fresh SSH session explicitly.",
            27,
        )
    })
}

pub fn interactive_session_with_control(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
    control_path: Option<&Path>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    validate_identity_file(identity_file)?;
    let mut args = interactive_ssh_args(details, trust, identity_file);
    if let Some(control_path) = control_path {
        let host = args.pop().unwrap_or_else(|| details.host.clone());
        args.extend([
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            format!("ControlPath={}", control_path.display()),
            "-S".into(),
            control_path.to_string_lossy().into_owned(),
            host,
        ]);
    }
    run_interactive_ssh_args(&args).map_err(|_| {
        failed(
            "SSH_NOT_AVAILABLE",
            "The OpenSSH client could not be started.",
            14,
        )
    })
}

fn run_interactive_ssh_args(args: &[String]) -> io::Result<std::process::ExitStatus> {
    use std::process::Stdio;
    Command::new("ssh")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
}

pub fn retrieve_info(
    details: &ServerDetails,
    trust: &TrustStore,
) -> Result<server_info::ServerInfo, ConnectionError> {
    retrieve_info_with_identity(details, trust, None)
}

pub fn retrieve_info_with_identity(
    details: &ServerDetails,
    trust: &TrustStore,
    identity_file: Option<&Path>,
) -> Result<server_info::ServerInfo, ConnectionError> {
    validate_identity_file(identity_file)?;
    let output = run_bounded(
        "ssh",
        &ssh_args(details, trust, REMOTE_INFO_COMMAND, identity_file, false),
        INFO_TIMEOUT,
    )
    .map_err(|error| {
        if error.code == "SSH_OPERATION_TIMEOUT" {
            failed(
                "REMOTE_INFO_FAILED",
                "Retrieving server information timed out and the SSH process was terminated.",
                21,
            )
        } else {
            error
        }
    })?;
    if !output.status.success() || output.stdout_truncated {
        return Err(classify_ssh_error(&output, "information"));
    }
    server_info::parse(&output.stdout).map_err(|_| {
        failed(
            "REMOTE_INFO_FAILED",
            "The remote server returned malformed or incomplete information.",
            21,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn host_identity_is_unknown_trusted_or_changed_using_known_hosts() {
        fn key_line(directory: &Path, name: &str) -> String {
            let path = directory.join(name);
            assert!(
                Command::new("ssh-keygen")
                    .args(["-q", "-t", "ed25519", "-N", ""])
                    .arg("-f")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            let public = fs::read_to_string(path.with_extension("pub")).unwrap();
            let fields: Vec<_> = public.split_whitespace().collect();
            format!("[server.example]:2222 {} {}", fields[0], fields[1])
        }

        let directory = tempfile::tempdir().unwrap();
        let known_hosts = directory.path().join("known_hosts");
        let known_path = vec![known_hosts.clone()];
        let details = ServerDetails {
            name: "test".into(),
            host: "server.example".into(),
            username: "root".into(),
            port: 2222,
        };
        let first = key_line(directory.path(), "first");
        let unknown =
            inspect_identity_from(&details, std::slice::from_ref(&first), &known_path).unwrap();
        let HostIdentity::Unknown(key) = unknown else {
            panic!("a missing host entry must require explicit trust");
        };
        let ssh_directory = directory.path();
        fs::write(
            &known_hosts,
            "unrelated.example ssh-ed25519 AAAAunrelated\n",
        )
        .unwrap();
        append_approved_key_at(ssh_directory, &details, &key).unwrap();
        let approved = fs::read_to_string(&known_hosts).unwrap();
        assert!(approved.contains("unrelated.example ssh-ed25519 AAAAunrelated"));
        assert!(approved.contains("[server.example]:2222 ssh-ed25519 "));
        let approved_store = trust_store_from(&details, &key, &known_path).unwrap();
        let pinned = fs::read_to_string(approved_store.path()).unwrap();
        assert!(pinned.contains("[server.example]:2222 ssh-ed25519 "));
        assert!(!pinned.contains("unrelated.example"));
        assert_eq!(pinned.lines().count(), 1);

        let trusted =
            inspect_identity_from(&details, std::slice::from_ref(&first), &known_path).unwrap();
        assert!(matches!(trusted, HostIdentity::Trusted(_)));
        let (_, expected_fingerprint) = fingerprint(&first).unwrap();
        let approved =
            approved_host_key_from(&details, &expected_fingerprint, &known_path).unwrap();
        assert_eq!(approved.fingerprint, expected_fingerprint);
        assert_eq!(
            approved_host_key_from(&details, "SHA256:wrong", &known_path)
                .unwrap_err()
                .code,
            "HOST_KEY_CHANGED"
        );

        let changed = key_line(directory.path(), "changed");
        fs::write(&known_hosts, format!("{first}\n")).unwrap();
        let error = inspect_identity_from(&details, &[changed], &known_path).unwrap_err();
        assert_eq!(error.code, "HOST_KEY_CHANGED");
    }

    #[cfg(unix)]
    #[test]
    fn managed_reuse_arguments_fail_closed_without_a_control_master() {
        let details = ServerDetails {
            name: "test".into(),
            host: "server.example".into(),
            username: "opx-test".into(),
            port: 2222,
        };
        let socket = Path::new("/private/opx/runtime/profile-generation.sock");
        let trusted_hosts = Path::new("/private/opx/trust/known_hosts");
        let args = reuse_ssh_args(
            &details,
            socket,
            trusted_hosts,
            None,
            Some("printf 'fixed'"),
        );
        assert!(args.windows(2).any(|pair| pair == ["-F", "none"]));
        assert!(args.iter().any(|arg| arg == "ControlMaster=no"));
        assert!(args.iter().any(|arg| arg == "ProxyCommand=/usr/bin/false"));
        assert!(args.iter().any(|arg| arg == "ProxyJump=none"));
        assert!(args.iter().any(|arg| arg == "ForwardAgent=no"));
        assert!(args.iter().any(|arg| arg == "ClearAllForwardings=yes"));
        assert!(args.iter().any(|arg| arg == "StrictHostKeyChecking=yes"));
        assert!(args.iter().any(|arg| arg == "GlobalKnownHostsFile=none"));
        assert!(
            args.iter().any(|arg| {
                arg == &format!("UserKnownHostsFile=\"{}\"", trusted_hosts.display())
            })
        );
        assert!(
            args.iter()
                .any(|arg| arg == socket.to_string_lossy().as_ref())
        );
        assert_eq!(args.last().unwrap(), "printf 'fixed'");
        assert!(!args.iter().any(|arg| arg.starts_with("IdentityFile=")));
    }

    #[cfg(unix)]
    #[test]
    fn missing_reuse_master_is_classified_without_misreporting_authentication() {
        assert!(reuse_transport_failure(
            b"kex_exchange_identification: Connection closed by remote host\nConnection closed by UNKNOWN port 65535"
        ));
        assert!(reuse_transport_failure(
            b"Connection closed by UNKNOWN port 65535"
        ));
        assert!(reuse_transport_failure(
            b"Control socket connect(/tmp/profile-generation.sock): Connection refused"
        ));
        assert!(!reuse_transport_failure(b"Permission denied (publickey)"));
    }

    #[cfg(unix)]
    #[test]
    fn timed_out_openssh_child_is_killed_and_reaped() {
        let start = Instant::now();
        let error =
            run_bounded("/bin/sleep", &["5".into()], Duration::from_millis(80)).unwrap_err();
        assert_eq!(error.code, "SSH_OPERATION_TIMEOUT");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn missing_openssh_program_is_classified() {
        let error = run_bounded(
            "opx-connect-missing-ssh-test",
            &[],
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert_eq!(error.code, "SSH_NOT_AVAILABLE");
    }

    #[cfg(unix)]
    #[test]
    fn ssh_error_classification_is_stage_aware_and_does_not_echo_diagnostics() {
        let status = Command::new("/usr/bin/false").status().unwrap();
        let authentication = ProcessOutput {
            status,
            stdout: vec![],
            stderr: b"Permission denied (publickey)".to_vec(),
            stdout_truncated: false,
        };
        let error = classify_ssh_error(&authentication, "authentication");
        assert_eq!(error.code, "AUTHENTICATION_FAILED");
        assert!(!error.message.contains("Permission denied"));

        let timeout = ProcessOutput {
            status: authentication.status,
            stdout: vec![],
            stderr: b"Connection timed out".to_vec(),
            stdout_truncated: false,
        };
        assert_eq!(
            classify_ssh_error(&timeout, "authentication").code,
            "AUTHENTICATION_TIMEOUT"
        );
        assert_eq!(
            classify_ssh_error(&timeout, "information").code,
            "REMOTE_INFO_FAILED"
        );

        let unclassified = ProcessOutput {
            status: authentication.status,
            stdout: vec![],
            stderr: b"Connection closed by remote host".to_vec(),
            stdout_truncated: false,
        };
        assert_eq!(
            classify_ssh_error(&unclassified, "authentication").code,
            "UNKNOWN_CONNECTION_ERROR"
        );
    }

    #[test]
    fn remote_command_is_fixed_read_only_and_bounded() {
        assert!(REMOTE_INFO_COMMAND.contains("df -Pk /"));
        assert!(REMOTE_INFO_COMMAND.contains("/proc/meminfo"));
        assert!(!REMOTE_INFO_COMMAND.contains("sudo"));
        assert_eq!(
            MANAGED_READY_COMMAND,
            "printf 'OPX_CONNECT_READY\\n'; exec cat >/dev/null"
        );
    }

    #[test]
    fn trust_store_pins_only_the_selected_rsa_host_key_and_allows_rsa_sha2() {
        let details = ServerDetails {
            name: "x".into(),
            host: "example.test".into(),
            username: "root".into(),
            port: 22,
        };
        let key = HostKey {
            key_type: "RSA".into(),
            fingerprint: "SHA256:test".into(),
            key_line: "example.test ssh-rsa AQID".into(),
        };
        let trust = trust_store_from(&details, &key, &[]).unwrap();
        assert_eq!(
            fs::read_to_string(trust.path()).unwrap(),
            "example.test ssh-rsa AQID\n"
        );
        let mut args = ssh_args(&details, &trust, "fixed", None, false);
        args.pop();
        args.pop();
        args.push("-G".into());
        args.push(details.host.clone());
        let output = Command::new("ssh").args(args).output().unwrap();
        assert!(output.status.success());
        let effective = String::from_utf8_lossy(&output.stdout);
        let algorithms = effective
            .lines()
            .find_map(|line| line.strip_prefix("hostkeyalgorithms "))
            .expect("OpenSSH should report effective host-key algorithms");
        assert!(algorithms.contains("rsa-sha2-512"));
        assert!(algorithms.contains("rsa-sha2-256"));
    }

    #[test]
    fn ssh_arguments_neutralize_config_forwarding_and_password_prompts() {
        let details = ServerDetails {
            name: "x".into(),
            host: "example.test".into(),
            username: "root".into(),
            port: 22,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("known hosts");
        fs::write(&path, "").unwrap();
        let trust = TrustStore {
            _directory: directory,
            path,
        };
        let args = ssh_args(&details, &trust, "fixed", None, false);
        assert!(args.windows(2).any(|pair| pair == ["-F", "none"]));
        assert!(args.iter().any(|arg| arg == "ForwardAgent=no"));
        assert!(args.iter().any(|arg| arg == "PasswordAuthentication=no"));
        assert!(args.iter().any(|arg| arg.contains("known hosts")));
        assert_eq!(
            quote_config_value(Path::new("/tmp/100%/known hosts")),
            "UserKnownHostsFile=\"/tmp/100%%/known hosts\""
        );
        assert_eq!(args.last().map(String::as_str), Some("fixed"));
    }

    #[test]
    fn explicit_identity_disables_unrelated_agent_identities_and_keeps_path_as_one_argument() {
        let details = ServerDetails {
            name: "x".into(),
            host: "example.test".into(),
            username: "root".into(),
            port: 22,
        };
        let directory = tempfile::tempdir().unwrap();
        let trust_path = directory.path().join("known_hosts");
        fs::write(&trust_path, "example.test ssh-ed25519 AQID\\n").unwrap();
        let trust = TrustStore {
            _directory: directory,
            path: trust_path,
        };
        let identity = Path::new("/tmp/key with spaces.pub");
        let args = ssh_args(&details, &trust, "fixed", Some(identity), false);
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-i", "/tmp/key with spaces.pub"])
        );
        assert!(args.iter().any(|arg| arg == "IdentitiesOnly=yes"));
        assert!(args.iter().any(|arg| arg == "IdentityFile=none"));
        assert!(!args.iter().any(|arg| arg.contains("IdentityAgent=none")));
    }

    #[test]
    fn manual_authorization_command_is_limited_to_validated_public_material() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join(".ssh")).unwrap();
        let identity =
            crate::keys::generate_in(&home.path().join(".ssh").join("opx"), false).unwrap();
        let command = crate::keys::manual_install_command(&format!(
            "{} injected;touch /tmp/pwn",
            identity.public_key_line
        ))
        .unwrap();
        let canonical = crate::keys::canonical_public_key(&identity.public_key_line).unwrap();
        assert!(command.contains(&format!("key='{}'", canonical)));
        assert!(command.contains("authorized_keys"));
        assert!(command.contains("opx-connect-authorized-keys.lock"));
        assert!(!command.contains("touch"));
        assert!(!command.contains("private"));
        assert!(crate::keys::manual_install_command("ssh-ed25519 AAAA;rm -rf /").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn automatic_authorization_script_preserves_keys_and_reports_existing_material() {
        let home = tempfile::tempdir().unwrap();
        let key_directory = home.path().join("keys");
        fs::create_dir(&key_directory).unwrap();
        let selected = crate::keys::generate_in(&key_directory, false).unwrap();
        let restricted = crate::keys::generate_in(&key_directory, false).unwrap();
        let ssh_directory = home.path().join(".ssh");
        fs::create_dir(&ssh_directory).unwrap();
        let existing = format!("from=\"10.0.0.0/8\" {}", restricted.public_key_line);
        let authorized = ssh_directory.join("authorized_keys");
        fs::write(&authorized, format!("{existing}\n")).unwrap();
        let (algorithm, encoded, _) =
            crate::keys::parse_public_key(&selected.public_key_line).unwrap();
        let command = format!("key='{algorithm} {encoded}'; {AUTHORIZE_KEY_COMMAND}");
        let run = || {
            Command::new("sh")
                .arg("-c")
                .arg(&command)
                .env("HOME", home.path())
                .status()
                .unwrap()
        };

        assert_eq!(run().code(), Some(0));
        assert_eq!(run().code(), Some(40));
        let result = fs::read_to_string(authorized).unwrap();
        assert_eq!(result.lines().count(), 2);
        assert_eq!(result.lines().next(), Some(existing.as_str()));
    }

    #[test]
    fn interactive_ssh_uses_inherited_tty_and_explicit_escape_sequence() {
        let details = ServerDetails {
            name: "Lab".into(),
            host: "example.test".into(),
            username: "root".into(),
            port: 22,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("known_hosts");
        fs::write(&path, "example.test ssh-ed25519 AQID\n").unwrap();
        let trust = TrustStore {
            _directory: directory,
            path,
        };

        let args = interactive_ssh_args(&details, &trust, None);
        assert!(args.windows(2).any(|pair| pair == ["-tt", "-e"]));
        assert!(args.windows(2).any(|pair| pair == ["-e", "~"]));
        assert_eq!(args.last().map(String::as_str), Some("example.test"));
        assert!(!args.iter().any(|arg| arg.contains("OPX_CONNECT_OK")));
    }
}
