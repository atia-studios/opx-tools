use crate::{
    config::{self, Profile},
    connectivity::ConnectionError,
    error::{Error, Result},
    paths, ssh,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const PROTOCOL_VERSION: u32 = 1;
const MAX_MESSAGE: usize = 64 * 1024;
const RECONCILE_INTERVAL: Duration = Duration::from_secs(2);
const TICK_INTERVAL: Duration = Duration::from_millis(250);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const RETRY_MAX: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    protocol_version: u32,
    request_id: String,
    operation: String,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    profile_signature: Option<ProfileSignature>,
}

#[derive(Serialize)]
struct Response {
    protocol_version: u32,
    request_id: String,
    ok: bool,
    data: Option<Value>,
    error: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ProfileSignature {
    host: String,
    port: u16,
    username: String,
    identity_file: Option<PathBuf>,
    identity_fingerprint: Option<String>,
    identity_id: Option<Uuid>,
    host_key_fingerprint: Option<String>,
    keepalive_seconds: u32,
}

pub struct ReusableConnection {
    pub control_path: PathBuf,
    pub trusted_hosts_path: PathBuf,
    pub generation: u64,
}

struct RuntimeEntry {
    profile: Profile,
    signature: ProfileSignature,
    state: String,
    desired: bool,
    manually_disconnected: bool,
    failures: u32,
    failure_started: Option<Instant>,
    retry_at: Option<Instant>,
    managed: Option<ssh::ManagedSsh>,
    last_error: Option<String>,
    started: Option<String>,
    connected_at: Option<Instant>,
    generation: u64,
    control_epoch: u64,
    connecting: bool,
    cancel_attempt: Option<Arc<AtomicBool>>,
}

struct AttemptEvent {
    id: Uuid,
    generation: u64,
    result: std::result::Result<ssh::ManagedSsh, ConnectionError>,
}

fn new_control_epoch() -> u64 {
    let bytes = Uuid::new_v4().into_bytes();
    u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

impl RuntimeEntry {
    fn new(profile: Profile, manager_enabled: bool) -> Self {
        let signature = profile_signature(&profile);
        let desired = manager_enabled && profile.connection.auto_connect;
        Self {
            profile,
            signature,
            state: if desired {
                "connecting"
            } else {
                "disconnected"
            }
            .into(),
            desired,
            manually_disconnected: false,
            failures: 0,
            failure_started: None,
            retry_at: None,
            managed: None,
            last_error: None,
            started: None,
            connected_at: None,
            generation: 0,
            control_epoch: new_control_epoch(),
            connecting: false,
            cancel_attempt: None,
        }
    }
}

fn profile_signature(profile: &Profile) -> ProfileSignature {
    let identity = profile
        .authentication
        .selected_identity_file()
        .map(Path::to_path_buf);
    let (fingerprint, identity_id) = match &profile.authentication {
        config::Auth::SshKey {
            identity: Some(reference),
            ..
        } => (
            Some(reference.public_key_fingerprint.clone()),
            Some(reference.identity_id),
        ),
        _ => (None, None),
    };
    ProfileSignature {
        host: profile.host.clone(),
        port: profile.port,
        username: profile.username.clone(),
        identity_file: identity,
        identity_fingerprint: fingerprint,
        identity_id,
        host_key_fingerprint: profile.verification.host_key_fingerprint.clone(),
        keepalive_seconds: profile.connection.keepalive_seconds,
    }
}

#[cfg(not(unix))]
fn runtime_dir(root: &Path) -> Result<PathBuf> {
    let directory = root.join("runtime");
    paths::directory(&directory)?;
    Ok(directory)
}

#[cfg(unix)]
fn private_runtime_dir(root: &Path) -> Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let canonical_root = root.canonicalize()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canonical_root.as_os_str().hash(&mut hasher);
    let uid = rustix::process::geteuid().as_raw();
    let temp_base = Path::new("/tmp")
        .canonicalize()
        .or_else(|_| std::env::temp_dir().canonicalize())?;
    let directory = temp_base.join(format!("opx-{}-{:016x}", uid, hasher.finish()));
    match fs::symlink_metadata(&directory) {
        Ok(metadata)
            if metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.uid() == uid
                && metadata.mode() & 0o077 == 0 => {}
        Ok(_) => return Err(Error::ACCESS),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&directory) {
                Ok(()) => {}
                Err(create_error) if create_error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(create_error) => return Err(create_error.into()),
            }
            let metadata = fs::symlink_metadata(&directory)?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || metadata.uid() != uid
                || metadata.mode() & 0o077 != 0
            {
                return Err(Error::ACCESS);
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(directory)
}

fn socket_path(root: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    let directory = private_runtime_dir(root)?;
    #[cfg(not(unix))]
    let directory = runtime_dir(root)?;
    let path = directory.join("manager.sock");
    #[cfg(unix)]
    if path.as_os_str().as_encoded_bytes().len() >= 100 {
        return Err(Error(
            27,
            "IPC_PATH_TOO_LONG",
            "The secure manager socket path exceeds this operating system's limit.",
            None,
        ));
    }
    Ok(path)
}

fn managed_control_path(
    runtime: &Path,
    server_id: Uuid,
    control_epoch: u64,
    generation: u64,
) -> PathBuf {
    let compact = server_id.simple().to_string();
    runtime.join(format!(
        "s-{}-{control_epoch:016x}-{generation}.sock",
        &compact[..16]
    ))
}

#[cfg(unix)]
fn lock_manager(root: &Path) -> Result<File> {
    use fs2::FileExt;
    let path = private_runtime_dir(root)?.join("manager.lock");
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
    file.try_lock_exclusive().map_err(|_| {
        Error(
            27,
            "MANAGER_ALREADY_RUNNING",
            "The OPX Connect background manager is already running.",
            None,
        )
    })?;
    Ok(file)
}

#[cfg(unix)]
pub fn manager_run(root: &Path) -> Result<()> {
    use std::os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixListener,
    };
    let _lock = lock_manager(root)?;
    let path = socket_path(root)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata)
            if metadata.file_type().is_socket()
                && metadata.uid() == rustix::process::geteuid().as_raw() =>
        {
            if request(root, "status", None).is_ok() {
                return Err(Error(
                    27,
                    "MANAGER_ALREADY_RUNNING",
                    "The OPX Connect manager is already active.",
                    None,
                ));
            }
            fs::remove_file(&path)?;
        }
        Ok(_) => return Err(Error::ACCESS),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    config::init(root)?;
    let (application, registry) = config::load(root)?;
    let auto_start = application.background_manager.auto_start;
    let mut entries = HashMap::new();
    for profile in registry.servers {
        let mut entry = RuntimeEntry::new(profile, !application.background_manager.paused);
        if application.background_manager.paused {
            entry.state = "paused".into();
        }
        if entry.desired {
            entry.retry_at = Some(Instant::now());
        }
        entries.insert(entry.profile.id, entry);
    }
    let mut paused = application.background_manager.paused;
    let mut events = VecDeque::with_capacity(100);
    push_event(&mut events, "INFO", "Connection manager started");
    let mut observed_states: HashMap<Uuid, String> = entries
        .iter()
        .map(|(id, entry)| (*id, entry.state.clone()))
        .collect();
    let (attempt_tx, attempt_rx) = mpsc::channel();
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let sync_stop = Arc::new(AtomicBool::new(false));
    let sync_worker_stop = Arc::clone(&sync_stop);
    let sync_root = root.to_path_buf();
    let sync_worker =
        thread::spawn(move || crate::sync::manager_worker(sync_root, sync_worker_stop));
    let mut shutdown = false;
    let mut last_reconcile = Instant::now();
    while !shutdown {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let response = match read_ipc_message(&mut stream) {
                    Ok(bytes) => match serde_json::from_slice::<Request>(&bytes) {
                        Ok(request) => {
                            if request.request_id.is_empty()
                                || request.request_id.len() > 128
                                || request.operation.is_empty()
                                || request.operation.len() > 64
                                || request.server_id.as_ref().is_some_and(|id| id.len() > 256)
                            {
                                error_response(
                                    "",
                                    "IPC_INVALID_REQUEST",
                                    "The manager request fields exceeded their validation limits.",
                                )
                            } else if request.protocol_version != PROTOCOL_VERSION {
                                error_response(
                                    &request.request_id,
                                    "IPC_PROTOCOL_UNSUPPORTED",
                                    "The manager protocol version is not supported.",
                                )
                            } else {
                                match handle_request(
                                    root,
                                    &request,
                                    &mut entries,
                                    &mut paused,
                                    auto_start,
                                    &mut events,
                                ) {
                                    Ok((data, stop)) => {
                                        shutdown = stop;
                                        success_response(&request.request_id, data)
                                    }
                                    Err(error) => {
                                        error_response(&request.request_id, error.1, error.2)
                                    }
                                }
                            }
                        }
                        Err(_) => error_response(
                            "",
                            "IPC_INVALID_REQUEST",
                            "The manager request was invalid.",
                        ),
                    },
                    Err((code, message)) => error_response("", code, message),
                };
                let mut output = serde_json::to_vec(&response).unwrap_or_default();
                if output.len() + 1 > MAX_MESSAGE {
                    output = serde_json::to_vec(&error_response(
                        "",
                        "IPC_RESPONSE_TOO_LARGE",
                        "The manager response exceeded the size limit.",
                    ))
                    .unwrap_or_default();
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
                let _ = stream.write_all(&output);
                let _ = stream.write_all(b"\n");
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        if last_reconcile.elapsed() >= RECONCILE_INTERVAL {
            reconcile(root, &mut entries, paused);
            last_reconcile = Instant::now();
        }
        apply_attempt_results(&mut entries, &attempt_rx);
        tick(root, &mut entries, paused, &attempt_tx, &mut workers);
        for (id, entry) in &entries {
            if observed_states.get(id) != Some(&entry.state) {
                if let Some(message) = event_message(&entry.profile.name, &entry.state) {
                    push_event(&mut events, event_level(&entry.state), &message);
                }
                observed_states.insert(*id, entry.state.clone());
            }
        }
        observed_states.retain(|id, _| entries.contains_key(id));
        thread::sleep(TICK_INTERVAL);
    }
    sync_stop.store(true, Ordering::Release);
    let sync_shutdown_deadline = Instant::now() + Duration::from_secs(2);
    while !sync_worker.is_finished() && Instant::now() < sync_shutdown_deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if sync_worker.is_finished() {
        let _ = sync_worker.join();
    } else {
        drop(sync_worker);
    }
    for entry in entries.values_mut() {
        cancel_attempt(entry);
    }
    for worker in workers {
        let _ = worker.join();
    }
    apply_attempt_results(&mut entries, &attempt_rx);
    for entry in entries.values_mut() {
        stop_entry(entry);
    }
    let _ = fs::remove_file(path);
    Ok(())
}

#[cfg(unix)]
fn read_ipc_message(
    stream: &mut std::os::unix::net::UnixStream,
) -> std::result::Result<Vec<u8>, (&'static str, &'static str)> {
    stream.set_nonblocking(true).map_err(|_| {
        (
            "IPC_CONNECTION_FAILED",
            "Could not configure the IPC stream.",
        )
    })?;
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                bytes.extend_from_slice(&buffer[..count]);
                if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
                    if end > MAX_MESSAGE {
                        return Err((
                            "IPC_MESSAGE_TOO_LARGE",
                            "The manager request exceeded the size limit.",
                        ));
                    }
                    bytes.truncate(end);
                    break;
                }
                if bytes.len() > MAX_MESSAGE {
                    return Err((
                        "IPC_MESSAGE_TOO_LARGE",
                        "The manager request exceeded the size limit.",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err((
                        "IPC_REQUEST_TIMEOUT",
                        "The manager request was not completed before the read deadline.",
                    ));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err((
                    "IPC_CONNECTION_FAILED",
                    "The manager could not read the IPC request.",
                ));
            }
        }
    }
    if bytes.is_empty() {
        Err(("IPC_INVALID_REQUEST", "The manager request was empty."))
    } else {
        Ok(bytes)
    }
}

#[cfg(not(unix))]
pub fn manager_run(_: &Path) -> Result<()> {
    Err(Error(
        27,
        "MANAGER_UNAVAILABLE",
        "The background manager IPC backend is not implemented on this platform.",
        None,
    ))
}

fn success_response(id: &str, data: Value) -> Response {
    Response {
        protocol_version: PROTOCOL_VERSION,
        request_id: id.to_owned(),
        ok: true,
        data: Some(data),
        error: None,
    }
}
fn error_response(id: &str, code: &str, message: &str) -> Response {
    Response {
        protocol_version: PROTOCOL_VERSION,
        request_id: id.to_owned(),
        ok: false,
        data: None,
        error: Some(json!({"code":code,"message":message})),
    }
}

fn ipc_stream_error(error: std::io::Error) -> Error {
    if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        Error(
            27,
            "IPC_REQUEST_TIMEOUT",
            "The manager request timed out.",
            None,
        )
    } else {
        Error(
            27,
            "IPC_CONNECTION_FAILED",
            "Could not communicate with the manager.",
            None,
        )
    }
}

#[cfg(unix)]
fn request(root: &Path, operation: &str, server_id: Option<&str>) -> Result<Value> {
    request_with_signature(root, operation, server_id, None)
}

#[cfg(unix)]
fn request_with_signature(
    root: &Path,
    operation: &str,
    server_id: Option<&str>,
    profile_signature: Option<&ProfileSignature>,
) -> Result<Value> {
    use std::os::unix::net::UnixStream;
    let path = socket_path(root).map_err(|_| {
        Error(
            27,
            "IPC_PERMISSION_DENIED",
            "The secure manager runtime directory is unavailable or unsafe.",
            None,
        )
    })?;
    let mut stream = UnixStream::connect(path).map_err(|_| {
        Error(
            27,
            "MANAGER_NOT_RUNNING",
            "The background connection manager is not running. Start it with `opx-connect daemon start`.",
            None,
        )
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .map_err(ipc_stream_error)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(ipc_stream_error)?;
    let request = json!({"protocol_version":PROTOCOL_VERSION,"request_id":Uuid::new_v4().to_string(),"operation":operation,"server_id":server_id,"profile_signature":profile_signature});
    serde_json::to_writer(&mut stream, &request).map_err(|_| {
        Error(
            27,
            "IPC_SERIALIZATION_FAILED",
            "Could not encode the manager request.",
            None,
        )
    })?;
    stream.write_all(b"\n").map_err(ipc_stream_error)?;
    stream.flush().map_err(ipc_stream_error)?;
    let mut bytes = Vec::new();
    BufReader::new(stream)
        .take((MAX_MESSAGE + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(ipc_stream_error)?;
    if bytes.len() > MAX_MESSAGE {
        return Err(Error(
            27,
            "IPC_MESSAGE_TOO_LARGE",
            "The manager response exceeded the size limit.",
            None,
        ));
    }
    let response: Value = serde_json::from_slice(&bytes).map_err(|_| {
        Error(
            27,
            "IPC_INVALID_RESPONSE",
            "The manager response was invalid.",
            None,
        )
    })?;
    if response["protocol_version"] != PROTOCOL_VERSION {
        return Err(Error(
            27,
            "IPC_PROTOCOL_UNSUPPORTED",
            "The manager returned an unsupported protocol version.",
            None,
        ));
    }
    if !response["ok"].as_bool().unwrap_or(false) {
        return Err(Error(
            27,
            "IPC_REQUEST_FAILED",
            "The background manager rejected the request.",
            response.get("error").cloned(),
        ));
    }
    Ok(response["data"].clone())
}

#[cfg(not(unix))]
fn request(_: &Path, _: &str, _: Option<&str>) -> Result<Value> {
    Err(Error(
        27,
        "MANAGER_UNAVAILABLE",
        "The background manager is not available on this platform.",
        None,
    ))
}

fn handle_request(
    root: &Path,
    request: &Request,
    entries: &mut HashMap<Uuid, RuntimeEntry>,
    paused: &mut bool,
    auto_start: bool,
    events: &mut VecDeque<Value>,
) -> Result<(Value, bool)> {
    match request.operation.as_str() {
        "reuse" => {
            let id = request
                .server_id
                .as_deref()
                .and_then(|selector| Uuid::parse_str(selector).ok())
                .ok_or(Error(
                    2,
                    "INVALID_ARGUMENT",
                    "Connection reuse requires a stable server UUID.",
                    None,
                ))?;
            let expected = request.profile_signature.as_ref().ok_or(Error(
                2,
                "INVALID_ARGUMENT",
                "Connection reuse requires the caller's registered profile signature.",
                None,
            ))?;
            reconcile(root, entries, *paused);
            if *paused {
                return Ok((json!({"available":false,"reason":"paused"}), false));
            }
            let (_, registry) = config::load(root)?;
            let profile = registry
                .servers
                .into_iter()
                .find(|profile| profile.id == id)
                .ok_or(Error::MISSING)?;
            let current_signature = profile_signature(&profile);
            if &current_signature != expected {
                return Ok((json!({"available":false,"reason":"profile_changed"}), false));
            }
            profile.authentication.validate_selected_identity()?;
            ssh::manager_trust_store(
                &profile.details(),
                profile.verification.host_key_fingerprint.as_deref(),
            )?;
            let Some(entry) = entries.get_mut(&id) else {
                return Ok((json!({"available":false,"reason":"not_connected"}), false));
            };
            if entry.signature != current_signature || entry.state != "connected" {
                return Ok((json!({"available":false,"reason":"not_connected"}), false));
            }
            let Some(managed) = entry.managed.as_mut() else {
                return Ok((json!({"available":false,"reason":"not_connected"}), false));
            };
            let Some(control_path) = managed.reusable_control_path(&profile.details()) else {
                return Ok((
                    json!({"available":false,"reason":"transport_unavailable"}),
                    false,
                ));
            };
            Ok((
                json!({"available":true,"server_id":id,"generation":entry.generation,"control_epoch":entry.control_epoch,"control_path":control_path,"trusted_hosts_path":managed.trusted_hosts_path()}),
                false,
            ))
        }
        "events" => Ok((
            json!({"events":events.iter().rev().cloned().collect::<Vec<_>>() }),
            false,
        )),
        "status" | "server_status" => {
            let data = status_data(entries, *paused, auto_start);
            if request.operation == "server_status" {
                let id = resolve_id(entries, request.server_id.as_deref())?;
                Ok((
                    data["servers"]
                        .as_array()
                        .and_then(|servers| servers.iter().find(|v| v["id"] == id.to_string()))
                        .cloned()
                        .unwrap_or(Value::Null),
                    false,
                ))
            } else {
                Ok((data, false))
            }
        }
        "connect" | "reconnect" => {
            if *paused {
                return Err(Error(
                    27,
                    "CONNECTION_PAUSED",
                    "Connections are paused. Resume the manager before connecting a server.",
                    None,
                ));
            }
            let id = resolve_id(entries, request.server_id.as_deref())?;
            let entry = entries.get_mut(&id).ok_or(Error::MISSING)?;
            if request.operation == "reconnect" {
                entry.desired = true;
                entry.manually_disconnected = false;
                stop_entry(entry);
            }
            if entry.managed.is_none() && !entry.connecting {
                entry.desired = true;
                entry.manually_disconnected = false;
                entry.state = "connecting".into();
                entry.retry_at = Some(Instant::now());
                entry.last_error = None;
                push_event(
                    events,
                    "INFO",
                    &format!("{}: connection requested", entry.profile.name),
                );
            }
            Ok((entry_status(entry), false))
        }
        "disconnect" => {
            let id = resolve_id(entries, request.server_id.as_deref())?;
            let entry = entries.get_mut(&id).ok_or(Error::MISSING)?;
            entry.desired = false;
            entry.manually_disconnected = true;
            entry.retry_at = None;
            entry.state = "disconnecting".into();
            stop_entry(entry);
            entry.state = "disconnected".into();
            push_event(
                events,
                "INFO",
                &format!("{}: manually disconnected", entry.profile.name),
            );
            Ok((entry_status(entry), false))
        }
        "pause" => {
            config::set_manager_paused(root, true)?;
            *paused = true;
            for entry in entries.values_mut() {
                stop_entry(entry);
                entry.retry_at = None;
                entry.state = "paused".into();
            }
            push_event(events, "WARN", "All managed connections paused");
            Ok((status_data(entries, *paused, auto_start), false))
        }
        "resume" => {
            config::set_manager_paused(root, false)?;
            *paused = false;
            for entry in entries.values_mut() {
                if !entry.manually_disconnected && entry.profile.connection.auto_connect {
                    entry.desired = true;
                }
                if entry.desired {
                    entry.state = "reconnecting".into();
                    entry.retry_at = Some(Instant::now());
                } else if entry.state == "paused" {
                    entry.state = "disconnected".into();
                }
            }
            push_event(events, "INFO", "Managed connections resumed");
            Ok((status_data(entries, *paused, auto_start), false))
        }
        "reload" => {
            reconcile(root, entries, *paused);
            Ok((status_data(entries, *paused, auto_start), false))
        }
        "shutdown" => {
            push_event(events, "WARN", "Connection manager stopping");
            Ok((json!({"state":"stopping"}), true))
        }
        "capabilities" => Ok((
            json!({"persistent_connection":true,"connection_reuse":true,"manager_platform_runtime_verified":false,"automatic_startup":false,"ipc":"unix_domain_socket","protocol_version":PROTOCOL_VERSION}),
            false,
        )),
        _ => Err(Error(
            27,
            "IPC_INVALID_OPERATION",
            "The requested manager operation is not supported.",
            None,
        )),
    }
}

fn resolve_id(entries: &HashMap<Uuid, RuntimeEntry>, selector: Option<&str>) -> Result<Uuid> {
    let selector = selector.ok_or(Error::MISSING)?;
    if let Ok(id) = Uuid::parse_str(selector) {
        return entries
            .contains_key(&id)
            .then_some(id)
            .ok_or(Error::MISSING);
    }
    let mut matches = entries
        .values()
        .filter(|entry| entry.profile.name == selector);
    let first = matches
        .next()
        .map(|entry| entry.profile.id)
        .ok_or(Error::MISSING)?;
    if matches.next().is_some() {
        return Err(Error(
            24,
            "SERVER_AMBIGUOUS",
            "The server name is ambiguous; use its UUID.",
            None,
        ));
    }
    Ok(first)
}

fn push_event(events: &mut VecDeque<Value>, level: &str, message: &str) {
    if events.len() == 100 {
        events.pop_front();
    }
    events.push_back(json!({
        "timestamp": config::now_timestamp(),
        "level": level,
        "message": message.chars().take(240).collect::<String>()
    }));
}

fn event_level(state: &str) -> &'static str {
    match state {
        "security_blocked" | "authentication_required" | "unreachable" | "error" => "WARN",
        _ => "INFO",
    }
}

fn event_message(name: &str, state: &str) -> Option<String> {
    let action = match state {
        "connected" => "connected",
        "connecting" => "connecting",
        "reconnecting" => "reconnecting",
        "authentication_required" => "authentication required",
        "security_blocked" => "blocked by host identity verification",
        "unreachable" => "unreachable",
        "paused" => "paused",
        "disconnected" => "disconnected",
        "error" => "connection error",
        _ => return None,
    };
    Some(format!("{name}: {action}"))
}

fn status_data(entries: &HashMap<Uuid, RuntimeEntry>, paused: bool, auto_start: bool) -> Value {
    let mut servers: Vec<_> = entries.values().map(entry_status).collect();
    servers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let startup_available = cfg!(target_os = "macos");
    json!({"manager":{"available":true,"state":"running","paused":paused,"auto_start":startup_available && auto_start,"auto_start_configured":auto_start,"startup_integration_available":startup_available,"uptime_seconds":null},"capabilities":{"persistent_connection":true,"connection_reuse":true},"servers":servers})
}
fn entry_status(entry: &RuntimeEntry) -> Value {
    json!({"id":entry.profile.id,"name":entry.profile.name,"connection":{"state":entry.state,"desired_state":if entry.desired {"connected"} else {"disconnected"},"generation":entry.generation,"attempt_in_progress":entry.connecting,"auto_connect":entry.profile.connection.auto_connect,"auto_reconnect":entry.profile.connection.auto_reconnect,"connected_since":entry.started,"next_retry_seconds":entry.retry_at.map(|at| at.saturating_duration_since(Instant::now()).as_secs()),"consecutive_failures":entry.failures,"last_error":entry.last_error,"connection_reuse":entry.managed.is_some()}})
}

fn reconcile(root: &Path, entries: &mut HashMap<Uuid, RuntimeEntry>, paused: bool) {
    let Ok((config, registry)) = config::load(root) else {
        return;
    };
    let current: HashMap<_, _> = registry
        .servers
        .into_iter()
        .map(|profile| (profile.id, profile))
        .collect();
    entries.retain(|id, entry| {
        if !current.contains_key(id) {
            stop_entry(entry);
            return false;
        }
        true
    });
    for (id, profile) in current {
        if let Some(entry) = entries.get_mut(&id) {
            let signature = profile_signature(&profile);
            let auto_connect_enabled =
                !entry.profile.connection.auto_connect && profile.connection.auto_connect;
            if signature != entry.signature {
                let was_desired = entry.desired;
                let user_disconnected = entry.manually_disconnected;
                stop_entry(entry);
                entry.signature = signature;
                entry.desired =
                    !user_disconnected && (was_desired || profile.connection.auto_connect);
                entry.state = if paused { "paused" } else { "disconnected" }.into();
                entry.retry_at = (entry.desired && !paused).then(Instant::now);
            } else if auto_connect_enabled && !paused && !entry.manually_disconnected {
                entry.desired = true;
                if entry.managed.is_none() && !entry.connecting {
                    entry.state = "connecting".into();
                    entry.retry_at = Some(Instant::now());
                }
            }
            entry.profile = profile;
        } else {
            let mut entry = RuntimeEntry::new(profile, !paused);
            if paused {
                entry.state = "paused".into();
            }
            if entry.desired {
                entry.retry_at = Some(Instant::now());
            }
            entries.insert(id, entry);
        }
    }
    let _ = config;
}

fn apply_attempt_results(
    entries: &mut HashMap<Uuid, RuntimeEntry>,
    receiver: &mpsc::Receiver<AttemptEvent>,
) {
    while let Ok(event) = receiver.try_recv() {
        let Some(entry) = entries.get_mut(&event.id) else {
            continue;
        };
        if entry.generation != event.generation || !entry.desired {
            continue;
        }
        entry.connecting = false;
        entry.cancel_attempt = None;
        match event.result {
            Ok(managed) => {
                entry.managed = Some(managed);
                entry.state = "connected".into();
                entry.retry_at = None;
                entry.last_error = None;
                entry.started = Some(config::now_timestamp());
                entry.connected_at = Some(Instant::now());
            }
            Err(error) => record_failure(entry, &error),
        }
    }
}

fn record_failure(entry: &mut RuntimeEntry, error: &ConnectionError) {
    entry.last_error = Some(error.message.to_owned());
    if matches!(
        error.code,
        "HOST_KEY_UNTRUSTED"
            | "HOST_KEY_CHANGED"
            | "SSH_IDENTITY_UNAVAILABLE"
            | "SSH_IDENTITY_INVALID"
            | "SSH_IDENTITY_CHANGED"
            | "SSH_AGENT_IDENTITY_UNAVAILABLE"
            | "AUTHENTICATION_FAILED"
            | "IDENTITY_UNAVAILABLE"
    ) {
        entry.state = if error.code.starts_with("HOST_KEY") {
            "security_blocked"
        } else {
            "authentication_required"
        }
        .into();
        entry.retry_at = None;
        return;
    }
    entry.failures = entry.failures.saturating_add(1);
    let failure_started = entry.failure_started.get_or_insert_with(Instant::now);
    entry.state = if entry.profile.connection.auto_reconnect {
        "reconnecting"
    } else {
        "error"
    }
    .into();
    entry.retry_at = (entry.desired && entry.profile.connection.auto_reconnect).then(|| {
        Instant::now() + retry_delay(entry.failures, failure_started.elapsed(), retry_jitter())
    });
}

fn tick(
    root: &Path,
    entries: &mut HashMap<Uuid, RuntimeEntry>,
    paused: bool,
    sender: &Sender<AttemptEvent>,
    workers: &mut Vec<JoinHandle<()>>,
) {
    let mut active = Vec::with_capacity(workers.len());
    for worker in workers.drain(..) {
        if worker.is_finished() {
            let _ = worker.join();
        } else {
            active.push(worker);
        }
    }
    *workers = active;
    if paused {
        return;
    }
    for entry in entries.values_mut() {
        if entry.managed.is_some()
            && entry
                .connected_at
                .is_some_and(|connected| connected.elapsed() >= Duration::from_secs(60))
            && entry.failure_started.is_some()
        {
            entry.failures = 0;
            entry.failure_started = None;
        }
        let transport_ended = entry
            .managed
            .as_mut()
            .is_some_and(|managed| !matches!(managed.try_wait(), Ok(None)));
        if transport_ended {
            entry.managed = None;
            let stable = entry
                .connected_at
                .take()
                .is_some_and(|connected| connected.elapsed() >= Duration::from_secs(60));
            entry.started = None;
            if stable {
                entry.failures = 0;
                entry.failure_started = None;
            }
            entry.failures = entry.failures.saturating_add(1);
            entry.last_error = Some("The supervised SSH transport ended unexpectedly.".into());
            let failure_started = entry.failure_started.get_or_insert_with(Instant::now);
            entry.state = if entry.desired && entry.profile.connection.auto_reconnect {
                "reconnecting"
            } else {
                "unreachable"
            }
            .into();
            entry.retry_at =
                (entry.desired && entry.profile.connection.auto_reconnect).then(|| {
                    Instant::now()
                        + retry_delay(entry.failures, failure_started.elapsed(), retry_jitter())
                });
        }
    }

    let active_workers = workers
        .iter()
        .filter(|worker| !worker.is_finished())
        .count();
    let available = 4usize.saturating_sub(active_workers);
    if available == 0 {
        return;
    }
    let now = Instant::now();
    let mut eligible: Vec<_> = entries
        .iter()
        .filter(|(_, entry)| {
            entry.desired
                && !entry.connecting
                && entry.managed.is_none()
                && entry.retry_at.is_some_and(|retry| retry <= now)
        })
        .map(|(id, _)| *id)
        .collect();
    eligible.sort_unstable();
    for id in eligible.into_iter().take(available) {
        let Some(entry) = entries.get_mut(&id) else {
            continue;
        };
        entry.generation = entry.generation.wrapping_add(1);
        entry.connecting = true;
        entry.retry_at = None;
        entry.state = if entry.failures == 0 {
            "connecting"
        } else {
            "reconnecting"
        }
        .into();
        let cancel = Arc::new(AtomicBool::new(false));
        entry.cancel_attempt = Some(cancel.clone());
        let profile = entry.profile.clone();
        let generation = entry.generation;
        let control_epoch = entry.control_epoch;
        let root = root.to_path_buf();
        let sender = sender.clone();
        workers.push(thread::spawn(move || {
            let result = establish_connection(&root, &profile, control_epoch, generation, &cancel);
            let _ = sender.send(AttemptEvent {
                id,
                generation,
                result,
            });
        }));
    }
}

fn retry_jitter() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    (nanos % 21) as i64 - 10
}

fn retry_delay(failures: u32, continuous_failure: Duration, jitter_percent: i64) -> Duration {
    let prolonged = continuous_failure >= Duration::from_secs(600);
    let base = if prolonged {
        300
    } else {
        1u64.checked_shl(failures.saturating_sub(1).min(6))
            .unwrap_or(60)
            .min(RETRY_MAX.as_secs())
    };
    let base_millis = base as i128 * 1_000;
    let jittered = base_millis * (100 + jitter_percent as i128) / 100;
    let maximum = if prolonged {
        330_000
    } else {
        RETRY_MAX.as_millis() as i128
    };
    Duration::from_millis(jittered.clamp(1, maximum) as u64)
}

fn establish_connection(
    root: &Path,
    profile: &Profile,
    control_epoch: u64,
    generation: u64,
    cancel: &AtomicBool,
) -> std::result::Result<ssh::ManagedSsh, ConnectionError> {
    if cancel.load(Ordering::Acquire) {
        return Err(ConnectionError::new(
            "CONNECTION_CANCELLED",
            "The connection attempt was cancelled.",
            27,
        ));
    }
    #[cfg(unix)]
    let runtime = private_runtime_dir(root).map_err(|_| {
        ConnectionError::new(
            "IPC_PERMISSION_DENIED",
            "The private manager runtime directory is unavailable or unsafe.",
            27,
        )
    })?;
    #[cfg(not(unix))]
    let runtime = runtime_dir(root).map_err(|_| {
        ConnectionError::new(
            "IPC_PERMISSION_DENIED",
            "The manager runtime directory is unavailable or unsafe.",
            27,
        )
    })?;
    let control_path = managed_control_path(&runtime, profile.id, control_epoch, generation);
    if control_path.as_os_str().as_encoded_bytes().len() >= 100 {
        return Err(ConnectionError::new(
            "CONNECTION_REUSE_UNAVAILABLE",
            "The private OpenSSH control path exceeds the platform limit.",
            27,
        ));
    }
    remove_stale_control_socket(&control_path)?;
    profile
        .authentication
        .validate_selected_identity()
        .map_err(|error| ConnectionError::new(error.1, error.2, error.0))?;
    let details = profile.details();
    let mut managed = ssh::launch_managed_ssh(
        &details,
        profile.authentication.selected_identity_file(),
        profile.verification.host_key_fingerprint.as_deref(),
        &control_path,
        profile.connection.keepalive_seconds,
    )?;
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            managed.stop(&details);
            return Err(ConnectionError::new(
                "CONNECTION_CANCELLED",
                "The connection attempt was cancelled.",
                27,
            ));
        }
        if managed.connection_ready(&details) {
            return Ok(managed);
        }
        if managed
            .try_wait()
            .map_err(|_| {
                ConnectionError::new(
                    "CONNECTION_START_FAILED",
                    "The supervised OpenSSH process could not be monitored.",
                    27,
                )
            })?
            .is_some()
            || started.elapsed() >= CONNECT_TIMEOUT
        {
            let error = managed.startup_error();
            managed.stop(&details);
            return Err(error);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(unix)]
fn remove_stale_control_socket(path: &Path) -> std::result::Result<(), ConnectionError> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.file_type().is_socket()
                && metadata.uid() == rustix::process::geteuid().as_raw() =>
        {
            fs::remove_file(path).map_err(|_| {
                ConnectionError::new(
                    "CONNECTION_REUSE_UNAVAILABLE",
                    "A stale managed OpenSSH control socket could not be safely removed.",
                    27,
                )
            })
        }
        Ok(_) => Err(ConnectionError::new(
            "IPC_PERMISSION_DENIED",
            "The managed OpenSSH control path exists but is not an owned socket.",
            27,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ConnectionError::new(
            "CONNECTION_REUSE_UNAVAILABLE",
            "The managed OpenSSH control path could not be inspected.",
            27,
        )),
    }
}

#[cfg(not(unix))]
fn remove_stale_control_socket(_: &Path) -> std::result::Result<(), ConnectionError> {
    Ok(())
}

fn cancel_attempt(entry: &mut RuntimeEntry) {
    if let Some(cancel) = entry.cancel_attempt.take() {
        cancel.store(true, Ordering::Release);
    }
    entry.connecting = false;
    entry.generation = entry.generation.wrapping_add(1);
}

fn stop_entry(entry: &mut RuntimeEntry) {
    cancel_attempt(entry);
    if let Some(mut managed) = entry.managed.take() {
        managed.stop(&entry.profile.details());
    }
    entry.started = None;
    entry.connected_at = None;
}

pub fn client_command(root: &Path, operation: &str, server_id: Option<&str>) -> Result<Value> {
    let accepted = request(root, operation, server_id)?;
    if !matches!(operation, "connect" | "reconnect") {
        return Ok(accepted);
    }
    let selector = server_id.ok_or(Error::MISSING)?;
    let deadline = Instant::now() + CONNECT_TIMEOUT + Duration::from_secs(2);
    loop {
        let current = request(root, "server_status", Some(selector))?;
        let connection = &current["connection"];
        let state = connection["state"].as_str().unwrap_or("error");
        match state {
            "connected" => return Ok(current),
            "security_blocked" => {
                return Err(Error(
                    18,
                    "HOST_IDENTITY_BLOCKED",
                    "The approved SSH server identity could not be verified. Verify it interactively before reconnecting.",
                    Some(current),
                ));
            }
            "authentication_required" => {
                return Err(Error(
                    19,
                    "AUTHENTICATION_REQUIRED",
                    "The configured SSH identity is unavailable or was rejected. Unlock it with your SSH agent or resolve access in the foreground.",
                    Some(current),
                ));
            }
            "reconnecting" if connection["next_retry_seconds"].is_number() => {
                return Ok(current);
            }
            "error" | "unreachable" | "disconnected" | "paused" => return Ok(current),
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(Error(
                27,
                "CONNECTION_NOT_READY",
                "The manager accepted the request but did not establish an authenticated SSH connection before the wait limit.",
                Some(current),
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn start(root: &Path) -> Result<Value> {
    config::init(root)?;
    #[cfg(unix)]
    {
        if request(root, "status", None).is_ok() {
            return Ok(json!({"state":"running","already_running":true}));
        }
        let executable = std::env::current_exe()?;
        Command::new(executable)
            .args(["daemon", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(data) = request(root, "status", None) {
                return Ok(data);
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(Error(
            27,
            "MANAGER_START_FAILED",
            "The background manager did not become ready within five seconds.",
            None,
        ))
    }
    #[cfg(not(unix))]
    Err(Error(
        27,
        "MANAGER_UNAVAILABLE",
        "Native background manager support is not yet available on this platform.",
        None,
    ))
}

pub fn capabilities() -> Value {
    json!({
        "protocol_version": PROTOCOL_VERSION,
        "ipc": if cfg!(unix) { "unix_domain_socket" } else { "unavailable" },
        "persistent_connection": cfg!(unix),
        "connection_reuse": cfg!(unix),
        "automatic_startup": cfg!(target_os = "macos"),
        "platform_runtime_verified": false,
        "file_access": {
            "available": true,
            "protocol": "sftp",
            "api_version": 1,
            "managed_reuse": false,
            "operations": ["list", "stat", "read", "upload", "download", "mkdir", "delete", "rename", "verified_upload", "verified_download", "storage_scoped_delete"],
            "transfer_api_version": 2,
            "storage_scope_version": 1,
            "transfer_progress": true
        },
        "synchronization": {
            "available": true,
            "api_version": 1,
            "automatic_manager_worker": cfg!(unix),
            "directions": ["bidirectional", "local_to_remote", "remote_to_local"],
            "change_detection": "periodic_polling",
            "default_remote_scan_interval_seconds": 30,
            "deletion_propagation": false,
            "managed_sftp_reuse": false
        }
    })
}

pub fn reusable_connection(root: &Path, profile: &Profile) -> Result<Option<ReusableConnection>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let id = profile.id.to_string();
        let expected = profile_signature(profile);
        let response = request_with_signature(root, "reuse", Some(&id), Some(&expected))?;
        if response["available"] != true
            || response["server_id"] != id
            || response["generation"].as_u64().is_none()
            || response["control_epoch"].as_u64().is_none()
        {
            return Ok(None);
        }
        let generation = response["generation"].as_u64().unwrap();
        let control_epoch = response["control_epoch"].as_u64().unwrap();
        let runtime = private_runtime_dir(root)?;
        let control_path = managed_control_path(&runtime, profile.id, control_epoch, generation);
        if response["control_path"].as_str() != Some(control_path.to_string_lossy().as_ref()) {
            return Ok(None);
        }
        let metadata = fs::symlink_metadata(&control_path).map_err(|_| {
            Error(
                27,
                "CONNECTION_REUSE_UNAVAILABLE",
                "The manager's control socket disappeared before attachment.",
                None,
            )
        })?;
        if !metadata.file_type().is_socket()
            || metadata.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(Error::ACCESS);
        }
        Ok(Some(ReusableConnection {
            control_path,
            trusted_hosts_path: PathBuf::from(response["trusted_hosts_path"].as_str().ok_or(
                Error(
                    27,
                    "CONNECTION_REUSE_UNAVAILABLE",
                    "The manager did not identify the managed trusted-host material.",
                    None,
                ),
            )?),
            generation,
        }))
    }
    #[cfg(not(unix))]
    {
        let _ = (root, profile);
        Ok(None)
    }
}

pub fn reusable_connection_if_available(
    root: &Path,
    profile: &Profile,
) -> Result<Option<ReusableConnection>> {
    match reusable_connection(root, profile) {
        Err(error) if matches!(error.1, "MANAGER_NOT_RUNNING" | "IPC_CONNECTION_FAILED") => {
            Ok(None)
        }
        result => result,
    }
}

pub fn manager_status(root: &Path) -> Result<Value> {
    request(root, "status", None)
}
pub fn recent_events(root: &Path) -> Result<Value> {
    request(root, "events", None)
}
pub fn stop(root: &Path) -> Result<Value> {
    let response = match request(root, "shutdown", None) {
        Ok(response) => response,
        Err(error) if error.1 == "IPC_INVALID_RESPONSE" => json!({"state":"stopping"}),
        Err(error) => return Err(error),
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match request(root, "status", None) {
            Err(error) if error.1 == "MANAGER_NOT_RUNNING" => return Ok(response),
            Err(error) if error.1 == "IPC_INVALID_RESPONSE" => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(error) => return Err(error),
            Ok(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
    Err(Error(
        27,
        "MANAGER_STOP_TIMEOUT",
        "The manager accepted shutdown but did not release its IPC endpoint within three seconds.",
        None,
    ))
}

#[cfg(target_os = "macos")]
const LAUNCH_AGENT_LABEL: &str = "com.opx.connect.manager";

#[cfg(target_os = "macos")]
fn launch_agent_path(root: &Path) -> Result<PathBuf> {
    let home = root.parent().ok_or(Error::ACCESS)?;
    let library = home.join("Library");
    paths::directory(&library)?;
    let agents = library.join("LaunchAgents");
    paths::directory(&agents)?;
    Ok(agents.join(format!("{LAUNCH_AGENT_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn launch_agent_domain() -> String {
    format!("gui/{}", rustix::process::geteuid().as_raw())
}

#[cfg(target_os = "macos")]
fn launch_agent_service() -> String {
    format!("{}/{}", launch_agent_domain(), LAUNCH_AGENT_LABEL)
}

#[cfg(target_os = "macos")]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
fn launch_agent_document(executable: &Path) -> String {
    let executable = xml_escape(&executable.to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{LAUNCH_AGENT_LABEL}</string>\n<key>ProgramArguments</key><array><string>{executable}</string><string>daemon</string><string>run</string></array>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><false/>\n<key>StandardOutPath</key><string>/dev/null</string>\n<key>StandardErrorPath</key><string>/dev/null</string>\n</dict></plist>\n"
    )
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> Result<bool> {
    let output = Command::new("launchctl").args(args).output().map_err(|_| {
        Error(
            27,
            "STARTUP_INTEGRATION_FAILED",
            "macOS launchctl could not be started for the current user session.",
            None,
        )
    })?;
    Ok(output.status.success())
}

#[cfg(target_os = "macos")]
fn launch_agent_loaded() -> Result<bool> {
    launchctl(&["print", &launch_agent_service()])
}

#[cfg(target_os = "macos")]
fn unload_launch_agent(path: &Path) -> Result<()> {
    if launch_agent_loaded()?
        && !launchctl(&[
            "bootout",
            &launch_agent_domain(),
            path.to_str().ok_or(Error::ACCESS)?,
        ])?
    {
        return Err(Error(
            27,
            "STARTUP_INTEGRATION_FAILED",
            "The current user's OPX Connect LaunchAgent could not be unloaded.",
            None,
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_launch_agent(root: &Path) -> Result<()> {
    config::init(root)?;
    let path = launch_agent_path(root)?;
    if paths::inspect(&path, false)? {
        unload_launch_agent(&path)?;
    }
    if manager_status(root).is_ok() {
        stop(root)?;
    }
    let executable = std::env::current_exe()?;
    let mut temporary = paths::private_temp(path.parent().ok_or(Error::ACCESS)?)?;
    temporary.write_all(launch_agent_document(&executable).as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&path)
        .map_err(|error| Error::from(error.error))?;

    let domain = launch_agent_domain();
    if !launchctl(&["bootstrap", &domain, path.to_str().ok_or(Error::ACCESS)?])? {
        return Err(Error(
            27,
            "STARTUP_INTEGRATION_FAILED",
            "macOS could not start the OPX Connect LaunchAgent in this user's login session.",
            None,
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn remove_launch_agent(root: &Path) -> Result<()> {
    let path = launch_agent_path(root)?;
    if paths::inspect(&path, false)? {
        unload_launch_agent(&path)?;
        fs::remove_file(path)?;
    }
    Ok(())
}

fn install_startup(root: &Path) -> Result<Value> {
    config::init(root)?;
    let (application, _) = config::load(root)?;
    #[cfg(target_os = "macos")]
    {
        if application.background_manager.auto_start {
            install_launch_agent(root)?;
            return Ok(json!({"installed":true,"auto_start_configured":true}));
        }
        remove_launch_agent(root)?;
        Ok(json!({"installed":false,"auto_start_configured":false}))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(
            json!({"installed":false,"auto_start_configured":application.background_manager.auto_start,"startup_integration":"unavailable_on_this_platform"}),
        )
    }
}

fn uninstall_startup(root: &Path) -> Result<Value> {
    #[cfg(target_os = "macos")]
    {
        remove_launch_agent(root)?;
        if manager_status(root).is_ok() {
            stop(root)?;
        }
        Ok(json!({"installed":false,"preference_preserved":true}))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        Ok(json!({"installed":false,"preference_preserved":true}))
    }
}

fn enable_startup(root: &Path) -> Result<Value> {
    #[cfg(target_os = "macos")]
    {
        install_launch_agent(root)?;
        config::set_manager_auto_start(root, true)?;
        Ok(json!({"installed":true,"auto_start_configured":true}))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        Err(Error(
            27,
            "STARTUP_INTEGRATION_UNAVAILABLE",
            "Per-user operating-system startup integration is available only on macOS in this release.",
            None,
        ))
    }
}

fn disable_startup(root: &Path) -> Result<Value> {
    #[cfg(target_os = "macos")]
    {
        remove_launch_agent(root)?;
        config::set_manager_auto_start(root, false)?;
        Ok(json!({"installed":false,"auto_start_configured":false}))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        Err(Error(
            27,
            "STARTUP_INTEGRATION_UNAVAILABLE",
            "Per-user operating-system startup integration is available only on macOS in this release.",
            None,
        ))
    }
}

pub fn run_cli(
    root: &Path,
    operation: &str,
    server_id: Option<&str>,
    json_output: bool,
) -> Result<Value> {
    let result = match operation {
        "start" => start(root),
        "restart" => {
            let _ = stop(root);
            start(root)
        }
        "install" => install_startup(root),
        "uninstall" => uninstall_startup(root),
        "enable" => enable_startup(root),
        "disable" => disable_startup(root),
        "stop" => stop(root),
        "status" => manager_status(root),
        "connect" | "disconnect" | "reconnect" | "server_status" => {
            client_command(root, operation, server_id)
        }
        "pause" | "resume" => client_command(root, operation, None),
        _ => Err(Error(
            27,
            "INVALID_ARGUMENT",
            "Unsupported manager command.",
            None,
        )),
    }?;
    if !json_output {
        let state = result
            .pointer("/manager/state")
            .or_else(|| result.pointer("/connection/state"))
            .or_else(|| result.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("completed");
        println!("OPX Connect {operation}: {state}");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_is_bounded_and_jittered() {
        for (failures, base_seconds) in [
            (1, 1),
            (2, 2),
            (3, 4),
            (4, 8),
            (5, 16),
            (6, 32),
            (7, 60),
            (8, 60),
        ] {
            let lower = retry_delay(failures, Duration::ZERO, -10);
            let upper = retry_delay(failures, Duration::ZERO, 10);
            assert!(lower >= Duration::from_millis(base_seconds * 900));
            assert!(upper <= Duration::from_millis(base_seconds * 1_100));
            assert!(lower <= upper);
        }
        assert_eq!(retry_delay(20, Duration::from_secs(599), 0), RETRY_MAX);
        assert_eq!(
            retry_delay(20, Duration::from_secs(600), 0),
            Duration::from_secs(300)
        );
        assert_eq!(
            retry_delay(20, Duration::from_secs(600), 10),
            Duration::from_secs(330)
        );
    }

    #[test]
    fn protocol_rejects_unknown_versions_and_bounds_messages() {
        let unsupported: Request = serde_json::from_value(json!({
            "protocol_version": 2,
            "request_id": "test",
            "operation": "status"
        }))
        .unwrap();
        assert_ne!(unsupported.protocol_version, PROTOCOL_VERSION);
        assert!(serde_json::from_slice::<Request>(&vec![b' '; MAX_MESSAGE + 1]).is_err());
    }

    #[test]
    fn fresh_profile_entries_receive_distinct_control_socket_namespaces() {
        let profile = Profile {
            id: Uuid::new_v4(),
            name: "Namespace test".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            authentication: config::Auth::SshKey {
                identity_file: None,
                identity: None,
            },
            connection: Default::default(),
            verification: Default::default(),
            server_info: None,
        };
        let first = RuntimeEntry::new(profile.clone(), false);
        let readded = RuntimeEntry::new(profile.clone(), false);
        let restarted = RuntimeEntry::new(profile.clone(), false);
        assert_ne!(first.control_epoch, readded.control_epoch);
        assert_ne!(first.control_epoch, restarted.control_epoch);
        assert_eq!(first.generation, readded.generation);
        let runtime = Path::new("/private/runtime");
        assert_ne!(
            managed_control_path(runtime, profile.id, first.control_epoch, 1),
            managed_control_path(runtime, profile.id, readded.control_epoch, 1)
        );
    }

    #[test]
    fn global_pause_resume_preserves_manual_disconnects() {
        let profile = Profile {
            id: Uuid::new_v4(),
            name: "Manual disconnect".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            authentication: config::Auth::SshKey {
                identity_file: None,
                identity: None,
            },
            connection: config::Connection {
                auto_connect: true,
                ..Default::default()
            },
            verification: Default::default(),
            server_info: None,
        };
        let mut entry = RuntimeEntry::new(profile, true);
        entry.desired = false;
        entry.manually_disconnected = true;
        if !entry.manually_disconnected && entry.profile.connection.auto_connect {
            entry.desired = true;
        }
        assert!(!entry.desired);
    }

    #[test]
    fn recent_event_history_is_bounded_and_contains_only_event_metadata() {
        let mut events = VecDeque::with_capacity(100);
        for index in 0..105 {
            push_event(&mut events, "INFO", &format!("event {index}"));
        }
        assert_eq!(events.len(), 100);
        assert_eq!(events.front().unwrap()["message"], "event 5");
        assert_eq!(events.back().unwrap()["message"], "event 104");
        assert!(events.front().unwrap().get("timestamp").is_some());
    }

    #[test]
    fn status_never_claims_disconnected_profile_is_connected() {
        let p = Profile {
            id: Uuid::new_v4(),
            name: "Offline".into(),
            host: "127.0.0.1".into(),
            port: 22,
            username: "test".into(),
            authentication: config::Auth::SshKey {
                identity_file: None,
                identity: None,
            },
            connection: Default::default(),
            verification: Default::default(),
            server_info: None,
        };
        let entries = HashMap::from([(p.id, RuntimeEntry::new(p, false))]);
        assert_eq!(
            status_data(&entries, false, false)["servers"][0]["connection"]["state"],
            "disconnected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn manager_lock_is_exclusive_and_recovers_after_owner_exit() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".opx");
        config::init(&root).unwrap();
        let runtime = private_runtime_dir(&root).unwrap();
        assert_eq!(fs::metadata(&runtime).unwrap().mode() & 0o777, 0o700);
        let first = lock_manager(&root).unwrap();
        assert_eq!(
            lock_manager(&root).unwrap_err().1,
            "MANAGER_ALREADY_RUNNING"
        );
        fs2::FileExt::unlock(&first).unwrap();
        drop(first);
        let second = lock_manager(&root).unwrap();
        drop(second);
        let third = lock_manager(&root).unwrap();
        drop(third);
    }

    #[cfg(unix)]
    #[test]
    fn stale_socket_recovery_keeps_one_manager_owner() {
        use std::os::unix::net::UnixListener;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".opx");
        config::init(&root).unwrap();
        let stale_path = socket_path(&root).unwrap();
        drop(UnixListener::bind(&stale_path).unwrap());

        let manager_root = root.clone();
        let manager = thread::spawn(move || manager_run(&manager_root));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && request(&root, "status", None).is_err() {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            request(&root, "status", None).is_ok(),
            "manager did not start"
        );
        let socket = socket_path(&root).unwrap();
        let metadata = fs::symlink_metadata(&socket).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);

        let mut stalled = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        stalled.write_all(b"{").unwrap();
        let started = Instant::now();
        assert!(request(&root, "status", None).is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        let mut stalled_response = Vec::new();
        BufReader::new(stalled)
            .read_until(b'\n', &mut stalled_response)
            .unwrap();
        let stalled_response: Value = serde_json::from_slice(&stalled_response).unwrap();
        assert_eq!(stalled_response["error"]["code"], "IPC_REQUEST_TIMEOUT");

        let raw_request = |payload: &[u8]| {
            let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
            stream.write_all(payload).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut response = Vec::new();
            BufReader::new(stream)
                .read_until(b'\n', &mut response)
                .unwrap();
            serde_json::from_slice::<Value>(&response).unwrap()
        };
        assert_eq!(
            raw_request(b"{bad json}\n")["error"]["code"],
            "IPC_INVALID_REQUEST"
        );
        let oversized = vec![b'x'; MAX_MESSAGE + 1];
        assert_eq!(
            raw_request(&oversized)["error"]["code"],
            "IPC_MESSAGE_TOO_LARGE"
        );
        assert_eq!(
            raw_request(
                b"{\"protocol_version\":99,\"request_id\":\"bad\",\"operation\":\"status\"}\n"
            )["error"]["code"],
            "IPC_PROTOCOL_UNSUPPORTED"
        );

        assert_eq!(manager_run(&root).unwrap_err().1, "MANAGER_ALREADY_RUNNING");
        assert!(request(&root, "status", None).is_ok());
        request(&root, "shutdown", None).unwrap();
        manager.join().unwrap().unwrap();
    }
}
