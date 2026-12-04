use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::HashSet,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::task;
use uuid::Uuid;

const SCHEMA_VERSION: u64 = 1;
const STDOUT_LIMIT: usize = 24 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;
const JSON_FILE_LIMIT: usize = 1024 * 1024;
const APP_STORAGE_LIMIT: u64 = 1024 * 1024;
static STORAGE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpxError {
    pub code: String,
    pub message: String,
}
impl OpxError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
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
pub type Result<T> = std::result::Result<T, OpxError>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TransferProgress {
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransferResult {
    pub server_id: Uuid,
    pub local_path: String,
    pub remote_path: String,
    pub bytes_transferred: u64,
    pub sha256: String,
    pub verified: bool,
    pub duration_ms: u64,
    pub connection_mode: String,
}

#[derive(Clone)]
pub struct TransferOptions {
    cancelled: Arc<AtomicBool>,
    progress: Option<Arc<dyn Fn(TransferProgress) + Send + Sync>>,
}
impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            progress: None,
        }
    }
}
impl TransferOptions {
    pub fn with_progress(
        mut self,
        callback: impl Fn(TransferProgress) + Send + Sync + 'static,
    ) -> Self {
        self.progress = Some(Arc::new(callback));
        self
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Capabilities {
    pub protocol_version: Option<u64>,
    pub file_access: Option<FileCapabilities>,
    pub synchronization: Option<Value>,
    #[serde(flatten)]
    pub additional: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileCapabilities {
    pub available: bool,
    pub api_version: u64,
    pub operations: Vec<String>,
    #[serde(flatten)]
    pub additional: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SystemInfo {
    pub version: String,
    pub capabilities: Capabilities,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Server {
    pub id: Uuid,
    pub name: String,
    #[serde(flatten)]
    pub additional: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DirectoryListing {
    pub server_id: String,
    pub path: String,
    pub connection_mode: String,
    pub entries: Vec<RemoteEntry>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ServerBinding {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone)]
pub struct OpxConnect {
    binary: Arc<PathBuf>,
    version: Arc<String>,
    capabilities: Arc<Capabilities>,
}

impl OpxConnect {
    pub async fn discover() -> Result<Self> {
        task::spawn_blocking(|| Self::discover_sync(None))
            .await
            .map_err(|_| {
                OpxError::new("SDK_WORKER_FAILED", "OPX Connect discovery worker failed.")
            })?
    }
    pub async fn from_path(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        task::spawn_blocking(move || Self::discover_sync(Some(path)))
            .await
            .map_err(|_| {
                OpxError::new("SDK_WORKER_FAILED", "OPX Connect validation worker failed.")
            })?
    }
    fn discover_sync(explicit: Option<PathBuf>) -> Result<Self> {
        if let Some(path) = explicit {
            if !path.is_absolute() {
                return Err(OpxError::new(
                    "OPX_CONNECT_INVALID_PATH",
                    "An explicit OPX Connect path must be absolute.",
                ));
            }
            let resolved = path.canonicalize().map_err(|_| {
                OpxError::new(
                    "OPX_CONNECT_NOT_INSTALLED",
                    "The explicitly selected OPX Connect executable could not be found.",
                )
            })?;
            return Self::validate(resolved);
        }
        let candidates = executable_candidates();
        let mut last_error = None;
        for path in candidates {
            let Ok(resolved) = path.canonicalize() else {
                continue;
            };
            if !safe_executable(&resolved) {
                continue;
            }
            match Self::validate(resolved) {
                Ok(client) => return Ok(client),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| OpxError::new("OPX_CONNECT_NOT_INSTALLED", "OPX Connect was not found in its documented installation location or a safe PATH entry. Install it using the OPX Connect installer.")))
    }
    fn validate(binary: PathBuf) -> Result<Self> {
        let output = run_process(&binary, &["--version"], Duration::from_secs(5))?;
        if !output.status.success() {
            return Err(OpxError::new(
                "OPX_CONNECT_INVALID",
                "The selected executable did not report an OPX Connect version.",
            ));
        }
        let version_text = String::from_utf8(output.stdout).map_err(|_| {
            OpxError::new(
                "OPX_CONNECT_INVALID",
                "OPX Connect returned a non-UTF-8 version.",
            )
        })?;
        let version = version_text
            .trim()
            .strip_prefix("opx-connect ")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                OpxError::new(
                    "OPX_CONNECT_INVALID",
                    "The selected executable is not OPX Connect.",
                )
            })?
            .to_owned();
        let data = run_json_with_timeout(
            &binary,
            "capabilities",
            &["capabilities".into(), "--json".into()],
            Duration::from_secs(5),
        )?;
        let capabilities: Capabilities = serde_json::from_value(data).map_err(|_| {
            OpxError::new(
                "OPX_INVALID_RESPONSE",
                "OPX Connect returned incomplete capability data.",
            )
        })?;
        if let Some(files) = &capabilities.file_access
            && files.available
            && (files.api_version != 1
                || !["list", "stat", "read", "upload", "download", "mkdir"]
                    .iter()
                    .all(|required| {
                        files
                            .operations
                            .iter()
                            .any(|operation| operation == required)
                    }))
        {
            return Err(OpxError::new(
                "OPX_CONNECT_INCOMPATIBLE",
                "This SDK requires file-access API version 1 with list, stat, read, upload, download and mkdir support.",
            ));
        }
        if capabilities.synchronization.as_ref().is_some_and(|sync| {
            sync.get("available").and_then(Value::as_bool) == Some(true)
                && sync.get("api_version").and_then(Value::as_u64) != Some(1)
        }) {
            return Err(OpxError::new(
                "OPX_CONNECT_INCOMPATIBLE",
                "This SDK supports synchronization API version 1 only.",
            ));
        }
        Ok(Self {
            binary: Arc::new(binary),
            version: Arc::new(version),
            capabilities: Arc::new(capabilities),
        })
    }
    pub fn executable_path(&self) -> &Path {
        self.binary.as_path()
    }
    pub fn system(&self) -> SystemApi {
        SystemApi {
            client: self.clone(),
        }
    }
    pub async fn servers(&self) -> Result<Vec<Server>> {
        let data = self
            .request(vec!["list".into(), "--json".into()], "list")
            .await?;
        serde_json::from_value(
            data.get("servers")
                .cloned()
                .ok_or_else(|| invalid_response("registered servers"))?,
        )
        .map_err(|_| invalid_response("registered servers"))
    }
    pub fn server(&self, server_id: Uuid) -> ServerApi {
        ServerApi {
            client: self.clone(),
            id: server_id.to_string(),
        }
    }
    pub fn sync(&self) -> SyncApi {
        SyncApi {
            client: self.clone(),
        }
    }
    pub fn storage(&self) -> StorageApi {
        StorageApi {
            client: self.clone(),
        }
    }
    async fn request(&self, args: Vec<String>, command: &'static str) -> Result<Value> {
        let binary = self.binary.as_ref().clone();
        task::spawn_blocking(move || run_json(&binary, command, &args))
            .await
            .map_err(|_| OpxError::new("SDK_WORKER_FAILED", "OPX Connect request worker failed."))?
    }
    async fn typed<T: DeserializeOwned>(
        &self,
        args: Vec<String>,
        command: &'static str,
    ) -> Result<T> {
        let data = self.request(args, command).await?;
        serde_json::from_value(data).map_err(|_| invalid_response("command data"))
    }
    fn require_storage_scope(&self) -> Result<()> {
        let supported = self.capabilities.file_access.as_ref().is_some_and(|files| {
            files.available
                && files
                    .additional
                    .get("storage_scope_version")
                    .and_then(Value::as_u64)
                    == Some(1)
        });
        if supported {
            Ok(())
        } else {
            Err(OpxError::new(
                "OPX_UNSUPPORTED_CAPABILITY",
                "The installed OPX Connect engine does not support enforced storage-root-scoped file operations.",
            ))
        }
    }
    fn require_transfer_capability(&self, name: &str) -> Result<()> {
        let files = self.capabilities.file_access.as_ref();
        let supported = files.is_some_and(|files| {
            files.available
                && files
                    .additional
                    .get("transfer_api_version")
                    .and_then(Value::as_u64)
                    == Some(2)
                && files
                    .additional
                    .get("transfer_progress")
                    .and_then(Value::as_bool)
                    == Some(true)
                && files.operations.iter().any(|operation| operation == name)
        });
        if supported {
            Ok(())
        } else {
            Err(OpxError::new(
                "OPX_UNSUPPORTED_CAPABILITY",
                format!(
                    "The installed OPX Connect engine does not support required file capability `{name}`."
                ),
            ))
        }
    }
    async fn transfer(
        &self,
        mut args: Vec<String>,
        command: &'static str,
        capability: &'static str,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        self.require_transfer_capability(capability)?;
        let cancel_directory = create_transfer_directory()?;
        let cancel_file = cancel_directory.join("cancel");
        let cancel_path = match local_path_argument(&cancel_file) {
            Ok(path) => path,
            Err(error) => {
                let _ = fs::remove_dir(&cancel_directory);
                return Err(error);
            }
        };
        args.extend([
            "--staged".into(),
            "--progress".into(),
            "--cancel-file".into(),
            cancel_path,
        ]);
        let binary = self.binary.as_ref().clone();
        let cancelled = options.cancelled.clone();
        let progress = options.progress.clone();
        let result = task::spawn_blocking(move || {
            run_json_with_transfer(&binary, command, &args, cancelled, progress, cancel_file)
        })
        .await
        .map_err(|_| OpxError::new("SDK_WORKER_FAILED", "OPX Connect transfer worker failed."))?;
        let _ = fs::remove_dir(cancel_directory);
        result
    }
    async fn managed_transfer<T: DeserializeOwned + Send + 'static>(
        &self,
        mut args: Vec<String>,
        command: &'static str,
        options: TransferOptions,
    ) -> Result<T> {
        let cancel_directory = create_transfer_directory()?;
        let cancel_file = cancel_directory.join("cancel");
        let cancel_path = match local_path_argument(&cancel_file) {
            Ok(path) => path,
            Err(error) => {
                let _ = fs::remove_dir(&cancel_directory);
                return Err(error);
            }
        };
        args.extend([
            "--progress".into(),
            "--cancel-file".into(),
            cancel_path,
            "--json".into(),
        ]);
        let binary = self.binary.as_ref().clone();
        let cancelled = options.cancelled.clone();
        let progress = options.progress.clone();
        let result = task::spawn_blocking(move || {
            run_json_with_transfer(&binary, command, &args, cancelled, progress, cancel_file)
        })
        .await
        .map_err(|_| {
            OpxError::new(
                "SDK_WORKER_FAILED",
                "Managed-storage transfer worker failed.",
            )
        })?;
        let _ = fs::remove_dir(cancel_directory);
        result
    }
}

pub struct SystemApi {
    client: OpxConnect,
}
impl SystemApi {
    pub async fn info(&self) -> Result<SystemInfo> {
        Ok(SystemInfo {
            version: (*self.client.version).clone(),
            capabilities: (*self.client.capabilities).clone(),
        })
    }
    pub async fn version(&self) -> Result<String> {
        Ok(self.info().await?.version)
    }
    pub async fn capabilities(&self) -> Result<Capabilities> {
        Ok((*self.client.capabilities).clone())
    }
    pub async fn manager_status(&self) -> Result<Value> {
        match self
            .client
            .request(
                vec!["daemon".into(), "status".into(), "--json".into()],
                "status",
            )
            .await
        {
            Ok(status) => Ok(status),
            Err(error)
                if matches!(
                    error.code.as_str(),
                    "MANAGER_NOT_RUNNING" | "IPC_CONNECTION_FAILED"
                ) =>
            {
                Ok(
                    serde_json::json!({"manager":{"available":false,"state":"stopped","paused":false},"servers":[]}),
                )
            }
            Err(error) => Err(error),
        }
    }
}

pub struct ServerApi {
    client: OpxConnect,
    id: String,
}
impl ServerApi {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub async fn info(&self) -> Result<Value> {
        self.client
            .request(vec![self.id.clone(), "--json".into()], "info")
            .await
    }
    pub fn connection(&self) -> ConnectionApi {
        ConnectionApi {
            client: self.client.clone(),
            id: self.id.clone(),
        }
    }
    pub fn files(&self) -> FilesApi {
        FilesApi {
            client: self.client.clone(),
            id: self.id.clone(),
        }
    }
}
pub struct ConnectionApi {
    client: OpxConnect,
    id: String,
}
impl ConnectionApi {
    pub async fn status(&self) -> Result<Value> {
        self.client.system().manager_status().await
    }
    async fn control(&self, op: &'static str) -> Result<Value> {
        self.client
            .request(vec![op.into(), self.id.clone(), "--json".into()], op)
            .await
    }
    pub async fn connect(&self) -> Result<Value> {
        self.control("connect").await
    }
    pub async fn disconnect(&self) -> Result<Value> {
        self.control("disconnect").await
    }
    pub async fn reconnect(&self) -> Result<Value> {
        self.control("reconnect").await
    }
    pub async fn test_fresh_authentication(&self) -> Result<Value> {
        self.client
            .request(
                vec![
                    "test".into(),
                    self.id.clone(),
                    "--fresh".into(),
                    "--json".into(),
                ],
                "test",
            )
            .await
    }
}
pub struct FilesApi {
    client: OpxConnect,
    id: String,
}
impl FilesApi {
    fn args(&self, operation: &str, path: &str) -> Vec<String> {
        vec![
            "files".into(),
            operation.into(),
            self.id.clone(),
            path.into(),
            "--json".into(),
        ]
    }
    pub async fn list(&self, path: &str) -> Result<DirectoryListing> {
        self.client
            .typed(self.args("list", path), "files list")
            .await
    }
    pub async fn stat(&self, path: &str) -> Result<Value> {
        self.client
            .request(self.args("stat", path), "files stat")
            .await
    }
    pub async fn read_text(&self, path: &str) -> Result<Value> {
        self.client
            .request(self.args("read", path), "files read")
            .await
    }
    pub async fn mkdir(&self, path: &str) -> Result<Value> {
        self.client
            .request(self.args("mkdir", path), "files mkdir")
            .await
    }
    pub async fn upload(&self, local: impl AsRef<Path>, remote: &str) -> Result<Value> {
        self.client
            .request(
                vec![
                    "files".into(),
                    "upload".into(),
                    self.id.clone(),
                    local_path_argument(local.as_ref())?,
                    remote.into(),
                    "--json".into(),
                ],
                "files upload",
            )
            .await
    }
    pub async fn upload_overwrite(&self, local: impl AsRef<Path>, remote: &str) -> Result<Value> {
        self.client
            .request(
                vec![
                    "files".into(),
                    "upload".into(),
                    self.id.clone(),
                    local_path_argument(local.as_ref())?,
                    remote.into(),
                    "--overwrite".into(),
                    "--json".into(),
                ],
                "files upload",
            )
            .await
    }
    pub async fn upload_verified(
        &self,
        local: impl AsRef<Path>,
        remote: &str,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        self.upload_verified_scoped(local, remote, None, options)
            .await
    }
    async fn upload_verified_scoped(
        &self,
        local: impl AsRef<Path>,
        remote: &str,
        storage_root: Option<&str>,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        if storage_root.is_some() {
            self.client.require_storage_scope()?;
        }
        let mut args = vec![
            "files".into(),
            "upload".into(),
            self.id.clone(),
            local_path_argument(local.as_ref())?,
            remote.into(),
            "--json".into(),
        ];
        if let Some(root) = storage_root {
            args.extend(["--storage-root".into(), root.into()]);
        }
        self.client
            .transfer(args, "files upload", "verified_upload", options)
            .await
    }
    pub async fn download(&self, remote: &str, local: impl AsRef<Path>) -> Result<Value> {
        self.client
            .request(
                vec![
                    "files".into(),
                    "download".into(),
                    self.id.clone(),
                    remote.into(),
                    local_path_argument(local.as_ref())?,
                    "--json".into(),
                ],
                "files download",
            )
            .await
    }
    pub async fn download_overwrite(&self, remote: &str, local: impl AsRef<Path>) -> Result<Value> {
        self.client
            .request(
                vec![
                    "files".into(),
                    "download".into(),
                    self.id.clone(),
                    remote.into(),
                    local_path_argument(local.as_ref())?,
                    "--overwrite".into(),
                    "--json".into(),
                ],
                "files download",
            )
            .await
    }
    pub async fn download_verified(
        &self,
        remote: &str,
        local: impl AsRef<Path>,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        self.download_verified_scoped(remote, local, None, options)
            .await
    }
    async fn download_verified_scoped(
        &self,
        remote: &str,
        local: impl AsRef<Path>,
        storage_root: Option<&str>,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        if storage_root.is_some() {
            self.client.require_storage_scope()?;
        }
        let mut args = vec![
            "files".into(),
            "download".into(),
            self.id.clone(),
            remote.into(),
            local_path_argument(local.as_ref())?,
            "--json".into(),
        ];
        if let Some(root) = storage_root {
            args.extend(["--storage-root".into(), root.into()]);
        }
        self.client
            .transfer(args, "files download", "verified_download", options)
            .await
    }
}

pub struct SyncApi {
    client: OpxConnect,
}
#[derive(Clone, Debug, Deserialize)]
pub struct SyncPlan {
    pub id: Uuid,
    pub plan_token: String,
    pub plan: Value,
    #[serde(flatten)]
    pub additional: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug)]
pub struct SyncApproval {
    profile_id: String,
    reviewed_plan_token: String,
}
impl SyncApproval {
    pub fn from_reviewed_plan(plan: &SyncPlan) -> Self {
        Self {
            profile_id: plan.id.to_string(),
            reviewed_plan_token: plan.plan_token.clone(),
        }
    }
}
#[derive(Clone, Debug)]
pub enum SyncDirection {
    Bidirectional,
    LocalToRemote,
    RemoteToLocal,
}
impl SyncDirection {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Bidirectional => "bidirectional",
            Self::LocalToRemote => "local_to_remote",
            Self::RemoteToLocal => "remote_to_local",
        }
    }
}
#[derive(Clone, Debug)]
pub struct NewSyncProfile {
    pub server_id: Uuid,
    pub name: String,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub direction: SyncDirection,
}
impl SyncApi {
    pub async fn list(&self) -> Result<Value> {
        self.client
            .request(
                vec!["sync".into(), "list".into(), "--json".into()],
                "sync list",
            )
            .await
    }
    pub async fn create(&self, profile: NewSyncProfile) -> Result<Value> {
        let local_path = profile
            .local_path
            .to_str()
            .ok_or_else(|| {
                OpxError::new(
                    "LOCAL_PATH_INVALID",
                    "The local synchronization path must be representable as UTF-8.",
                )
            })?
            .to_owned();
        let direction = profile.direction.as_str().to_owned();
        self.client
            .request(
                vec![
                    "sync".into(),
                    "add".into(),
                    profile.server_id.to_string(),
                    "--name".into(),
                    profile.name,
                    "--local".into(),
                    local_path,
                    "--remote".into(),
                    profile.remote_path,
                    "--direction".into(),
                    direction,
                    "--json".into(),
                ],
                "sync add",
            )
            .await
    }
    pub async fn plan(&self, id: &str) -> Result<SyncPlan> {
        self.client
            .typed(
                vec!["sync".into(), "plan".into(), id.into(), "--json".into()],
                "sync plan",
            )
            .await
    }
    pub async fn approve(&self, approval: SyncApproval, enable: bool) -> Result<Value> {
        let client = self.client.clone();
        let id = approval.profile_id.clone();
        let plan = self.plan(&id).await?;
        if plan.plan_token != approval.reviewed_plan_token {
            return Err(OpxError::new(
                "SYNC_PLAN_CHANGED",
                "The synchronization plan changed after review. Review the latest plan before approving.",
            ));
        }
        let mut args = vec!["sync".into(), "initialize".into(), id, "--confirm".into()];
        if enable {
            args.push("--enable".into());
        }
        args.push("--json".into());
        client.request(args, "sync initialize").await
    }
    pub async fn status(&self, id: &str) -> Result<Value> {
        self.profile_command("status", id, "sync status").await
    }
    pub async fn run(&self, id: &str) -> Result<Value> {
        self.profile_command("run", id, "sync run").await
    }
    pub async fn pause(&self, id: &str) -> Result<Value> {
        self.profile_command("pause", id, "sync pause").await
    }
    pub async fn resume(&self, id: &str) -> Result<Value> {
        self.profile_command("resume", id, "sync resume").await
    }
    pub async fn remove(&self, id: &str) -> Result<Value> {
        self.client
            .request(
                vec![
                    "sync".into(),
                    "remove".into(),
                    id.into(),
                    "--confirm".into(),
                    "--json".into(),
                ],
                "sync remove",
            )
            .await
    }
    async fn profile_command(
        &self,
        operation: &str,
        id: &str,
        command: &'static str,
    ) -> Result<Value> {
        self.client
            .request(
                vec!["sync".into(), operation.into(), id.into(), "--json".into()],
                command,
            )
            .await
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageBinding {
    pub app_id: String,
    pub server_id: Uuid,
    pub remote_root: String,
    pub created_at: u64,
    pub schema_version: u32,
}
pub struct StorageApi {
    client: OpxConnect,
}
pub struct AppStorage {
    client: OpxConnect,
    binding: StorageBinding,
}
impl StorageApi {
    pub async fn open(
        &self,
        app_id: &str,
        server_id: Uuid,
        approved_remote_root: Option<&str>,
    ) -> Result<AppStorage> {
        validate_app_id(app_id)?;
        if !self
            .client
            .servers()
            .await?
            .iter()
            .any(|server| server.id == server_id)
        {
            return Err(OpxError::new(
                "SERVER_NOT_FOUND",
                "The selected server is not currently registered in OPX Connect.",
            ));
        }
        let id = app_id.to_owned();
        let root = approved_remote_root.map(str::to_owned);
        let binding = task::spawn_blocking(move || open_binding(&id, server_id, root.as_deref()))
            .await
            .map_err(|_| {
                OpxError::new("SDK_WORKER_FAILED", "Application-storage worker failed.")
            })??;
        Ok(AppStorage {
            client: self.client.clone(),
            binding,
        })
    }
    pub async fn managed_capabilities(
        &self,
        server_id: Uuid,
    ) -> Result<ManagedStorageCapabilities> {
        self.client
            .typed(
                vec![
                    "managed-storage".into(),
                    "capabilities".into(),
                    server_id.to_string(),
                    "--json".into(),
                ],
                "storage managed capabilities",
            )
            .await
    }
    pub async fn open_managed(
        &self,
        app_id: &str,
        server_id: Uuid,
        storage_class: Option<&str>,
    ) -> Result<ManagedAppStorage> {
        validate_app_id(app_id)?;
        if !self
            .client
            .servers()
            .await?
            .iter()
            .any(|server| server.id == server_id)
        {
            return Err(OpxError::new(
                "SERVER_NOT_FOUND",
                "The selected server is not currently registered in OPX Connect.",
            ));
        }
        let capabilities = self.managed_capabilities(server_id).await?;
        if !capabilities.available || capabilities.protocol_version != 1 {
            return Err(OpxError::new(
                "OPX_MANAGED_STORAGE_UNSUPPORTED",
                "The selected server does not offer a compatible OPX managed-storage service.",
            ));
        }
        let class = storage_class.unwrap_or("default");
        if !capabilities
            .storage_classes
            .iter()
            .any(|available| available == class)
        {
            return Err(OpxError::new(
                "OPX_STORAGE_CLASS_UNAVAILABLE",
                "The requested storage class is not currently available on this server.",
            ));
        }
        let mut args = vec![
            "managed-storage".into(),
            "open".into(),
            server_id.to_string(),
            app_id.into(),
        ];
        if let Some(class) = storage_class {
            args.extend(["--storage-class".into(), class.into()]);
        }
        args.push("--json".into());
        let binding: ManagedNamespaceBinding =
            self.client.typed(args, "storage managed open").await?;
        Ok(ManagedAppStorage {
            client: self.client.clone(),
            server_id,
            app_id: app_id.to_owned(),
            storage_class: binding.storage_class,
            namespace_id: binding.namespace_id,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagedStorageCapabilities {
    pub protocol_version: u64,
    pub available: bool,
    pub operations: Vec<String>,
    pub storage_classes: Vec<String>,
    pub authorization_boundary: Option<String>,
    pub maximum_concurrent_transfers: Option<usize>,
    pub maximum_object_bytes: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct ManagedNamespaceBinding {
    namespace_id: String,
    app_id: String,
    storage_class: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagedObject {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub available: bool,
    #[serde(default)]
    pub lifecycle_state: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagedObjectPage {
    pub objects: Vec<ManagedObject>,
    pub next_after: Option<String>,
    pub limit: u16,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagedUploadResult {
    pub transfer_id: Uuid,
    pub object_id: String,
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub state: String,
}
pub struct ManagedAppStorage {
    client: OpxConnect,
    server_id: Uuid,
    app_id: String,
    storage_class: String,
    namespace_id: String,
}
impl ManagedAppStorage {
    pub fn namespace_id(&self) -> &str {
        &self.namespace_id
    }
    pub fn storage_class(&self) -> &str {
        &self.storage_class
    }
    pub async fn list(
        &self,
        after_name: Option<&str>,
        limit: Option<u16>,
    ) -> Result<ManagedObjectPage> {
        let mut args = vec![
            "managed-storage".into(),
            "list".into(),
            self.server_id.to_string(),
            self.app_id.clone(),
        ];
        if let Some(name) = after_name {
            args.extend(["--after-name".into(), name.into()]);
        }
        if let Some(limit) = limit {
            args.extend(["--limit".into(), limit.to_string()]);
        }
        args.push("--json".into());
        self.client.typed(args, "storage managed list").await
    }
    pub async fn stat(&self, name: &str) -> Result<ManagedObject> {
        self.client
            .typed(
                vec![
                    "managed-storage".into(),
                    "stat".into(),
                    self.server_id.to_string(),
                    self.app_id.clone(),
                    name.into(),
                    "--json".into(),
                ],
                "storage managed stat",
            )
            .await
    }
    pub async fn upload(
        &self,
        local: impl AsRef<Path>,
        name: &str,
        options: TransferOptions,
    ) -> Result<ManagedUploadResult> {
        let path = local_path_argument(local.as_ref())?;
        let args = vec![
            "managed-storage".into(),
            "upload".into(),
            self.server_id.to_string(),
            self.app_id.clone(),
            name.into(),
            path,
            "--storage-class".into(),
            self.storage_class.clone(),
        ];
        self.client
            .managed_transfer(args, "storage managed upload", options)
            .await
    }
    pub async fn download(
        &self,
        name: &str,
        local: impl AsRef<Path>,
        options: TransferOptions,
    ) -> Result<ManagedObject> {
        let path = local_path_argument(local.as_ref())?;
        let args = vec![
            "managed-storage".into(),
            "download".into(),
            self.server_id.to_string(),
            self.app_id.clone(),
            name.into(),
            path,
        ];
        self.client
            .managed_transfer(args, "storage managed download", options)
            .await
    }
    pub async fn delete(&self, name: &str) -> Result<Value> {
        self.client
            .request(
                vec![
                    "managed-storage".into(),
                    "delete".into(),
                    self.server_id.to_string(),
                    self.app_id.clone(),
                    name.into(),
                    "--json".into(),
                ],
                "storage managed delete",
            )
            .await
    }
    pub async fn transfer_status(&self, id: Uuid) -> Result<Value> {
        self.client
            .request(
                vec![
                    "managed-storage".into(),
                    "transfer-status".into(),
                    self.server_id.to_string(),
                    self.app_id.clone(),
                    id.to_string(),
                    "--json".into(),
                ],
                "storage managed transfer-status",
            )
            .await
    }
    pub async fn diagnostics(&self) -> Result<Value> {
        self.client
            .request(
                vec![
                    "managed-storage".into(),
                    "diagnostics".into(),
                    self.server_id.to_string(),
                    "--json".into(),
                ],
                "storage managed diagnostics",
            )
            .await
    }
}
impl AppStorage {
    pub fn binding(&self) -> &StorageBinding {
        &self.binding
    }
    fn remote(&self, relative: &str) -> Result<String> {
        validate_relative_path(relative)?;
        Ok(if relative == "." {
            self.binding.remote_root.clone()
        } else {
            format!(
                "{}/{}",
                self.binding.remote_root.trim_end_matches('/'),
                relative
            )
        })
    }
    pub async fn list(&self, relative: &str) -> Result<DirectoryListing> {
        self.client
            .server(self.binding.server_id)
            .files()
            .list(&self.remote(relative)?)
            .await
    }
    pub async fn mkdir(&self, relative: &str) -> Result<Value> {
        self.client
            .server(self.binding.server_id)
            .files()
            .mkdir(&self.remote(relative)?)
            .await
    }
    pub async fn upload(&self, local: impl AsRef<Path>, relative: &str) -> Result<Value> {
        self.client
            .server(self.binding.server_id)
            .files()
            .upload(local, &self.remote(relative)?)
            .await
    }
    pub async fn download(&self, relative: &str, local: impl AsRef<Path>) -> Result<Value> {
        self.client
            .server(self.binding.server_id)
            .files()
            .download(&self.remote(relative)?, local)
            .await
    }
    pub async fn list_scoped(&self, relative: &str) -> Result<DirectoryListing> {
        self.client.require_storage_scope()?;
        validate_relative_path(relative)?;
        self.client
            .typed(
                vec![
                    "files".into(),
                    "list".into(),
                    self.binding.server_id.to_string(),
                    relative.into(),
                    "--storage-root".into(),
                    self.binding.remote_root.clone(),
                    "--json".into(),
                ],
                "files list",
            )
            .await
    }
    pub async fn mkdir_scoped(&self, relative: &str) -> Result<Value> {
        self.client.require_storage_scope()?;
        validate_relative_path(relative)?;
        self.client
            .request(
                vec![
                    "files".into(),
                    "mkdir".into(),
                    self.binding.server_id.to_string(),
                    relative.into(),
                    "--storage-root".into(),
                    self.binding.remote_root.clone(),
                    "--json".into(),
                ],
                "files mkdir",
            )
            .await
    }
    pub async fn upload_verified(
        &self,
        local: impl AsRef<Path>,
        relative: &str,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        validate_relative_path(relative)?;
        self.client
            .server(self.binding.server_id)
            .files()
            .upload_verified_scoped(local, relative, Some(&self.binding.remote_root), options)
            .await
    }
    pub async fn download_verified(
        &self,
        relative: &str,
        local: impl AsRef<Path>,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        validate_relative_path(relative)?;
        self.client
            .server(self.binding.server_id)
            .files()
            .download_verified_scoped(relative, local, Some(&self.binding.remote_root), options)
            .await
    }
    pub async fn delete(&self, relative: &str) -> Result<Value> {
        self.client.require_storage_scope()?;
        validate_relative_path(relative)?;
        self.client
            .request(
                vec![
                    "files".into(),
                    "delete".into(),
                    self.binding.server_id.to_string(),
                    relative.into(),
                    "--storage-root".into(),
                    self.binding.remote_root.clone(),
                    "--json".into(),
                ],
                "files delete",
            )
            .await
    }
    pub async fn read_json_scoped<T: DeserializeOwned>(&self, relative: &str) -> Result<T> {
        self.client.require_storage_scope()?;
        validate_relative_path(relative)?;
        let value = self
            .client
            .request(
                vec![
                    "files".into(),
                    "read".into(),
                    self.binding.server_id.to_string(),
                    relative.into(),
                    "--storage-root".into(),
                    self.binding.remote_root.clone(),
                    "--json".into(),
                ],
                "files read",
            )
            .await?;
        let content = value
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_response("text file content"))?;
        if content.len() > JSON_FILE_LIMIT {
            return Err(OpxError::new(
                "APP_STORAGE_JSON_TOO_LARGE",
                "Application JSON records are limited to 1 MiB.",
            ));
        }
        serde_json::from_str(content).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_JSON_INVALID",
                "The remote application record is not valid JSON.",
            )
        })
    }
    pub async fn create_json_verified<T: Serialize>(
        &self,
        relative: &str,
        value: &T,
        options: TransferOptions,
    ) -> Result<TransferResult> {
        validate_relative_path(relative)?;
        let json = serde_json::to_vec(value).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_JSON_INVALID",
                "The application record could not be serialized as JSON.",
            )
        })?;
        if json.len() > JSON_FILE_LIMIT {
            return Err(OpxError::new(
                "APP_STORAGE_JSON_TOO_LARGE",
                "Application JSON records are limited to 1 MiB.",
            ));
        }
        let local = temporary_json(&json)?;
        let result = self
            .client
            .server(self.binding.server_id)
            .files()
            .upload_verified_scoped(&local, relative, Some(&self.binding.remote_root), options)
            .await;
        let _ = fs::remove_file(local);
        result
    }
    pub async fn read_json<T: DeserializeOwned>(&self, relative: &str) -> Result<T> {
        let value = self
            .client
            .server(self.binding.server_id)
            .files()
            .read_text(&self.remote(relative)?)
            .await?;
        let content = value
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_response("text file content"))?;
        if content.len() > JSON_FILE_LIMIT {
            return Err(OpxError::new(
                "APP_STORAGE_JSON_TOO_LARGE",
                "Application JSON records are limited to 1 MiB.",
            ));
        }
        serde_json::from_str(content).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_JSON_INVALID",
                "The remote application record is not valid JSON.",
            )
        })
    }
    pub async fn create_json<T: Serialize>(&self, relative: &str, value: &T) -> Result<Value> {
        let json = serde_json::to_vec(value).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_JSON_INVALID",
                "The application record could not be serialized as JSON.",
            )
        })?;
        if json.len() > JSON_FILE_LIMIT {
            return Err(OpxError::new(
                "APP_STORAGE_JSON_TOO_LARGE",
                "Application JSON records are limited to 1 MiB.",
            ));
        }
        let path = self.remote(relative)?;
        let local = temporary_json(&json)?;
        let result = self
            .client
            .server(self.binding.server_id)
            .files()
            .upload(&local, &path)
            .await;
        let _ = fs::remove_file(local);
        result
    }
    pub async fn replace_json<T: Serialize>(&self, _relative: &str, _value: &T) -> Result<Value> {
        Err(OpxError::new(
            "APP_STORAGE_SAFE_REPLACE_UNAVAILABLE",
            "Safe staged remote replacement is not exposed by this OPX Connect CLI version; the existing JSON record was not overwritten.",
        ))
    }
}

fn temporary_json(bytes: &[u8]) -> Result<PathBuf> {
    let base = env::temp_dir();
    let path = base.join(format!("opx-sdk-record-{}.json", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|_| {
        OpxError::new(
            "APP_STORAGE_LOCAL_IO",
            "Could not prepare an application JSON record.",
        )
    })?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| {
            OpxError::new(
                "APP_STORAGE_LOCAL_IO",
                "Could not write an application JSON record.",
            )
        })?;
    Ok(path)
}
fn validate_app_id(id: &str) -> Result<()> {
    let valid = id.len() <= 255
        && id.split('.').count() >= 2
        && id.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        });
    if valid {
        Ok(())
    } else {
        Err(OpxError::new(
            "APP_STORAGE_APP_ID_INVALID",
            "Application identifiers must be reverse-domain-style lowercase ASCII identifiers.",
        ))
    }
}
fn valid_storage_root(path: &str) -> bool {
    if path.is_empty()
        || path.contains('\\')
        || (path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.as_bytes().get(1) == Some(&b':'))
        || path.as_bytes().contains(&0)
    {
        return false;
    }
    if path == "." || path == "/" {
        return true;
    }
    let relative = path.strip_prefix('/').unwrap_or(path);
    !relative.ends_with('/')
        && relative
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
pub fn validate_relative_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || (path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.as_bytes().get(1) == Some(&b':'))
        || path.as_bytes().contains(&0)
        || path.contains('\\')
        || (path != "."
            && path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".."))
    {
        return Err(OpxError::new(
            "APP_STORAGE_PATH_INVALID",
            "Application-storage paths must be unambiguous relative POSIX paths without traversal.",
        ));
    }
    Ok(())
}
fn open_binding(app_id: &str, server_id: Uuid, root: Option<&str>) -> Result<StorageBinding> {
    validate_app_id(app_id)?;
    if root.is_none() {
        let existing_path = config_file_path()?;
        match fs::symlink_metadata(existing_path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(OpxError::new(
                    "APP_STORAGE_APPROVAL_REQUIRED",
                    "Select and approve a remote OPX storage root before creating this application's binding.",
                ));
            }
            Err(_) => {
                return Err(OpxError::new(
                    "APP_STORAGE_CONFIG_INVALID",
                    "Could not inspect application storage bindings.",
                ));
            }
        }
    }
    let approved_root = match root {
        Some(value) => {
            if !valid_storage_root(value) {
                return Err(OpxError::new(
                    "APP_STORAGE_ROOT_INVALID",
                    "The approved remote storage root is invalid or ambiguous.",
                ));
            }
            value.to_owned()
        }
        None => String::new(),
    };
    let path = config_file()?;
    let _guard = STORAGE_LOCK.lock().map_err(|_| {
        OpxError::new(
            "APP_STORAGE_LOCK_FAILED",
            "Application storage configuration is unavailable.",
        )
    })?;
    let _file_lock = lock_binding_file(&path)?;
    let path_exists = match fs::symlink_metadata(&path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage configuration could not be inspected.",
            ));
        }
    };
    let mut entries: Vec<StorageBinding> = if path_exists {
        let meta = fs::symlink_metadata(&path).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage configuration could not be inspected.",
            )
        })?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > APP_STORAGE_LIMIT {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage configuration is not a bounded regular file.",
            ));
        }
        let data: Value = serde_json::from_slice(&fs::read(&path).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage configuration could not be read.",
            )
        })?)
        .map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage configuration is invalid.",
            )
        })?;
        if data.get("schema_version").and_then(Value::as_u64) != Some(1) {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_VERSION",
                "Application storage configuration uses an unsupported schema version.",
            ));
        }
        serde_json::from_value(data.get("bindings").cloned().unwrap_or(Value::Null)).map_err(
            |_| {
                OpxError::new(
                    "APP_STORAGE_CONFIG_INVALID",
                    "Application storage bindings are invalid.",
                )
            },
        )?
    } else {
        Vec::new()
    };
    let mut app_ids = HashSet::new();
    for entry in &entries {
        if entry.schema_version != 1
            || validate_app_id(&entry.app_id).is_err()
            || !valid_storage_root(&entry.remote_root)
            || !app_ids.insert(entry.app_id.as_str())
        {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_INVALID",
                "Application storage bindings contain invalid or duplicate entries.",
            ));
        }
    }
    if let Some(existing) = entries.iter().find(|entry| entry.app_id == app_id) {
        if existing.server_id != server_id {
            return Err(OpxError::new(
                "APP_STORAGE_BINDING_SERVER_MISMATCH",
                "This application is already bound to a different server; explicitly review and change its binding.",
            ));
        }
        if root.is_some() && existing.remote_root != approved_root {
            return Err(OpxError::new(
                "APP_STORAGE_BINDING_ROOT_MISMATCH",
                "This application already has a different approved storage root.",
            ));
        }
        return Ok(existing.clone());
    }
    if root.is_none() {
        return Err(OpxError::new(
            "APP_STORAGE_APPROVAL_REQUIRED",
            "Select and approve a remote OPX storage root before creating this application's binding.",
        ));
    }
    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let binding = StorageBinding {
        app_id: app_id.into(),
        server_id,
        remote_root: approved_root,
        created_at,
        schema_version: 1,
    };
    entries.push(binding.clone());
    write_bindings(&path, &entries)?;
    Ok(binding)
}
fn config_file_path() -> Result<PathBuf> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "Could not locate the current user's OPX configuration directory.",
            )
        })?;
    Ok(PathBuf::from(home).join(".opx/config/application-storage.json"))
}
fn config_file() -> Result<PathBuf> {
    let path = config_file_path()?;
    let opx_directory = path.parent().and_then(Path::parent).ok_or_else(|| {
        OpxError::new(
            "APP_STORAGE_CONFIG_UNAVAILABLE",
            "The OPX application-storage configuration path is invalid.",
        )
    })?;
    let directory = path.parent().ok_or_else(|| {
        OpxError::new(
            "APP_STORAGE_CONFIG_UNAVAILABLE",
            "The OPX application-storage configuration path is invalid.",
        )
    })?;
    ensure_private_directory(opx_directory)?;
    ensure_private_directory(directory)?;
    Ok(path)
}
struct BindingLock(PathBuf);
impl Drop for BindingLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}
fn lock_binding_file(path: &Path) -> Result<BindingLock> {
    let lock_path = path.with_file_name("application-storage.mutex");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match fs::create_dir(&lock_path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::{MetadataExt, PermissionsExt};
                    let metadata = match fs::symlink_metadata(&lock_path) {
                        Ok(metadata) => metadata,
                        Err(_) => {
                            let _ = fs::remove_dir(&lock_path);
                            return Err(OpxError::new(
                                "APP_STORAGE_LOCK_FAILED",
                                "Could not inspect the application storage lock.",
                            ));
                        }
                    };
                    if metadata.uid() != unsafe { geteuid() } {
                        let _ = fs::remove_dir(&lock_path);
                        return Err(OpxError::new(
                            "APP_STORAGE_LOCK_FAILED",
                            "The application storage lock is not owned by the current user.",
                        ));
                    }
                    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o700)).map_err(
                        |_| {
                            let _ = fs::remove_dir(&lock_path);
                            OpxError::new(
                                "APP_STORAGE_LOCK_FAILED",
                                "Could not secure the application storage lock.",
                            )
                        },
                    )?;
                }
                return Ok(BindingLock(lock_path));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if Instant::now() >= deadline {
                    return Err(OpxError::new(
                        "APP_STORAGE_LOCK_FAILED",
                        "Another process is updating application storage, or a stale lock needs manual review.",
                    ));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                return Err(OpxError::new(
                    "APP_STORAGE_LOCK_FAILED",
                    "Could not create the application storage lock.",
                ));
            }
        }
    }
}
fn ensure_private_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "The OPX application-storage directory is not a normal directory.",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(path)
            .map_err(|_| {
                OpxError::new(
                    "APP_STORAGE_CONFIG_UNAVAILABLE",
                    "Could not create the OPX application-storage configuration directory.",
                )
            })?,
        Err(_) => {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "Could not inspect the OPX application-storage configuration directory.",
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = fs::symlink_metadata(path).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "Could not inspect the OPX application-storage configuration directory.",
            )
        })?;
        if metadata.uid() != unsafe { geteuid() } {
            return Err(OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "The OPX application-storage directory is not owned by the current user.",
            ));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_UNAVAILABLE",
                "Could not secure the OPX application-storage configuration directory.",
            )
        })?;
    }
    Ok(())
}
fn write_bindings(path: &Path, bindings: &[StorageBinding]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        OpxError::new(
            "APP_STORAGE_CONFIG_UNAVAILABLE",
            "The OPX configuration path is invalid.",
        )
    })?;
    let temporary = parent.join(format!(".application-storage-{}.tmp", Uuid::new_v4()));
    let bytes =
        serde_json::to_vec_pretty(&serde_json::json!({"schema_version":1,"bindings":bindings}))
            .map_err(|_| {
                OpxError::new(
                    "APP_STORAGE_CONFIG_INVALID",
                    "Application storage bindings could not be serialized.",
                )
            })?;
    if bytes.len() as u64 > APP_STORAGE_LIMIT {
        return Err(OpxError::new(
            "APP_STORAGE_CONFIG_INVALID",
            "Application storage configuration exceeds its size limit.",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|_| {
        OpxError::new(
            "APP_STORAGE_CONFIG_WRITE_FAILED",
            "Could not create an application storage configuration update.",
        )
    })?;
    let written = file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_WRITE_FAILED",
                "Could not save application storage bindings.",
            )
        });
    drop(file);
    written?;
    #[cfg(unix)]
    if path.exists() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|_| {
            OpxError::new(
                "APP_STORAGE_CONFIG_WRITE_FAILED",
                "Could not secure application storage configuration permissions.",
            )
        })?;
    }
    fs::rename(&temporary, path).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        OpxError::new(
            "APP_STORAGE_CONFIG_WRITE_FAILED",
            "Could not finalize application storage bindings.",
        )
    })
}

struct ProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    exceeded: bool,
}
fn drain<R: Read>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut exceeded = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let keep = limit.saturating_sub(bytes.len());
                bytes.extend_from_slice(&buffer[..n.min(keep)]);
                exceeded |= n > keep;
            }
        }
    }
    (bytes, exceeded)
}
fn drain_progress<R: Read>(
    reader: R,
    limit: usize,
    progress: Option<Arc<dyn Fn(TransferProgress) + Send + Sync>>,
) -> (Vec<u8>, bool) {
    let mut reader = BufReader::new(reader);
    let mut bytes = Vec::new();
    let mut line = Vec::new();
    let mut exceeded = false;
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if let Some(payload) = line.strip_prefix(b"OPX_PROGRESS ") {
                    if let Ok(event) = serde_json::from_slice::<TransferProgress>(payload)
                        && let Some(callback) = &progress
                    {
                        let _ = catch_unwind(AssertUnwindSafe(|| callback(event)));
                    }
                    continue;
                }
                let keep = limit.saturating_sub(bytes.len());
                bytes.extend_from_slice(&line[..line.len().min(keep)]);
                exceeded |= line.len() > keep;
            }
        }
    }
    (bytes, exceeded)
}

fn run_process(binary: &Path, args: &[&str], timeout: Duration) -> Result<ProcessOutput> {
    run_process_with_progress(binary, args, timeout, None, None, None)
}

fn run_process_with_progress(
    binary: &Path,
    args: &[&str],
    timeout: Duration,
    progress: Option<Arc<dyn Fn(TransferProgress) + Send + Sync>>,
    cancellation: Option<Arc<AtomicBool>>,
    cancel_file: Option<PathBuf>,
) -> Result<ProcessOutput> {
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| {
            OpxError::new(
                "OPX_CONNECT_CANNOT_RUN",
                "OPX Connect could not be started. Check the selected executable and permissions.",
            )
        })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        OpxError::new("OPX_PROCESS_ERROR", "Could not capture OPX Connect output.")
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "Could not capture OPX Connect diagnostics.",
        )
    })?;
    let out_thread = thread::spawn(move || drain(stdout, STDOUT_LIMIT));
    let err_thread = thread::spawn(move || drain_progress(stderr, STDERR_LIMIT, progress));
    let deadline = Instant::now() + timeout;
    let mut marker_created = false;
    let status = loop {
        if cancellation
            .as_ref()
            .is_some_and(|token| token.load(Ordering::SeqCst))
            && !marker_created
        {
            if let Some(path) = &cancel_file {
                use std::fs::OpenOptions;
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                if let Ok(mut marker) = options.open(path) {
                    let _ = marker.write_all(b"cancel");
                    let _ = marker.sync_all();
                }
            }
            marker_created = true;
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|_| OpxError::new("OPX_PROCESS_ERROR", "Could not wait for OPX Connect."))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            if let Some(path) = &cancel_file {
                let _ = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path);
                thread::sleep(Duration::from_secs(2));
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(path) = &cancel_file {
                let _ = fs::remove_file(path);
            }
            return Err(OpxError::new(
                "OPX_CONNECT_TIMEOUT",
                "OPX Connect did not respond within the allowed time.",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    if let Some(path) = &cancel_file {
        let _ = fs::remove_file(path);
    }
    let (stdout, out_exceeded) = out_thread.join().map_err(|_| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "OPX Connect output reader stopped unexpectedly.",
        )
    })?;
    let (_, err_exceeded) = err_thread.join().map_err(|_| {
        OpxError::new(
            "OPX_PROCESS_ERROR",
            "OPX Connect diagnostics reader stopped unexpectedly.",
        )
    })?;
    Ok(ProcessOutput {
        status,
        stdout,
        exceeded: out_exceeded || err_exceeded,
    })
}
fn run_json(binary: &Path, command: &str, args: &[String]) -> Result<Value> {
    run_json_with_timeout(binary, command, args, Duration::from_secs(120))
}
fn run_json_with_timeout(
    binary: &Path,
    command: &str,
    args: &[String],
    timeout: Duration,
) -> Result<Value> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_process(binary, &refs, timeout)?;
    if output.exceeded {
        return Err(OpxError::new(
            "OPX_RESPONSE_TOO_LARGE",
            "OPX Connect returned more output than the SDK limit.",
        ));
    }
    let envelope: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| OpxError::new("OPX_INVALID_RESPONSE", "OPX Connect returned invalid JSON."))?;
    if envelope.get("schema_version").and_then(Value::as_u64) != Some(SCHEMA_VERSION)
        || envelope.get("command").and_then(Value::as_str) != Some(command)
    {
        return Err(OpxError::new(
            "OPX_CONNECT_INCOMPATIBLE",
            "OPX Connect returned an unsupported CLI schema or command response.",
        ));
    }
    if envelope.get("ok").and_then(Value::as_bool) != Some(true) || !output.status.success() {
        let error = envelope.get("error");
        return Err(OpxError::new(
            error
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("OPX_OPERATION_FAILED"),
            error
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("OPX Connect operation failed."),
        ));
    }
    envelope
        .get("data")
        .cloned()
        .ok_or_else(|| invalid_response("data"))
}
fn run_json_with_transfer<T: DeserializeOwned>(
    binary: &Path,
    command: &str,
    args: &[String],
    cancelled: Arc<AtomicBool>,
    progress: Option<Arc<dyn Fn(TransferProgress) + Send + Sync>>,
    cancel_file: PathBuf,
) -> Result<T> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_process_with_progress(
        binary,
        &refs,
        Duration::from_secs(30 * 60),
        progress,
        Some(cancelled),
        Some(cancel_file),
    )?;
    if output.exceeded {
        return Err(OpxError::new(
            "OPX_RESPONSE_TOO_LARGE",
            "OPX Connect returned more output than the SDK limit.",
        ));
    }
    let envelope: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| OpxError::new("OPX_INVALID_RESPONSE", "OPX Connect returned invalid JSON."))?;
    if envelope.get("schema_version").and_then(Value::as_u64) != Some(SCHEMA_VERSION)
        || envelope.get("command").and_then(Value::as_str) != Some(command)
    {
        return Err(OpxError::new(
            "OPX_CONNECT_INCOMPATIBLE",
            "OPX Connect returned an unsupported CLI schema or command response.",
        ));
    }
    if envelope.get("ok").and_then(Value::as_bool) != Some(true) || !output.status.success() {
        let error = envelope.get("error");
        return Err(OpxError::new(
            error
                .and_then(|value| value.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("OPX_OPERATION_FAILED"),
            error
                .and_then(|value| value.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("OPX Connect operation failed."),
        ));
    }
    serde_json::from_value(
        envelope
            .get("data")
            .cloned()
            .ok_or_else(|| invalid_response("data"))?,
    )
    .map_err(|_| invalid_response("transfer result"))
}

fn create_transfer_directory() -> Result<PathBuf> {
    for _ in 0..8 {
        let path = env::temp_dir().join(format!("opx-sdk-transfer-{}", Uuid::new_v4()));
        match fs::create_dir(&path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::{MetadataExt, PermissionsExt};
                    if fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).is_err() {
                        let _ = fs::remove_dir(&path);
                        return Err(OpxError::new(
                            "TRANSFER_LOCAL_STAGING_FAILED",
                            "Could not secure the private transfer control directory.",
                        ));
                    }
                    let metadata = match fs::symlink_metadata(&path) {
                        Ok(metadata) => metadata,
                        Err(_) => {
                            let _ = fs::remove_dir(&path);
                            return Err(OpxError::new(
                                "TRANSFER_LOCAL_STAGING_FAILED",
                                "Could not verify the transfer control directory.",
                            ));
                        }
                    };
                    if !metadata.is_dir()
                        || metadata.file_type().is_symlink()
                        || metadata.uid() != unsafe { geteuid() }
                    {
                        let _ = fs::remove_dir(&path);
                        return Err(OpxError::new(
                            "TRANSFER_LOCAL_STAGING_FAILED",
                            "The transfer control directory is not a private directory owned by the current user.",
                        ));
                    }
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err(OpxError::new(
                    "TRANSFER_LOCAL_STAGING_FAILED",
                    "Could not create a private transfer control directory.",
                ));
            }
        }
    }
    Err(OpxError::new(
        "TRANSFER_LOCAL_STAGING_FAILED",
        "Could not allocate a unique transfer control directory.",
    ))
}

fn local_path_argument(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        OpxError::new(
            "LOCAL_PATH_INVALID",
            "The local path must be representable as UTF-8 by the OPX Connect CLI.",
        )
    })
}
fn invalid_response(field: &str) -> OpxError {
    OpxError::new(
        "OPX_INVALID_RESPONSE",
        format!("OPX Connect returned invalid {field}."),
    )
}
fn executable_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        candidates.push(PathBuf::from(home).join(".opx/bin/opx-connect"));
    }
    #[cfg(target_os = "macos")]
    for location in [
        "/opt/homebrew/bin/opx-connect",
        "/usr/local/bin/opx-connect",
    ] {
        candidates.push(PathBuf::from(location));
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            candidates.push(dir.join("opx-connect"));
        }
    }
    candidates.dedup();
    candidates
}
fn safe_executable(path: &Path) -> bool {
    if env::temp_dir()
        .canonicalize()
        .is_ok_and(|temp| path.starts_with(temp))
    {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != unsafe { geteuid() }
            || meta.permissions().mode() & 0o022 != 0
            || meta.permissions().mode() & 0o111 == 0
        {
            return false;
        }
    }
    let mut parent = path.parent();
    while let Some(dir) = parent {
        let Ok(meta) = fs::metadata(dir) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o022 != 0 {
                return false;
            }
        }
        parent = dir.parent();
    }
    true
}
#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn application_paths_reject_traversal_and_ambiguity() {
        assert!(validate_relative_path("Documents/客户 01.pdf").is_ok());
        assert!(validate_relative_path("../other").is_err());
        assert!(validate_relative_path("a//b").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());
        assert!(validate_relative_path("C:/outside").is_err());
        assert!(validate_relative_path("a\\b").is_err());
        assert!(validate_relative_path("a\0b").is_err());
        assert!(validate_relative_path(".").is_ok());
        assert!(valid_storage_root("/home/user/OPX"));
        assert!(!valid_storage_root("//home/user"));
        assert!(!valid_storage_root("../outside"));
    }
    #[test]
    fn app_ids_are_validated() {
        assert!(validate_app_id("com.opx.business").is_ok());
        assert!(validate_app_id("bad..id").is_err());
        assert!(validate_app_id("../etc").is_err());
    }
}
