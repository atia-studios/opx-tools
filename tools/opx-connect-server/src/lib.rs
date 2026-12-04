pub mod config;
mod db;
mod volume;

use opx_connect_protocol::{Operation, Response, VERSION, decode_request, read_frame, write_frame};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::AsRawFd;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const IO_BUFFER_SIZE: usize = 256 * 1024;
const MAX_LIST_LIMIT: u16 = 1000;
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub struct ServerError {
    pub code: &'static str,
    pub message: String,
}
impl ServerError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
impl From<rusqlite::Error> for ServerError {
    fn from(_: rusqlite::Error) -> Self {
        Self::new(
            "OPX_STORAGE_DATABASE_ERROR",
            "Managed storage metadata operation failed.",
        )
    }
}
impl From<io::Error> for ServerError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::new(
                "OPX_STORAGE_VOLUME_UNAVAILABLE",
                "A registered storage volume or managed object is unavailable.",
            )
        } else if error.raw_os_error() == Some(libc::ENOSPC) {
            Self::new(
                "OPX_STORAGE_INSUFFICIENT_STORAGE",
                "The selected storage volume ran out of available space.",
            )
        } else {
            Self::new(
                "OPX_STORAGE_IO_ERROR",
                format!("A managed storage filesystem operation failed: {error}"),
            )
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64
}
fn db_open(config: &config::ServerConfig) -> Result<Connection, ServerError> {
    db::ensure_state_dir(&config.state_dir).map_err(ServerError::from)?;
    db::open(&config.database_path).map_err(ServerError::from)
}

pub fn register_volume(
    config: &config::ServerConfig,
    path: &Path,
    priority: i32,
    classes: &[String],
    min_free_bytes: u64,
) -> Result<Value, ServerError> {
    let canonical = volume::validate_path(path).map_err(ServerError::from)?;
    let mut connection = db_open(config)?;
    {
        let mut statement = connection.prepare("SELECT path FROM volumes")?;
        let entries = statement.query_map([], |row| row.get::<_, String>(0))?;
        for existing in entries {
            let existing = PathBuf::from(existing?);
            if existing.starts_with(&canonical) || canonical.starts_with(&existing) {
                return Err(ServerError::new(
                    "OPX_STORAGE_VOLUME_OVERLAP",
                    "Registered storage volume paths must not overlap.",
                ));
            }
        }
    }
    let mut selected = classes.to_vec();
    if selected.is_empty() {
        selected.push("default".into());
    }
    selected.sort();
    selected.dedup();
    for class in &selected {
        validate_class(class)?;
    }
    let (path, identity) = volume::register(&canonical).map_err(ServerError::from)?;
    let id = Uuid::new_v4().to_string();
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO volumes(id,path,device,inode,managed_device,managed_inode,enabled,priority,min_free_bytes,created_at) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9)",
        params![id, path.to_string_lossy(), identity.device as i64, identity.inode as i64, identity.managed_device as i64, identity.managed_inode as i64, priority, min_free_bytes.min(i64::MAX as u64) as i64, now()],
    )?;
    for class in &selected {
        tx.execute(
            "INSERT OR IGNORE INTO storage_classes(name,is_default) VALUES(?1,0)",
            [class],
        )?;
        tx.execute(
            "INSERT INTO volume_classes(volume_id,class_name) VALUES(?1,?2)",
            params![id, class],
        )?;
    }
    tx.commit()?;
    let handle = volume::open_registered(&path, identity).map_err(ServerError::from)?;
    Ok(
        json!({"id":id,"enabled":true,"priority":priority,"storage_classes":selected,"available_bytes":handle.available_bytes,"min_free_bytes":min_free_bytes}),
    )
}

pub fn volume_list(config: &config::ServerConfig) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    let mut statement = connection.prepare("SELECT id,path,device,inode,managed_device,managed_inode,enabled,priority,min_free_bytes FROM volumes ORDER BY priority,id")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, bool>(6)?,
            row.get::<_, i32>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })?;
    let mut output = Vec::new();
    for row in rows {
        let (id, path, device, inode, managed_device, managed_inode, enabled, priority, reserve) =
            row?;
        let classes = classes_for_volume(&connection, &id)?;
        let identity = volume::VolumeIdentity {
            device: device as u64,
            inode: inode as u64,
            managed_device: managed_device as u64,
            managed_inode: managed_inode as u64,
        };
        let mounted = volume::open_registered(Path::new(&path), identity).ok();
        output.push(json!({"id":id,"path":path,"enabled":enabled,"priority":priority,"storage_classes":classes,"available":mounted.is_some(),"available_bytes":mounted.map(|handle| handle.available_bytes),"min_free_bytes":reserve,"managed_objects":object_count(&connection,&id)?}));
    }
    Ok(json!({"volumes":output}))
}

pub fn volume_inspect(config: &config::ServerConfig, id: &str) -> Result<Value, ServerError> {
    let listing = volume_list(config)?;
    listing["volumes"]
        .as_array()
        .and_then(|volumes| volumes.iter().find(|volume| volume["id"] == id))
        .cloned()
        .map(|volume| json!({"volume":volume}))
        .ok_or_else(|| {
            ServerError::new(
                "OPX_STORAGE_VOLUME_NOT_FOUND",
                "No registered volume matches that ID.",
            )
        })
}

pub fn volume_classes_set(
    config: &config::ServerConfig,
    id: &str,
    classes: &[String],
) -> Result<Value, ServerError> {
    for class in classes {
        validate_class(class)?;
    }
    let mut selected = classes.to_vec();
    selected.sort();
    selected.dedup();
    let mut connection = db_open(config)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM volumes WHERE id=?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(ServerError::new(
            "OPX_STORAGE_VOLUME_NOT_FOUND",
            "No registered volume matches that ID.",
        ));
    }
    tx.execute("DELETE FROM volume_classes WHERE volume_id=?1", [id])?;
    for class in &selected {
        tx.execute(
            "INSERT OR IGNORE INTO storage_classes(name,is_default) VALUES(?1,0)",
            [class],
        )?;
        tx.execute(
            "INSERT INTO volume_classes(volume_id,class_name) VALUES(?1,?2)",
            params![id, class],
        )?;
    }
    tx.commit()?;
    volume_inspect(config, id)
}

pub fn volume_set(
    config: &config::ServerConfig,
    id: &str,
    enabled: Option<bool>,
    priority: Option<i32>,
    min_free: Option<u64>,
) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    let tx = connection.unchecked_transaction()?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM volumes WHERE id=?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(ServerError::new(
            "OPX_STORAGE_VOLUME_NOT_FOUND",
            "No registered volume matches that ID.",
        ));
    }
    if let Some(enabled) = enabled {
        tx.execute(
            "UPDATE volumes SET enabled=?2 WHERE id=?1",
            params![id, enabled],
        )?;
    }
    if let Some(priority) = priority {
        tx.execute(
            "UPDATE volumes SET priority=?2 WHERE id=?1",
            params![id, priority],
        )?;
    }
    if let Some(min_free) = min_free {
        tx.execute(
            "UPDATE volumes SET min_free_bytes=?2 WHERE id=?1",
            params![id, min_free.min(i64::MAX as u64) as i64],
        )?;
    }
    tx.commit()?;
    volume_list(config)
}

pub fn volume_remove(config: &config::ServerConfig, id: &str) -> Result<Value, ServerError> {
    let mut connection = db_open(config)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM volumes WHERE id=?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(ServerError::new(
            "OPX_STORAGE_VOLUME_NOT_FOUND",
            "No registered volume matches that ID.",
        ));
    }
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM objects WHERE volume_id=?1",
        [id],
        |row| row.get(0),
    )?;
    let reservations: i64 = tx.query_row(
        "SELECT COUNT(*) FROM capacity_reservations WHERE volume_id=?1",
        [id],
        |row| row.get(0),
    )?;
    let pending: i64 = tx.query_row("SELECT COUNT(*) FROM transfers WHERE volume_id=?1 AND state IN ('receiving','verified','finalized','failed')", [id], |row| row.get(0))?;
    if count != 0 || reservations != 0 || pending != 0 {
        return Err(ServerError::new(
            "OPX_STORAGE_VOLUME_IN_USE",
            "A volume with managed objects, unreconciled transfers, or capacity reservations cannot be removed.",
        ));
    }
    tx.execute("DELETE FROM transfers WHERE volume_id=?1", [id])?;
    tx.execute("DELETE FROM volumes WHERE id=?1", [id])?;
    tx.commit()?;
    Ok(json!({"removed":true,"id":id,"managed_data_retained":true}))
}

pub fn grant_namespace(
    config: &config::ServerConfig,
    app_id: &str,
    uid: u32,
    permissions: &str,
) -> Result<Value, ServerError> {
    validate_app_id(app_id)?;
    if !["read_only", "read_write"].contains(&permissions) {
        return Err(ServerError::new(
            "OPX_STORAGE_PERMISSION_INVALID",
            "Permission must be read_only or read_write.",
        ));
    }
    let mut connection = db_open(config)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM namespaces WHERE app_id=?1",
            [app_id],
            |row| row.get(0),
        )
        .optional()?;
    let namespace_id = existing.unwrap_or_else(|| Uuid::new_v4().to_string());
    tx.execute(
        "INSERT OR IGNORE INTO namespaces(id,app_id,created_at) VALUES(?1,?2,?3)",
        params![namespace_id, app_id, now()],
    )?;
    tx.execute("INSERT INTO grants(namespace_id,uid,permissions) VALUES(?1,?2,?3) ON CONFLICT(namespace_id,uid) DO UPDATE SET permissions=excluded.permissions", params![namespace_id,uid,permissions])?;
    tx.commit()?;
    Ok(json!({"namespace_id":namespace_id,"app_id":app_id,"uid":uid,"permissions":permissions}))
}

pub fn namespace_list(config: &config::ServerConfig) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    let mut statement = connection.prepare("SELECT n.id,n.app_id,g.uid,g.permissions FROM namespaces n LEFT JOIN grants g ON g.namespace_id=n.id ORDER BY n.app_id,g.uid")?;
    let rows = statement.query_map([], |row| Ok(json!({"namespace_id":row.get::<_,String>(0)?,"app_id":row.get::<_,String>(1)?,"uid":row.get::<_,Option<u32>>(2)?,"permissions":row.get::<_,Option<String>>(3)?})))?;
    let mut namespaces = Vec::new();
    for row in rows {
        namespaces.push(row?);
    }
    Ok(
        json!({"namespaces":namespaces,"authorization_boundary":"unix_uid_from_ssh_subsystem_peer_credentials"}),
    )
}

pub fn server_status(config: &config::ServerConfig) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    let active_transfers: i64 = connection.query_row(
        "SELECT COUNT(*) FROM transfers WHERE state IN ('receiving','verified','finalized')",
        [],
        |row| row.get(0),
    )?;
    let failed_transfers: i64 = connection.query_row(
        "SELECT COUNT(*) FROM transfers WHERE state='failed'",
        [],
        |row| row.get(0),
    )?;
    let pending_deletions: i64 = connection.query_row(
        "SELECT COUNT(*) FROM objects WHERE state='deleting'",
        [],
        |row| row.get(0),
    )?;
    Ok(
        json!({"initialized":true,"volumes":volume_list(config)?["volumes"],"storage_classes":class_list(config)?["storage_classes"],"namespaces":namespace_list(config)?["namespaces"],"active_transfers":active_transfers,"failed_transfers_requiring_recovery":failed_transfers,"pending_deletions":pending_deletions}),
    )
}

pub fn class_list(config: &config::ServerConfig) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    let mut statement = connection
        .prepare("SELECT name,is_default FROM storage_classes ORDER BY is_default DESC,name")?;
    let rows = statement.query_map([], |row| {
        Ok(json!({"name":row.get::<_,String>(0)?,"is_default":row.get::<_,bool>(1)?}))
    })?;
    let mut classes = Vec::new();
    for row in rows {
        classes.push(row?);
    }
    Ok(json!({"storage_classes":classes}))
}

pub fn initialize(config: &config::ServerConfig) -> Result<(), ServerError> {
    db_open(config).map(|_| ())
}

fn validate_app_id(app_id: &str) -> Result<(), ServerError> {
    if app_id.len() > 255
        || app_id.split('.').count() < 2
        || app_id.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
        })
    {
        return Err(ServerError::new(
            "OPX_STORAGE_APP_ID_INVALID",
            "Application IDs must be reverse-domain-style lowercase ASCII identifiers.",
        ));
    }
    Ok(())
}
fn validate_class(class: &str) -> Result<(), ServerError> {
    if class.is_empty()
        || class.len() > 64
        || !class.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
    {
        return Err(ServerError::new(
            "OPX_STORAGE_CLASS_INVALID",
            "Storage class labels must use lowercase ASCII letters, digits, hyphens or underscores.",
        ));
    }
    Ok(())
}
fn validate_name(name: &str) -> Result<(), ServerError> {
    if name.is_empty()
        || name.len() > 1024
        || name.starts_with('/')
        || name.contains('\\')
        || name.as_bytes().contains(&0)
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_NAME_INVALID",
            "Object names must be unambiguous relative POSIX paths without traversal components.",
        ));
    }
    Ok(())
}
fn classes_for_volume(
    connection: &Connection,
    volume_id: &str,
) -> Result<Vec<String>, ServerError> {
    let mut statement = connection
        .prepare("SELECT class_name FROM volume_classes WHERE volume_id=?1 ORDER BY class_name")?;
    let rows = statement.query_map([volume_id], |row| row.get(0))?;
    let mut values = Vec::new();
    for row in rows {
        values.push(row?);
    }
    Ok(values)
}
fn object_count(connection: &Connection, volume_id: &str) -> Result<i64, ServerError> {
    Ok(connection.query_row(
        "SELECT COUNT(*) FROM objects WHERE volume_id=?1",
        [volume_id],
        |row| row.get(0),
    )?)
}

#[derive(Clone)]
struct VolumeRecord {
    id: String,
    path: PathBuf,
    identity: volume::VolumeIdentity,
    enabled: bool,
    priority: i32,
    min_free_bytes: u64,
}

fn volume_record(connection: &Connection, id: &str) -> Result<VolumeRecord, ServerError> {
    connection.query_row(
        "SELECT id,path,device,inode,managed_device,managed_inode,enabled,priority,min_free_bytes FROM volumes WHERE id=?1",
        [id],
        |row| Ok(VolumeRecord {
            id: row.get(0)?, path: PathBuf::from(row.get::<_,String>(1)?),
            identity: volume::VolumeIdentity { device: row.get::<_,i64>(2)? as u64, inode: row.get::<_,i64>(3)? as u64, managed_device: row.get::<_,i64>(4)? as u64, managed_inode: row.get::<_,i64>(5)? as u64 },
            enabled: row.get(6)?, priority: row.get(7)?, min_free_bytes: row.get::<_,i64>(8)?.max(0) as u64,
        }),
    ).optional()?.ok_or_else(|| ServerError::new("OPX_STORAGE_VOLUME_NOT_FOUND", "The object's registered storage volume is missing from metadata."))
}

fn authorize(
    connection: &Connection,
    uid: u32,
    app_id: &str,
    write: bool,
) -> Result<(String, String), ServerError> {
    validate_app_id(app_id)?;
    let record: Option<(String,String)> = connection.query_row(
        "SELECT n.id,g.permissions FROM namespaces n JOIN grants g ON g.namespace_id=n.id WHERE n.app_id=?1 AND g.uid=?2",
        params![app_id,uid], |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional()?;
    let (namespace_id, permissions) = record.ok_or_else(|| {
        ServerError::new(
            "OPX_STORAGE_AUTHORIZATION_DENIED",
            "The authenticated SSH principal is not authorized for this application namespace.",
        )
    })?;
    if write && permissions != "read_write" {
        return Err(ServerError::new(
            "OPX_STORAGE_AUTHORIZATION_DENIED",
            "This namespace grant does not permit write operations.",
        ));
    }
    Ok((namespace_id, permissions))
}

fn classes_for_uid(connection: &Connection, uid: u32) -> Result<Vec<String>, ServerError> {
    let mut statement = connection.prepare("SELECT DISTINCT c.class_name FROM grants g JOIN namespaces n ON n.id=g.namespace_id CROSS JOIN volume_classes c JOIN volumes v ON v.id=c.volume_id WHERE g.uid=?1 AND v.enabled=1 ORDER BY c.class_name")?;
    let rows = statement.query_map([uid], |row| row.get::<_, String>(0))?;
    let candidates: Vec<String> = rows.collect::<rusqlite::Result<_>>()?;
    let mut available = Vec::new();
    for class in candidates {
        let mut volumes=connection.prepare("SELECT v.path,v.device,v.inode,v.managed_device,v.managed_inode FROM volumes v JOIN volume_classes c ON c.volume_id=v.id WHERE c.class_name=?1 AND v.enabled=1")?;
        let rows = volumes.query_map([&class], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? as u64,
                row.get::<_, i64>(2)? as u64,
                row.get::<_, i64>(3)? as u64,
                row.get::<_, i64>(4)? as u64,
            ))
        })?;
        for row in rows {
            let (path, device, inode, managed_device, managed_inode) = row?;
            let identity = volume::VolumeIdentity {
                device,
                inode,
                managed_device,
                managed_inode,
            };
            if volume::open_registered(Path::new(&path), identity).is_ok() {
                available.push(class.clone());
                break;
            }
        }
    }
    Ok(available)
}

fn response_for_error(request_id: Uuid, error: ServerError) -> Response {
    Response::failure(request_id, error.code, error.message)
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut credentials as *mut _ as *mut libc::c_void,
            &mut length,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "peer credentials are unavailable",
        ));
    }
    Ok(credentials.uid)
}
#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn peer_uid(_stream: &UnixStream) -> io::Result<u32> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "managed storage server requires Unix peer credentials",
    ))
}

fn handle_connection(config: Arc<config::ServerConfig>, mut stream: UnixStream) {
    let idle_timeout = std::time::Duration::from_secs(config.client_idle_timeout_seconds);
    if stream.set_read_timeout(Some(idle_timeout)).is_err()
        || stream.set_write_timeout(Some(idle_timeout)).is_err()
    {
        return;
    }
    let uid = match peer_uid(&stream) {
        Ok(uid) => uid,
        Err(_) => return,
    };
    let frame = match read_frame(&mut stream) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let request = match decode_request(&frame) {
        Ok(request) => request,
        Err(_) => return,
    };
    if request.version != VERSION {
        return;
    }
    let request_id = request.request_id;
    match request.operation {
        Operation::Upload {
            app_id,
            name,
            storage_class,
            transfer_id,
            size_bytes,
            expected_sha256,
        } => {
            let result = upload(
                config.as_ref(),
                UploadRequest {
                    uid,
                    app_id: &app_id,
                    name: &name,
                    storage_class: storage_class.as_deref(),
                    transfer_id,
                    size: size_bytes,
                    expected_sha: expected_sha256.as_deref(),
                },
                &mut stream,
            );
            match result {
                Ok(data) => {
                    let _ = write_frame(&mut stream, &Response::success(request_id, data));
                }
                Err(error) => {
                    let _ = write_frame(&mut stream, &response_for_error(request_id, error));
                }
            }
        }
        Operation::Download { app_id, name } => {
            match prepare_download(config.as_ref(), uid, &app_id, &name) {
                Ok((data, mut file)) => {
                    if write_frame(&mut stream, &Response::success(request_id, data.clone()))
                        .is_ok()
                    {
                        let _ = io::copy(&mut file, &mut stream);
                    }
                }
                Err(error) => {
                    let _ = write_frame(&mut stream, &response_for_error(request_id, error));
                }
            }
        }
        operation => {
            let response = match dispatch(config.as_ref(), uid, operation) {
                Ok(data) => Response::success(request_id, data),
                Err(error) => response_for_error(request_id, error),
            };
            let _ = write_frame(&mut stream, &response);
        }
    }
}

fn dispatch(
    config: &config::ServerConfig,
    uid: u32,
    operation: Operation,
) -> Result<Value, ServerError> {
    let connection = db_open(config)?;
    match operation {
        Operation::Capabilities => {
            let classes = classes_for_uid(&connection, uid)?;
            Ok(
                json!({"protocol_version":VERSION,"available":true,"operations":["namespace_open","object_list","object_stat","object_upload","object_download","object_delete","transfer_status","storage_diagnostics"],"storage_classes":classes,"authorization_boundary":"ssh_principal_uid","maximum_concurrent_transfers":config.max_concurrent_connections,"maximum_object_bytes":config.max_object_bytes}),
            )
        }
        Operation::OpenNamespace {
            app_id,
            storage_class,
        } => {
            let (namespace_id, _) = authorize(&connection, uid, &app_id, false)?;
            let class = storage_class.unwrap_or_else(|| "default".into());
            validate_class(&class)?;
            let exists: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM storage_classes WHERE name=?1)",
                [&class],
                |row| row.get(0),
            )?;
            if !exists || !classes_for_uid(&connection, uid)?.contains(&class) {
                return Err(ServerError::new(
                    "OPX_STORAGE_CLASS_UNAVAILABLE",
                    "The requested storage class has no currently available registered volume for this principal.",
                ));
            }
            Ok(
                json!({"namespace_id":namespace_id,"app_id":app_id,"storage_class":class,"authorization":"ssh_principal_uid"}),
            )
        }
        Operation::List {
            app_id,
            after_name,
            limit,
        } => {
            let (namespace_id, _) = authorize(&connection, uid, &app_id, false)?;
            if let Some(name) = &after_name {
                validate_name(name)?;
            }
            let limit = limit.unwrap_or(100).clamp(1, MAX_LIST_LIMIT);
            let mut statement = connection.prepare("SELECT id,logical_name,size_bytes,sha256,volume_id,state FROM objects WHERE namespace_id=?1 AND state IN ('available','deleting') AND (?2 IS NULL OR logical_name>?2) ORDER BY logical_name LIMIT ?3")?;
            let rows =
                statement.query_map(params![namespace_id, after_name, limit as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?;
            let mut objects = Vec::new();
            let mut last = None;
            for row in rows {
                let (id, name, size, sha, volume_id, state) = row?;
                let availability = if state == "available" {
                    object_volume_available(&connection, &volume_id)?
                } else {
                    false
                };
                last = Some(name.clone());
                objects.push(json!({"id":id,"name":name,"size_bytes":size,"sha256":sha,"available":availability,"lifecycle_state":state}));
            }
            let next_after = if objects.len() == limit as usize {
                last
            } else {
                None
            };
            Ok(json!({"objects":objects,"next_after":next_after,"limit":limit}))
        }
        Operation::Stat { app_id, name } => {
            let (namespace_id, _) = authorize(&connection, uid, &app_id, false)?;
            validate_name(&name)?;
            let object = object_record(&connection, &namespace_id, &name)?;
            if object.state != "available" {
                return Err(ServerError::new(
                    "OPX_STORAGE_OBJECT_UNAVAILABLE",
                    "The object is not currently available.",
                ));
            }
            let available = object_volume_available(&connection, &object.volume_id)?;
            if !available {
                return Err(ServerError::new(
                    "OPX_STORAGE_VOLUME_UNAVAILABLE",
                    "The volume holding this object is unavailable; the object was not redirected.",
                ));
            }
            Ok(
                json!({"id":object.id,"name":object.name,"size_bytes":object.size_bytes,"sha256":object.sha256,"available":true}),
            )
        }
        Operation::Delete { app_id, name } => delete_object(config, uid, &app_id, &name),
        Operation::TransferStatus {
            app_id,
            transfer_id,
        } => {
            let (namespace_id, _) = authorize(&connection, uid, &app_id, false)?;
            let record: Option<(String,i64,String,Option<String>,i64)> = connection.query_row("SELECT id,size_bytes,state,sha256,updated_at FROM transfers WHERE id=?1 AND namespace_id=?2 AND uid=?3",params![transfer_id.to_string(),namespace_id,uid],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?))).optional()?;
            let Some((id, size, state, sha, updated)) = record else {
                return Err(ServerError::new(
                    "OPX_STORAGE_TRANSFER_NOT_FOUND",
                    "No transfer operation matches this namespace and principal.",
                ));
            };
            Ok(json!({"id":id,"size_bytes":size,"state":state,"sha256":sha,"updated_at":updated}))
        }
        Operation::Diagnostics => diagnostics_for_uid(&connection, uid),
        Operation::Upload { .. } | Operation::Download { .. } => Err(ServerError::new(
            "OPX_STORAGE_PROTOCOL_ERROR",
            "Transfer operation was dispatched through an invalid protocol path.",
        )),
    }
}

#[derive(Clone)]
struct ObjectRecord {
    id: String,
    name: String,
    volume_id: String,
    physical_key: String,
    size_bytes: u64,
    sha256: String,
    state: String,
}
fn object_record(
    connection: &Connection,
    namespace_id: &str,
    name: &str,
) -> Result<ObjectRecord, ServerError> {
    connection.query_row("SELECT id,logical_name,volume_id,physical_key,size_bytes,sha256,state FROM objects WHERE namespace_id=?1 AND logical_name=?2",params![namespace_id,name],|row|Ok(ObjectRecord{id:row.get(0)?,name:row.get(1)?,volume_id:row.get(2)?,physical_key:row.get(3)?,size_bytes:row.get::<_,i64>(4)?.max(0) as u64,sha256:row.get(5)?,state:row.get(6)?})).optional()?.ok_or_else(||ServerError::new("OPX_STORAGE_OBJECT_NOT_FOUND","No managed object has that logical name."))
}
fn object_volume_available(connection: &Connection, id: &str) -> Result<bool, ServerError> {
    let volume = volume_record(connection, id)?;
    if !volume.enabled {
        return Ok(false);
    }
    Ok(volume::open_registered(&volume.path, volume.identity).is_ok())
}

struct UploadPlan {
    namespace_id: String,
    volume: VolumeRecord,
    transfer_id: Uuid,
    physical_key: String,
    size: u64,
    name: String,
}
struct UploadRequest<'a> {
    uid: u32,
    app_id: &'a str,
    name: &'a str,
    storage_class: Option<&'a str>,
    transfer_id: Uuid,
    size: u64,
    expected_sha: Option<&'a str>,
}
fn upload(
    config: &config::ServerConfig,
    request: UploadRequest<'_>,
    input: &mut UnixStream,
) -> Result<Value, ServerError> {
    let UploadRequest {
        uid,
        app_id,
        name,
        storage_class,
        transfer_id,
        size,
        expected_sha,
    } = request;
    validate_name(name)?;
    if config.max_object_bytes.is_some_and(|limit| size > limit) {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_TOO_LARGE",
            "Upload exceeds the administrator-configured maximum object size.",
        ));
    }
    if expected_sha.is_some_and(|sha| !valid_sha256(sha)) {
        return Err(ServerError::new(
            "OPX_STORAGE_CHECKSUM_INVALID",
            "Expected SHA-256 must contain exactly 64 lowercase hexadecimal characters.",
        ));
    }
    let class = storage_class.unwrap_or("default");
    validate_class(class)?;
    let mut connection = db_open(config)?;
    let plan = begin_upload(&mut connection, uid, app_id, name, class, transfer_id, size)?;
    let stage_key = format!("{}.part", plan.physical_key);
    let final_key = format!("{}.obj", plan.physical_key);
    let volume_handle = match volume::open_registered(&plan.volume.path, plan.volume.identity) {
        Ok(v) => v,
        Err(e) => {
            fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
            return Err(e.into());
        }
    };
    let mut stage = match volume_handle.create_stage(&stage_key) {
        Ok(f) => f,
        Err(e) => {
            fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
            return Err(e.into());
        }
    };
    let mut hasher = Sha256::new();
    let mut copied = 0u64;
    let mut buffer = vec![0u8; IO_BUFFER_SIZE];
    while copied < size {
        let wanted = ((size - copied) as usize).min(buffer.len());
        if let Err(error) = input.read_exact(&mut buffer[..wanted]) {
            drop(stage);
            let _ = volume_handle.unlink(&stage_key);
            fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
            return Err(ServerError::new(
                "OPX_STORAGE_TRANSFER_INTERRUPTED",
                format!(
                    "Upload stream ended before the declared {} bytes were received: {error}",
                    size
                ),
            ));
        }
        if let Err(error) = stage.write_all(&buffer[..wanted]) {
            drop(stage);
            let _ = volume_handle.unlink(&stage_key);
            fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
            return Err(error.into());
        }
        hasher.update(&buffer[..wanted]);
        copied += wanted as u64;
    }
    if let Err(error) = stage.sync_all() {
        drop(stage);
        fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
        return Err(error.into());
    }
    drop(stage);
    let checksum = hex_digest(hasher.finalize().as_slice());
    if expected_sha.is_some_and(|expected| expected != checksum) {
        fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
        return Err(ServerError::new(
            "OPX_STORAGE_CHECKSUM_MISMATCH",
            "Streamed upload checksum did not match the expected SHA-256.",
        ));
    }
    if let Err(error) = connection.execute(
        "UPDATE transfers SET state='verified',sha256=?2,updated_at=?3 WHERE id=?1",
        params![transfer_id.to_string(), checksum, now()],
    ) {
        fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
        return Err(error.into());
    }
    if let Err(error) = volume_handle.finalize(&stage_key, &final_key) {
        fail_transfer(&connection, transfer_id, &plan.volume, &stage_key);
        return Err(error.into());
    }
    connection.execute(
        "UPDATE transfers SET state='finalized',updated_at=?2 WHERE id=?1",
        params![transfer_id.to_string(), now()],
    )?;
    let object_id = finalize_metadata(&mut connection, &plan, &final_key, &checksum)?;
    Ok(
        json!({"transfer_id":transfer_id,"object_id":object_id,"name":plan.name,"size_bytes":copied,"sha256":checksum,"state":"completed"}),
    )
}

fn begin_upload(
    connection: &mut Connection,
    uid: u32,
    app_id: &str,
    name: &str,
    class: &str,
    transfer_id: Uuid,
    size: u64,
) -> Result<UploadPlan, ServerError> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (namespace_id, permissions) = authorize(&tx, uid, app_id, true)?;
    if permissions != "read_write" {
        return Err(ServerError::new(
            "OPX_STORAGE_AUTHORIZATION_DENIED",
            "This namespace grant does not permit uploads.",
        ));
    }
    let duplicate: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM objects WHERE namespace_id=?1 AND logical_name=?2)",
        params![namespace_id, name],
        |row| row.get(0),
    )?;
    if duplicate {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_CONFLICT",
            "An object with this logical name already exists; replacement is not enabled.",
        ));
    }
    let pending:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM transfers WHERE namespace_id=?1 AND logical_name=?2 AND state IN ('receiving','verified','finalized'))",params![namespace_id,name],|row|row.get(0))?;
    if pending {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_CONFLICT",
            "Another upload is already creating this logical object name.",
        ));
    }
    let transfer_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM transfers WHERE id=?1)",
        [transfer_id.to_string()],
        |row| row.get(0),
    )?;
    if transfer_exists {
        return Err(ServerError::new(
            "OPX_STORAGE_TRANSFER_CONFLICT",
            "This transfer ID has already been used.",
        ));
    }
    let class_exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM storage_classes WHERE name=?1)",
        [class],
        |row| row.get(0),
    )?;
    if !class_exists {
        return Err(ServerError::new(
            "OPX_STORAGE_CLASS_UNAVAILABLE",
            "The requested storage class is not configured on this server.",
        ));
    }
    let mut statement=tx.prepare("SELECT v.id,v.path,v.device,v.inode,v.managed_device,v.managed_inode,v.enabled,v.priority,v.min_free_bytes FROM volumes v JOIN volume_classes c ON c.volume_id=v.id WHERE c.class_name=?1 AND v.enabled=1 ORDER BY v.priority,v.id")?;
    let rows = statement.query_map([class], |row| {
        Ok(VolumeRecord {
            id: row.get(0)?,
            path: PathBuf::from(row.get::<_, String>(1)?),
            identity: volume::VolumeIdentity {
                device: row.get::<_, i64>(2)? as u64,
                inode: row.get::<_, i64>(3)? as u64,
                managed_device: row.get::<_, i64>(4)? as u64,
                managed_inode: row.get::<_, i64>(5)? as u64,
            },
            enabled: row.get(6)?,
            priority: row.get(7)?,
            min_free_bytes: row.get::<_, i64>(8)?.max(0) as u64,
        })
    })?;
    let mut candidates: Vec<VolumeRecord> = rows.collect::<rusqlite::Result<_>>()?;
    drop(statement);
    candidates.sort_by(|left, right| (left.priority, &left.id).cmp(&(right.priority, &right.id)));
    if candidates.is_empty() {
        return Err(ServerError::new(
            "OPX_STORAGE_CLASS_UNAVAILABLE",
            "No enabled volume is registered for the requested storage class.",
        ));
    }
    let mut saw_available = false;
    let mut selected = None;
    for volume in candidates {
        let handle = match volume::open_registered(&volume.path, volume.identity) {
            Ok(handle) => handle,
            Err(_) => continue,
        };
        saw_available = true;
        let reserved: i64 = tx.query_row(
            "SELECT COALESCE(SUM(bytes_reserved),0) FROM capacity_reservations WHERE volume_id=?1",
            [&volume.id],
            |row| row.get(0),
        )?;
        let used = handle.available_bytes as u128;
        let required = volume.min_free_bytes as u128 + reserved.max(0) as u128 + size as u128;
        if used >= required {
            selected = Some(volume);
            break;
        }
    }
    let volume=selected.ok_or_else(||if saw_available{ServerError::new("OPX_STORAGE_INSUFFICIENT_STORAGE","No eligible volume has enough actual free capacity after reservations and its configured free-space reserve.")}else{ServerError::new("OPX_STORAGE_VOLUME_UNAVAILABLE","No volume in the requested storage class is currently mounted and accessible.")})?;
    let physical_key = Uuid::new_v4().simple().to_string();
    let created = now();
    tx.execute("INSERT INTO transfers(id,namespace_id,uid,volume_id,logical_name,physical_key,size_bytes,state,sha256,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'receiving',NULL,?8,?8)",params![transfer_id.to_string(),namespace_id,uid,volume.id,name,physical_key,size.min(i64::MAX as u64) as i64,created])?;
    tx.execute(
        "INSERT INTO capacity_reservations(transfer_id,volume_id,bytes_reserved) VALUES(?1,?2,?3)",
        params![
            transfer_id.to_string(),
            volume.id,
            size.min(i64::MAX as u64) as i64
        ],
    )?;
    tx.commit()?;
    Ok(UploadPlan {
        namespace_id,
        volume,
        transfer_id,
        physical_key,
        size,
        name: name.into(),
    })
}

fn finalize_metadata(
    connection: &mut Connection,
    plan: &UploadPlan,
    final_key: &str,
    checksum: &str,
) -> Result<String, ServerError> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let conflict: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM objects WHERE namespace_id=?1 AND logical_name=?2)",
        params![plan.namespace_id, plan.name],
        |row| row.get(0),
    )?;
    if conflict {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_CONFLICT",
            "Object name became occupied while the transfer was in progress.",
        ));
    }
    let object_id = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO objects(id,namespace_id,logical_name,volume_id,physical_key,size_bytes,sha256,state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'available',?8)",params![object_id,plan.namespace_id,plan.name,plan.volume.id,final_key,plan.size.min(i64::MAX as u64) as i64,checksum,now()])?;
    tx.execute(
        "UPDATE transfers SET state='completed',updated_at=?2 WHERE id=?1",
        params![plan.transfer_id.to_string(), now()],
    )?;
    tx.execute(
        "DELETE FROM capacity_reservations WHERE transfer_id=?1",
        [plan.transfer_id.to_string()],
    )?;
    tx.commit()?;
    Ok(object_id)
}

fn fail_transfer(
    connection: &Connection,
    transfer_id: Uuid,
    volume: &VolumeRecord,
    stage_key: &str,
) {
    let cleaned = volume::open_registered(&volume.path, volume.identity)
        .ok()
        .is_some_and(|handle| {
            let remove_known = |key: &str| match handle.unlink(key) {
                Ok(()) => true,
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            };
            let final_key = stage_key
                .strip_suffix(".part")
                .map(|key| format!("{key}.obj"));
            let stage_removed = remove_known(stage_key);
            let final_removed = final_key.as_deref().is_none_or(remove_known);
            stage_removed && final_removed
        });
    let state = if cleaned { "abandoned" } else { "failed" };
    let _ = connection.execute(
        "UPDATE transfers SET state=?2,updated_at=?3 WHERE id=?1",
        params![transfer_id.to_string(), state, now()],
    );
    let _ = connection.execute(
        "DELETE FROM capacity_reservations WHERE transfer_id=?1",
        [transfer_id.to_string()],
    );
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn hex_digest(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn prepare_download(
    config: &config::ServerConfig,
    uid: u32,
    app_id: &str,
    name: &str,
) -> Result<(Value, File), ServerError> {
    validate_name(name)?;
    let connection = db_open(config)?;
    let (namespace_id, _) = authorize(&connection, uid, app_id, false)?;
    let object = object_record(&connection, &namespace_id, name)?;
    if object.state != "available" {
        return Err(ServerError::new(
            "OPX_STORAGE_OBJECT_UNAVAILABLE",
            "The object is not currently available.",
        ));
    }
    let volume = volume_record(&connection, &object.volume_id)?;
    let handle = volume::open_registered(&volume.path, volume.identity).map_err(|_| {
        ServerError::new(
            "OPX_STORAGE_VOLUME_UNAVAILABLE",
            "The volume holding this object is unavailable; the object was not redirected.",
        )
    })?;
    let mut file = handle.open_object(&object.physical_key).map_err(|_| {
        ServerError::new(
            "OPX_STORAGE_OBJECT_UNAVAILABLE",
            "The physical object file is unavailable.",
        )
    })?;
    let metadata = file.metadata().map_err(ServerError::from)?;
    if metadata.len() != object.size_bytes {
        return Err(ServerError::new(
            "OPX_STORAGE_INTEGRITY_ERROR",
            "Stored object size differs from its committed metadata.",
        ));
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; IO_BUFFER_SIZE];
    let mut count = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(ServerError::from)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        count = count.saturating_add(read as u64);
    }
    if count != object.size_bytes || hex_digest(hash.finalize().as_slice()) != object.sha256 {
        return Err(ServerError::new(
            "OPX_STORAGE_INTEGRITY_ERROR",
            "Stored object checksum differs from its committed metadata.",
        ));
    }
    use std::io::Seek;
    file.rewind().map_err(ServerError::from)?;
    Ok((
        json!({"id":object.id,"name":object.name,"size_bytes":object.size_bytes,"sha256":object.sha256,"available":true}),
        file,
    ))
}

fn delete_object(
    config: &config::ServerConfig,
    uid: u32,
    app_id: &str,
    name: &str,
) -> Result<Value, ServerError> {
    validate_name(name)?;
    let mut connection = db_open(config)?;
    let (namespace_id, _) = authorize(&connection, uid, app_id, true)?;
    let object = object_record(&connection, &namespace_id, name)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE objects SET state='deleting' WHERE id=?1",
        [&object.id],
    )?;
    tx.commit()?;
    let volume = volume_record(&connection, &object.volume_id)?;
    let handle=volume::open_registered(&volume.path,volume.identity).map_err(|_|ServerError::new("OPX_STORAGE_VOLUME_UNAVAILABLE","The object volume is unavailable; deletion is recorded and will be reconciled after the volume returns."))?;
    match handle.unlink(&object.physical_key) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    handle.data.sync_all().map_err(ServerError::from)?;
    connection.execute("DELETE FROM objects WHERE id=?1", [&object.id])?;
    Ok(json!({"deleted":true,"id":object.id,"name":object.name}))
}

fn diagnostics_for_uid(connection: &Connection, uid: u32) -> Result<Value, ServerError> {
    let count: i64 =
        connection.query_row("SELECT COUNT(*) FROM grants WHERE uid=?1", [uid], |row| {
            row.get(0)
        })?;
    if count == 0 {
        return Err(ServerError::new(
            "OPX_STORAGE_AUTHORIZATION_DENIED",
            "No managed-storage namespace is authorized for this SSH principal.",
        ));
    }
    let mut statement=connection.prepare("SELECT v.id,v.enabled,v.path,v.device,v.inode,v.managed_device,v.managed_inode,v.min_free_bytes FROM volumes v ORDER BY v.priority,v.id")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, bool>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)? as u64,
            row.get::<_, i64>(4)? as u64,
            row.get::<_, i64>(5)? as u64,
            row.get::<_, i64>(6)? as u64,
            row.get::<_, i64>(7)?.max(0) as u64,
        ))
    })?;
    let mut volumes = Vec::new();
    for row in rows {
        let (id, enabled, path, device, inode, managed_device, managed_inode, reserve) = row?;
        let identity = volume::VolumeIdentity {
            device,
            inode,
            managed_device,
            managed_inode,
        };
        let handle = volume::open_registered(Path::new(&path), identity).ok();
        let classes = classes_for_volume(connection, &id)?;
        let reserved: i64 = connection.query_row(
            "SELECT COALESCE(SUM(bytes_reserved),0) FROM capacity_reservations WHERE volume_id=?1",
            [&id],
            |r| r.get(0),
        )?;
        volumes.push(json!({"id":id,"enabled":enabled,"available":handle.is_some(),"available_bytes":handle.map(|h|h.available_bytes),"reserved_bytes":reserved,"min_free_bytes":reserve,"storage_classes":classes}));
    }
    let active:i64=connection.query_row("SELECT COUNT(*) FROM transfers t JOIN grants g ON g.namespace_id=t.namespace_id WHERE g.uid=?1 AND t.state IN ('receiving','verified','finalized')",[uid],|row|row.get(0))?;
    let unresolved:i64=connection.query_row("SELECT COUNT(*) FROM objects o JOIN grants g ON g.namespace_id=o.namespace_id WHERE g.uid=?1 AND o.state='deleting'",[uid],|row|row.get(0))?;
    Ok(json!({"volumes":volumes,"active_transfers":active,"pending_deletions":unresolved}))
}

type RecoveryOperation = (
    String,
    String,
    String,
    String,
    String,
    u64,
    String,
    Option<String>,
);

fn recover(config: &config::ServerConfig) -> Result<Value, ServerError> {
    let mut connection = db_open(config)?;
    let operations: Vec<RecoveryOperation> = {
        let mut statement=connection.prepare("SELECT id,namespace_id,volume_id,logical_name,physical_key,size_bytes,state,sha256 FROM transfers WHERE state IN ('receiving','verified','finalized','failed') ORDER BY created_at,id")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get::<_, i64>(5)?.max(0) as u64,
                row.get(6)?,
                row.get(7)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut completed = 0u64;
    let mut failed = 0u64;
    let mut unresolved = 0u64;
    for (id, namespace_id, volume_id, name, key, size, state, checksum) in operations {
        let transfer_id = Uuid::parse_str(&id).map_err(|_| {
            ServerError::new(
                "OPX_STORAGE_RECOVERY_ERROR",
                "A persisted transfer identifier is malformed.",
            )
        })?;
        let volume = match volume_record(&connection, &volume_id) {
            Ok(v) => v,
            Err(_) => {
                unresolved += 1;
                continue;
            }
        };
        let handle = match volume::open_registered(&volume.path, volume.identity) {
            Ok(v) => v,
            Err(_) => {
                if state == "receiving" {
                    connection.execute(
                        "UPDATE transfers SET state='failed',updated_at=?2 WHERE id=?1",
                        params![id, now()],
                    )?;
                    connection.execute(
                        "DELETE FROM capacity_reservations WHERE transfer_id=?1",
                        [&id],
                    )?;
                    failed += 1;
                } else {
                    unresolved += 1;
                }
                continue;
            }
        };
        let stage = format!("{key}.part");
        let final_key = format!("{key}.obj");
        if state == "receiving" || state == "failed" {
            let mut cleaned = true;
            for candidate in [&stage, &final_key] {
                match handle.unlink(candidate) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => cleaned = false,
                }
            }
            let terminal = if cleaned { "abandoned" } else { "failed" };
            connection.execute(
                "UPDATE transfers SET state=?2,updated_at=?3 WHERE id=?1",
                params![id, terminal, now()],
            )?;
            connection.execute(
                "DELETE FROM capacity_reservations WHERE transfer_id=?1",
                [&id],
            )?;
            if cleaned {
                failed += 1
            } else {
                unresolved += 1;
            }
            continue;
        }
        let Some(checksum) = checksum else {
            unresolved += 1;
            continue;
        };
        let final_valid = hash_physical(&handle, &final_key)
            .ok()
            .is_some_and(|(actual, size_actual)| actual == checksum && size_actual == size);
        if !final_valid {
            let stage_valid = hash_physical(&handle, &stage)
                .ok()
                .is_some_and(|(actual, size_actual)| actual == checksum && size_actual == size);
            if stage_valid && state == "verified" {
                if handle.finalize(&stage, &final_key).is_err() {
                    unresolved += 1;
                    continue;
                }
            } else {
                unresolved += 1;
                continue;
            }
        }
        connection.execute(
            "UPDATE transfers SET state='finalized',updated_at=?2 WHERE id=?1",
            params![id, now()],
        )?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let conflict: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM objects WHERE namespace_id=?1 AND logical_name=?2)",
            params![namespace_id, name],
            |row| row.get(0),
        )?;
        if conflict {
            unresolved += 1;
            continue;
        }
        tx.execute("INSERT INTO objects(id,namespace_id,logical_name,volume_id,physical_key,size_bytes,sha256,state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'available',?8)",params![Uuid::new_v4().to_string(),namespace_id,name,volume_id,final_key,size.min(i64::MAX as u64) as i64,checksum,now()])?;
        tx.execute(
            "UPDATE transfers SET state='completed',updated_at=?2 WHERE id=?1",
            params![id, now()],
        )?;
        tx.execute(
            "DELETE FROM capacity_reservations WHERE transfer_id=?1",
            [&id],
        )?;
        tx.commit()?;
        completed += 1;
        let _ = transfer_id;
    }
    let deletions: Vec<ObjectRecord> = {
        let mut statement=connection.prepare("SELECT id,logical_name,volume_id,physical_key,size_bytes,sha256,state FROM objects WHERE state='deleting'")?;
        let rows = statement.query_map([], |row| {
            Ok(ObjectRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                volume_id: row.get(2)?,
                physical_key: row.get(3)?,
                size_bytes: row.get::<_, i64>(4)?.max(0) as u64,
                sha256: row.get(5)?,
                state: row.get(6)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for object in deletions {
        let volume = match volume_record(&connection, &object.volume_id) {
            Ok(v) => v,
            Err(_) => {
                unresolved += 1;
                continue;
            }
        };
        let handle = match volume::open_registered(&volume.path, volume.identity) {
            Ok(v) => v,
            Err(_) => {
                unresolved += 1;
                continue;
            }
        };
        match handle.unlink(&object.physical_key) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                unresolved += 1;
                continue;
            }
        }
        connection.execute("DELETE FROM objects WHERE id=?1", [object.id])?;
        completed += 1;
    }
    Ok(json!({"recovered":completed,"failed_transfers":failed,"unresolved":unresolved}))
}

fn hash_physical(handle: &volume::VolumeHandle, key: &str) -> io::Result<(String, u64)> {
    let mut file = handle.open_object(key)?;
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut buffer = vec![0u8; IO_BUFFER_SIZE];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        count = count.saturating_add(read as u64);
    }
    Ok((hex_digest(hash.finalize().as_slice()), count))
}

pub fn serve(config: config::ServerConfig) -> Result<Value, ServerError> {
    config.validate().map_err(ServerError::from)?;
    initialize(&config)?;
    let recovery = recover(&config)?;
    STOP.store(false, Ordering::SeqCst);
    #[cfg(unix)]
    unsafe {
        let handler = stop_signal as *const () as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
    if let Some(parent) = config.socket_path.parent() {
        let metadata = fs::symlink_metadata(parent).map_err(ServerError::from)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(ServerError::new(
                "OPX_STORAGE_SOCKET_UNSAFE",
                "The Unix socket parent must be an existing real directory.",
            ));
        }
    }
    if let Ok(metadata) = fs::symlink_metadata(&config.socket_path) {
        if metadata.file_type().is_symlink() || !metadata.file_type().is_socket() {
            return Err(ServerError::new(
                "OPX_STORAGE_SOCKET_UNSAFE",
                "Refusing to replace a non-socket path.",
            ));
        }
        if UnixStream::connect(&config.socket_path).is_ok() {
            return Err(ServerError::new(
                "OPX_STORAGE_ALREADY_RUNNING",
                "Another managed-storage daemon is already listening.",
            ));
        }
        fs::remove_file(&config.socket_path).map_err(ServerError::from)?;
    }
    let listener = UnixListener::bind(&config.socket_path).map_err(ServerError::from)?;
    fs::set_permissions(&config.socket_path, fs::Permissions::from_mode(0o660))
        .map_err(ServerError::from)?;
    listener.set_nonblocking(true).map_err(ServerError::from)?;
    let active = Arc::new(AtomicUsize::new(0));
    let config = Arc::new(config);
    let mut workers = Vec::new();
    while !STOP.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stream.set_nonblocking(false).is_err() {
                    drop(stream);
                    continue;
                }
                if active.fetch_add(1, Ordering::SeqCst) >= config.max_concurrent_connections {
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let active = active.clone();
                let config = config.clone();
                workers.push(thread::spawn(move || {
                    handle_connection(config, stream);
                    active.fetch_sub(1, Ordering::SeqCst);
                }));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(40))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
        let mut pending = Vec::new();
        for worker in workers.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            } else {
                pending.push(worker);
            }
        }
        workers = pending;
    }
    drop(listener);
    for worker in workers {
        let _ = worker.join();
    }
    let _ = fs::remove_file(&config.socket_path);
    Ok(json!({"stopped":true,"startup_recovery":recovery}))
}
#[cfg(unix)]
extern "C" fn stop_signal(_signal: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub fn ssh_bridge(socket_path: &Path) -> Result<(), ServerError> {
    let mut socket = UnixStream::connect(socket_path).map_err(|_| {
        ServerError::new(
            "OPX_STORAGE_SERVICE_UNAVAILABLE",
            "The OPX Connect Server local socket is unavailable.",
        )
    })?;
    let mut socket_writer = socket.try_clone().map_err(ServerError::from)?;
    let writer = thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let _ = io::copy(&mut stdin, &mut socket_writer);
        let _ = socket_writer.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let _ = io::copy(&mut socket, &mut stdout);
    drop(writer);
    Ok(())
}
