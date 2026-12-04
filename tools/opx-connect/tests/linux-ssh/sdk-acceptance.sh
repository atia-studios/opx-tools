#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../../../../" && pwd)
STATE_DIR="$SCRIPT_DIR/.state"
BINARY=${OPX_CONNECT_BIN:-"$ROOT/target/release/opx-connect"}
CARGO_HOME_DIR=${CARGO_HOME:-"$HOME/.cargo"}
RUSTUP_HOME_DIR=${RUSTUP_HOME:-"$HOME/.rustup"}
COMPOSE=(docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml")

if [[ ! -x "$BINARY" ]]; then
    printf 'Release executable not found: %s\n' "$BINARY" >&2
    exit 1
fi
"$SCRIPT_DIR/environment.sh" start >/dev/null
TEST_HOME=$(mktemp -d "$STATE_DIR/sdk.XXXXXX")
SERVER_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
REMOTE_ROOT="/home/opx-test/opx-sdk-$SERVER_ID"
KEY_INSTALLED=0
REMOTE_CREATED=0

cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    if [[ -n "${CONSUMER_PID:-}" ]] && kill -0 "$CONSUMER_PID" 2>/dev/null; then
        kill "$CONSUMER_PID" 2>/dev/null || true
        wait "$CONSUMER_PID" 2>/dev/null || true
    fi
    if [[ "$REMOTE_CREATED" == 1 ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c 'rm -rf -- "$1"' sh "$REMOTE_ROOT" >/dev/null 2>&1 || true
    fi
    if [[ "$KEY_INSTALLED" == 1 && -f "$TEST_HOME/.ssh/opx-sdk-key.pub" ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c '
            key=$(cat)
            awk -v key="$key" '\''$0 != key'\'' /home/opx-test/.ssh/authorized_keys > /tmp/opx-sdk-authorized-keys
            cat /tmp/opx-sdk-authorized-keys > /home/opx-test/.ssh/authorized_keys
            chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
            chmod 0600 /home/opx-test/.ssh/authorized_keys
            rm -f /tmp/opx-sdk-authorized-keys
        ' < "$TEST_HOME/.ssh/opx-sdk-key.pub" >/dev/null 2>&1 || true
    fi
    rm -rf -- "$TEST_HOME"
    exit "$status"
}
trap cleanup EXIT HUP INT TERM

mkdir -m 700 -p "$TEST_HOME/.ssh/opx" "$TEST_HOME/.opx/config" "$TEST_HOME/rust" "$TEST_HOME/local-sync" "$TEST_HOME/downloads"
ssh-keygen -q -t ed25519 -N '' -C opx-sdk-disposable -f "$TEST_HOME/.ssh/opx-sdk-key"
chmod 600 "$TEST_HOME/.ssh/opx-sdk-key" "$TEST_HOME/.ssh/opx-sdk-key.pub"
"${COMPOSE[@]}" exec -T sshd cat /etc/ssh/ssh_host_ed25519_key.pub > "$TEST_HOME/server.pub"
SERVER_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/server.pub" | awk '{print $2}')
CONTROL_FINGERPRINT=$("$SCRIPT_DIR/environment.sh" fingerprint | awk 'NR == 1 {print $2}')
if [[ -z "$SERVER_FINGERPRINT" || "$SERVER_FINGERPRINT" != "$CONTROL_FINGERPRINT" ]]; then
    printf 'Fixture host-key verification failed; refusing SDK integration test.\n' >&2
    exit 1
fi
printf '[127.0.0.1]:2222 %s %s\n' "$(awk '{print $1}' "$TEST_HOME/server.pub")" "$(awk '{print $2}' "$TEST_HOME/server.pub")" > "$TEST_HOME/.ssh/known_hosts"
chmod 600 "$TEST_HOME/.ssh/known_hosts"
"${COMPOSE[@]}" exec -T sshd sh -eu -c '
    key=$(cat)
    grep -Fqx "$key" /home/opx-test/.ssh/authorized_keys || printf "%s\n" "$key" >> /home/opx-test/.ssh/authorized_keys
    chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
    chmod 0600 /home/opx-test/.ssh/authorized_keys
' < "$TEST_HOME/.ssh/opx-sdk-key.pub"
KEY_INSTALLED=1

HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" init >/dev/null
KEY_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/.ssh/opx-sdk-key.pub" | awk '{print $2}')
python3 - "$TEST_HOME" "$SERVER_ID" "$SERVER_FINGERPRINT" "$KEY_FINGERPRINT" <<'PY'
import json, pathlib, sys, uuid
home = pathlib.Path(sys.argv[1])
server_id, host_fingerprint, key_fingerprint = sys.argv[2:]
public = (home / '.ssh/opx-sdk-key.pub').read_text().split()
profile = {
    'id': server_id, 'name': 'Disposable SDK acceptance', 'host': '127.0.0.1',
    'port': 2222, 'username': 'opx-test',
    'authentication': {
        'type': 'ssh_key', 'identity_file': str(home / '.ssh/opx-sdk-key'),
        'identity': {
            'identity_id': str(uuid.uuid4()), 'identity_file': str(home / '.ssh/opx-sdk-key'),
            'public_key_file': str(home / '.ssh/opx-sdk-key.pub'),
            'public_key_fingerprint': key_fingerprint, 'algorithm': public[0],
            'key_comment': 'opx-sdk-disposable', 'available_through_agent': False,
            'managed_by_opx': False,
        },
    },
    'connection': {'auto_connect': False, 'auto_reconnect': False, 'keepalive_seconds': 30},
    'verification': {'status': 'verified', 'host_key_type': 'ssh-ed25519',
                     'host_key_fingerprint': host_fingerprint},
}
path = home / '.opx/config/servers.json'
path.write_text(json.dumps({'schema_version': 1, 'servers': [profile]}, indent=2) + '\n')
path.chmod(0o600)
PY

cat > "$TEST_HOME/rust/Cargo.toml" <<EOF
[package]
name = "opx-sdk-fixture-test"
version = "0.1.0"
edition = "2024"
[dependencies]
opx-connect-sdk = { git = "https://github.com/atia-studios/opx-tools.git", rev = "39d941d532a3b99c395f641c288ccf6d260a1b30" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
serde_json = "1"
uuid = "1"
[workspace]
EOF
mkdir -p "$TEST_HOME/rust/src"
cat > "$TEST_HOME/rust/src/main.rs" <<'RS'
use opx_connect_sdk::{NewSyncProfile, OpxConnect, SyncApproval, SyncDirection, TransferOptions, TransferProgress};
use serde_json::{Value, json};
use std::{env, fs, io::Write, sync::{Arc, Mutex}};
use uuid::Uuid;

fn assert_progress(events: &[TransferProgress], total: u64) {
    assert!(!events.is_empty(), "transfer emitted no progress events");
    let mut previous = 0;
    for event in events {
        assert!(event.bytes_transferred >= previous, "progress bytes moved backwards");
        assert!(event.bytes_transferred <= total, "progress exceeded the file size");
        assert_eq!(event.total_bytes, Some(total), "progress reported an incorrect total");
        previous = event.bytes_transferred;
    }
    assert_eq!(previous, total, "final progress did not reach the file size");
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let binary = env::var("OPX_CONNECT_BIN")?;
    let server_id = Uuid::parse_str(&env::var("OPX_TEST_SERVER_ID")?)?;
    let root = env::var("OPX_TEST_REMOTE_ROOT")?;
    let opx = OpxConnect::from_path(binary).await?;
    assert!(!opx.system().version().await?.is_empty());
    let capabilities = opx.system().capabilities().await?;
    let file_access = capabilities.file_access.as_ref().expect("file access capabilities");
    assert_eq!(file_access.additional.get("transfer_api_version").and_then(Value::as_u64), Some(2));
    assert_eq!(file_access.additional.get("storage_scope_version").and_then(Value::as_u64), Some(1));
    assert_eq!(file_access.additional.get("transfer_progress").and_then(Value::as_bool), Some(true));
    let servers = opx.servers().await?;
    assert!(servers.iter().any(|server| server.id == server_id));
    let cloud = opx.server(server_id);
    cloud.connection().status().await?;
    cloud.files().list(".").await?;

    cloud.files().mkdir(&root).await?;
    let rust_dir = format!("{root}/rust");
    cloud.files().mkdir(&rust_dir).await?;
    let source = env::var("OPX_TEST_LOCAL_FILE")?;
    let downloaded = env::var("OPX_TEST_DOWNLOAD_FILE")?;
    fs::write(&source, "Rust SDK fixture transfer 雪\n")?;
    cloud.files().upload(&source, &format!("{rust_dir}/document.txt")).await?;
    cloud.files().download(&format!("{rust_dir}/document.txt"), &downloaded).await?;
    assert_eq!(fs::read(&source)?, fs::read(&downloaded)?);
    let verified_path = format!("{rust_dir}/verified.txt");
    let uploaded = cloud.files().upload_verified(&source, &verified_path, TransferOptions::default()).await?;
    assert!(uploaded.verified && uploaded.sha256.len() == 64);
    let verified_download = env::var("OPX_TEST_V2_DOWNLOAD_FILE")?;
    let downloaded_result = cloud.files().download_verified(&verified_path, &verified_download, TransferOptions::default()).await?;
    assert!(downloaded_result.verified);
    assert_eq!(fs::read(&source)?, fs::read(&verified_download)?);

    let large_size = 1024u64 * 1024 * 1024;
    let large_source = env::var("OPX_TEST_LARGE_FILE")?;
    let mut large_file = fs::File::create(&large_source)?;
    let mut chunk = vec![0u8; 1024 * 1024];
    let chunk_len = chunk.len();
    for chunk_index in 0..1024usize {
        for (byte_index, byte) in chunk.iter_mut().enumerate() {
            *byte = ((chunk_index * chunk_len + byte_index) % 251) as u8;
        }
        large_file.write_all(&chunk)?;
    }
    large_file.sync_all()?;
    drop(large_file);

    let large_remote = format!("{rust_dir}/one-gib.bin");
    let upload_events = Arc::new(Mutex::new(Vec::new()));
    let upload_events_capture = Arc::clone(&upload_events);
    let upload_options = TransferOptions::default().with_progress(move |event| {
        upload_events_capture.lock().unwrap().push(event);
    });
    let large_upload = cloud.files().upload_verified(&large_source, &large_remote, upload_options).await?;
    assert!(large_upload.verified);
    assert_eq!(large_upload.bytes_transferred, large_size);
    assert_progress(&upload_events.lock().unwrap(), large_size);
    let duplicate_upload = cloud.files().upload_verified(&large_source, &large_remote, TransferOptions::default()).await.unwrap_err();
    assert_eq!(duplicate_upload.code, "REMOTE_FILE_ALREADY_EXISTS");

    let large_download = env::var("OPX_TEST_LARGE_DOWNLOAD")?;
    let download_events = Arc::new(Mutex::new(Vec::new()));
    let download_events_capture = Arc::clone(&download_events);
    let download_options = TransferOptions::default().with_progress(move |event| {
        download_events_capture.lock().unwrap().push(event);
    });
    let large_download_result = cloud.files().download_verified(&large_remote, &large_download, download_options).await?;
    assert!(large_download_result.verified);
    assert_eq!(large_download_result.bytes_transferred, large_size);
    assert_eq!(large_upload.sha256, large_download_result.sha256);
    assert_progress(&download_events.lock().unwrap(), large_size);
    let duplicate_download = cloud.files().download_verified(&large_remote, &large_download, TransferOptions::default()).await.unwrap_err();
    assert_eq!(duplicate_download.code, "LOCAL_FILE_ALREADY_EXISTS");

    let cancel_source = env::var("OPX_TEST_CANCEL_FILE")?;
    fs::write(&cancel_source, vec![b'x'; 8 * 1024 * 1024])?;
    let transfer_options = TransferOptions::default();
    let cancellation = transfer_options.clone();
    let transfer_options = transfer_options.with_progress(move |progress| {
        if progress.bytes_transferred >= 32 * 1024 { cancellation.cancel(); }
    });
    let cancelled = cloud.files().upload_verified(&cancel_source, &format!("{rust_dir}/cancelled.bin"), transfer_options).await.unwrap_err();
    assert_eq!(cancelled.code, "TRANSFER_CANCELLED");

    let large_cancel_upload = TransferOptions::default();
    let cancel_upload_handle = large_cancel_upload.clone();
    let large_cancel_upload = large_cancel_upload.with_progress(move |progress| {
        if progress.bytes_transferred >= 64 * 1024 { cancel_upload_handle.cancel(); }
    });
    let cancelled_large_upload = cloud.files().upload_verified(&large_source, &format!("{rust_dir}/large-cancelled.bin"), large_cancel_upload).await.unwrap_err();
    assert_eq!(cancelled_large_upload.code, "TRANSFER_CANCELLED");

    let large_cancel_download = env::var("OPX_TEST_LARGE_CANCEL_DOWNLOAD")?;
    let large_cancel_download_options = TransferOptions::default();
    let cancel_download_handle = large_cancel_download_options.clone();
    let large_cancel_download_options = large_cancel_download_options.with_progress(move |progress| {
        if progress.bytes_transferred >= 64 * 1024 { cancel_download_handle.cancel(); }
    });
    let cancelled_large_download = cloud.files().download_verified(&large_remote, &large_cancel_download, large_cancel_download_options).await.unwrap_err();
    assert_eq!(cancelled_large_download.code, "TRANSFER_CANCELLED");
    assert!(!std::path::Path::new(&large_cancel_download).exists());
    assert!(!cloud.files().list(&rust_dir).await?.entries.iter().any(|entry| entry.name.starts_with(".opx-transfer-")));
    let error = cloud.files().mkdir(&rust_dir).await.unwrap_err();
    assert_eq!(error.code, "REMOTE_FILE_ALREADY_EXISTS");

    let storage = opx.storage().open("com.opx.business", server_id, Some(&root)).await?;
    storage.mkdir("Documents").await?;
    storage.mkdir("Data").await?;
    storage.upload(&source, "Documents/business-document.txt").await?;
    storage.create_json("Data/client.json", &json!({"id":"client-001","name":"Fixture"})).await?;
    let record: Value = storage.read_json("Data/client.json").await?;
    assert_eq!(record["id"], "client-001");
    assert_eq!(storage.create_json("Data/client.json", &json!({"id":"overwrite"})).await.unwrap_err().code, "REMOTE_FILE_ALREADY_EXISTS");
    assert_eq!(storage.read_json::<Value>("../escape").await.unwrap_err().code, "APP_STORAGE_PATH_INVALID");
    assert_eq!(storage.replace_json("Data/client.json", &json!({})).await.unwrap_err().code, "APP_STORAGE_SAFE_REPLACE_UNAVAILABLE");
    let reopened = opx.storage().open("com.opx.business", server_id, None).await?;
    assert_eq!(reopened.binding().remote_root, root);
    assert_eq!(reopened.read_json::<Value>("Data/client.json").await?, record);
    storage.mkdir_scoped("ScopedV2").await?;
    let scoped_upload = storage.upload_verified(&source, "ScopedV2/verified.txt", TransferOptions::default()).await?;
    assert!(scoped_upload.verified);
    let scoped_download = env::var("OPX_TEST_SCOPED_DOWNLOAD_FILE")?;
    storage.download_verified("ScopedV2/verified.txt", &scoped_download, TransferOptions::default()).await?;
    assert_eq!(fs::read(&source)?, fs::read(&scoped_download)?);
    storage.create_json_verified("Data/v2-client.json", &json!({"id":"scoped-001"}), TransferOptions::default()).await?;
    let scoped_record: Value = storage.read_json_scoped("Data/v2-client.json").await?;
    assert_eq!(scoped_record["id"], "scoped-001");
    assert_eq!(storage.delete("ScopedV2").await.unwrap_err().code, "REMOTE_DIRECTORY_NOT_EMPTY");
    storage.delete("ScopedV2/verified.txt").await?;
    storage.delete("ScopedV2").await?;
    assert_eq!(storage.delete("/etc/passwd").await.unwrap_err().code, "APP_STORAGE_PATH_INVALID");
    let invalid_id = match opx.storage().open("bad", server_id, Some(&root)).await {
        Ok(_) => panic!("invalid app id unexpectedly opened"),
        Err(error) => error,
    };
    assert_eq!(invalid_id.code, "APP_STORAGE_APP_ID_INVALID");
    assert_eq!(storage.list("/absolute").await.unwrap_err().code, "APP_STORAGE_PATH_INVALID");

    let sync_remote = format!("{root}/sync");
    cloud.files().mkdir(&sync_remote).await?;
    let sync_local = env::var("OPX_TEST_LOCAL_SYNC")?;
    fs::create_dir_all(&sync_local)?;
    let created = opx.sync().create(NewSyncProfile {
        server_id, name: "SDK disposable pending profile".into(),
        local_path: sync_local.clone().into(), remote_path: sync_remote.clone(),
        direction: SyncDirection::Bidirectional,
    }).await?;
    let profile_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["initialized"], false);
    assert_eq!(created["enabled"], false);
    let pending = opx.sync().status(&profile_id).await?;
    assert_eq!(pending["initialized"], false);
    assert_eq!(pending["enabled"], false);
    let plan = opx.sync().plan(&profile_id).await?;
    assert_eq!(plan.id.to_string(), profile_id);
    opx.sync().approve(SyncApproval::from_reviewed_plan(&plan), false).await?;
    assert_eq!(opx.sync().status(&profile_id).await?["initialized"], true);
    opx.sync().pause(&profile_id).await?;
    assert_eq!(opx.sync().status(&profile_id).await?["paused"], true);
    opx.sync().resume(&profile_id).await?;
    assert_eq!(opx.sync().status(&profile_id).await?["enabled"], true);
    let removed = opx.sync().remove(&profile_id).await?;
    assert_eq!(removed["files_preserved"], true);
    assert!(fs::metadata(&sync_local).is_ok());
    cloud.files().list(&sync_remote).await?;
    println!("Rust SDK fixture checks passed");
    Ok(())
}
RS

REMOTE_CREATED=1
printf 'TypeScript SDK fixture transfer 雪\n' > "$TEST_HOME/ts-source.txt"
PACKED_PACKAGE="$TEST_HOME/atia-studios-opx-connect-0.2.0.tgz"
(cd "$ROOT/sdk/typescript" && npm pack --pack-destination "$TEST_HOME" >/dev/null)
mkdir -p "$TEST_HOME/node-consumer"
(cd "$TEST_HOME/node-consumer" && npm init --yes >/dev/null && npm install --ignore-scripts --no-audit "$PACKED_PACKAGE" >/dev/null)
CARGO_HOME="$CARGO_HOME_DIR" RUSTUP_HOME="$RUSTUP_HOME_DIR" CARGO_TARGET_DIR="$ROOT/target/sdk-acceptance" HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" cargo build --manifest-path "$TEST_HOME/rust/Cargo.toml" --quiet
CARGO_HOME="$CARGO_HOME_DIR" RUSTUP_HOME="$RUSTUP_HOME_DIR" CARGO_TARGET_DIR="$ROOT/target/sdk-acceptance" OPX_CONNECT_BIN="$BINARY" OPX_TEST_SERVER_ID="$SERVER_ID" OPX_TEST_REMOTE_ROOT="$REMOTE_ROOT" OPX_TEST_LOCAL_FILE="$TEST_HOME/ts-source.txt" OPX_TEST_DOWNLOAD_FILE="$TEST_HOME/downloads/ts-download.txt" OPX_TEST_V2_DOWNLOAD_FILE="$TEST_HOME/downloads/rust-v2.txt" OPX_TEST_SCOPED_DOWNLOAD_FILE="$TEST_HOME/downloads/rust-scoped.txt" OPX_TEST_CANCEL_FILE="$TEST_HOME/cancel-source.bin" OPX_TEST_LARGE_FILE="$TEST_HOME/large-source.bin" OPX_TEST_LARGE_DOWNLOAD="$TEST_HOME/downloads/large-download.bin" OPX_TEST_LARGE_CANCEL_DOWNLOAD="$TEST_HOME/downloads/large-cancelled.bin" OPX_TEST_LOCAL_SYNC="$TEST_HOME/local-sync" OPX_TS_SDK="$TEST_HOME/node-consumer/node_modules/@atia-studios/opx-connect/dist/index.js" \
HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$ROOT/target/sdk-acceptance/debug/opx-sdk-fixture-test" > "$TEST_HOME/rust/run.log" 2>&1 &
CONSUMER_PID=$!
python3 - "$CONSUMER_PID" <<'PY' | tee "$TEST_HOME/rust/rss.txt"
import os, subprocess, sys, time
consumer = int(sys.argv[1])
peak_consumer = peak_engine = 0
sample_seconds = 0.02
while True:
    result = subprocess.run(["ps", "-axo", "pid=,ppid=,rss=,comm="], check=True, capture_output=True, text=True)
    alive = False
    for line in result.stdout.splitlines():
        fields = line.strip().split(None, 3)
        if len(fields) != 4:
            continue
        pid, _, rss, command = fields
        pid, rss = int(pid), int(rss)
        name = os.path.basename(command)
        if pid == consumer:
            alive = True
            peak_consumer = max(peak_consumer, rss)
        if name == "opx-connect" or name.startswith("opx-connect "):
            peak_engine = max(peak_engine, rss)
    if not alive:
        break
    time.sleep(sample_seconds)
print(f"Peak RSS (sampled every {sample_seconds:.2f}s via ps): Rust SDK consumer={peak_consumer} KiB; opx-connect engine process={peak_engine} KiB")
if peak_consumer == 0 or peak_engine == 0:
    raise SystemExit("could not sample both consumer and engine RSS")
PY
wait "$CONSUMER_PID"
CONSUMER_PID=
cat "$TEST_HOME/rust/run.log"
cmp "$TEST_HOME/ts-source.txt" "$TEST_HOME/downloads/ts-download.txt"
SOURCE_SHA=$(shasum -a 256 "$TEST_HOME/large-source.bin" | awk '{print $1}')
DOWNLOAD_SHA=$(shasum -a 256 "$TEST_HOME/downloads/large-download.bin" | awk '{print $1}')
test "$SOURCE_SHA" = "$DOWNLOAD_SHA"
printf '1 GiB SHA-256 source/download match: %s\n' "$SOURCE_SHA"
"${COMPOSE[@]}" exec -T sshd sh -eu -c 'ln -s /etc "$1/rust/symlink-escape"' sh "$REMOTE_ROOT"

OPX_CONNECT_BIN="$BINARY" OPX_TEST_SERVER_ID="$SERVER_ID" OPX_TEST_REMOTE_ROOT="$REMOTE_ROOT" OPX_TEST_SOURCE="$TEST_HOME/ts-source.txt" OPX_TEST_DOWNLOAD="$TEST_HOME/downloads/node-download.txt" OPX_TEST_V2_DOWNLOAD="$TEST_HOME/downloads/node-v2.txt" OPX_TEST_SCOPED_DOWNLOAD="$TEST_HOME/downloads/node-scoped.txt" OPX_TEST_CANCEL_FILE="$TEST_HOME/node-cancel.bin" OPX_TEST_LOCAL_SYNC="$TEST_HOME/local-sync" OPX_TS_SDK="$TEST_HOME/node-consumer/node_modules/@atia-studios/opx-connect/dist/index.js" \
HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" node --input-type=module <<'JS'
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';
const { OPXConnect, OpxError, TauriOpxTransport } = await import(pathToFileURL(process.env.OPX_TS_SDK).href);
const opx = await OPXConnect.create({ executablePath: process.env.OPX_CONNECT_BIN });
const info = await opx.system.info();
assert.ok(info.version);
assert.ok(info.capabilities.file_access.available);
assert.equal(info.capabilities.file_access.transfer_api_version, 2);
assert.equal(info.capabilities.file_access.storage_scope_version, 1);
assert.equal(info.capabilities.file_access.transfer_progress, true);
const servers = await opx.servers.list();
assert.ok(servers.some((server) => server.id === process.env.OPX_TEST_SERVER_ID));
const cloud = opx.server(process.env.OPX_TEST_SERVER_ID);
await cloud.connection.status();
await cloud.files.list('.');
const root = process.env.OPX_TEST_REMOTE_ROOT;
const nodeDir = `${root}/node`;
await cloud.files.mkdir(nodeDir);
await cloud.files.upload(process.env.OPX_TEST_SOURCE, `${nodeDir}/document.txt`);
await cloud.files.download(`${nodeDir}/document.txt`, process.env.OPX_TEST_DOWNLOAD);
const { readFile, writeFile } = await import('node:fs/promises');
assert.deepEqual(await readFile(process.env.OPX_TEST_SOURCE), await readFile(process.env.OPX_TEST_DOWNLOAD));
let progressEvents = 0;
const verifiedUpload = await cloud.files.uploadVerified(process.env.OPX_TEST_SOURCE, `${nodeDir}/verified.txt`, { onProgress: () => { progressEvents++; } });
assert.equal(verifiedUpload.verified, true);
assert.equal(verifiedUpload.sha256.length, 64);
assert.ok(progressEvents > 0);
const verifiedDownload = await cloud.files.downloadVerified(`${nodeDir}/verified.txt`, process.env.OPX_TEST_V2_DOWNLOAD);
assert.equal(verifiedDownload.verified, true);
assert.deepEqual(await readFile(process.env.OPX_TEST_SOURCE), await readFile(process.env.OPX_TEST_V2_DOWNLOAD));
await writeFile(process.env.OPX_TEST_CANCEL_FILE, Buffer.alloc(8 * 1024 * 1024, 120));
const controller = new AbortController();
await assert.rejects(() => cloud.files.uploadVerified(process.env.OPX_TEST_CANCEL_FILE, `${nodeDir}/cancelled.bin`, { signal: controller.signal, onProgress: (progress) => { if (progress.bytes_transferred >= 32 * 1024) controller.abort(); } }), (error) => error instanceof OpxError && error.code === 'TRANSFER_CANCELLED');
assert.ok(!(await cloud.files.list(nodeDir)).entries.some((entry) => entry.name.startsWith('.opx-transfer-')));
await assert.rejects(() => cloud.files.stat(`${nodeDir}/missing.txt`), (error) => error instanceof OpxError && Boolean(error.code));
const storage = await opx.storage.open({ appId: 'com.opx.business', serverId: process.env.OPX_TEST_SERVER_ID });
assert.equal(storage.binding.remoteRoot, root);
await storage.list('Documents');
const nodeRoot = `${root}/node-business`;
const secondStorage = await opx.storage.open({ appId: 'com.opx.test.node', serverId: process.env.OPX_TEST_SERVER_ID, approvedRemoteRoot: nodeRoot });
await cloud.files.mkdir(nodeRoot);
await secondStorage.mkdir('Documents');
await secondStorage.mkdir('Data');
await secondStorage.upload(process.env.OPX_TEST_SOURCE, 'Documents/upload.txt');
await secondStorage.writeJson('Data/node-record.json', { id: 'node-001' });
assert.equal((await secondStorage.readJson('Data/node-record.json')).id, 'node-001');
await secondStorage.mkdirScoped('ScopedV2');
const scopedResult = await secondStorage.uploadVerified(process.env.OPX_TEST_SOURCE, 'ScopedV2/verified.txt');
assert.equal(scopedResult.verified, true);
await secondStorage.downloadVerified('ScopedV2/verified.txt', process.env.OPX_TEST_SCOPED_DOWNLOAD);
assert.deepEqual(await readFile(process.env.OPX_TEST_SOURCE), await readFile(process.env.OPX_TEST_SCOPED_DOWNLOAD));
await secondStorage.writeJsonVerified('Data/v2-record.json', { id: 'scoped-node-001' });
assert.equal((await secondStorage.readJsonScoped('Data/v2-record.json')).id, 'scoped-node-001');
await assert.rejects(() => secondStorage.delete('ScopedV2'), (error) => error instanceof OpxError && error.code === 'REMOTE_DIRECTORY_NOT_EMPTY');
await secondStorage.delete('ScopedV2/verified.txt');
await secondStorage.delete('ScopedV2');
await assert.rejects(() => storage.listScoped('rust/symlink-escape'), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_SYMLINK_REJECTED');
await assert.rejects(() => secondStorage.delete('../escape'), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_PATH_INVALID');
await assert.rejects(() => secondStorage.writeJson('Data/node-record.json', { id: 'overwrite' }), (error) => error instanceof OpxError && error.code === 'REMOTE_FILE_ALREADY_EXISTS');
await assert.rejects(() => secondStorage.replaceJson('Data/node-record.json', {}), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_SAFE_REPLACE_UNAVAILABLE');
for (const invalid of ['/absolute', '../escape', 'a/../b', 'a//b', 'C:/outside']) await assert.rejects(() => secondStorage.list(invalid), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_PATH_INVALID');
await assert.rejects(() => opx.storage.open({ appId: 'bad', serverId: process.env.OPX_TEST_SERVER_ID, approvedRemoteRoot: root }), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_APP_ID_INVALID');
await assert.rejects(() => opx.storage.open({ appId: 'com.opx.business', serverId: process.env.OPX_TEST_SERVER_ID, approvedRemoteRoot: `${root}/wrong` }), (error) => error instanceof OpxError && error.code === 'APP_STORAGE_BINDING_ROOT_MISMATCH');
const concurrentApps = ['com.opx.test.parallel1', 'com.opx.test.parallel2', 'com.opx.test.parallel3'];
await Promise.all(concurrentApps.map((appId, index) => opx.storage.open({ appId, serverId: process.env.OPX_TEST_SERVER_ID, approvedRemoteRoot: `${root}/parallel-${index}` })));
const { readFile: readConfig } = await import('node:fs/promises');
const config = JSON.parse(await readConfig(`${process.env.HOME}/.opx/config/application-storage.json`, 'utf8'));
for (const appId of ['com.opx.business', 'com.opx.test.node', ...concurrentApps]) assert.ok(config.bindings.some((binding) => binding.appId === appId));
const syncRemote = `${root}/node-sync`;
await cloud.files.mkdir(syncRemote);
const syncProfile = await opx.sync.create({ serverId: process.env.OPX_TEST_SERVER_ID, name: 'Node SDK pending fixture', localPath: process.env.OPX_TEST_LOCAL_SYNC, remotePath: syncRemote, direction: 'bidirectional' });
assert.equal(syncProfile.initialized, false);
assert.equal(syncProfile.enabled, false);
const syncId = syncProfile.id;
assert.ok((await opx.sync.list()).profiles.some((profile) => profile.id === syncId));
const pendingSync = await opx.sync.status(syncId);
assert.equal(pendingSync.initialized, false);
assert.equal(pendingSync.enabled, false);
const reviewedPlan = await opx.sync.plan(syncId);
assert.equal(reviewedPlan.id, syncId);
await opx.sync.approve(syncId, reviewedPlan.plan_token, false);
assert.equal((await opx.sync.status(syncId)).initialized, true);
await opx.sync.pause(syncId);
assert.equal((await opx.sync.status(syncId)).paused, true);
await opx.sync.resume(syncId);
assert.equal((await opx.sync.status(syncId)).enabled, true);
assert.equal((await opx.sync.remove(syncId)).files_preserved, true);
assert.ok((await cloud.files.stat(syncRemote)).type === 'directory');
let invoked;
const tauri = new TauriOpxTransport(async (command) => { invoked = command; return []; });
await tauri.request({ kind: 'servers.list' });
assert.equal(invoked, 'list_servers');
await assert.rejects(() => tauri.request({ kind: 'sync.list' }), (error) => error instanceof OpxError && error.code === 'OPX_UNSUPPORTED_OPERATION');
const legacy = OPXConnect.fromTransport({ request: async (operation) => {
  if (operation.kind === 'system.info') return { version: '0.1.0', capabilities: { file_access: { available: true, api_version: 1, operations: ['list', 'stat', 'read', 'upload', 'download', 'mkdir'] } } };
  throw new Error(`Unexpected legacy transport operation: ${operation.kind}`);
} });
await assert.rejects(() => legacy.server(process.env.OPX_TEST_SERVER_ID).files.uploadVerified(process.env.OPX_TEST_SOURCE, 'legacy-check.txt'), (error) => error instanceof OpxError && error.code === 'OPX_UNSUPPORTED_CAPABILITY');
console.log('TypeScript SDK fixture checks passed');
JS

printf 'Rust and TypeScript SDK checks passed against the disposable fixture.\n'
