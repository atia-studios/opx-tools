#![cfg(target_os = "linux")]

use opx_connect_protocol::{Operation, Request, Response, VERSION, read_frame, write_frame};
use opx_connect_server::{config::ServerConfig, grant_namespace, initialize, register_volume};
use rusqlite::Connection;
use std::{
    ffi::CString,
    fs,
    io::Write,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct MountedPath {
    path: std::path::PathBuf,
    mounted: bool,
}
impl MountedPath {
    fn mount(path: &std::path::Path) -> std::io::Result<Self> {
        let target = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        let result = unsafe {
            libc::mount(
                c"opx-managed-test".as_ptr(),
                target.as_ptr(),
                c"tmpfs".as_ptr(),
                (libc::MS_NODEV | libc::MS_NOSUID) as libc::c_ulong,
                c"size=32m".as_ptr().cast(),
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            path: path.to_owned(),
            mounted: true,
        })
    }
    fn unmount(&mut self) -> std::io::Result<()> {
        if self.mounted {
            let target = CString::new(self.path.as_os_str().as_encoded_bytes()).unwrap();
            if unsafe { libc::umount2(target.as_ptr(), 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            self.mounted = false;
        }
        Ok(())
    }
}
impl Drop for MountedPath {
    fn drop(&mut self) {
        let _ = self.unmount();
    }
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn unmounted_registered_volume_is_not_written_through_to_underlying_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = root.join("state");
    let run = root.join("run");
    let volume_a = root.join("mounted-volume");
    let volume_b = root.join("other-volume");
    fs::create_dir(&run).unwrap();
    fs::create_dir(&volume_a).unwrap();
    fs::create_dir(&volume_b).unwrap();
    let config = ServerConfig {
        state_dir: state.clone(),
        database_path: state.join("metadata.sqlite3"),
        socket_path: run.join("storage.sock"),
        max_concurrent_connections: 4,
        max_object_bytes: None,
        client_idle_timeout_seconds: 300,
    };
    initialize(&config).unwrap();
    let classes = vec!["default".to_owned()];
    register_volume(&config, &volume_a, 10, &classes, 0).unwrap();
    register_volume(&config, &volume_b, 20, &classes, 0).unwrap();
    let uid = unsafe { libc::geteuid() };
    grant_namespace(&config, "com.opx.mounttest", uid, "read_write").unwrap();

    let underlying_managed = volume_a.join(".opx-connect-managed");
    fs::remove_dir(&underlying_managed).unwrap();
    let mut mount = match MountedPath::mount(&volume_a) {
        Ok(mount) => mount,
        Err(error) if matches!(error.raw_os_error(), Some(libc::EPERM | libc::ENOSYS)) => {
            eprintln!(
                "skipping mount-semantic assertion: disposable environment does not permit tmpfs mounts: {error}"
            );
            return;
        }
        Err(error) => {
            panic!("could not create temporary mount in disposable test environment: {error}")
        }
    };
    fs::create_dir(&underlying_managed).unwrap();
    fs::set_permissions(&underlying_managed, fs::Permissions::from_mode(0o700)).unwrap();
    let root_metadata = fs::metadata(&volume_a).unwrap();
    let managed_metadata = fs::metadata(&underlying_managed).unwrap();
    assert_eq!(root_metadata.dev(), managed_metadata.dev());
    Connection::open(&config.database_path).unwrap().execute(
        "UPDATE volumes SET device=?2,inode=?3,managed_device=?4,managed_inode=?5 WHERE path=?1",
        rusqlite::params![volume_a.to_str().unwrap(), root_metadata.dev() as i64, root_metadata.ino() as i64, managed_metadata.dev() as i64, managed_metadata.ino() as i64],
    ).unwrap();

    let config_path = root.join("server.toml");
    ServerConfig::save_new(&config_path, &config).unwrap();
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
            .args(["--config", config_path.to_str().unwrap(), "serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if UnixStream::connect(&config.socket_path).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        config.socket_path.exists(),
        "daemon socket did not become ready"
    );

    let upload = |name: &str, contents: &[u8]| {
        let mut stream = UnixStream::connect(&config.socket_path).unwrap();
        write_frame(
            &mut stream,
            &Request {
                version: VERSION,
                request_id: Uuid::new_v4(),
                operation: Operation::Upload {
                    app_id: "com.opx.mounttest".to_owned(),
                    name: name.to_owned(),
                    storage_class: Some("default".to_owned()),
                    transfer_id: Uuid::new_v4(),
                    size_bytes: contents.len() as u64,
                    expected_sha256: None,
                },
            },
        )
        .unwrap();
        stream.write_all(contents).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        serde_json::from_slice::<Response>(&read_frame(&mut stream).unwrap()).unwrap()
    };

    let before_unmount = upload("mounted/first.bin", b"written while mounted");
    assert!(before_unmount.error.is_none());
    let volume_b_id: String = Connection::open(&config.database_path)
        .unwrap()
        .query_row(
            "SELECT id FROM volumes WHERE path=?1",
            [volume_b.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    let first_volume: String = Connection::open(&config.database_path)
        .unwrap()
        .query_row(
            "SELECT volume_id FROM objects WHERE logical_name='mounted/first.bin'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let volume_a_id: String = Connection::open(&config.database_path)
        .unwrap()
        .query_row(
            "SELECT id FROM volumes WHERE path=?1",
            [volume_a.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(first_volume, volume_a_id);

    mount.unmount().unwrap();
    assert!(!underlying_managed.exists());
    let after_unmount = upload("mounted/second.bin", b"placed on another volume");
    assert!(after_unmount.error.is_none());
    let second_volume: String = Connection::open(&config.database_path)
        .unwrap()
        .query_row(
            "SELECT volume_id FROM objects WHERE logical_name='mounted/second.bin'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(second_volume, volume_b_id);
    assert!(
        !underlying_managed.exists(),
        "daemon recreated the missing mount's directory on the underlying filesystem"
    );

    unsafe {
        libc::kill(daemon.0.id() as libc::pid_t, libc::SIGTERM);
    }
    assert!(daemon.0.wait().unwrap().success());
    assert!(!config.socket_path.exists());
}
