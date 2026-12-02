use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const STDOUT_LIMIT: usize = 24 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;
const PREFERENCES_LIMIT: u64 = 64 * 1024;
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(5);
const REQUIRED_OPERATIONS: [&str; 6] = ["list", "stat", "read", "upload", "download", "mkdir"];

#[derive(Clone, Debug, Serialize)]
pub struct OpxError {
    pub code: String,
    pub message: String,
}

impl OpxError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for OpxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for OpxError {}

#[derive(Clone, Debug, Serialize)]
pub struct OpxInfo {
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub file_api_available: bool,
    pub file_api_version: Option<u64>,
    pub file_operations: Vec<String>,
    pub message: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct Preferences {
    #[serde(default)]
    opx_connect_path: Option<PathBuf>,
}

#[derive(Debug)]
struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exceeded_limit: bool,
}

fn read_bounded<R: Read>(mut reader: R, max: usize, exceeded: Arc<AtomicBool>) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let remaining = max.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..count.min(remaining)]);
                if count > remaining {
                    exceeded.store(true, Ordering::Relaxed);
                }
            }
        }
    }
    kept
}

fn run_process(binary: &Path, args: &[OsString]) -> Result<ProcessOutput, OpxError> {
    run_process_inner(binary, args, None)
}

fn run_process_timeout(
    binary: &Path,
    args: &[OsString],
    timeout: Duration,
) -> Result<ProcessOutput, OpxError> {
    run_process_inner(binary, args, Some(timeout))
}

fn run_process_inner(
    binary: &Path,
    args: &[OsString],
    timeout: Option<Duration>,
) -> Result<ProcessOutput, OpxError> {
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| OpxError::new("OPX_CONNECT_UNAVAILABLE", "OPX Connect could not be started. Check that the selected executable still exists and is executable."))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        OpxError::new("OPX_PROCESS_ERROR", "Could not capture OPX Connect output.")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "Could not capture OPX Connect diagnostics.",
        )
    })?;
    let exceeded = Arc::new(AtomicBool::new(false));
    let stdout_exceeded = Arc::clone(&exceeded);
    let stderr_exceeded = Arc::clone(&exceeded);
    let stdout_thread = thread::spawn(move || read_bounded(stdout, STDOUT_LIMIT, stdout_exceeded));
    let stderr_thread = thread::spawn(move || read_bounded(stderr, STDERR_LIMIT, stderr_exceeded));
    let deadline = timeout.map(|duration| Instant::now() + duration);
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|_| {
            OpxError::new(
                "OPX_PROCESS_ERROR",
                "Could not wait for OPX Connect to finish.",
            )
        })? {
            break status;
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            timed_out = true;
            let _ = child.kill();
            break child.wait().map_err(|_| {
                OpxError::new(
                    "OPX_PROCESS_ERROR",
                    "Could not stop an unresponsive OPX Connect validation process.",
                )
            })?;
        }
        if deadline.is_some() {
            thread::sleep(Duration::from_millis(20));
        } else {
            break child.wait().map_err(|_| {
                OpxError::new(
                    "OPX_PROCESS_ERROR",
                    "Could not wait for OPX Connect to finish.",
                )
            })?;
        }
    };
    let stdout = stdout_thread.join().map_err(|_| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "OPX Connect output reader stopped unexpectedly.",
        )
    })?;
    let stderr = stderr_thread.join().map_err(|_| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "OPX Connect diagnostics reader stopped unexpectedly.",
        )
    })?;
    if timed_out {
        return Err(OpxError::new(
            "OPX_CONNECT_TIMEOUT",
            "OPX Connect did not respond during executable validation.",
        ));
    }
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
        exceeded_limit: exceeded.load(Ordering::Relaxed),
    })
}

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn run_json(binary: &Path, command: &str, values: &[String]) -> Result<Value, OpxError> {
    run_json_inner(binary, command, values, None)
}

fn run_json_timeout(
    binary: &Path,
    command: &str,
    values: &[String],
    timeout: Duration,
) -> Result<Value, OpxError> {
    run_json_inner(binary, command, values, Some(timeout))
}

fn run_json_inner(
    binary: &Path,
    command: &str,
    values: &[String],
    timeout: Option<Duration>,
) -> Result<Value, OpxError> {
    let arguments: Vec<_> = values.iter().map(OsString::from).collect();
    let result = match timeout {
        Some(timeout) => run_process_timeout(binary, &arguments, timeout)?,
        None => run_process(binary, &arguments)?,
    };
    if result.exceeded_limit {
        return Err(OpxError::new(
            "OPX_RESPONSE_TOO_LARGE",
            "OPX Connect returned more output than OPX Files accepts.",
        ));
    }
    let response: Value = serde_json::from_slice(&result.stdout).map_err(|_| {
        OpxError::new(
            "OPX_INVALID_RESPONSE",
            "OPX Connect returned an invalid JSON response.",
        )
    })?;
    if response.get("schema_version").and_then(Value::as_u64) != Some(1)
        || response.get("command").and_then(Value::as_str) != Some(command)
    {
        return Err(OpxError::new(
            "OPX_INCOMPATIBLE",
            "This OPX Connect response does not match the supported version-1 CLI contract.",
        ));
    }
    if response.get("ok").and_then(Value::as_bool) != Some(true) || !result.status.success() {
        let error = response.get("error");
        return Err(OpxError::new(
            error
                .and_then(|v| v.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("OPX_OPERATION_FAILED"),
            error
                .and_then(|v| v.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("OPX Connect operation failed."),
        ));
    }
    response.get("data").cloned().ok_or_else(|| {
        OpxError::new(
            "OPX_INVALID_RESPONSE",
            "OPX Connect omitted the response data.",
        )
    })
}

fn run_plain(binary: &Path, values: &[&str]) -> Result<(), OpxError> {
    let result = run_process(binary, &args(values))?;
    if result.exceeded_limit {
        return Err(OpxError::new(
            "OPX_RESPONSE_TOO_LARGE",
            "OPX Connect returned more output than expected.",
        ));
    }
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let message = stderr
            .lines()
            .last()
            .unwrap_or("OPX Connect operation failed.")
            .trim();
        return Err(OpxError::new(
            "OPX_OPERATION_FAILED",
            if message.is_empty() {
                "OPX Connect operation failed."
            } else {
                message
            },
        ));
    }
    Ok(())
}

fn preferences_path(config_dir: &Path) -> PathBuf {
    config_dir.join("preferences.json")
}

fn load_preferences(config_dir: &Path) -> Preferences {
    let path = preferences_path(config_dir);
    let Ok(metadata) = fs::metadata(&path) else {
        return Preferences::default();
    };
    if metadata.len() > PREFERENCES_LIMIT {
        return Preferences::default();
    }
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_preferences(config_dir: &Path, preferences: &Preferences) -> Result<(), OpxError> {
    fs::create_dir_all(config_dir).map_err(|_| {
        OpxError::new(
            "PREFERENCES_IO",
            "Could not create the OPX Files settings directory.",
        )
    })?;
    let path = preferences_path(config_dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = config_dir.join(format!(".preferences-{}-{stamp}.tmp", std::process::id()));
    let bytes = serde_json::to_vec(preferences)
        .map_err(|_| OpxError::new("PREFERENCES_IO", "Could not encode OPX Files settings."))?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| OpxError::new("PREFERENCES_IO", "Could not write OPX Files settings."))?;
    use std::io::Write;
    if file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .is_err()
    {
        let _ = fs::remove_file(&temporary);
        return Err(OpxError::new(
            "PREFERENCES_IO",
            "Could not save OPX Files settings.",
        ));
    }
    fs::rename(&temporary, &path).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        OpxError::new("PREFERENCES_IO", "Could not finalize OPX Files settings.")
    })
}

fn supported_info(path: &Path) -> Result<(String, u64, Vec<String>), OpxError> {
    let resolved = path.canonicalize().map_err(|_| {
        OpxError::new(
            "OPX_CONNECT_UNAVAILABLE",
            "The selected OPX Connect executable could not be found.",
        )
    })?;
    let metadata = fs::metadata(&resolved).map_err(|_| {
        OpxError::new(
            "OPX_CONNECT_UNAVAILABLE",
            "The selected OPX Connect executable could not be inspected.",
        )
    })?;
    if !metadata.is_file() || metadata.permissions().readonly() {
        return Err(OpxError::new(
            "OPX_CONNECT_INVALID",
            "Select an executable OPX Connect application file.",
        ));
    }
    #[cfg(unix)]
    if metadata.mode() & 0o111 == 0 {
        return Err(OpxError::new(
            "OPX_CONNECT_INVALID",
            "The selected OPX Connect file is not executable.",
        ));
    }
    let version_output = run_process_timeout(&resolved, &args(&["--version"]), VALIDATION_TIMEOUT)?;
    if !version_output.status.success() || version_output.exceeded_limit {
        return Err(OpxError::new(
            "OPX_CONNECT_INVALID",
            "The selected executable did not identify itself as OPX Connect.",
        ));
    }
    let version_text = String::from_utf8_lossy(&version_output.stdout)
        .trim()
        .to_owned();
    let version = version_text
        .strip_prefix("opx-connect ")
        .ok_or_else(|| {
            OpxError::new(
                "OPX_CONNECT_INVALID",
                "The selected executable is not OPX Connect.",
            )
        })?
        .to_owned();

    let capability = run_json_timeout(
        &resolved,
        "capabilities",
        &["capabilities".into(), "--json".into()],
        VALIDATION_TIMEOUT,
    )?;
    let file_access = capability.get("file_access").ok_or_else(|| {
        OpxError::new(
            "OPX_FILE_API_UNAVAILABLE",
            "This OPX Connect version does not expose the file-access API.",
        )
    })?;
    let operations = file_access
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            OpxError::new(
                "OPX_FILE_API_UNAVAILABLE",
                "OPX Connect returned incomplete file-access capabilities.",
            )
        })?;
    let supported = file_access.get("available").and_then(Value::as_bool) == Some(true)
        && file_access.get("api_version").and_then(Value::as_u64) == Some(1)
        && REQUIRED_OPERATIONS.iter().all(|required| {
            operations
                .iter()
                .any(|item| item.as_str() == Some(required))
        });
    if !supported {
        return Err(OpxError::new(
            "OPX_FILE_API_UNAVAILABLE",
            "OPX Connect must support SFTP file-access API version 1 with list, stat, read, upload, download and mkdir.",
        ));
    }
    let supported_operations = operations
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    Ok((version, 1, supported_operations))
}

fn automatic_candidate_is_trusted(path: &Path) -> bool {
    if std::env::temp_dir()
        .canonicalize()
        .is_ok_and(|temporary| path.starts_with(temporary))
    {
        return false;
    }
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file()
        || metadata.uid() != libc_geteuid()
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o111 == 0
    {
        return false;
    }
    let mut parent = path.parent();
    while let Some(directory) = parent {
        let Ok(metadata) = fs::metadata(directory) else {
            return false;
        };
        if !metadata.is_dir() || metadata.mode() & 0o022 != 0 {
            return false;
        }
        parent = directory.parent();
    }
    true
}

#[cfg(unix)]
fn libc_geteuid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

fn candidates(config_dir: &Path) -> Vec<(PathBuf, bool)> {
    let mut result = Vec::new();
    if let Some(saved) = load_preferences(config_dir).opx_connect_path {
        result.push((saved, true));
    }
    if let Some(home) = std::env::var_os("HOME") {
        result.push((PathBuf::from(home).join(".opx/bin/opx-connect"), false));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            result.push((directory.join("opx-connect"), false));
        }
    }
    result
}

pub fn discover(config_dir: &Path) -> OpxInfo {
    for (candidate, previously_selected) in candidates(config_dir) {
        let path = match candidate.canonicalize() {
            Ok(path) => path,
            Err(_) => continue,
        };
        if !previously_selected && !automatic_candidate_is_trusted(&path) {
            continue;
        }
        if let Ok((version, api_version, file_operations)) = supported_info(&path) {
            return OpxInfo {
                available: true,
                path: Some(path.to_string_lossy().into_owned()),
                version: Some(version),
                file_api_available: true,
                file_api_version: Some(api_version),
                file_operations,
                message: None,
            };
        }
    }
    OpxInfo {
        available: false,
        path: None,
        version: None,
        file_api_available: false,
        file_api_version: None,
        file_operations: Vec::new(),
        message: Some(
            "Install OPX Connect or select your existing installation to continue.".into(),
        ),
    }
}

pub fn validate_and_store(config_dir: &Path, path: PathBuf) -> Result<OpxInfo, OpxError> {
    let (version, api_version, file_operations) = supported_info(&path)?;
    let path = path.canonicalize().map_err(|_| {
        OpxError::new(
            "OPX_CONNECT_INVALID",
            "The selected OPX Connect executable could not be resolved.",
        )
    })?;
    let preferences = Preferences {
        opx_connect_path: Some(path.clone()),
    };
    save_preferences(config_dir, &preferences)?;
    Ok(OpxInfo {
        available: true,
        path: Some(path.to_string_lossy().into_owned()),
        version: Some(version),
        file_api_available: true,
        file_api_version: Some(api_version),
        file_operations,
        message: None,
    })
}

pub fn current_binary(config_dir: &Path) -> Result<PathBuf, OpxError> {
    let info = discover(config_dir);
    info.path.map(PathBuf::from).ok_or_else(|| {
        OpxError::new(
            "OPX_CONNECT_REQUIRED",
            "OPX Connect is required. Install it or select its executable in Settings.",
        )
    })
}

pub fn json_command(
    binary: &Path,
    command: &str,
    arguments: Vec<String>,
) -> Result<Value, OpxError> {
    run_json(binary, command, &arguments)
}

pub fn parse_data<T: DeserializeOwned>(data: Value) -> Result<T, OpxError> {
    serde_json::from_value(data).map_err(|_| {
        OpxError::new(
            "OPX_INVALID_RESPONSE",
            "OPX Connect returned data that did not match the documented file API.",
        )
    })
}

pub fn plain_command(binary: &Path, arguments: &[&str]) -> Result<(), OpxError> {
    run_plain(binary, arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    fn fixture(script: &str) -> (PathBuf, PathBuf) {
        let directory = std::env::temp_dir().join(format!(
            "opx-files-backend-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory).unwrap();
        let executable = directory.join("opx-connect");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        (directory, executable)
    }

    #[test]
    fn validates_selected_executable_and_file_api_capabilities() {
        let script = r##"#!/bin/sh
case "$1" in
  --version) printf 'opx-connect 0.1.0\n' ;;
  capabilities) printf '%s\n' '{"schema_version":1,"command":"capabilities","ok":true,"data":{"file_access":{"available":true,"protocol":"sftp","api_version":1,"operations":["list","stat","read","upload","download","mkdir","delete","rename"],"managed_reuse":false,"transfer_progress":false}},"error":null}' ;;
  *) exit 64 ;;
esac
"##;
        let (directory, executable) = fixture(script);
        let settings = directory.join("app-config");
        let info = validate_and_store(&settings, executable.clone()).unwrap();
        assert!(info.available);
        assert_eq!(info.version.as_deref(), Some("0.1.0"));
        assert_eq!(info.file_api_version, Some(1));
        assert!(info.file_operations.contains(&"delete".to_owned()));
        assert!(info.file_operations.contains(&"rename".to_owned()));
        assert_eq!(
            current_binary(&settings).unwrap(),
            executable.canonicalize().unwrap()
        );
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn preserves_structured_cli_error_codes() {
        let script = r##"#!/bin/sh
printf '%s\n' '{"schema_version":1,"command":"files list","ok":false,"data":null,"error":{"code":"REMOTE_PERMISSION_DENIED","message":"Access denied."}}'
exit 32
"##;
        let (directory, executable) = fixture(script);
        let error = json_command(
            &executable,
            "files list",
            vec![
                "files".into(),
                "list".into(),
                "id".into(),
                "/".into(),
                "--json".into(),
            ],
        )
        .unwrap_err();
        assert_eq!(error.code, "REMOTE_PERMISSION_DENIED");
        assert_eq!(error.message, "Access denied.");
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn rejects_malformed_api_payloads() {
        #[derive(Debug, Deserialize)]
        struct RequiredName {
            name: String,
        }
        let valid: RequiredName = parse_data(serde_json::json!({"name":"Documents"})).unwrap();
        assert_eq!(valid.name, "Documents");
        let invalid = parse_data::<RequiredName>(serde_json::json!({"path":"/tmp"})).unwrap_err();
        assert_eq!(invalid.code, "OPX_INVALID_RESPONSE");
    }

    #[test]
    fn automatic_search_rejects_temporary_executables() {
        let (directory, executable) = fixture("#!/bin/sh\nexit 0\n");
        let resolved = executable.canonicalize().unwrap();
        assert!(!automatic_candidate_is_trusted(&resolved));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn executable_validation_is_time_bounded() {
        let (directory, executable) = fixture("#!/bin/sh\nexec sleep 5\n");
        let error = run_process_timeout(&executable, &[], Duration::from_millis(50)).unwrap_err();
        assert_eq!(error.code, "OPX_CONNECT_TIMEOUT");
        let _ = fs::remove_dir_all(directory);
    }
}
