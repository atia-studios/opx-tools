# Disposable Linux OpenSSH authorization fixture

This fixture is for local OPX Connect integration testing only. It builds one or two Ubuntu 24.04 containers with genuine OpenSSH servers and independent non-root `opx-test` accounts. The SSH ports are published only on `127.0.0.1:2222` and `127.0.0.1:2223`; no host SSH directory, OPX registry, key, or production data is mounted. Each container generates its own SSH host keys at runtime (they are removed from the build image), and each has its own `authorized_keys`; the disposable test password is in the ignored `.state/` directory. Docker is a development-test prerequisite, never an OPX runtime dependency.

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

For two independent servers, run `./environment.sh start-two`. This starts `sshd` on localhost port 2222 and `sshd-second` on 2223. Verify each identity independently with `./environment.sh fingerprint` and `./environment.sh fingerprint-second`; the ED25519 fingerprints must differ. Configure two profiles in a disposable OPX home with those exact host/port pairs and approve each fingerprint only after checking it through the Docker control plane. Keep the profiles' selected identities distinct if testing authorization isolation. To interrupt one service without changing its host identity, use `docker compose --project-directory . -f compose.yaml stop sshd-second` and restart it with `docker compose --project-directory . -f compose.yaml start sshd-second`. Each container's authorization file is separate.

## Phase 1.5.3 release UI acceptance launcher

From the workspace root, build and run the isolated acceptance launcher:

```sh
cargo build --locked --release -p opx-connect
OPX_CONNECT_BIN="$PWD/target/release/opx-connect" bash tools/opx-connect/tests/linux-ssh/acceptance.sh
```

The launcher starts both local fixtures, prints their actual Docker-control-plane fingerprints, and asks for explicit confirmation before preparing the profiles. Review the fingerprints first; the launcher checks each Docker-provided public host key against its independently reported fingerprint, then pins only those exact keys into a fresh temporary `HOME`. It creates two new disposable Ed25519 client identities, provisions only their public keys into their corresponding fixture accounts, starts the background manager, and opens the release interactive interface. It unsets `SSH_AUTH_SOCK` and does not read or modify the normal user registry or SSH keys. The new profiles begin with automatic connection disabled. The pinned host keys are not accepted automatically or permissively.

Exit the OPX interface normally when finished. The launcher requests manager shutdown and prints the exact retained isolated-home directory. Review and remove only that exact printed directory when it is no longer needed. Stop the fixture containers with `./environment.sh stop`. The fixture's `.state/` and any printed acceptance home contain disposable private client identities; keep them private and do not copy them into a personal profile. The manager-start/stop process in this launcher is explicit and does not install an OS startup service.

### Disposable host-key rotation

Use only the disposable fixture. First record the target service's fingerprint, then back up its ED25519 host key entirely inside that container, replace it, restart only that service, and confirm the new fingerprint is different:

```sh
docker compose --project-directory . -f compose.yaml exec -T sshd sh -eu -c '
  umask 077
  mkdir -p /tmp/opx-original-host-key
  cp -p /etc/ssh/ssh_host_ed25519_key /tmp/opx-original-host-key/key
  cp -p /etc/ssh/ssh_host_ed25519_key.pub /tmp/opx-original-host-key/key.pub
  ssh-keygen -q -t ed25519 -N "" -f /tmp/opx-rotated-host-key
  install -o root -g root -m 0600 /tmp/opx-rotated-host-key /etc/ssh/ssh_host_ed25519_key
  install -o root -g root -m 0644 /tmp/opx-rotated-host-key.pub /etc/ssh/ssh_host_ed25519_key.pub
'
docker compose --project-directory . -f compose.yaml restart sshd
./environment.sh fingerprint
```

To restore the same fixture host identity, restore the private/public key pair from the in-container backup and restart the service:

```sh
docker compose --project-directory . -f compose.yaml exec -T sshd sh -eu -c '
  install -o root -g root -m 0600 /tmp/opx-original-host-key/key /etc/ssh/ssh_host_ed25519_key
  install -o root -g root -m 0644 /tmp/opx-original-host-key/key.pub /etc/ssh/ssh_host_ed25519_key.pub
'
docker compose --project-directory . -f compose.yaml restart sshd
./environment.sh fingerprint
```

For `sshd-second`, substitute that service in the Compose commands and use `./environment.sh fingerprint-second`. Never update the saved OPX trust record automatically after rotation; the expected test result is a security block until the independently verified original key is restored or a user explicitly approves a verified replacement in a disposable registry. Do not print or copy the private host-key backup outside its container.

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

The two-service fixture supports independent transport interruption, authorization state and host-key rotation, but does not automatically exercise network loss during remote key append, nonstandard `AuthorizedKeysFile`, OpenSSH 10 per-source penalties, or every interactive cancellation path. It runs Linux OpenSSH in isolated Docker containers, not a VM or public VPS. Docker is only test infrastructure, never an OPX runtime dependency.

## Phase 1.6.1 SFTP file-access acceptance

Build the release executable and run the isolated API test:

```sh
cargo build --locked --release -p opx-connect
OPX_CONNECT_BIN="$PWD/target/release/opx-connect" bash tools/opx-connect/tests/linux-ssh/file-access-acceptance.sh
```

The script starts only this disposable fixture, checks the Docker host key against its fixture fingerprint, creates a unique temporary OPX home and Ed25519 identity, and provisions only that test public key into the disposable `opx-test` account. It checks JSON listing and metadata, default-home resolution, mkdir, special/Unicode names, raw/JSON text reads, text and 10 MiB binary upload/download and SHA-256 equality, duplicate rejection, explicit overwrite, remote permission denial, direct SFTP while the managed connection is active, and strict rejection after fixture host-key rotation. A trap restores the fixture's original host key, removes the test key and UUID-scoped remote directory, stops the test manager, and deletes only its temporary home. It never reads the fixture password or accesses a personal server. Run only against this repository's disposable containers; do not adapt it to a production host.

## Phase 1.7 folder synchronization acceptance

Build the release executable and run the isolated synchronization test:

```sh
cargo build --locked --release -p opx-connect
OPX_CONNECT_BIN="$PWD/target/release/opx-connect" bash tools/opx-connect/tests/linux-ssh/sync-acceptance.sh
```

The script verifies the fixture host identity independently, creates a unique temporary home/key and UUID-scoped local/remote roots, and removes only those test resources. It exercises initial differing-file conflicts, bidirectional nested text and 10 MiB binary transfers, local-to-remote and remote-to-local profiles, simultaneous-change conflict preservation, deletion preservation, interrupted remote replacement, bounded manager shutdown during a staged replacement, profile persistence, and automatic synchronization after foreground CLI exit. It starts the fixture through its existing scoped Compose project and never accesses personal server data or SSH identities.

## OPX Connect SDK v0.2 integration acceptance

After building the release executable and TypeScript package, run the focused SDK check:

```sh
cargo build --locked --release -p opx-connect
npm --prefix sdk/typescript install
npm --prefix sdk/typescript run build
OPX_CONNECT_BIN="$PWD/target/release/opx-connect" bash tools/opx-connect/tests/linux-ssh/sdk-acceptance.sh
```

This script independently verifies the Docker-pinned fixture host key, creates and later removes a temporary OPX home and SSH identity, and tests an immutable-Git Rust consumer plus an isolated Node consumer installed from the locally packed TypeScript artifact against the actual release executable. The Rust consumer also creates a deterministic 1 GiB file in 1 MiB chunks (never materializing it in memory), uploads and downloads it, checks SHA-256 and monotonic/complete byte progress, rejects existing destinations, and cancels separate large upload and download operations. A 20 ms `ps` sampler reports peak RSS separately for the Rust SDK consumer and the `opx-connect` engine process. The remaining checks cover v1 compatibility; v2 capabilities, progress, SHA-256, cooperative cancellation and staging cleanup; storage-root-scoped operations; non-recursive empty-directory deletion; strict relative-path rejection; symlink rejection; UUID discovery, binding, Tauri and disabled sync. The test needs several GiB of temporary local/fixture storage, does not use the fixture password or personal registry/key data, and cleans its test key, temporary home and unique remote root on exit. Run only against this disposable fixture; start/stop it explicitly with `environment.sh` as needed.
