#![cfg(unix)]

use opx_connect_protocol::{Operation, Request, Response, VERSION, read_frame, write_frame};
use opx_connect_server::{
    config::ServerConfig, grant_namespace, initialize, register_volume, volume_set,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

struct Fixture {
    _temp: TempDir,
    config_path: PathBuf,
    config: ServerConfig,
    volume_a: PathBuf,
    volume_b: PathBuf,
    child: Child,
    uid: u32,
}

impl Fixture {
    fn new() -> Self {
        Self::new_with_limits(300, 4)
    }

    fn new_with_timeout(client_idle_timeout_seconds: u64) -> Self {
        Self::new_with_limits(client_idle_timeout_seconds, 1)
    }

    fn new_with_limits(
        client_idle_timeout_seconds: u64,
        max_concurrent_connections: usize,
    ) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let config = ServerConfig {
            state_dir: root.join("state"),
            database_path: root.join("state/metadata.sqlite3"),
            socket_path: root.join("run/storage.sock"),
            max_concurrent_connections,
            max_object_bytes: None,
            client_idle_timeout_seconds,
        };
        fs::create_dir_all(config.socket_path.parent().unwrap()).unwrap();
        let config_path = root.join("server.toml");
        ServerConfig::save_new(&config_path, &config).unwrap();
        initialize(&config).unwrap();
        let volume_a = root.join("volume-a");
        let volume_b = root.join("volume-b");
        fs::create_dir(&volume_a).unwrap();
        fs::create_dir(&volume_b).unwrap();
        let class = vec!["default".to_owned(), "bulk".to_owned()];
        let a = register_volume(&config, &volume_a, 10, &class, 0).unwrap();
        let b = register_volume(&config, &volume_b, 20, &class, 0).unwrap();
        let uid = unsafe { libc::geteuid() };
        grant_namespace(&config, "com.opx.integration", uid, "read_write").unwrap();
        let id_a = a["id"].as_str().unwrap().to_owned();
        let id_b = b["id"].as_str().unwrap().to_owned();
        assert_ne!(id_a, id_b);

        let child = Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
            .args(["--config", config_path.to_str().unwrap(), "serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let fixture = Self {
            _temp: temp,
            config_path,
            config,
            volume_a,
            volume_b,
            child,
            uid,
        };
        fixture.wait_ready();
        fixture
    }

    fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(mut stream) = UnixStream::connect(&self.config.socket_path) {
                let request = Request {
                    version: VERSION,
                    request_id: Uuid::new_v4(),
                    operation: Operation::Capabilities,
                };
                if write_frame(&mut stream, &request).is_ok()
                    && stream.shutdown(std::net::Shutdown::Write).is_ok()
                    && read_frame(&mut stream).is_ok()
                {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("managed storage daemon did not become ready");
    }

    fn restart(&mut self) {
        self.child = Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
            .args(["--config", self.config_path.to_str().unwrap(), "serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.wait_ready();
    }

    fn request(&self, operation: Operation, payload: &[u8]) -> Response {
        let mut stream = UnixStream::connect(&self.config.socket_path).unwrap();
        let request = Request {
            version: VERSION,
            request_id: Uuid::new_v4(),
            operation,
        };
        write_frame(&mut stream, &request).unwrap();
        stream.write_all(payload).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let frame = read_frame(&mut stream).unwrap();
        serde_json::from_slice(&frame).unwrap()
    }

    fn upload(&self, name: &str, data: &[u8]) -> Response {
        self.request(
            Operation::Upload {
                app_id: "com.opx.integration".to_owned(),
                name: name.to_owned(),
                storage_class: Some("default".to_owned()),
                transfer_id: Uuid::new_v4(),
                size_bytes: data.len() as u64,
                expected_sha256: None,
            },
            data,
        )
    }

    fn object_volume(&self, name: &str) -> String {
        Connection::open(&self.config.database_path)
            .unwrap()
            .query_row(
                "SELECT volume_id FROM objects WHERE logical_name=?1",
                [name],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn stop(&mut self) {
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let status = self.child.wait().unwrap();
        assert!(status.success());
        assert!(!Path::new(&self.config.socket_path).exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn idle_client_is_closed_and_active_transfer_progress_resets_timeout() {
    let fixture = Fixture::new_with_timeout(2);
    let mut idle = UnixStream::connect(&fixture.config.socket_path).unwrap();
    idle.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut byte = [0u8; 1];
    assert_eq!(idle.read(&mut byte).unwrap(), 0);

    let mut stalled_upload = UnixStream::connect(&fixture.config.socket_path).unwrap();
    stalled_upload
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write_frame(
        &mut stalled_upload,
        &Request {
            version: VERSION,
            request_id: Uuid::new_v4(),
            operation: Operation::Upload {
                app_id: "com.opx.integration".to_owned(),
                name: "slow/stalled.bin".to_owned(),
                storage_class: Some("default".to_owned()),
                transfer_id: Uuid::new_v4(),
                size_bytes: 8,
                expected_sha256: None,
            },
        },
    )
    .unwrap();
    stalled_upload.write_all(b"half").unwrap();
    let stalled: Response =
        serde_json::from_slice(&read_frame(&mut stalled_upload).unwrap()).unwrap();
    assert_eq!(
        stalled.error.unwrap().code,
        "OPX_STORAGE_TRANSFER_INTERRUPTED"
    );
    let reservations: i64 = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM capacity_reservations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(reservations, 0);

    let payload = b"abcdefgh";
    let mut upload = UnixStream::connect(&fixture.config.socket_path).unwrap();
    upload
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write_frame(
        &mut upload,
        &Request {
            version: VERSION,
            request_id: Uuid::new_v4(),
            operation: Operation::Upload {
                app_id: "com.opx.integration".to_owned(),
                name: "slow/progress.bin".to_owned(),
                storage_class: Some("default".to_owned()),
                transfer_id: Uuid::new_v4(),
                size_bytes: payload.len() as u64,
                expected_sha256: None,
            },
        },
    )
    .unwrap();
    upload.write_all(&payload[..4]).unwrap();
    thread::sleep(Duration::from_millis(1200));
    upload.write_all(&payload[4..]).unwrap();
    upload.shutdown(std::net::Shutdown::Write).unwrap();
    let response: Response = serde_json::from_slice(&read_frame(&mut upload).unwrap()).unwrap();
    assert!(
        response.error.is_none(),
        "active upload was timed out: {response:?}"
    );
    assert_eq!(response.data.unwrap()["size_bytes"], payload.len());

    let capacity_released = fixture.request(Operation::Capabilities, &[]);
    assert!(capacity_released.error.is_none());

    let mut bridge = Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
        .args([
            "ssh-bridge",
            "--socket",
            fixture.config.socket_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let bridge_stdin = bridge.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = bridge.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = bridge.kill();
            let _ = bridge.wait();
            panic!("SSH bridge stayed alive after its idle daemon connection timed out");
        }
        thread::sleep(Duration::from_millis(20));
    };
    drop(bridge_stdin);
    assert!(status.success());
}

#[test]
fn daemon_manages_volumes_streams_objects_and_refuses_missing_mount_fallback() {
    let mut fixture = Fixture::new();
    let capabilities = fixture.request(Operation::Capabilities, &[]);
    let capabilities: Value = capabilities.data.unwrap();
    assert_eq!(capabilities["protocol_version"], VERSION);
    assert_eq!(capabilities["authorization_boundary"], "ssh_principal_uid");
    assert!(
        capabilities["storage_classes"]
            .as_array()
            .unwrap()
            .contains(&json!("bulk"))
    );

    let mut bridge = Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
        .args([
            "--config",
            fixture.config_path.to_str().unwrap(),
            "ssh-bridge",
            "--socket",
            fixture.config.socket_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let bridge_request = Request {
        version: VERSION,
        request_id: Uuid::new_v4(),
        operation: Operation::Capabilities,
    };
    write_frame(bridge.stdin.as_mut().unwrap(), &bridge_request).unwrap();
    drop(bridge.stdin.take());
    let bridge_output = bridge.wait_with_output().unwrap();
    assert!(bridge_output.status.success());
    let mut bridged = Cursor::new(bridge_output.stdout);
    let bridge_response: Response =
        serde_json::from_slice(&read_frame(&mut bridged).unwrap()).unwrap();
    assert_eq!(bridge_response.request_id, bridge_request.request_id);
    assert_eq!(
        bridged.position() as usize,
        bridged.get_ref().len(),
        "bridge wrote non-protocol bytes to stdout"
    );

    let unauthorized = fixture.request(
        Operation::OpenNamespace {
            app_id: "com.opx.unauthorized".to_owned(),
            storage_class: None,
        },
        &[],
    );
    assert_eq!(
        unauthorized.error.unwrap().code,
        "OPX_STORAGE_AUTHORIZATION_DENIED"
    );

    let first = fixture.upload("invoices/first.bin", b"managed payload");
    let first_data = first.data.unwrap();
    assert_eq!(first_data["state"], "completed");
    let first_volume: String = fixture.object_volume("invoices/first.bin");

    let connection = Connection::open(&fixture.config.database_path).unwrap();
    let volume_a_id: String = connection
        .query_row(
            "SELECT id FROM volumes WHERE path=?1",
            [fixture.volume_a.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(first_volume, volume_a_id);

    let volume_b_id: String = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row(
            "SELECT id FROM volumes WHERE path=?1",
            [fixture.volume_b.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();

    volume_set(
        &fixture.config,
        &volume_a_id,
        None,
        None,
        Some(1_000_000_000_000),
    )
    .unwrap();
    volume_set(
        &fixture.config,
        &volume_b_id,
        None,
        None,
        Some(1_000_000_000_000),
    )
    .unwrap();
    let no_capacity = fixture.upload("invoices/no-space.bin", b"x");
    assert_eq!(
        no_capacity.error.unwrap().code,
        "OPX_STORAGE_INSUFFICIENT_STORAGE"
    );
    volume_set(&fixture.config, &volume_a_id, None, None, Some(0)).unwrap();
    volume_set(&fixture.config, &volume_b_id, None, None, Some(0)).unwrap();

    let interrupted = fixture.request(
        Operation::Upload {
            app_id: "com.opx.integration".to_owned(),
            name: "invoices/interrupted.bin".to_owned(),
            storage_class: Some("default".to_owned()),
            transfer_id: Uuid::new_v4(),
            size_bytes: 10,
            expected_sha256: None,
        },
        b"short",
    );
    assert_eq!(
        interrupted.error.unwrap().code,
        "OPX_STORAGE_TRANSFER_INTERRUPTED"
    );
    let reservations: i64 = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM capacity_reservations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(reservations, 0);

    let moved = fixture._temp.path().join("volume-a-offline");
    fs::rename(&fixture.volume_a, &moved).unwrap();
    fs::create_dir(&fixture.volume_a).unwrap();
    let replacement = fixture.upload("media/second.bin", b"second volume payload");
    assert_eq!(replacement.data.unwrap()["state"], "completed");
    assert_eq!(fixture.object_volume("media/second.bin"), volume_b_id);
    assert!(!fixture.volume_a.join(".opx-connect-managed").exists());

    let listing = fixture.request(
        Operation::List {
            app_id: "com.opx.integration".to_owned(),
            after_name: None,
            limit: Some(100),
        },
        &[],
    );
    let objects = listing.data.unwrap()["objects"].as_array().unwrap().clone();
    assert!(
        objects
            .iter()
            .any(|object| object["name"] == "invoices/first.bin" && object["available"] == false)
    );
    assert!(
        objects
            .iter()
            .any(|object| object["name"] == "media/second.bin" && object["available"] == true)
    );

    let mut download = UnixStream::connect(&fixture.config.socket_path).unwrap();
    let request_id = Uuid::new_v4();
    write_frame(
        &mut download,
        &Request {
            version: VERSION,
            request_id,
            operation: Operation::Download {
                app_id: "com.opx.integration".to_owned(),
                name: "media/second.bin".to_owned(),
            },
        },
    )
    .unwrap();
    download.shutdown(std::net::Shutdown::Write).unwrap();
    let response: Response = serde_json::from_slice(&read_frame(&mut download).unwrap()).unwrap();
    assert_eq!(response.request_id, request_id);
    let mut downloaded = Vec::new();
    download.read_to_end(&mut downloaded).unwrap();
    assert_eq!(downloaded, b"second volume payload");

    let crashed_transfer_id = Uuid::new_v4();
    let mut interrupted_stream = UnixStream::connect(&fixture.config.socket_path).unwrap();
    write_frame(
        &mut interrupted_stream,
        &Request {
            version: VERSION,
            request_id: Uuid::new_v4(),
            operation: Operation::Upload {
                app_id: "com.opx.integration".to_owned(),
                name: "media/crashed.bin".to_owned(),
                storage_class: Some("default".to_owned()),
                transfer_id: crashed_transfer_id,
                size_bytes: 1024 * 1024,
                expected_sha256: None,
            },
        },
    )
    .unwrap();
    interrupted_stream
        .write_all(b"partial upload before daemon termination")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let physical_location = loop {
        let location: Option<(String, String)> = Connection::open(&fixture.config.database_path)
            .unwrap()
            .query_row(
                "SELECT v.path,t.physical_key FROM transfers t JOIN volumes v ON v.id=t.volume_id WHERE t.id=?1 AND t.state='receiving'",
                [crashed_transfer_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .unwrap();
        if let Some(location) = location {
            break location;
        }
        if Instant::now() >= deadline {
            let state: Option<String> = Connection::open(&fixture.config.database_path)
                .unwrap()
                .query_row(
                    "SELECT state FROM transfers WHERE id=?1",
                    [crashed_transfer_id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .unwrap();
            panic!(
                "server did not persist upload recovery state; transfer state: {state:?}; daemon: {:?}",
                fixture.child.try_wait()
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    unsafe {
        libc::kill(fixture.child.id() as libc::pid_t, libc::SIGKILL);
    }
    assert!(!fixture.child.wait().unwrap().success());
    drop(interrupted_stream);
    fixture.restart();
    let transfer_state: String = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row(
            "SELECT state FROM transfers WHERE id=?1",
            [crashed_transfer_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(transfer_state, "abandoned");
    let reservations: i64 = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM capacity_reservations WHERE transfer_id=?1",
            [crashed_transfer_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reservations, 0);
    let managed_dir = PathBuf::from(&physical_location.0).join(".opx-connect-managed");
    assert!(
        !managed_dir
            .join(format!("{}.part", physical_location.1))
            .exists()
    );
    assert!(
        !managed_dir
            .join(format!("{}.obj", physical_location.1))
            .exists()
    );

    fixture.stop();
    let restarted = Command::new(env!("CARGO_BIN_EXE_opx-connect-server"))
        .args(["--config", fixture.config_path.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(restarted.status.success());
    assert!(restarted.stdout.starts_with(b"{"));
    let object_exists: bool = Connection::open(&fixture.config.database_path)
        .unwrap()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM objects WHERE logical_name='media/second.bin')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(object_exists);
    assert_eq!(fixture.uid, unsafe { libc::geteuid() });
}
