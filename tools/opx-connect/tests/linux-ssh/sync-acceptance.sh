#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../../../../" && pwd)
STATE_DIR="$SCRIPT_DIR/.state"
BINARY=${OPX_CONNECT_BIN:-"$ROOT/target/release/opx-connect"}
COMPOSE=(docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml")

if [[ ! -x "$BINARY" ]]; then
    printf 'Release executable not found: %s\n' "$BINARY" >&2
    exit 1
fi
"$SCRIPT_DIR/environment.sh" start
TEST_HOME=$(mktemp -d "$STATE_DIR/sync.XXXXXX")
SERVER_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
SYNC_ID=$(python3 -c 'import uuid; print(uuid.uuid4())')
REMOTE_ROOT="/home/opx-test/opx-sync-$SYNC_ID"
REMOTE_LOCAL_ONLY="${REMOTE_ROOT}-local-only"
REMOTE_REMOTE_ONLY="${REMOTE_ROOT}-remote-only"
KEY_INSTALLED=0
REMOTE_CREATED=0

cleanup() {
    status=$?
    trap - EXIT HUP INT TERM
    if [[ "$TEST_HOME/.opx/config/connect.json" && -f "$TEST_HOME/.opx/config/connect.json" ]]; then
        opx daemon stop --json >/dev/null 2>&1 || true
    fi
    if [[ "$REMOTE_CREATED" == 1 ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c 'rm -rf -- "$1" "$2" "$3"' sh "$REMOTE_ROOT" "$REMOTE_LOCAL_ONLY" "$REMOTE_REMOTE_ONLY" >/dev/null 2>&1 || true
    fi
    if [[ "$KEY_INSTALLED" == 1 && -f "$TEST_HOME/.ssh/opx-sync-key.pub" ]]; then
        "${COMPOSE[@]}" exec -T sshd sh -eu -c '
            key=$(cat)
            awk -v key="$key" '\''$0 != key'\'' /home/opx-test/.ssh/authorized_keys > /tmp/opx-sync-authorized-keys
            cat /tmp/opx-sync-authorized-keys > /home/opx-test/.ssh/authorized_keys
            chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
            chmod 0600 /home/opx-test/.ssh/authorized_keys
            rm -f /tmp/opx-sync-authorized-keys
        ' < "$TEST_HOME/.ssh/opx-sync-key.pub" >/dev/null 2>&1 || true
    fi
    rm -rf -- "$TEST_HOME"
    exit "$status"
}
trap cleanup EXIT HUP INT TERM

mkdir -m 700 -p "$TEST_HOME/.ssh/opx" "$TEST_HOME/.opx/config" "$TEST_HOME/local" "$TEST_HOME/local-to-remote" "$TEST_HOME/remote-to-local"
ssh-keygen -q -t ed25519 -N '' -C opx-sync-disposable -f "$TEST_HOME/.ssh/opx-sync-key"
chmod 600 "$TEST_HOME/.ssh/opx-sync-key" "$TEST_HOME/.ssh/opx-sync-key.pub"
"${COMPOSE[@]}" exec -T sshd cat /etc/ssh/ssh_host_ed25519_key.pub > "$TEST_HOME/server.pub"
SERVER_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/server.pub" | awk '{print $2}')
CONTROL_FINGERPRINT=$("$SCRIPT_DIR/environment.sh" fingerprint | awk 'NR == 1 {print $2}')
if [[ -z "$SERVER_FINGERPRINT" || "$SERVER_FINGERPRINT" != "$CONTROL_FINGERPRINT" ]]; then
    echo 'Fixture SSH host key did not match the Docker control-plane fingerprint.' >&2
    exit 1
fi
printf '[127.0.0.1]:2222 %s %s\n' "$(awk '{print $1}' "$TEST_HOME/server.pub")" "$(awk '{print $2}' "$TEST_HOME/server.pub")" > "$TEST_HOME/.ssh/known_hosts"
chmod 600 "$TEST_HOME/.ssh/known_hosts"
"${COMPOSE[@]}" exec -T sshd sh -eu -c '
    key=$(cat)
    grep -Fqx "$key" /home/opx-test/.ssh/authorized_keys || printf "%s\n" "$key" >> /home/opx-test/.ssh/authorized_keys
    chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
    chmod 0600 /home/opx-test/.ssh/authorized_keys
' < "$TEST_HOME/.ssh/opx-sync-key.pub"
KEY_INSTALLED=1

HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" init >/dev/null
KEY_FINGERPRINT=$(ssh-keygen -lf "$TEST_HOME/.ssh/opx-sync-key.pub" | awk '{print $2}')
python3 - "$TEST_HOME" "$SERVER_ID" "$SERVER_FINGERPRINT" "$KEY_FINGERPRINT" <<'PY'
import json, pathlib, sys, uuid
home = pathlib.Path(sys.argv[1])
server_id, host_fingerprint, key_fingerprint = sys.argv[2:]
public = (home / '.ssh/opx-sync-key.pub').read_text().split()
profile = {
    'id': server_id, 'name': 'Disposable sync acceptance', 'host': '127.0.0.1',
    'port': 2222, 'username': 'opx-test',
    'authentication': {
        'type': 'ssh_key', 'identity_file': str(home / '.ssh/opx-sync-key'),
        'identity': {
            'identity_id': str(uuid.uuid4()), 'identity_file': str(home / '.ssh/opx-sync-key'),
            'public_key_file': str(home / '.ssh/opx-sync-key.pub'),
            'public_key_fingerprint': key_fingerprint, 'algorithm': public[0],
            'key_comment': 'opx-sync-disposable', 'available_through_agent': False,
            'managed_by_opx': False,
        },
    },
    'connection': {'auto_connect': True, 'auto_reconnect': True, 'keepalive_seconds': 30},
    'verification': {'status': 'verified', 'host_key_type': 'ssh-ed25519',
                     'host_key_fingerprint': host_fingerprint},
}
path = home / '.opx/config/servers.json'
path.write_text(json.dumps({'schema_version': 1, 'servers': [profile]}, indent=2) + '\n')
path.chmod(0o600)
PY

opx() { env -u SSH_AUTH_SOCK HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" "$@"; }
expect_file() { [[ -f "$1" ]] || { printf 'Expected synchronized file: %s\n' "$1" >&2; exit 1; }; }
wait_for_file() {
    local path=$1 attempt=0
    while [[ $attempt -lt 45 ]]; do
        [[ -f "$path" ]] && return 0
        sleep 1
        attempt=$((attempt + 1))
    done
    printf 'Timed out waiting for background synchronization: %s\n' "$path" >&2
    opx sync status "$SYNC_ID" --json >&2 || true
    opx daemon status --json >&2 || true
    return 1
}

opx files mkdir "$SERVER_ID" "$REMOTE_ROOT" --json >/dev/null
REMOTE_CREATED=1
printf 'local conflicting version\n' > "$TEST_HOME/local/conflict.txt"
printf 'remote conflicting version\n' > "$TEST_HOME/remote-conflict.txt"
opx files upload "$SERVER_ID" "$TEST_HOME/remote-conflict.txt" "$REMOTE_ROOT/conflict.txt" --json >/dev/null
opx sync add "$SERVER_ID" --name 'Bidirectional fixture' --local "$TEST_HOME/local" --remote "$REMOTE_ROOT" --direction bidirectional --json > "$TEST_HOME/add.json"
SYNC_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["id"])' "$TEST_HOME/add.json")
opx sync plan "$SYNC_ID" --json > "$TEST_HOME/plan.json"
python3 -c 'import json,sys; assert "conflict.txt" in json.load(open(sys.argv[1]))["data"]["plan"]["conflicts"]' "$TEST_HOME/plan.json"
opx sync initialize "$SYNC_ID" --confirm --json >/dev/null
opx sync run "$SYNC_ID" --json > /dev/null
[[ "$(cat "$TEST_HOME/local/conflict.txt")" == 'local conflicting version' ]]
opx files read "$SERVER_ID" "$REMOTE_ROOT/conflict.txt" > "$TEST_HOME/remote-conflict-check.txt"
[[ "$(cat "$TEST_HOME/remote-conflict-check.txt")" == 'remote conflicting version' ]]

# Local additions, nested directories, remote additions, and updates in both directions.
mkdir -p "$TEST_HOME/local/nested folder"
printf 'local nested 雪\n' > "$TEST_HOME/local/nested folder/from-local.txt"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
opx files read "$SERVER_ID" "$REMOTE_ROOT/nested folder/from-local.txt" > "$TEST_HOME/local-check.txt"
cmp "$TEST_HOME/local/nested folder/from-local.txt" "$TEST_HOME/local-check.txt"
printf 'remote nested file\n' > "$TEST_HOME/remote nested.txt"
opx files mkdir "$SERVER_ID" "$REMOTE_ROOT/remote folder" --json >/dev/null
opx files upload "$SERVER_ID" "$TEST_HOME/remote nested.txt" "$REMOTE_ROOT/remote folder/from-remote.txt" --json >/dev/null
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
expect_file "$TEST_HOME/local/remote folder/from-remote.txt"
cmp "$TEST_HOME/remote nested.txt" "$TEST_HOME/local/remote folder/from-remote.txt"
printf 'local modification\n' > "$TEST_HOME/local/nested folder/from-local.txt"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
opx files read "$SERVER_ID" "$REMOTE_ROOT/nested folder/from-local.txt" > "$TEST_HOME/remote-mod-check.txt"
cmp "$TEST_HOME/local/nested folder/from-local.txt" "$TEST_HOME/remote-mod-check.txt"
printf 'remote modification\n' > "$TEST_HOME/remote-mod.txt"
opx files upload "$SERVER_ID" "$TEST_HOME/remote-mod.txt" "$REMOTE_ROOT/remote folder/from-remote.txt" --overwrite --json >/dev/null
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
cmp "$TEST_HOME/remote-mod.txt" "$TEST_HOME/local/remote folder/from-remote.txt"

# Binary data is streamed and verified byte-for-byte.
python3 - "$TEST_HOME/binary.bin" <<'PY'
import pathlib, random, sys
pathlib.Path(sys.argv[1]).write_bytes(random.Random(0x51A7).randbytes(10 * 1024 * 1024))
PY
cp "$TEST_HOME/binary.bin" "$TEST_HOME/local/binary.bin"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
opx files download "$SERVER_ID" "$REMOTE_ROOT/binary.bin" "$TEST_HOME/binary-remote-copy.bin" --json >/dev/null
cmp "$TEST_HOME/binary.bin" "$TEST_HOME/binary-remote-copy.bin"

# Both-side edits are reported as a conflict and neither is overwritten.
printf 'local simultaneous edit\n' > "$TEST_HOME/local/conflict.txt"
printf 'remote simultaneous edit\n' > "$TEST_HOME/remote-conflict.txt"
opx files upload "$SERVER_ID" "$TEST_HOME/remote-conflict.txt" "$REMOTE_ROOT/conflict.txt" --overwrite --json >/dev/null
opx sync run "$SYNC_ID" --json > "$TEST_HOME/conflict-status.json"
python3 -c 'import json,sys; assert "conflict.txt" in json.load(open(sys.argv[1]))["data"]["conflicts"]' "$TEST_HOME/conflict-status.json"
[[ "$(cat "$TEST_HOME/local/conflict.txt")" == 'local simultaneous edit' ]]
opx files read "$SERVER_ID" "$REMOTE_ROOT/conflict.txt" > "$TEST_HOME/remote-conflict-check.txt"
[[ "$(cat "$TEST_HOME/remote-conflict-check.txt")" == 'remote simultaneous edit' ]]

# Deletion is recorded but never propagated.
printf 'delete-local test\n' > "$TEST_HOME/local/delete-local.txt"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
rm "$TEST_HOME/local/delete-local.txt"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/missing-local.json"
opx files stat "$SERVER_ID" "$REMOTE_ROOT/delete-local.txt" --json >/dev/null
python3 -c 'import json,sys; assert "delete-local.txt" in json.load(open(sys.argv[1]))["data"]["missing_preserved"]' "$TEST_HOME/missing-local.json"
printf 'delete-remote test\n' > "$TEST_HOME/remote-delete.txt"
opx files upload "$SERVER_ID" "$TEST_HOME/remote-delete.txt" "$REMOTE_ROOT/delete-remote.txt" --json >/dev/null
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
opx files delete "$SERVER_ID" "$REMOTE_ROOT/delete-remote.txt" --json >/dev/null
opx sync run "$SYNC_ID" --json > "$TEST_HOME/missing-remote.json"
expect_file "$TEST_HOME/local/delete-remote.txt"
python3 -c 'import json,sys; assert "delete-remote.txt" in json.load(open(sys.argv[1]))["data"]["missing_preserved"]' "$TEST_HOME/missing-remote.json"

# Independent one-way profiles.
opx files mkdir "$SERVER_ID" "$REMOTE_LOCAL_ONLY" --json >/dev/null
opx sync add "$SERVER_ID" --name 'Local source fixture' --local "$TEST_HOME/local-to-remote" --remote "$REMOTE_LOCAL_ONLY" --direction local_to_remote --json > "$TEST_HOME/local-only-add.json"
LOCAL_ONLY_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["id"])' "$TEST_HOME/local-only-add.json")
printf 'local to remote\n' > "$TEST_HOME/local-to-remote/local.txt"
opx sync plan "$LOCAL_ONLY_ID" --json >/dev/null
opx sync initialize "$LOCAL_ONLY_ID" --confirm --json >/dev/null
opx sync run "$LOCAL_ONLY_ID" --json >/dev/null
opx files read "$SERVER_ID" "$REMOTE_LOCAL_ONLY/local.txt" > "$TEST_HOME/local-only-check.txt"
cmp "$TEST_HOME/local-to-remote/local.txt" "$TEST_HOME/local-only-check.txt"
opx files mkdir "$SERVER_ID" "$REMOTE_REMOTE_ONLY" --json >/dev/null
opx files upload "$SERVER_ID" "$TEST_HOME/remote nested.txt" "$REMOTE_REMOTE_ONLY/remote.txt" --json >/dev/null
opx sync add "$SERVER_ID" --name 'Remote source fixture' --local "$TEST_HOME/remote-to-local" --remote "$REMOTE_REMOTE_ONLY" --direction remote_to_local --json > "$TEST_HOME/remote-only-add.json"
REMOTE_ONLY_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["id"])' "$TEST_HOME/remote-only-add.json")
opx sync plan "$REMOTE_ONLY_ID" --json >/dev/null
opx sync initialize "$REMOTE_ONLY_ID" --confirm --json >/dev/null
expect_file "$TEST_HOME/remote-to-local/remote.txt"
cmp "$TEST_HOME/remote nested.txt" "$TEST_HOME/remote-to-local/remote.txt"

# Cancel during a staged replacement and ensure the prior remote file remains intact.
printf 'old safe destination\n' > "$TEST_HOME/local/safe.bin"
opx sync run "$SYNC_ID" --json > "$TEST_HOME/run.json" || { cat "$TEST_HOME/run.json" >&2; exit 1; }
opx files read "$SERVER_ID" "$REMOTE_ROOT/safe.bin" > "$TEST_HOME/safe-old-check.txt"
cmp "$TEST_HOME/local/safe.bin" "$TEST_HOME/safe-old-check.txt"
python3 - "$TEST_HOME/local/safe.bin" <<'PY'
import pathlib, random, sys
pathlib.Path(sys.argv[1]).write_bytes(random.Random(0xCACE).randbytes(64 * 1024 * 1024))
PY
set +e
opx sync run "$SYNC_ID" --json > "$TEST_HOME/interrupted.json" 2>/dev/null &
SYNC_PID=$!
for _ in $(seq 1 100); do
    if "${COMPOSE[@]}" exec -T sshd sh -c "find '$REMOTE_ROOT' -maxdepth 1 -name '.opx-sync-*' -type f | grep -q ." >/dev/null 2>&1; then
        break
    fi
    sleep 0.05
done
"${COMPOSE[@]}" stop sshd >/dev/null
wait "$SYNC_PID"
SYNC_EXIT=$?
set -e
if [[ "$SYNC_EXIT" -eq 0 ]]; then
    echo 'Interruption test did not interrupt the synchronization process.' >&2
    exit 1
fi
"${COMPOSE[@]}" start sshd >/dev/null
for _ in $(seq 1 40); do
    if "${COMPOSE[@]}" exec -T sshd sh -c "ss -lnt | grep -q ':22 '" >/dev/null 2>&1; then break; fi
    sleep 0.5
done
opx files read "$SERVER_ID" "$REMOTE_ROOT/safe.bin" > "$TEST_HOME/safe-after-interruption.txt"
printf 'old safe destination\n' > "$TEST_HOME/expected-safe.txt"
cmp "$TEST_HOME/expected-safe.txt" "$TEST_HOME/safe-after-interruption.txt"

# Manager-owned automatic synchronization after all foreground commands have exited.
opx sync resume "$SYNC_ID" --json >/dev/null
opx daemon start --json >/dev/null
opx connect "$SERVER_ID" >/dev/null
opx daemon status --json | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["manager"]["state"] == "running" and any(s["connection"]["state"] == "connected" for s in d["servers"])'
printf 'created after CLI exit\n' > "$TEST_HOME/local/automatic-local.txt"
for _ in $(seq 1 45); do
    if opx files stat "$SERVER_ID" "$REMOTE_ROOT/automatic-local.txt" --json >/dev/null 2>&1; then break; fi
    sleep 1
done
opx files read "$SERVER_ID" "$REMOTE_ROOT/automatic-local.txt" > "$TEST_HOME/automatic-remote-check.txt"
cmp "$TEST_HOME/local/automatic-local.txt" "$TEST_HOME/automatic-remote-check.txt"
printf 'created remotely after CLI exit\n' > "$TEST_HOME/remote-auto.txt"
opx files upload "$SERVER_ID" "$TEST_HOME/remote-auto.txt" "$REMOTE_ROOT/automatic-remote.txt" --json >/dev/null
wait_for_file "$TEST_HOME/local/automatic-remote.txt"
cmp "$TEST_HOME/remote-auto.txt" "$TEST_HOME/local/automatic-remote.txt"

# Stop the manager during an automatic staged replacement; shutdown must be bounded and preserve the prior destination.
printf 'manager shutdown keeps prior destination\n' > "$TEST_HOME/local/safe-shutdown.bin"
opx sync run "$SYNC_ID" --json >/dev/null
opx files read "$SERVER_ID" "$REMOTE_ROOT/safe-shutdown.bin" > "$TEST_HOME/safe-shutdown-old.txt"
cmp "$TEST_HOME/local/safe-shutdown.bin" "$TEST_HOME/safe-shutdown-old.txt"
python3 - "$TEST_HOME/local/safe-shutdown.bin" <<'PY'
import pathlib, random, sys
pathlib.Path(sys.argv[1]).write_bytes(random.Random(0xD37A).randbytes(32 * 1024 * 1024))
PY
opx daemon stop --json >/dev/null
opx daemon start --json >/dev/null
opx connect "$SERVER_ID" >/dev/null
STAGING_FOUND=0
for _ in $(seq 1 600); do
    if "${COMPOSE[@]}" exec -T sshd sh -c "find '$REMOTE_ROOT' -maxdepth 1 -name '.opx-sync-*' -type f | grep -q ." >/dev/null 2>&1; then
        STAGING_FOUND=1
        break
    fi
    sleep 0.05
done
if [[ "$STAGING_FOUND" != 1 ]]; then
    echo 'Automatic replacement did not enter its staged-transfer phase.' >&2
    exit 1
fi
STOP_STARTED=$(python3 -c 'import time; print(time.monotonic_ns())')
opx daemon stop --json > "$TEST_HOME/manager-stop.json"
STOP_FINISHED=$(python3 -c 'import time; print(time.monotonic_ns())')
python3 - "$STOP_STARTED" "$STOP_FINISHED" <<'PY'
import sys
elapsed_ms = (int(sys.argv[2]) - int(sys.argv[1])) / 1_000_000
assert elapsed_ms < 8_000, f'manager shutdown took {elapsed_ms:.0f} ms'
PY
opx files read "$SERVER_ID" "$REMOTE_ROOT/safe-shutdown.bin" > "$TEST_HOME/safe-shutdown-after.txt"
cmp "$TEST_HOME/safe-shutdown-old.txt" "$TEST_HOME/safe-shutdown-after.txt"
opx sync pause "$SYNC_ID" --json >/dev/null
opx daemon start --json >/dev/null
opx connect "$SERVER_ID" >/dev/null
opx sync status "$SYNC_ID" --json | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; assert d["initialized"] and d["paused"]'
opx daemon stop --json >/dev/null

printf 'PASS: disposable Linux synchronization verified bidirectional nested/text/binary transfers, both one-way directions, initial and simultaneous conflicts, non-propagated deletions, interrupted replacement and manager shutdown preserving prior bytes, persistent profiles/baselines, and manager background sync after foreground CLI exit.\n'
