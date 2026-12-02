"""Unix PTY acceptance smoke test. Usage: python3 menu.py path/to/opx-connect"""
import errno
import json
import os
import pty
import select
import signal
import statistics
import subprocess
import sys
import tempfile
import time

exe = os.path.abspath(sys.argv[1])
select_prompt = b"Select an option:"
PTY_ECHO_LATENCIES = []


def direct_pty_echo(command, env, payload):
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(command[0], command, env)
    output = b""
    latencies = []
    reaped = False
    try:
        deadline = time.monotonic() + 10
        while b"MOCK SSH READY\n" not in output and time.monotonic() < deadline:
            if not select.select([fd], [], [], 0.1)[0]:
                continue
            output += os.read(fd, 8192)
        assert b"MOCK SSH READY\n" in output, output
        for byte in payload:
            started = time.perf_counter_ns()
            os.write(fd, bytes([byte]))
            echoed = b""
            deadline = time.monotonic() + 5
            while byte not in echoed and time.monotonic() < deadline:
                if not select.select([fd], [], [], 0.1)[0]:
                    continue
                echoed += os.read(fd, 8192)
            assert byte in echoed, f"Direct PTY echo missing {byte!r}"
            latencies.append((time.perf_counter_ns() - started) / 1_000_000)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            result, status = os.waitpid(pid, os.WNOHANG)
            if result:
                reaped = True
                assert os.waitstatus_to_exitcode(status) == 0
                return latencies
            time.sleep(0.01)
        raise AssertionError("Direct PTY echo process did not exit")
    finally:
        os.close(fd)
        if not reaped:
            try:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
            except ProcessLookupError:
                pass


def session(home, actions, expected=(), exit_code=0, timeout=15, colors=False, extra_env=None):
    global PTY_ECHO_LATENCIES
    PTY_ECHO_LATENCIES = []
    env = dict(os.environ, HOME=home, USERPROFILE=home, NO_COLOR="1")
    if extra_env:
        env.update(extra_env)
    if colors:
        env.pop("NO_COLOR", None)
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = ""
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(exe, [exe], env)
    output = b""
    cursor = 0
    action_index = 0
    deadline = time.monotonic() + timeout
    try:
        while time.monotonic() < deadline:
            import select
            if not select.select([fd], [], [], 0.1)[0]:
                continue
            try:
                data = os.read(fd, 8192)
            except OSError as err:
                if err.errno != errno.EIO:
                    raise
                break
            if not data:
                break
            output += data
            while action_index < len(actions):
                prompt, response = actions[action_index]
                position = output.find(prompt, cursor)
                if position < 0:
                    break
                cursor = position + len(prompt)
                if response.startswith(b"\x01"):
                    PTY_ECHO_LATENCIES = []
                    for byte in response[1:]:
                        started = time.perf_counter_ns()
                        os.write(fd, bytes([byte]))
                        wait_deadline = time.monotonic() + 5
                        echoed = b""
                        while byte not in echoed and time.monotonic() < wait_deadline:
                            if not select.select([fd], [], [], 0.1)[0]:
                                continue
                            echoed += os.read(fd, 8192)
                        assert byte in echoed, f"mock SSH did not echo {byte!r}: {output!r}"
                        PTY_ECHO_LATENCIES.append((time.perf_counter_ns() - started) / 1_000_000)
                        output += echoed
                else:
                    os.write(fd, response)
                action_index += 1
        else:
            os.kill(pid, signal.SIGKILL)
            raise AssertionError(f"PTY interaction timed out at action {action_index}: {output!r}")
    finally:
        os.close(fd)
        _, status = os.waitpid(pid, 0)
    assert action_index == len(actions), output
    if colors:
        assert b"\x1b[38;5;" in output
    else:
        assert b"\x1b" not in output
    assert all(text in output for text in expected), output
    assert os.waitstatus_to_exitcode(status) == exit_code, output
    return output


with tempfile.TemporaryDirectory() as home:
    env = dict(os.environ, HOME=home, USERPROFILE=home, NO_COLOR="1")
    subprocess.run([exe, "init"], env=env, check=True, stdout=subprocess.DEVNULL)

    output = session(
        home,
        [(select_prompt, b"2\n")],
        [b"Welcome to OPX Connect!", b"Connect your own server", b"[1] Setup", b"[2] Exit"],
    )
    assert b"View registered servers" not in output
    session(
        home,
        [(select_prompt, b"2\n")],
        [b"Welcome to OPX Connect!"],
        colors=True,
    )

    registry = os.path.join(home, ".opx", "config", "servers.json")
    profile = {
        "id": "550e8400-e29b-41d4-a716-446655440000",
        "name": "Lab",
        "host": "example.invalid",
        "port": 22,
        "username": "root",
        "authentication": {"type": "ssh_key"},
        "connection": {"auto_connect": False, "auto_reconnect": True, "keepalive_seconds": 30},
    }
    with open(registry, "w", encoding="utf-8") as file:
        json.dump({"schema_version": 1, "servers": [profile]}, file)
    session(home, [(select_prompt, b"7\n")], [b"YOUR SERVERS (", b"Lab", b"Stopped", b"[2] Add another server"])
    controls = session(
        home,
        [
            (select_prompt, b"1\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"1\n"),
            (select_prompt, b"1\n"),
            (select_prompt, b"4\n"),
            (select_prompt, b"9\n"),
            (select_prompt, b"3\n"),
            (select_prompt, b"2\n"),
            (select_prompt, b"7\n"),
        ],
        [b"CONNECTION SETTINGS", b"Stopped", b"Start background manager", b"Preference saved"],
    )
    assert b"Automatic connection: Disabled" in controls
    assert json.load(open(registry, encoding="utf-8"))["servers"][0]["connection"]["auto_connect"] is False
    started = session(
        home,
        [
            (select_prompt, b"3\n"),
            (select_prompt, b"1\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"1\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"1\n"),
            (select_prompt, b"2\n"),
            (b"Press Enter to return to server management...", b"\n"),
            (select_prompt, b"9\n"),
            (select_prompt, b"3\n"),
            (select_prompt, b"1\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"3\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"7\n"),
        ],
        [b"Start background manager", b"manager started and confirmed", b"Manager status: Running", b"paused", b"CONNECTION_PAUSED", b"Connections are paused. Resume the manager before connecting a server.", b"Manager state: running", b"RECENT CONNECTION EVENTS", b"Connection manager started"],
    )
    stopped = session(
        home,
        [
            (select_prompt, b"3\n"),
            (select_prompt, b"4\n"),
            (b"Stop the connection manager? [y/N]:", b"y\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"2\n"),
            (select_prompt, b"7\n"),
        ],
        [b"Manager stopped and released its IPC endpoint", b"Manager status: Stopped"],
    )
    edit_output = session(
        home,
        [
            (select_prompt, b"1\n"),
            (select_prompt, b"6\n"),
            (select_prompt, b"1\n"),
            (b"Server name [Lab]:", b"Renamed Lab\n"),
            (b"Press Enter to return to edit server...", b"\n"),
            (select_prompt, b"2\n"),
            (b"IP address or hostname [example.invalid]:", b"\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"7\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"9\n"),
            (select_prompt, b"7\n"),
        ],
        [
            b"EDIT SERVER",
            b"RENAME SERVER",
            b"Press Enter to keep the current value",
            b"Server name updated successfully.",
            b"CHANGE SERVER ADDRESS",
            b"No changes made.",
        ],
    )
    assert b"SERVER SETUP" not in edit_output
    assert b"Connection details validated" not in edit_output
    assert edit_output.count(b"Server name [Lab]:") == 1
    assert b"SSH username [" not in edit_output
    saved_profile = json.load(open(registry, encoding="utf-8"))["servers"][0]
    assert saved_profile["name"] == "Renamed Lab"
    assert saved_profile["id"] == profile["id"]
    assert saved_profile["host"] == profile["host"]
    assert saved_profile["username"] == profile["username"]
    assert saved_profile["port"] == profile["port"]
    failed_edit = session(
        home,
        [
            (select_prompt, b"1\n"),
            (select_prompt, b"6\n"),
            (select_prompt, b"2\n"),
            (b"IP address or hostname [example.invalid]:", b"127.0.0.1\n"),
            (b"Select an option:", b"2\n"),
            (b"Select an option:", b"3\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"7\n"),
            (select_prompt, b"5\n"),
            (select_prompt, b"9\n"),
            (select_prompt, b"7\n"),
        ],
        [b"The server refused the connection.", b"Cancel and keep the existing profile"],
        timeout=25,
    )
    assert b"Verification succeeded" not in failed_edit
    saved_profile = json.load(open(registry, encoding="utf-8"))["servers"][0]
    assert saved_profile["host"] == profile["host"]
    assert saved_profile["port"] == profile["port"]
    assert saved_profile["id"] == profile["id"]
    session(
        home,
        [(select_prompt, b"1\n"), (select_prompt, b"9\n"), (select_prompt, b"7\n")],
        [b"Open SSH terminal", b"Last retrieved unavailable", b"Authentication:", b"[9] Back to dashboard"],
    )
    session(
        home,
        [(select_prompt, b"1\n"), (select_prompt, b"8\n"), (b"Confirm removal? [y/N]:", b"\n"), (select_prompt, b"9\n"), (select_prompt, b"7\n")],
        [b"This removes only the local profile", b"YOUR SERVERS (1)"],
    )
    session(
        home,
        [(select_prompt, b"1\n"), (select_prompt, b"8\n"), (b"Confirm removal? [y/N]:", b"y\n"), (b"Press Enter to return to the main menu...", b"\n"), (select_prompt, b"2\n")],
        [b"Server profile removed.", b"Welcome to OPX Connect!"],
    )
    with open(registry, encoding="utf-8") as file:
        assert json.load(file)["servers"] == []

    with open(registry, "w", encoding="utf-8") as file:
        file.write("{bad")
    session(home, [], [b"CONFIG_INVALID"], exit_code=3)

    with open(registry, "w", encoding="utf-8") as file:
        json.dump({"schema_version": 1, "servers": []}, file)
    output = session(
        home,
        [
            (select_prompt, b"1\n"),
            (b"Give your server a name:", b"q\n"),
            (b"Press Enter to return to the previous menu...", b"\n"),
            (select_prompt, b"2\n"),
        ],
        [
            b"SYSTEM DIAGNOSTICS",
            b"You can choose any name to identify this server.",
            b"Setup cancelled. No server profile was created.",
        ],
    )
    with open(registry, encoding="utf-8") as file:
        assert json.load(file)["servers"] == []

    session(home, [(select_prompt, b"\x04")])
    session(home, [(select_prompt, b"\x03")], exit_code=-signal.SIGINT)

    import socket

    def closed_port():
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
        listener.close()
        return str(port)

    port = closed_port()
    session(
        home,
        [
            (select_prompt, b"1\n"),
            (b"Give your server a name:", b"Acceptance lab\n"),
            (b"Enter your server's IP address or hostname:", b"127.0.0.1\n"),
            (b"Enter your SSH username [root]:", b"\n"),
            (b"Enter your SSH port [22]:", f"{port}\n".encode()),
            (b"Retrying connection in 2 seconds", b"q\n"),
            (b"Press Enter to return to the previous menu...", b"\n"),
            (select_prompt, b"2\n"),
        ],
        [
            b"Example: My Private Cloud",
            b"VPS provider dashboard",
            b"The server refused the connection.",
            b"Setup cancelled. No server profile was created.",
        ],
        timeout=12,
    )

    port = closed_port()
    output = session(
        home,
        [
            (select_prompt, b"1\n"),
            (b"Give your server a name:", b"Retry lab\n"),
            (b"Enter your server's IP address or hostname:", b"127.0.0.1\n"),
            (b"Enter your SSH username [root]:", b"\n"),
            (b"Enter your SSH port [22]:", f"{port}\n".encode()),
            (b"Unable to connect to your server.", b"1\n"),
            (b"Retrying connection in 2 seconds", b"q\n"),
            (b"Press Enter to return to the previous menu...", b"\n"),
            (select_prompt, b"2\n"),
        ],
        [
            b"Connection attempts:",
            b"The server refused the connection.",
            b"[1] Retry connection",
            b"[2] Edit connection details",
            b"No server profile was created",
        ],
        timeout=20,
    )
    assert b"Give your server a name:" in output
    assert output.count(b"Enter your server's IP address or hostname:") == 1

    port = closed_port()
    output = session(
        home,
        [
            (select_prompt, b"1\n"),
            (b"Give your server a name:", b"Edit lab\n"),
            (b"Enter your server's IP address or hostname:", b"127.0.0.1\n"),
            (b"Enter your SSH username [root]:", b"\n"),
            (b"Enter your SSH port [22]:", f"{port}\n".encode()),
            (b"Unable to connect to your server.", b"2\n"),
            (b"Give your server a name: [Edit lab]", b"\n"),
            (b"Enter your server's IP address or hostname: [127.0.0.1]", b"localhost\n"),
            (b"Enter your SSH username [root]:", b"q\n"),
            (b"Press Enter to return to the previous menu...", b"\n"),
            (select_prompt, b"2\n"),
        ],
        [b"Edit connection details", b"Setup cancelled"],
        timeout=20,
    )
    assert b"Give your server a name: [Edit lab]" in output
    assert b"Enter your server's IP address or hostname: [127.0.0.1]" in output
    with open(registry, encoding="utf-8") as file:
        assert json.load(file)["servers"] == []

# Exercise the real setup-to-registry-to-dashboard path using an isolated mock OpenSSH client.
with tempfile.TemporaryDirectory() as home:
    import socket
    import threading
    tools = os.path.join(home, "mock-tools")
    os.mkdir(tools)
    keygen = subprocess.run(["which", "ssh-keygen"], check=True, capture_output=True, text=True).stdout.strip()
    key_prefix = os.path.join(home, "mock-host-key")
    subprocess.run([keygen, "-q", "-t", "ed25519", "-N", "", "-f", key_prefix], check=True)
    key_fields = open(key_prefix + ".pub", encoding="utf-8").read().split()
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    listener.settimeout(8)
    port = listener.getsockname()[1]
    def accept_setup_and_session():
        try:
            for _ in range(4):
                conn, _ = listener.accept()
                conn.close()
        except socket.timeout:
            pass
        listener.close()
    accept_thread = threading.Thread(target=accept_setup_and_session, daemon=True)
    accept_thread.start()
    key_entry = f"[127.0.0.1]:{port} {key_fields[0]} {key_fields[1]}"
    keyscan_path = os.path.join(tools, "ssh-keyscan")
    with open(keyscan_path, "w", encoding="utf-8") as file:
        file.write(f"#!/bin/sh\nprintf '%s\\n' '{key_entry}'\n")
    ssh_path = os.path.join(tools, "ssh")
    typing = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
    echo_helper = os.path.join(home, "mock-ssh-echo.py")
    with open(echo_helper, "w", encoding="utf-8") as file:
        file.write(
            f"""import os, termios, tty
counter_path = os.environ.get('OPX_MOCK_SESSION_COUNT')
session_number = 0
if counter_path:
    try:
        session_number = int(open(counter_path).read())
    except FileNotFoundError:
        pass
    with open(counter_path, 'w') as counter:
        counter.write(str(session_number + 1))
    session_number += 1
fd = 0
old = termios.tcgetattr(fd)
tty.setraw(fd)
os.write(1, b'MOCK SSH READY\\n')
try:
    for _ in range({len(typing)}):
        value = os.read(fd, 1)
        if not value:
            break
        os.write(1, value)
finally:
    termios.tcsetattr(fd, termios.TCSANOW, old)
if session_number == 3:
    raise SystemExit(42)
"""
        )
    direct_environment = dict(os.environ, HOME=home, USERPROFILE=home, NO_COLOR="1", TERM="xterm")
    direct_echo = direct_pty_echo([sys.executable, echo_helper], direct_environment, typing)
    ssh_script = f"""#!/bin/sh
case "$*" in
  *-tt*) exec "{sys.executable}" "{echo_helper}" ;;
  *OPX_CONNECT_OK*) printf 'OPX_CONNECT_OK\\n' ;;
  *OPX_REMOTE_COMMAND_OK*) printf 'OPX_REMOTE_COMMAND_OK\\n' ;;
  *OPX1*) printf 'OPX1\\nhostname\\tmock-node\\nos_name\\tUbuntu\\nos_version\\t24.04\\narchitecture\\tx86_64\\ncpu_cores\\t4\\nmemory_kib\\t8388608\\nroot_total_kib\\t78125000\\nroot_available_kib\\t74218750\\nusername\\troot\\n' ;;
  *) exit 9 ;;
esac
"""
    with open(ssh_path, "w", encoding="utf-8") as file:
        file.write(ssh_script)
    os.symlink(keygen, os.path.join(tools, "ssh-keygen"))
    for path in (keyscan_path, ssh_path):
        os.chmod(path, 0o700)
    env = {"PATH": tools, "OPX_MOCK_SESSION_COUNT": os.path.join(home, "mock-session-count")}
    init_env = dict(os.environ, HOME=home, USERPROFILE=home, NO_COLOR="1")
    subprocess.run([exe, "init"], env=init_env, check=True, stdout=subprocess.DEVNULL)
    output = session(
        home,
        [
            (select_prompt, b"1\n"),
            (b"Give your server a name:", b"Acceptance Lab\n"),
            (b"Enter your server's IP address or hostname:", b"127.0.0.1\n"),
            (b"Enter your SSH username [root]:", b"\n"),
            (b"Enter your SSH port [22]:", f"{port}\n".encode()),
            (b"Trust this server? [y/N]:", b"y\n"),
            (b"Press Enter to continue to your dashboard...", b"\n"),
            (select_prompt, b"1\n"),
            (b"Press Enter to return to the main menu...", b"\n"),
            (select_prompt, b"1\n"),
            (select_prompt, b"1\n"),
            (b"MOCK SSH READY", b"\x01" + typing),
            (b"Press Enter to return to server management...", b"\n"),
            (select_prompt, b"1\n"),
            (b"MOCK SSH READY", b"\x01" + typing),
            (b"Press Enter to return to server management...", b"\n"),
            (select_prompt, b"1\n"),
            (b"MOCK SSH READY", b"\x01" + typing),
            (b"Press Enter to return to server management...", b"\n"),
            (select_prompt, b"8\n"),
            (b"Confirm removal? [y/N]:", b"n\n"),
            (select_prompt, b"9\n"),
            (select_prompt, b"7\n"),
        ],
        [
            b"Server profile saved successfully",
            b"YOUR SERVERS (1)",
            b"Acceptance Lab",
            b"mock-node",
            b"Ubuntu 24.04",
            b"SSH TERMINAL",
            b"Emergency disconnect: press Enter, then type ~. (tilde, then period).",
            typing,
            b"[PASS] SSH session closed.",
            b"[FAIL] SSH session ended unexpectedly: the SSH process exited with status 42.",
        ],
        timeout=30,
        extra_env=env,
    )
    direct_median = statistics.median(direct_echo)
    opx_median = statistics.median(PTY_ECHO_LATENCIES)
    direct_p95 = sorted(direct_echo)[int(len(direct_echo) * 0.95) - 1]
    opx_p95 = sorted(PTY_ECHO_LATENCIES)[int(len(PTY_ECHO_LATENCIES) * 0.95) - 1]
    print(
        f"Mock PTY echo RTT: direct median/p95 {direct_median:.3f}/{direct_p95:.3f} ms; "
        f"OPX-launched median/p95 {opx_median:.3f}/{opx_p95:.3f} ms; "
        f"median delta {opx_median - direct_median:+.3f} ms (no network/native SSH)."
    )
    accept_thread.join(timeout=2)
    assert output.count(b"SSH TERMINAL") == 3
    assert output.count(b"[PASS] SSH session closed.") == 2
    assert output.count(b"[FAIL] SSH session ended unexpectedly") == 1
    assert b"Enable automatic connection" in output
    assert b"The preference is saved. Start the manager to apply it." in output
    assert b"Permanent server registration" not in output
    registry = os.path.join(home, ".opx", "config", "servers.json")
    saved = json.load(open(registry, encoding="utf-8"))["servers"]
    assert len(saved) == 1 and saved[0]["name"] == "Acceptance Lab"
    assert saved[0]["connection"]["auto_connect"] is True
    assert saved[0]["server_info"]["memory_total_bytes"] == 8_589_934_592
    saved_id = saved[0]["id"]
    restarted = session(home, [(select_prompt, b"7\n")], [b"YOUR SERVERS (1)", b"Acceptance Lab"])
    assert b"Welcome to OPX Connect!" not in restarted
    assert json.load(open(registry, encoding="utf-8"))["servers"][0]["id"] == saved_id

print("PTY onboarding/dashboard, mocked SSH registration, corruption, recovery/cancellation, EOF and Ctrl+C passed.")
