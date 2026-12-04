use crate::opx_connect::{self, OpxError, OpxInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::State;

#[derive(Clone)]
pub struct AppState {
    config_dir: Arc<PathBuf>,
}

impl AppState {
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir: Arc::new(config_dir),
        }
    }
}

#[derive(Serialize)]
pub struct ServerProfile {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Serialize)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct DirectoryListing {
    pub server_id: String,
    pub path: String,
    pub connection_mode: String,
    pub entries: Vec<RemoteEntry>,
}

#[derive(Deserialize, Serialize)]
pub struct RemoteStat {
    pub server_id: String,
    pub path: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<String>,
    pub permissions: Option<String>,
    pub connection_mode: String,
}

#[derive(Deserialize, Serialize)]
pub struct TextFile {
    pub path: String,
    pub size_bytes: u64,
    pub encoding: String,
    pub content: String,
    pub connection_mode: String,
}

#[derive(Deserialize, Serialize)]
pub struct TransferResult {
    pub server_id: String,
    pub local_path: String,
    pub remote_path: String,
    pub bytes_transferred: u64,
    pub duration_ms: u64,
    pub connection_mode: String,
}

#[derive(Deserialize, Serialize)]
pub struct CreateDirectoryResult {
    pub server_id: String,
    pub path: String,
    pub connection_mode: String,
    pub created: bool,
}

#[derive(Serialize)]
pub struct ServerConnectionStatus {
    pub id: String,
    pub state: String,
}

#[derive(Serialize)]
pub struct ManagerStatus {
    pub available: bool,
    pub state: String,
    pub paused: bool,
    pub servers: Vec<ServerConnectionStatus>,
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OpxError> + Send + 'static,
) -> Result<T, OpxError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| {
            OpxError::new(
                "APP_WORKER_FAILED",
                "The OPX Files background operation stopped unexpectedly.",
            )
        })?
}

fn binary(config_dir: &Path) -> Result<PathBuf, OpxError> {
    opx_connect::current_binary(config_dir)
}

fn string_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, OpxError> {
    value.get(key).and_then(Value::as_str).ok_or_else(|| {
        OpxError::new(
            "OPX_INVALID_RESPONSE",
            "OPX Connect returned incomplete server data.",
        )
    })
}

fn json_operation(
    binary: PathBuf,
    command: &'static str,
    args: Vec<String>,
) -> Result<Value, OpxError> {
    opx_connect::json_command(&binary, command, args)
}

#[tauri::command]
pub async fn get_opx_connect_info(state: State<'_, AppState>) -> Result<OpxInfo, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    tauri::async_runtime::spawn_blocking(move || opx_connect::discover(&config_dir))
        .await
        .map_err(|_| OpxError::new("APP_WORKER_FAILED", "OPX Connect discovery failed."))
}

#[tauri::command]
pub async fn select_opx_connect(
    path: String,
    state: State<'_, AppState>,
) -> Result<OpxInfo, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || opx_connect::validate_and_store(&config_dir, PathBuf::from(path))).await
}

#[tauri::command]
pub async fn list_servers(state: State<'_, AppState>) -> Result<Vec<ServerProfile>, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(binary, "list", vec!["list".into(), "--json".into()])?;
        let servers = data
            .get("servers")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                OpxError::new(
                    "OPX_INVALID_RESPONSE",
                    "OPX Connect did not return a registered-server list.",
                )
            })?;
        servers
            .iter()
            .map(|server| {
                Ok(ServerProfile {
                    id: string_field(server, "id")?.to_owned(),
                    name: string_field(server, "name")?.to_owned(),
                })
            })
            .collect()
    })
    .await
}

#[tauri::command]
pub async fn get_manager_status(state: State<'_, AppState>) -> Result<ManagerStatus, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let response = match json_operation(
            binary,
            "status",
            vec!["daemon".into(), "status".into(), "--json".into()],
        ) {
            Ok(data) => data,
            Err(error)
                if matches!(
                    error.code.as_str(),
                    "MANAGER_NOT_RUNNING" | "IPC_CONNECTION_FAILED"
                ) =>
            {
                return Ok(ManagerStatus {
                    available: false,
                    state: "stopped".into(),
                    paused: false,
                    servers: Vec::new(),
                });
            }
            Err(error) => return Err(error),
        };
        let manager = response.get("manager").ok_or_else(|| {
            OpxError::new(
                "OPX_INVALID_RESPONSE",
                "OPX Connect returned incomplete manager status.",
            )
        })?;
        let available = manager
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = manager
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unavailable")
            .to_owned();
        let paused = manager
            .get("paused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let servers = response
            .get("servers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|server| {
                let id = server
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let state = server
                    .pointer("/connection/state")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned();
                ServerConnectionStatus { id, state }
            })
            .collect();
        Ok(ManagerStatus {
            available,
            state,
            paused,
            servers,
        })
    })
    .await
}

#[tauri::command]
pub async fn connect_server(server_id: String, state: State<'_, AppState>) -> Result<(), OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        opx_connect::plain_command(&binary, &["connect", &server_id])
    })
    .await
}

#[tauri::command]
pub async fn disconnect_server(
    server_id: String,
    state: State<'_, AppState>,
) -> Result<(), OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        opx_connect::plain_command(&binary, &["disconnect", &server_id])
    })
    .await
}

#[tauri::command]
pub async fn list_directory(
    server_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<DirectoryListing, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files list",
            vec![
                "files".into(),
                "list".into(),
                server_id,
                path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn stat_remote_file(
    server_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<RemoteStat, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files stat",
            vec![
                "files".into(),
                "stat".into(),
                server_id,
                path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn read_text_file(
    server_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<TextFile, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files read",
            vec![
                "files".into(),
                "read".into(),
                server_id,
                path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn upload_file(
    server_id: String,
    local_path: String,
    remote_path: String,
    state: State<'_, AppState>,
) -> Result<TransferResult, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files upload",
            vec![
                "files".into(),
                "upload".into(),
                server_id,
                local_path,
                remote_path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn download_file(
    server_id: String,
    remote_path: String,
    local_path: String,
    state: State<'_, AppState>,
) -> Result<TransferResult, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files download",
            vec![
                "files".into(),
                "download".into(),
                server_id,
                remote_path,
                local_path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn managed_storage_operation(
    operation: String,
    server_id: String,
    app_id: Option<String>,
    name: Option<String>,
    local_path: Option<String>,
    storage_class: Option<String>,
    after_name: Option<String>,
    limit: Option<u16>,
    transfer_id: Option<String>,
    expected_sha256: Option<String>,
    state: State<'_, AppState>,
) -> Result<Value, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let command = match operation.as_str() {
            "capabilities" => "storage managed capabilities",
            "open" => "storage managed open",
            "list" => "storage managed list",
            "stat" => "storage managed stat",
            "upload" => "storage managed upload",
            "download" => "storage managed download",
            "delete" => "storage managed delete",
            "transfer-status" => "storage managed transfer-status",
            "diagnostics" => "storage managed diagnostics",
            _ => return Err(OpxError::new("OPX_UNSUPPORTED_OPERATION", "Unknown managed-storage operation.")),
        };
        let mut args = vec!["managed-storage".into(), operation];
        args.push(server_id);
        if let Some(app_id) = app_id { args.push(app_id); }
        match args.get(1).map(String::as_str) {
            Some("open") => { if let Some(class) = storage_class { args.extend(["--storage-class".into(), class]); } }
            Some("list") => {
                if let Some(after) = after_name { args.extend(["--after-name".into(), after]); }
                if let Some(limit) = limit { args.extend(["--limit".into(), limit.to_string()]); }
            }
            Some("stat") | Some("delete") => { args.push(name.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Object name is required."))?); }
            Some("upload") => {
                args.push(name.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Object name is required."))?);
                args.push(local_path.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Local upload path is required."))?);
                if let Some(class) = storage_class { args.extend(["--storage-class".into(), class]); }
                if let Some(checksum) = expected_sha256 { args.extend(["--expected-sha256".into(), checksum]); }
            }
            Some("download") => {
                args.push(name.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Object name is required."))?);
                args.push(local_path.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Local download path is required."))?);
            }
            Some("transfer-status") => { args.push(transfer_id.ok_or_else(|| OpxError::new("INVALID_ARGUMENT", "Transfer ID is required."))?); }
            _ => {}
        }
        args.push("--json".into());
        let binary = binary(&config_dir)?;
        json_operation(binary, command, args)
    }).await
}

#[tauri::command]
pub async fn create_directory(
    server_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<CreateDirectoryResult, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        let data = json_operation(
            binary,
            "files mkdir",
            vec![
                "files".into(),
                "mkdir".into(),
                server_id,
                path,
                "--json".into(),
            ],
        )?;
        opx_connect::parse_data(data)
    })
    .await
}

#[tauri::command]
pub async fn delete_remote_entry(
    server_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<Value, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        json_operation(
            binary,
            "files delete",
            vec![
                "files".into(),
                "delete".into(),
                server_id,
                path,
                "--json".into(),
            ],
        )
    })
    .await
}

#[tauri::command]
pub async fn rename_remote_entry(
    server_id: String,
    source_path: String,
    destination_path: String,
    state: State<'_, AppState>,
) -> Result<Value, OpxError> {
    let config_dir = PathBuf::clone(&state.config_dir);
    blocking(move || {
        let binary = binary(&config_dir)?;
        json_operation(
            binary,
            "files rename",
            vec![
                "files".into(),
                "rename".into(),
                server_id,
                source_path,
                destination_path,
                "--json".into(),
            ],
        )
    })
    .await
}
