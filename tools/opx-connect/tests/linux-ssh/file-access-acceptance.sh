#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../../../../" && pwd)
STATE_DIR="$SCRIPT_DIR/.state"
BINARY=${OPX_CONNECT_BIN:-"$ROOT/target/release/opx-connect"}
COMPOSE=(docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml")

if [[ ! -x "$BINARY" ]]; then
    printf 'Release executable not found: %s\nBuild it with: cargo build --locked --release -p opx-connect\n' "$BINARY" >&2
    exit 1
fi
"$SCRIPT_DIR/environment.sh" start
TEST_HOME=$(mktemp -d "$STATE_DIR/file-access.XXXXXX")
PROFILE_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
REMOTE_DIR="/home/opx-test/opx-file-access-$PROFILE_ID"
REMOTE_DASH_DIR="/home/opx-test/-opx-file-access-$PROFILE_ID"
REMOTE_BLOCKED="$REMOTE_DIR/permission-denied"
KEY_INSTALLED=0
REMOTE_CREATED=0
HOST_ROTATED=0

restore_host_key() {
    if [[ "$HOST_ROTATED" == 1 ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c '
            install -o root -g root -m 0600 /tmp/opx-file-api-original-key /etc/ssh/ssh_host_ed25519_key
            install -o root -g root -m 0644 /tmp/opx-file-api-original-key.pub /etc/ssh/ssh_host_ed25519_key.pub
            rm -f /tmp/opx-file-api-original-key /tmp/opx-file-api-original-key.pub /tmp/opx-file-api-rotated /tmp/opx-file-api-rotated.pub
        '
        "${COMPOSE[@]}" restart sshd >/dev/null
        HOST_ROTATED=0
    fi
}

cleanup() {
    status=$?
    trap - EXIT
    restore_host_key || true
    if [[ "$REMOTE_CREATED" == 1 ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c \
            'chmod -R u+rwX "$1" 2>/dev/null || true; rm -rf -- "$1"; rm -rf -- "$2"' sh "$REMOTE_DIR" "$REMOTE_DASH_DIR" >/dev/null 2>&1 || true
    fi
    if [[ "$KEY_INSTALLED" == 1 && -f "$TEST_HOME/.ssh/opx-file-key.pub" ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c '
            key=$(cat)
            awk -v key="$key" '\''$0 != key'\'' /home/opx-test/.ssh/authorized_keys > /tmp/opx-file-api-authorized-keys
            cat /tmp/opx-file-api-authorized-keys > /home/opx-test/.ssh/authorized_keys
            chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
            chmod 0600 /home/opx-test/.ssh/authorized_keys
            rm -f /tmp/opx-file-api-authorized-keys
        ' < "$TEST_HOME/.ssh/opx-file-key.pub" >/dev/null 2>&1 || true
    fi
    if [[ -f "$TEST_HOME/.opx/config/connect.json" ]]; then
        HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" daemon stop --json >/dev/null 2>&1 || true
    fi
    rm -rf -- "$TEST_HOME"
    exit "$status"
}
trap cleanup EXIT HUP INT TERM

mkdir -m 700 -p "$TEST_HOME/.ssh/opx" "$TEST_HOME/.opx/config"
ssh-keygen -q -t ed25519 -N '' -C opx-file-api-disposable -f "$TEST_HOME/.ssh/opx-file-key"
chmod 600 "$TEST_HOME/.ssh/opx-file-key" "$TEST_HOME/.ssh/opx-file-key.pub"
"${COMPOSE[@]}" exec -T sshd cat /etc/ssh/ssh_host_ed25519_key.pub > "$TEST_HOME/server.pub"
SERVER_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/server.pub" | awk '{print $2}')
CONTROL_FINGERPRINT=$("$SCRIPT_DIR/environment.sh" fingerprint | awk 'NR == 1 {print $2}')
if [[ -z "$SERVER_FINGERPRINT" || "$SERVER_FINGERPRINT" != "$CONTROL_FINGERPRINT" ]]; then
    printf 'Docker-provided host key does not match the independent fixture fingerprint; refusing file API test.\n' >&2
    exit 1
fi
printf '[127.0.0.1]:2222 %s %s\n' "$(awk '{print $1}' "$TEST_HOME/server.pub")" "$(awk '{print $2}' "$TEST_HOME/server.pub")" > "$TEST_HOME/.ssh/known_hosts"
chmod 600 "$TEST_HOME/.ssh/known_hosts"
"${COMPOSE[@]}" exec -T sshd sh -eu -c '
    key=$(cat)
    grep -Fqx "$key" /home/opx-test/.ssh/authorized_keys || printf "%s\n" "$key" >> /home/opx-test/.ssh/authorized_keys
    chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
    chmod 0600 /home/opx-test/.ssh/authorized_keys
' < "$TEST_HOME/.ssh/opx-file-key.pub"
KEY_INSTALLED=1

HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" init >/dev/null
KEY_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/.ssh/opx-file-key.pub" | awk '{print $2}')
python3 - "$TEST_HOME" "$PROFILE_ID" "$SERVER_FINGERPRINT" "$KEY_FINGERPRINT" <<'PY'
import json
import pathlib
import sys
import uuid

home = pathlib.Path(sys.argv[1])
server_id, host_fingerprint, key_fingerprint = sys.argv[2:]
public = (home / ".ssh/opx-file-key.pub").read_text().split()
profile = {
    "id": server_id,
    "name": "Disposable SFTP acceptance",
    "host": "127.0.0.1",
    "port": 2222,
    "username": "opx-test",
    "authentication": {
        "type": "ssh_key",
        "identity_file": str(home / ".ssh/opx-file-key"),
        "identity": {
            "identity_id": str(uuid.uuid4()),
            "identity_file": str(home / ".ssh/opx-file-key"),
            "public_key_file": str(home / ".ssh/opx-file-key.pub"),
            "public_key_fingerprint": key_fingerprint,
            "algorithm": public[0],
            "key_comment": "opx-file-api-disposable",
            "available_through_agent": False,
            "managed_by_opx": False,
        },
    },
    "connection": {"auto_connect": False, "auto_reconnect": False, "keepalive_seconds": 30},
    "verification": {
        "status": "verified",
        "host_key_type": "ssh-ed25519",
        "host_key_fingerprint": host_fingerprint,
    },
}
registry = home / ".opx/config/servers.json"
registry.write_text(json.dumps({"schema_version": 1, "servers": [profile]}, indent=2) + "\n")
registry.chmod(0o600)
PY

opx() { env -u SSH_AUTH_SOCK HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" "$@"; }
json_value() { python3 -c 'import json,sys; print(json.load(sys.stdin)["data"][sys.argv[1]])' "$1"; }
expect_error() {
    local expected=$1
    shift
    local output status
    set +e
    output=$(opx "$@" 2>/dev/null)
    status=$?
    set -e
    if [[ $status -eq 0 ]] || ! python3 -c 'import json,sys; assert json.load(sys.stdin)["error"]["code"] == sys.argv[1]' "$expected" <<< "$output"; then
        printf 'Expected error %s from command: %q ' "$expected" "$BINARY" >&2
        printf '%q ' "$@" >&2
        printf '\nGot exit=%s response=%s\n' "$status" "$output" >&2
        return 1
    fi
}

CAPABILITIES=$(opx capabilities --json)
python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]["file_access"]; assert d["available"] and d["protocol"] == "sftp" and d["api_version"] == 1 and d["managed_reuse"] is False and d["transfer_progress"] is False and {"delete","rename"}.issubset(d["operations"])' <<< "$CAPABILITIES"
HOME_LIST=$(opx files list "$PROFILE_ID" . --json)
python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["ok"] and d["data"]["connection_mode"] == "direct" and d["data"]["path"].startswith("/")' <<< "$HOME_LIST"
expect_error REMOTE_PATH_INVALID files delete "$PROFILE_ID" . --json
expect_error REMOTE_PATH_INVALID files delete "$PROFILE_ID" / --json
expect_error REMOTE_PATH_INVALID files rename "$PROFILE_ID" . "$REMOTE_DIR/home-renamed" --json

# Keep a persistent manager transport active while all file data uses direct SFTP.
opx daemon start --json >/dev/null
opx connect "$PROFILE_ID" >/dev/null
STATUS=$(opx daemon status --json)
python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["manager"]["state"] == "running" and any(s["id"] == sys.argv[1] and s["connection"]["state"] == "connected" for s in d["servers"])' "$PROFILE_ID" <<< "$STATUS"

opx files mkdir "$PROFILE_ID" "$REMOTE_DIR" --json >/dev/null
REMOTE_CREATED=1
expect_error REMOTE_FILE_ALREADY_EXISTS files mkdir "$PROFILE_ID" "$REMOTE_DIR" --json
REMOTE_DASH_NAME="-opx-file-access-$PROFILE_ID"
opx files mkdir "$PROFILE_ID" "$REMOTE_DASH_NAME" --json >/dev/null
printf 'leading dash path\n' > "$TEST_HOME/leading-dash source.txt"
opx files upload "$PROFILE_ID" "$TEST_HOME/leading-dash source.txt" "$REMOTE_DASH_NAME/-leading file.txt" --json >/dev/null
opx files read "$PROFILE_ID" "$REMOTE_DASH_NAME/-leading file.txt" --json | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["content"] == "leading dash path\n"'
printf 'SFTP acceptance text: spaces, quotes, and Unicode 雪\n' > "$TEST_HOME/local file 雪.txt"
REMOTE_TEXT="$REMOTE_DIR/remote 'file 雪 ; name.txt"
opx files upload "$PROFILE_ID" "$TEST_HOME/local file 雪.txt" "$REMOTE_TEXT" --json > "$TEST_HOME/upload.json"
EXPECTED_TEXT_BYTES=$(wc -c < "$TEST_HOME/local file 雪.txt" | tr -d ' ')
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["ok"] and d["data"]["connection_mode"] == "direct" and d["data"]["bytes_transferred"] == int(sys.argv[2])' "$TEST_HOME/upload.json" "$EXPECTED_TEXT_BYTES"
opx files list "$PROFILE_ID" "$REMOTE_DIR" --json | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert any(e["name"] == sys.argv[1] and e["type"] == "file" for e in d["entries"])' "remote 'file 雪 ; name.txt"
opx files stat "$PROFILE_ID" "$REMOTE_TEXT" --json | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["type"] == "file" and d["connection_mode"] == "direct" and d["size_bytes"] > 0 and d["permissions"] is not None'
opx files read "$PROFILE_ID" "$REMOTE_TEXT" --json | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["content"] == "SFTP acceptance text: spaces, quotes, and Unicode 雪\n" and d["connection_mode"] == "direct"'
opx files read "$PROFILE_ID" "$REMOTE_TEXT" > "$TEST_HOME/raw-read.txt"
cmp "$TEST_HOME/local file 雪.txt" "$TEST_HOME/raw-read.txt"
opx files download "$PROFILE_ID" "$REMOTE_TEXT" "$TEST_HOME/download 雪.txt" --json >/dev/null
cmp "$TEST_HOME/local file 雪.txt" "$TEST_HOME/download 雪.txt"
expect_error LOCAL_FILE_ALREADY_EXISTS files download "$PROFILE_ID" "$REMOTE_TEXT" "$TEST_HOME/download 雪.txt" --json
printf 'symlink target must not be followed\n' > "$TEST_HOME/symlink target.txt"
ln -s "symlink target.txt" "$TEST_HOME/download symlink.txt"
expect_error LOCAL_FILE_ALREADY_EXISTS files download "$PROFILE_ID" "$REMOTE_TEXT" "$TEST_HOME/download symlink.txt" --json
opx files download "$PROFILE_ID" "$REMOTE_TEXT" "$TEST_HOME/download symlink.txt" --overwrite --json >/dev/null
[[ ! -L "$TEST_HOME/download symlink.txt" ]]
cmp "$TEST_HOME/local file 雪.txt" "$TEST_HOME/download symlink.txt"
[[ "$(cat "$TEST_HOME/symlink target.txt")" == 'symlink target must not be followed' ]]
expect_error REMOTE_FILE_ALREADY_EXISTS files upload "$PROFILE_ID" "$TEST_HOME/local file 雪.txt" "$REMOTE_TEXT" --json

MOVE_DIR="$REMOTE_DIR/move folder"
opx files mkdir "$PROFILE_ID" "$MOVE_DIR" --json >/dev/null
opx files upload "$PROFILE_ID" "$TEST_HOME/local file 雪.txt" "$REMOTE_DIR/move-source 雪.txt" --json >/dev/null
opx files rename "$PROFILE_ID" "$REMOTE_DIR/move-source 雪.txt" "$REMOTE_DIR/renamed 雪.txt" --json >/dev/null
opx files read "$PROFILE_ID" "$REMOTE_DIR/renamed 雪.txt" --json | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["content"] == "SFTP acceptance text: spaces, quotes, and Unicode 雪\n"'
expect_error REMOTE_FILE_NOT_FOUND files stat "$PROFILE_ID" "$REMOTE_DIR/move-source 雪.txt" --json
opx files upload "$PROFILE_ID" "$TEST_HOME/local file 雪.txt" "$REMOTE_DIR/occupied.txt" --json >/dev/null
expect_error REMOTE_FILE_ALREADY_EXISTS files rename "$PROFILE_ID" "$REMOTE_DIR/renamed 雪.txt" "$REMOTE_DIR/occupied.txt" --json
opx files rename "$PROFILE_ID" "$REMOTE_DIR/renamed 雪.txt" "$MOVE_DIR/renamed 雪.txt" --json >/dev/null
expect_error REMOTE_DIRECTORY_NOT_EMPTY files delete "$PROFILE_ID" "$MOVE_DIR" --json
opx files delete "$PROFILE_ID" "$MOVE_DIR/renamed 雪.txt" --json >/dev/null
opx files delete "$PROFILE_ID" "$MOVE_DIR" --json >/dev/null
expect_error REMOTE_FILE_NOT_FOUND files stat "$PROFILE_ID" "$MOVE_DIR" --json
opx files delete "$PROFILE_ID" "$REMOTE_DIR/occupied.txt" --json >/dev/null
expect_error REMOTE_FILE_NOT_FOUND files stat "$PROFILE_ID" "$REMOTE_DIR/occupied.txt" --json

printf 'Explicit replacement works.\n' > "$TEST_HOME/local file 雪.txt"
opx files upload "$PROFILE_ID" "$TEST_HOME/local file 雪.txt" "$REMOTE_TEXT" --overwrite --json >/dev/null
opx files read "$PROFILE_ID" "$REMOTE_TEXT" --json | python3 -c 'import json,sys; assert json.load(sys.stdin)["data"]["content"] == "Explicit replacement works.\n"'
printf 'pre-existing destination\n' > "$TEST_HOME/download 雪.txt"
opx files download "$PROFILE_ID" "$REMOTE_TEXT" "$TEST_HOME/download 雪.txt" --overwrite --json >/dev/null
cmp "$TEST_HOME/local file 雪.txt" "$TEST_HOME/download 雪.txt"

python3 - "$TEST_HOME/10 MiB binary.bin" <<'PY'
import pathlib, random, sys
pathlib.Path(sys.argv[1]).write_bytes(random.Random(0x0F1E).randbytes(10 * 1024 * 1024))
PY
opx files upload "$PROFILE_ID" "$TEST_HOME/10 MiB binary.bin" "$REMOTE_DIR/binary-10MiB.bin" --json > "$TEST_HOME/binary-upload.json"
python3 -c 'import json,sys; d=json.load(open(sys.argv[1]))["data"]; assert d["bytes_transferred"] == 10 * 1024 * 1024 and d["connection_mode"] == "direct"' "$TEST_HOME/binary-upload.json"
opx files download "$PROFILE_ID" "$REMOTE_DIR/binary-10MiB.bin" "$TEST_HOME/downloaded 10 MiB.bin" --json >/dev/null
cmp "$TEST_HOME/10 MiB binary.bin" "$TEST_HOME/downloaded 10 MiB.bin"
opx files read "$PROFILE_ID" "$REMOTE_DIR/binary-10MiB.bin" > "$TEST_HOME/raw 10 MiB.bin"
cmp "$TEST_HOME/10 MiB binary.bin" "$TEST_HOME/raw 10 MiB.bin"
expect_error FILE_TOO_LARGE_FOR_JSON files read "$PROFILE_ID" "$REMOTE_DIR/binary-10MiB.bin" --json
printf '\377\000not UTF-8\n' > "$TEST_HOME/invalid-utf8.bin"
opx files upload "$PROFILE_ID" "$TEST_HOME/invalid-utf8.bin" "$REMOTE_DIR/invalid-utf8.bin" --json >/dev/null
expect_error FILE_NOT_UTF8 files read "$PROFILE_ID" "$REMOTE_DIR/invalid-utf8.bin" --json
shasum -a 256 "$TEST_HOME/10 MiB binary.bin" "$TEST_HOME/downloaded 10 MiB.bin"

"${COMPOSE[@]}" exec -T sshd sh -eu -c 'mkdir -p "$1"; chown opx-test:opx-test "$1"; chmod 000 "$1"' sh "$REMOTE_BLOCKED"
expect_error REMOTE_PERMISSION_DENIED files list "$PROFILE_ID" "$REMOTE_BLOCKED" --json

# Verify strict saved trust against an actual changed fixture host key, then restore it.
"${COMPOSE[@]}" exec -T sshd sh -eu -c '
    cp -p /etc/ssh/ssh_host_ed25519_key /tmp/opx-file-api-original-key
    cp -p /etc/ssh/ssh_host_ed25519_key.pub /tmp/opx-file-api-original-key.pub
    ssh-keygen -q -t ed25519 -N "" -f /tmp/opx-file-api-rotated
    install -o root -g root -m 0600 /tmp/opx-file-api-rotated /etc/ssh/ssh_host_ed25519_key
    install -o root -g root -m 0644 /tmp/opx-file-api-rotated.pub /etc/ssh/ssh_host_ed25519_key.pub
'
HOST_ROTATED=1
"${COMPOSE[@]}" restart sshd >/dev/null
expect_error HOST_KEY_CHANGED files list "$PROFILE_ID" . --json
restore_host_key

STATUS_AFTER=$(opx daemon status --json)
python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["manager"]["state"] == "running"' <<< "$STATUS_AFTER"
opx disconnect "$PROFILE_ID" >/dev/null
opx daemon stop --json >/dev/null
printf 'PASS: disposable SFTP fixture verified listing, mkdir, Unicode/special names, text/raw reads, upload/download, delete, rename/move, empty-directory protection, 10 MiB binary SHA-256, duplicate protection, explicit replacement, remote permission denial, direct mode alongside a live manager, and changed-host rejection.\n'
