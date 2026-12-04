use rusqlite::{Connection, OpenFlags};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{fs, io, path::Path, time::Duration};

pub const SCHEMA_VERSION: i64 = 1;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(Duration::from_secs(10))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    initialize(&connection)?;
    Ok(connection)
}

pub fn ensure_state_dir(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "state directory path is unsafe",
        ));
    }
    if !path.exists() {
        fs::create_dir_all(path)?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state directory must be a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory must be owned by the daemon account",
            ));
        }
        if metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory must not be accessible to group or other users",
            ));
        }
    }
    Ok(())
}

fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if version == 0 {
        connection.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE volumes (
               id TEXT PRIMARY KEY,
               path TEXT NOT NULL UNIQUE,
               device INTEGER NOT NULL,
               inode INTEGER NOT NULL,
               managed_device INTEGER NOT NULL,
               managed_inode INTEGER NOT NULL,
               enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
               priority INTEGER NOT NULL,
               min_free_bytes INTEGER NOT NULL CHECK(min_free_bytes >= 0),
               created_at INTEGER NOT NULL
             );
             CREATE TABLE storage_classes (
               name TEXT PRIMARY KEY,
               is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0,1))
             );
             CREATE UNIQUE INDEX storage_one_default_class ON storage_classes(is_default) WHERE is_default = 1;
             INSERT INTO storage_classes(name,is_default) VALUES ('default',1);
             CREATE TABLE volume_classes (
               volume_id TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
               class_name TEXT NOT NULL REFERENCES storage_classes(name),
               PRIMARY KEY(volume_id,class_name)
             );
             CREATE TABLE namespaces (
               id TEXT PRIMARY KEY,
               app_id TEXT NOT NULL UNIQUE,
               created_at INTEGER NOT NULL
             );
             CREATE TABLE grants (
               namespace_id TEXT NOT NULL REFERENCES namespaces(id) ON DELETE CASCADE,
               uid INTEGER NOT NULL,
               permissions TEXT NOT NULL CHECK(permissions IN ('read_only','read_write')),
               PRIMARY KEY(namespace_id,uid)
             );
             CREATE TABLE objects (
               id TEXT PRIMARY KEY,
               namespace_id TEXT NOT NULL REFERENCES namespaces(id),
               logical_name TEXT NOT NULL,
               volume_id TEXT NOT NULL REFERENCES volumes(id),
               physical_key TEXT NOT NULL,
               size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
               sha256 TEXT NOT NULL,
               state TEXT NOT NULL CHECK(state IN ('available','deleting')),
               created_at INTEGER NOT NULL,
               UNIQUE(namespace_id,logical_name),
               UNIQUE(volume_id,physical_key)
             );
             CREATE INDEX objects_namespace_name ON objects(namespace_id,logical_name);
             CREATE TABLE transfers (
               id TEXT PRIMARY KEY,
               namespace_id TEXT NOT NULL REFERENCES namespaces(id),
               uid INTEGER NOT NULL,
               volume_id TEXT NOT NULL REFERENCES volumes(id),
               logical_name TEXT NOT NULL,
               physical_key TEXT NOT NULL,
               size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
               state TEXT NOT NULL CHECK(state IN ('receiving','verified','finalized','completed','failed','abandoned','deleting')),
               sha256 TEXT,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               UNIQUE(namespace_id,logical_name,id)
             );
             CREATE UNIQUE INDEX one_pending_transfer_per_name ON transfers(namespace_id,logical_name) WHERE state IN ('receiving','verified','finalized');
             CREATE TABLE capacity_reservations (
               transfer_id TEXT PRIMARY KEY REFERENCES transfers(id) ON DELETE CASCADE,
               volume_id TEXT NOT NULL REFERENCES volumes(id),
               bytes_reserved INTEGER NOT NULL CHECK(bytes_reserved >= 0)
             );
             PRAGMA user_version = 1;
             COMMIT;"
        )?;
    }
    Ok(())
}
