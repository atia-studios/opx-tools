#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../../../../" && pwd)
STATE_DIR="$SCRIPT_DIR/.state"
BINARY=${OPX_CONNECT_BIN:-"$ROOT/target/release/opx-connect"}

if [[ ! -x "$BINARY" ]]; then
    printf 'Release executable not found: %s\nBuild it with: cargo build --locked --release -p opx-connect\n' "$BINARY" >&2
    exit 1
fi
"$SCRIPT_DIR/environment.sh" start-two
FINGERPRINT_A=$("$SCRIPT_DIR/environment.sh" fingerprint | awk 'NR == 1 { print $2 }')
FINGERPRINT_B=$("$SCRIPT_DIR/environment.sh" fingerprint-second | awk 'NR == 1 { print $2 }')
if [[ -z "$FINGERPRINT_A" || -z "$FINGERPRINT_B" || "$FINGERPRINT_A" == "$FINGERPRINT_B" ]]; then
    printf 'Fixture host fingerprints were missing or not independent; refusing acceptance setup.\n' >&2
    exit 1
fi
printf 'Disposable Server A host fingerprint: %s\n' "$FINGERPRINT_A"
printf 'Disposable Server B host fingerprint: %s\n' "$FINGERPRINT_B"
printf 'These values come from the Docker control plane. Independently rerun environment.sh fingerprint and fingerprint-second.\n'
read -r -p 'Have you verified both disposable host identities and approve pinning these exact fingerprints? [y/N]: ' APPROVE_FINGERPRINTS
if [[ ! "$APPROVE_FINGERPRINTS" =~ ^[Yy]$ ]]; then
    printf 'Acceptance setup cancelled; no profile trust pins were created.\n'
    exit 1
fi

HOST_KEY_A=$(docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml" exec -T sshd cat /etc/ssh/ssh_host_ed25519_key.pub)
HOST_KEY_B=$(docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml" exec -T sshd-second cat /etc/ssh/ssh_host_ed25519_key.pub)
TEST_HOME=$(mktemp -d "$STATE_DIR/phase153-acceptance.XXXXXX")
chmod 700 "$TEST_HOME"
cleanup() {
    HOME="$TEST_HOME" USERPROFILE="$TEST_HOME" "$BINARY" daemon stop --json >/dev/null 2>&1 || true
    printf '\nManager shutdown requested. Isolated OPX test home retained for inspection: %s\n' "$TEST_HOME"
    printf 'Remove only that exact directory when finished; stop the fixtures with: %s stop\n' "$SCRIPT_DIR/environment.sh"
}
trap cleanup EXIT HUP INT TERM

mkdir -m 700 -p "$TEST_HOME/.ssh/opx" "$TEST_HOME/.opx/config"
ssh-keygen -q -t ed25519 -N '' -C opx-acceptance-server-a -f "$TEST_HOME/.ssh/opx/fixture-server-a"
ssh-keygen -q -t ed25519 -N '' -C opx-acceptance-server-b -f "$TEST_HOME/.ssh/opx/fixture-server-b"
chmod 600 "$TEST_HOME/.ssh/opx/fixture-server-a" "$TEST_HOME/.ssh/opx/fixture-server-a.pub" \
    "$TEST_HOME/.ssh/opx/fixture-server-b" "$TEST_HOME/.ssh/opx/fixture-server-b.pub"

python3 - "$TEST_HOME" "$FINGERPRINT_A" "$FINGERPRINT_B" "$HOST_KEY_A" "$HOST_KEY_B" <<'PY'
import json
import os
import pathlib
import subprocess
import sys
import uuid

home = pathlib.Path(sys.argv[1])
fingerprints = {2222: sys.argv[2], 2223: sys.argv[3]}
host_keys = {2222: sys.argv[4], 2223: sys.argv[5]}
known_hosts_lines = []
profiles = []
for port, suffix, name in ((2222, "a", "Disposable Server A"), (2223, "b", "Disposable Server B")):
    fields = host_keys[port].split()
    if len(fields) < 2 or fields[0] != "ssh-ed25519":
        raise SystemExit(f"Docker control plane returned an unexpected host key for port {port}.")
    temporary_key = home / f"host-key-{port}.pub"
    temporary_key.write_text(host_keys[port] + "\n")
    host_fingerprint = subprocess.run(
        ["ssh-keygen", "-lf", str(temporary_key)], capture_output=True, check=True, text=True
    ).stdout.split()[1]
    temporary_key.unlink()
    if host_fingerprint != fingerprints[port]:
        raise SystemExit(f"Docker public key and independently reported fingerprint disagree for port {port}.")
    known_hosts_lines.append(f"[127.0.0.1]:{port} {fields[0]} {fields[1]}")

    private = home / ".ssh/opx" / f"fixture-server-{suffix}"
    public = pathlib.Path(str(private) + ".pub")
    public_fields = public.read_text().split()
    key_fingerprint = subprocess.run(
        ["ssh-keygen", "-lf", str(public)], capture_output=True, check=True, text=True
    ).stdout.split()[1]
    profiles.append({
        "id": str(uuid.uuid4()),
        "name": name,
        "host": "127.0.0.1",
        "port": port,
        "username": "opx-test",
        "authentication": {"type": "ssh_key", "identity_file": str(private), "identity": {
            "identity_id": str(uuid.uuid4()),
            "identity_file": str(private),
            "public_key_file": str(public),
            "public_key_fingerprint": key_fingerprint,
            "algorithm": public_fields[0],
            "key_comment": "opx-acceptance-server-" + suffix,
            "available_through_agent": False,
            "managed_by_opx": False,
        }},
        "connection": {"auto_connect": False, "auto_reconnect": True, "keepalive_seconds": 30},
        "verification": {"status": "", "host_key_type": fields[0], "host_key_fingerprint": fingerprints[port]},
    })

known_hosts = home / ".ssh/known_hosts"
known_hosts.write_text("\n".join(known_hosts_lines) + "\n")
os.chmod(known_hosts, 0o600)
registry = home / ".opx/config/servers.json"
registry.write_text(json.dumps({"schema_version": 1, "servers": profiles}, indent=2) + "\n")
os.chmod(registry, 0o600)
print("Created two fresh, explicitly referenced disposable client identities.")
print("Pinned only the two independently confirmed Docker host keys; no accept-new or permissive SSH option is used.")
print("The SSH verification fields intentionally do not claim either server was authenticated by OPX yet.")
PY

install_fixture_identity() {
    local service=$1
    local public_key=$2
    docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml" exec -T "$service" sh -eu -c '
        key=$(cat)
        if ! grep -Fqx "$key" /home/opx-test/.ssh/authorized_keys; then
            printf "%s\n" "$key" >> /home/opx-test/.ssh/authorized_keys
        fi
        chown opx-test:opx-test /home/opx-test/.ssh/authorized_keys
        chmod 0600 /home/opx-test/.ssh/authorized_keys
        unset key
    ' < "$public_key"
}
install_fixture_identity sshd "$TEST_HOME/.ssh/opx/fixture-server-a.pub"
install_fixture_identity sshd-second "$TEST_HOME/.ssh/opx/fixture-server-b.pub"

export HOME="$TEST_HOME"
export USERPROFILE="$TEST_HOME"
unset SSH_AUTH_SOCK
"$BINARY" init >/dev/null
"$BINARY" daemon start
printf '\nThe manager is started. Interact with the release dashboard below.\n'
"$BINARY"
