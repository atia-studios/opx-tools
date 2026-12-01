#!/bin/sh
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
STATE_DIR="$SCRIPT_DIR/.state"
PASSWORD_FILE="$STATE_DIR/test-password"

compose() {
    docker compose --project-directory "$SCRIPT_DIR" -f "$SCRIPT_DIR/compose.yaml" "$@"
}

ensure_password() {
    if [ ! -s "$PASSWORD_FILE" ]; then
        if ! command -v openssl >/dev/null 2>&1; then
            echo "OpenSSL is required locally to generate an isolated test password." >&2
            exit 1
        fi
        umask 077
        mkdir -p "$STATE_DIR"
        openssl rand -hex 32 > "$PASSWORD_FILE"
        chmod 600 "$PASSWORD_FILE"
    fi
}

require_engine() {
    if ! docker info >/dev/null 2>&1; then
        echo "Docker Engine is unavailable. Start Docker Desktop, wait until it reports running, then retry." >&2
        exit 1
    fi
}

start_env() {
    ensure_password
    require_engine
    compose up --build --detach
    attempt=0
    while [ "$attempt" -lt 40 ]; do
        if compose exec --no-TTY sshd sh -c "ss -lnt | grep -q ':22 '" >/dev/null 2>&1; then
            echo "Disposable Ubuntu SSH server is ready at 127.0.0.1:2222 (user opx-test)."
            echo "Test password is stored with mode 0600 in: $PASSWORD_FILE"
            echo "Run '$0 fingerprint' to verify its host key through the Docker control plane."
            return 0
        fi
        attempt=$((attempt + 1))
        sleep 0.5
    done
    echo "The test container did not become ready; inspect logs with '$0 logs'." >&2
    return 1
}

command_name=${1:-help}
case "$command_name" in
    start)
        start_env
        ;;
    start-password-disabled)
        ensure_password
        require_engine
        OPX_TEST_PASSWORD_AUTH=no compose up --build --detach --force-recreate
        echo "Password authentication is disabled for this disposable container."
        ;;
    restore-password-auth)
        ensure_password
        require_engine
        OPX_TEST_PASSWORD_AUTH=yes compose up --build --detach --force-recreate
        echo "Password authentication is enabled for this disposable container."
        ;;
    credentials)
        ensure_password
        printf 'Username: opx-test\nPassword: '
        cat "$PASSWORD_FILE"
        ;;
    fingerprint)
        ensure_password
        require_engine
        compose exec --no-TTY sshd ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
        ;;
    status)
        ensure_password
        compose ps
        ;;
    logs)
        ensure_password
        compose logs --tail=100 sshd
        ;;
    stop)
        ensure_password
        require_engine
        compose down --remove-orphans
        ;;
    reset)
        ensure_password
        require_engine
        compose down --volumes --remove-orphans
        rm -f "$PASSWORD_FILE"
        start_env
        ;;
    help|--help|-h)
        cat <<EOF
Usage: $0 {start|start-password-disabled|restore-password-auth|credentials|fingerprint|status|logs|stop|reset}

All Docker resources are scoped to this Compose project. The SSH port is bound
only to localhost. 'reset' destroys the disposable container and rotates its
local test password; it does not affect other Docker projects.
EOF
        ;;
    *)
        echo "Unknown operation: $command_name" >&2
        exit 2
        ;;
esac
