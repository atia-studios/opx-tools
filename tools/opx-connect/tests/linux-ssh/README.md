# Disposable Linux OpenSSH authorization fixture

This fixture is for local OPX Connect integration testing only. It builds an Ubuntu 24.04 container with a genuine OpenSSH server and a non-root `opx-test` account. The SSH port is published only on `127.0.0.1:2222`; no host SSH directory, OPX registry, key, or production data is mounted. Host keys and the random test password exist only in the disposable container/local ignored `.state/` directory. Docker is a development-test prerequisite, never an OPX runtime dependency.

## Start Docker Desktop on macOS

The Docker CLI is present, but the engine must be started by the developer. Run:

```sh
docker desktop start
```

If that command asks for GUI interaction, open Docker Desktop from Applications, approve only its normal Docker Desktop startup prompts, and wait until it reports that the engine is running. Do not change macOS security settings or install another virtualization product for this fixture. Confirm readiness:

```sh
docker info
```

If Docker Desktop cannot start without an administrative/security change you do not wish to approve, stop here and report the prompt; do not work around it.

## Start and inspect the fixture

From this directory:

```sh
./environment.sh start
./environment.sh status
./environment.sh fingerprint
./environment.sh credentials
```

The generated password is printed only when explicitly requested. Keep it inside the test session and do not paste it into tickets or logs. The server uses account `opx-test`, port `2222`, and a newly generated host key on each fresh container. Verify the SSH host fingerprint shown by OPX against the `fingerprint` command output through this independent local Docker control path before trusting it.

The server enables password and public-key authentication by default, allows only `opx-test`, and disables forwarding. It does not mount or alter host SSH configuration. Ubuntu's stock OpenSSH penalty policy is left at its image default.

## Exercise OPX Connect without touching your normal profile or agent

Build the application from the workspace root first. In a separate terminal, isolate OPX's home and ensure the developer's normal SSH agent is not inherited:

```sh
cd "$(git rev-parse --show-toplevel)/tools/opx-connect/tests/linux-ssh"
mkdir -p .state/opx-home
chmod 700 .state .state/opx-home
export OPX_TEST_HOME="$PWD/.state/opx-home"
export OPX_CONNECT_BIN="$(git rev-parse --show-toplevel)/target/release/opx-connect"
HOME="$OPX_TEST_HOME" "$OPX_CONNECT_BIN" init
env -u SSH_AUTH_SOCK HOME="$OPX_TEST_HOME" "$OPX_CONNECT_BIN" setup
```

In setup, enter a disposable server label, host `127.0.0.1`, user `opx-test`, and port `2222`. Compare the displayed host-key fingerprint with `./environment.sh fingerprint`; only approve if it matches. Let the initial key attempt fail, then use the guided flow to create/select an isolated test identity. To exercise automatic authorization, explicitly choose password authorization and type the password displayed by `./environment.sh credentials` directly into OpenSSH's native prompt. Do not pass it as an argument or environment variable. Follow the flow through selected-key verification and registration.

Afterward, use the isolated profile for `list --json`, `test SERVER_ID`, `refresh SERVER_ID`, `auth status SERVER_ID --json`, and `auth test SERVER_ID --json`. The isolated profile and generated keys remain under `.state/opx-home`; they are removed by `reset` below. These commands were exercised against the disposable server as part of the Phase 1.4.3 integration run.

For manual authorization, select the manual option in the OPX flow and run its generated installation command in a shell authenticated as `opx-test` on the remote side. For this container, a test-only account shell can be opened with native SSH after host trust is established; this remains confined to localhost. Do not run the displayed remote command in the local Mac shell. Inspect the result without changing host files:

```sh
docker compose --project-directory . -f compose.yaml exec -T sshd sh -c 'stat -c "%U %a %n" /home/opx-test/.ssh /home/opx-test/.ssh/authorized_keys; cat /home/opx-test/.ssh/authorized_keys'
```

The root-owned inspection command is only for test observation. The application authorization operation itself must act as the remote login user.

To exercise password-disabled recovery, recreate the container with:

```sh
OPX_TEST_PASSWORD_AUTH=no ./environment.sh start-password-disabled
```

Restore password authentication with:

```sh
./environment.sh restore-password-auth
```

Recreation generates fresh host keys; re-check the fingerprint and reset the isolated OPX home if testing a new trust relationship. Permission-failure/restricted-key scenarios should be run only inside this disposable container and restored with `./environment.sh reset`.

## Stop, reset, remove

```sh
./environment.sh stop
./environment.sh reset
```

`stop` removes this Compose project's container/network but retains its ignored password file for the next start. `reset` removes this project's container/network/volumes, removes the generated test password, creates a fresh one, and starts a new container with new host keys. To fully remove the test image as well:

```sh
docker compose --project-directory . -f compose.yaml down --volumes --remove-orphans
docker image rm opx-connect-linux-ssh-sshd
```

The second command may report no matching image if Docker chose a different generated image name; inspect `docker image ls` and remove only the image built for this fixture. The ignored `.state/` directory contains the test password and isolated client profile/key material. After stopping/removing the fixture and confirming the data is disposable, delete `.state/` manually.

## Phase 1.4.3 integration run

On 2026-12-01, the release binary completed automatic onboarding with password authorization and manual authorization through the displayed command. Both flows verified the selected identity before saving a profile; profile test, refresh and authentication test commands then succeeded. The manual run seeded an unrelated restricted `authorized_keys` line, executed the generated command twice, and confirmed the original line remained unchanged and the selected key appeared once. Further disposable runs confirmed wrong-password rejection, Ctrl+D cancellation at the native password prompt, password-disabled failure without prompting, and a remote authorized-key write-permission failure without false success. Fixture settings and permissions were restored after those checks. Ubuntu's default OpenSSH 9.6 has `MaxStartups 10:30:100` and no `PerSourcePenalties` setting; one profile verification generated five key-scan probes and nine total SSH connections with no drops. See `docs/opx-connect/verification.md` for detailed evidence and limits.

The test run was manually PTY-driven; Compose does not automate OPX's interactive prompts. Continue using the commands above for repeat tests. Do not use real servers or production keys for this fixture.

## Limitations

The fixture does not automatically exercise network loss during the remote append, nonstandard `AuthorizedKeysFile`, OpenSSH 10 per-source penalties, or every interactive cancellation path. It runs Linux OpenSSH in an isolated Docker container, not a VM or public VPS. Docker is only test infrastructure, never an OPX runtime dependency.
