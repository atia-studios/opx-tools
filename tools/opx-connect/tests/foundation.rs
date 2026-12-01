use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::{TempDir, tempdir};
const EXE: &str = env!("CARGO_BIN_EXE_opx-connect");
struct Home(TempDir);
impl Home {
    fn new() -> Self {
        Self(tempdir().unwrap())
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(EXE);
        c.env("HOME", self.0.path())
            .env("USERPROFILE", self.0.path())
            .env("NO_COLOR", "1")
            .stdin(Stdio::null());
        c
    }
    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = self.cmd().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        out
    }
    fn json(&self, args: &[&str], code: i32) -> Value {
        let out = self.run(args, code);
        assert!(!out.stdout.contains(&27));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["ok"], code == 0);
        assert_eq!(v.as_object().unwrap().len(), 5);
        v
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(".opx").join(name)
    }
    fn init(&self) {
        self.run(&["init"], 0);
    }
}
#[test]
fn init_is_private_idempotent_and_preserves_shared_home() {
    let h = Home::new();
    h.init();
    for d in ["bin", "config", "runtime", "logs"] {
        assert!(h.path(d).is_dir())
    }
    let file = h.path("config/connect.json");
    let original = fs::read_to_string(&file)
        .unwrap()
        .replace("\"paused\": false", "\"paused\": true");
    fs::write(&file, &original).unwrap();
    fs::write(h.path("other-product"), b"keep").unwrap();
    h.init();
    assert_eq!(fs::read_to_string(file).unwrap(), original);
    assert_eq!(fs::read(h.path("other-product")).unwrap(), b"keep");
    assert_eq!(
        h.json(&["config", "show", "--json"], 0)["data"]["background_manager"]["paused"],
        true
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for (p, mode) in [
            ("", 0o700),
            ("config", 0o700),
            ("config/servers.json", 0o600),
        ] {
            assert_eq!(fs::metadata(h.path(p)).unwrap().mode() & 0o777, mode)
        }
    }
}
#[test]
fn contract_for_empty_and_uninitialized() {
    let h = Home::new();
    assert_eq!(
        h.json(&["status", "--json"], 0)["data"]["initialized"],
        false
    );
    assert_eq!(
        h.json(&["list", "--json"], 3)["error"]["code"],
        "CONFIG_MISSING"
    );
    h.init();
    assert_eq!(
        h.json(&["list", "--json"], 0),
        json!({"schema_version":1,"ok":true,"command":"list","data":{"servers":[]},"error":null})
    );
    let data = &h.json(&["status", "--json"], 0)["data"];
    assert_eq!(data["registered_servers"], 0);
    assert_eq!(data["background_manager"]["state"], "stopped");
    assert_eq!(data["initialized"], true);
    let out = h.run(&["config", "path"], 0);
    assert_eq!(
        Path::new(std::str::from_utf8(&out.stdout).unwrap().trim()),
        h.path("")
    );
}
#[cfg(unix)]
struct ManagerCleanup<'a>(&'a Home);

#[cfg(unix)]
impl Drop for ManagerCleanup<'_> {
    fn drop(&mut self) {
        let _ = self.0.cmd().args(["daemon", "stop", "--json"]).output();
    }
}

#[cfg(unix)]
#[test]
fn manager_start_status_and_stop_are_idempotent() {
    let h = Home::new();
    h.init();
    let _cleanup = ManagerCleanup(&h);
    let starts: Vec<_> = (0..6)
        .map(|_| {
            h.cmd()
                .args(["daemon", "start", "--json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for start in starts {
        let output = start.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["schema_version"], 1);
        assert_eq!(response["ok"], true);
        assert!(
            response["data"]["manager"]["state"] == "running"
                || response["data"]["state"] == "running"
        );
    }
    assert_eq!(
        h.json(&["daemon", "start", "--json"], 0)["data"]["already_running"],
        true
    );
    let status = h.json(&["daemon", "status", "--json"], 0);
    assert_eq!(status["data"]["manager"]["available"], true);
    assert_eq!(status["data"]["servers"].as_array().unwrap().len(), 0);
    assert_eq!(
        h.json(&["daemon", "stop", "--json"], 0)["data"]["state"],
        "stopping"
    );
    for _ in 0..50 {
        if h.json(&["daemon", "status", "--json"], 27)["error"]["code"] == "MANAGER_NOT_RUNNING" {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("manager did not stop within the bounded wait");
}

#[test]
fn concurrent_initializers_publish_whole_documents() {
    let h = Home::new();
    let mut children: Vec<_> = (0..8)
        .map(|_| h.cmd().arg("init").stdout(Stdio::null()).spawn().unwrap())
        .collect();
    for c in &mut children {
        assert!(c.wait().unwrap().success())
    }
    h.json(&["config", "show", "--json"], 0);
}
#[test]
fn rejects_corruption_future_versions_and_secret_fields() {
    let h = Home::new();
    h.init();
    let p = h.path("config/servers.json");
    for (bytes, id) in [
        ("{bad", "CONFIG_INVALID"),
        ("{\"schema_version\":2}", "SCHEMA_UNSUPPORTED"),
        (
            "{\"schema_version\":1,\"servers\":[],\"password\":\"sentinel\"}",
            "CONFIG_INVALID",
        ),
    ] {
        fs::write(&p, bytes).unwrap();
        let v = h.json(&["status", "--json"], 3);
        assert_eq!(v["error"]["code"], id);
        assert!(!v.to_string().contains("sentinel"));
        h.run(&["init"], 3);
        assert_eq!(fs::read_to_string(&p).unwrap(), bytes)
    }
}
#[test]
fn profile_roundtrips_without_accessing_identity() {
    let h = Home::new();
    h.init();
    let profile = json!({"id":"550e8400-e29b-41d4-a716-446655440000","name":"Lab","host":"example.invalid","port":22,"username":"root","authentication":{"type":"ssh_key","identity_file":"nonexistent"},"connection":{"auto_connect":false,"auto_reconnect":true,"keepalive_seconds":30}});
    fs::write(
        h.path("config/servers.json"),
        json!({"schema_version":1,"servers":[profile]}).to_string(),
    )
    .unwrap();
    assert_eq!(
        h.json(&["list", "--json"], 0)["data"]["servers"][0],
        profile
    );
}
#[cfg(unix)]
#[test]
fn reuse_without_a_master_fails_locally_without_direct_tcp_fallback() {
    use std::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let directory = tempdir().unwrap();
    let control_path = directory.path().join("missing-generation.sock");
    let output = Command::new("ssh")
        .args([
            "-F",
            "none",
            "-o",
            "BatchMode=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            &format!("ControlPath={}", control_path.display()),
            "-S",
            control_path.to_str().unwrap(),
            "-o",
            "ProxyCommand=/usr/bin/false",
            "-p",
            &port.to_string(),
            "-l",
            "opx-test",
            "127.0.0.1",
            "true",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
}

#[test]
fn test_command_json_errors_are_structured_and_noninteractive() {
    let h = Home::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let start = std::time::Instant::now();
    let out = h.run(
        &[
            "test",
            "--host",
            "127.0.0.1",
            "--username",
            "root",
            "--port",
            &port.to_string(),
            "--json",
        ],
        11,
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    assert!(!out.stdout.contains(&27));
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["command"], "test");
    assert_eq!(response["error"]["code"], "CONNECTION_REFUSED");
    assert_eq!(response["data"], Value::Null);

    let invalid = h.json(
        &[
            "test",
            "--host=-oProxyCommand=touch /tmp/opx-injection",
            "--json",
        ],
        8,
    );
    assert_eq!(invalid["error"]["code"], "INVALID_SERVER_DETAILS");
}

#[cfg(unix)]
#[test]
fn mocked_ssh_flow_verifies_expected_responses_without_touching_user_ssh_files() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new();
    let tools = h.0.path().join("mock-tools");
    let ssh_home = h.0.path().join(".ssh");
    fs::create_dir(&tools).unwrap();
    fs::create_dir(&ssh_home).unwrap();
    let keygen = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("ssh-keygen"))
        .find(|path| path.is_file())
        .unwrap();
    let key_prefix = h.0.path().join("host-key");
    assert!(
        Command::new(&keygen)
            .args(["-q", "-t", "ed25519", "-N", ""])
            .arg("-f")
            .arg(&key_prefix)
            .status()
            .unwrap()
            .success()
    );
    let public = fs::read_to_string(key_prefix.with_extension("pub")).unwrap();
    let key_fields: Vec<_> = public.split_whitespace().collect();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept = std::thread::spawn(move || listener.accept().unwrap());
    let key_entry = format!("[127.0.0.1]:{port} {} {}", key_fields[0], key_fields[1]);
    fs::write(ssh_home.join("known_hosts"), format!("{key_entry}\n")).unwrap();

    let keyscan = format!("#!/bin/sh\nprintf '%s\\n' '{key_entry}'\n");
    let ssh = "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$MOCK_LOG\"\nfor arg in \"$@\"; do last=$arg; done\ncase \"$last\" in\n  *OPX_CONNECT_OK*) printf 'OPX_CONNECT_OK\\n' ;;\n  *OPX_REMOTE_COMMAND_OK*) printf 'OPX_REMOTE_COMMAND_OK\\n' ;;\n  *OPX1*) printf 'OPX1\\nhostname\\tmock-node\\nos_name\\tUbuntu\\nos_version\\t24.04\\narchitecture\\tx86_64\\ncpu_cores\\t4\\nmemory_kib\\t8388608\\nroot_total_kib\\t78125000\\nroot_available_kib\\t74218750\\nusername\\troot\\n' ;;\n  *) exit 9 ;;\nesac\n";
    for (name, contents) in [("ssh-keyscan", keyscan), ("ssh", ssh.into())] {
        let path = tools.join(name);
        fs::write(&path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::os::unix::fs::symlink(keygen, tools.join("ssh-keygen")).unwrap();
    let log = h.0.path().join("mock-ssh-args");
    let output = h
        .cmd()
        .env("PATH", &tools)
        .env("MOCK_LOG", &log)
        .args([
            "test",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--json",
        ])
        .output()
        .unwrap();
    accept.join().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{output:?}; args={}",
        fs::read_to_string(&log).unwrap_or_default()
    );
    assert!(!output.stdout.contains(&27));
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(response["ok"].as_bool().unwrap());
    assert_eq!(response["data"]["server_info"]["hostname"], "mock-node");
    assert_eq!(
        response["data"]["server_info"]["memory_total_bytes"],
        8_589_934_592_u64
    );
    assert_eq!(response["data"]["persisted"], false);
    let arguments = fs::read_to_string(&log).unwrap();
    assert!(arguments.contains("StrictHostKeyChecking=yes"));
    assert!(arguments.contains("ForwardAgent=no"));
    assert!(arguments.contains("ClearAllForwardings=yes"));
    assert!(arguments.contains("BatchMode=yes"));
    assert_eq!(
        fs::read_to_string(ssh_home.join("known_hosts")).unwrap(),
        format!("{key_entry}\n")
    );
    assert!(!h.path("config/servers.json").exists());

    fs::remove_file(ssh_home.join("known_hosts")).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept = std::thread::spawn(move || listener.accept().unwrap());
    let unknown_entry = format!("[127.0.0.1]:{port} {} {}", key_fields[0], key_fields[1]);
    fs::write(
        tools.join("ssh-keyscan"),
        format!("#!/bin/sh\nprintf '%s\\n' '{unknown_entry}'\n"),
    )
    .unwrap();
    let previous_ssh_log = fs::read_to_string(&log).unwrap();
    let output = h
        .cmd()
        .env("PATH", &tools)
        .env("MOCK_LOG", &log)
        .args([
            "test",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--json",
        ])
        .output()
        .unwrap();
    accept.join().unwrap();
    assert_eq!(output.status.code(), Some(17), "{output:?}");
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["error"]["code"], "HOST_KEY_UNTRUSTED");
    assert_eq!(fs::read_to_string(&log).unwrap(), previous_ssh_log);
    assert!(!ssh_home.join("known_hosts").exists());
}

#[test]
fn registered_server_cli_selection_info_and_failure_status_preserve_cache() {
    let h = Home::new();
    h.init();
    let id = "550e8400-e29b-41d4-a716-446655440000";
    let profile = json!({
        "id":id,"name":"Lab","host":"127.0.0.1","port":22,"username":"root",
        "authentication":{"type":"ssh_key","identity_file":null},
        "connection":{"auto_connect":false,"auto_reconnect":true,"keepalive_seconds":30},
        "verification":{"status":"verified","last_attempt_at":"2026-12-01T11:39:00Z","last_success_at":"2026-12-01T11:39:00Z","host_key_type":"ssh-ed25519","host_key_fingerprint":"SHA256:example"},
        "server_info":{"hostname":"cached-node","os_name":"Ubuntu","os_version":"24.04","architecture":"x86_64","logical_cpu_cores":4,"memory_total_bytes":8_589_934_592_u64,"root_filesystem_total_bytes":80_000_000_000_u64,"root_filesystem_available_bytes":76_000_000_000_u64,"authenticated_username":"root"}
    });
    fs::write(
        h.path("config/servers.json"),
        json!({"schema_version":1,"servers":[profile]}).to_string(),
    )
    .unwrap();

    let listed = h.json(&["list", "--json"], 0);
    assert_eq!(listed["data"]["servers"][0]["id"], id);
    assert_eq!(
        h.json(&["info", "Lab", "--json"], 0)["data"]["server"]["server_info"]["hostname"],
        "cached-node"
    );
    assert_eq!(
        h.json(&["status", "--json"], 0)["data"]["registered_servers"],
        1
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut saved: Value =
        serde_json::from_slice(&fs::read(h.path("config/servers.json")).unwrap()).unwrap();
    saved["servers"][0]["port"] = json!(port);
    fs::write(h.path("config/servers.json"), saved.to_string()).unwrap();
    let out = h.run(&["test", id, "--json"], 17);
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["error"]["code"], "HOST_KEY_UNTRUSTED");
    let after: Value =
        serde_json::from_slice(&fs::read(h.path("config/servers.json")).unwrap()).unwrap();
    assert_eq!(
        after["servers"][0]["verification"]["status"],
        "security_warning"
    );
    assert_eq!(
        after["servers"][0]["server_info"]["hostname"],
        "cached-node"
    );
    assert_eq!(
        h.json(&["status", "--json"], 0)["data"]["registered_servers"],
        1
    );
}

#[test]
fn server_selection_reports_unknown_and_ambiguous_names() {
    let h = Home::new();
    h.init();
    let profile = |id: &str, host: &str| {
        json!({
            "id":id,"name":"Shared name","host":host,"port":22,"username":"root",
            "authentication":{"type":"ssh_key","identity_file":null},
            "connection":{"auto_connect":false,"auto_reconnect":true,"keepalive_seconds":30}
        })
    };
    fs::write(h.path("config/servers.json"), json!({"schema_version":1,"servers":[profile("550e8400-e29b-41d4-a716-446655440000","one.example"),profile("550e8400-e29b-41d4-a716-446655440001","two.example")]}).to_string()).unwrap();
    assert_eq!(
        h.json(&["info", "Shared name", "--json"], 26)["error"]["code"],
        "SERVER_AMBIGUOUS"
    );
    assert_eq!(
        h.json(&["info", "missing", "--json"], 25)["error"]["code"],
        "SERVER_NOT_FOUND"
    );
    assert_eq!(
        h.json(
            &["info", "550e8400-e29b-41d4-a716-446655440000", "--json"],
            0
        )["data"]["server"]["host"],
        "one.example"
    );
}

#[test]
fn concurrent_process_verification_updates_preserve_all_profiles() {
    let h = Home::new();
    h.init();
    let mut profiles = Vec::new();
    let mut identifiers = Vec::new();
    for index in 0..8 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let id = format!("550e8400-e29b-41d4-a716-{index:012}");
        identifiers.push(id.clone());
        profiles.push(json!({
            "id":id,"name":format!("Server {index}"),"host":"127.0.0.1","port":port,"username":"root",
            "authentication":{"type":"ssh_key","identity_file":null},
            "connection":{"auto_connect":false,"auto_reconnect":true,"keepalive_seconds":30}
        }));
    }
    fs::write(
        h.path("config/servers.json"),
        json!({"schema_version":1,"servers":profiles}).to_string(),
    )
    .unwrap();
    let children: Vec<_> = identifiers
        .iter()
        .map(|id| {
            h.cmd()
                .args(["test", id, "--json"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert_eq!(child.wait().unwrap().code(), Some(11));
    }
    let registry: Value =
        serde_json::from_slice(&fs::read(h.path("config/servers.json")).unwrap()).unwrap();
    assert_eq!(registry["servers"].as_array().unwrap().len(), 8);
    assert!(
        registry["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|profile| profile["verification"]["status"] == "unreachable")
    );
}

#[test]
fn no_prompt_and_argument_errors() {
    let h = Home::new();
    assert!(
        String::from_utf8(h.run(&[], 0).stdout)
            .unwrap()
            .contains("Usage:")
    );
    h.run(&["--help"], 0);
    h.run(&["--version"], 0);
    h.run(&["connect"], 2);
    h.json(&["status", "--invalid", "--json"], 2);
}
#[test]
fn doctor_distinguishes_required_and_optional() {
    let h = Home::new();
    h.init();
    let tools = h.0.path().join("fake-tools");
    fs::create_dir(&tools).unwrap();
    let probe = |code| {
        let out = h
            .cmd()
            .env("PATH", &tools)
            .args(["doctor", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(probe(4)["error"]["code"], "PREREQUISITE_MISSING");
    for name in ["ssh", "ssh-keygen", "ssh-keyscan"] {
        let p = tools.join(format!("{}{}", name, std::env::consts::EXE_SUFFIX));
        fs::write(&p, b"never execute").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap()
        }
    }
    let v = probe(0);
    let checks = v["data"]["checks"].as_array().unwrap();
    assert!(checks.contains(&json!({"name":"ssh-copy-id","state":"warning"})));
    assert!(checks.contains(&json!({"name":"ssh-add","state":"warning"})));
}
#[cfg(unix)]
#[test]
fn permissions_links_and_failed_write_recovery() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let h = Home::new();
    h.init();
    let p = h.path("config/servers.json");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    h.json(&["list", "--json"], 6);
    fs::remove_file(&p).unwrap();
    let outside = h.0.path().join("untouched");
    fs::write(&outside, b"keep").unwrap();
    symlink(&outside, &p).unwrap();
    h.run(&["init"], 6);
    assert_eq!(fs::read(outside).unwrap(), b"keep");
    fs::remove_file(&p).unwrap();
    let d = h.path("config");
    fs::set_permissions(&d, fs::Permissions::from_mode(0o500)).unwrap();
    if !rustix::process::geteuid().is_root() {
        h.run(&["init"], 6);
        assert!(!p.exists())
    }
    fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    h.init();
}

#[cfg(windows)]
#[test]
fn rejects_broad_windows_file_acl() {
    let h = Home::new();
    h.init();
    let p = h.path("config/servers.json");
    let result = Command::new("icacls.exe")
        .arg(&p)
        .args(["/grant", "*S-1-1-0:(R)"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    h.json(&["list", "--json"], 6);
}
