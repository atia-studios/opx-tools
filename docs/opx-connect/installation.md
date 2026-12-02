# Local installation and personal acceptance

There is no public remote installer or approved release yet. Keep `installers/` together with its common helper(s). Run as your ordinary user, not with `sudo` or as Administrator. A supplied precompiled binary requires no Rust installation. For a **local build**, trust the source and development toolchain first. A local SHA-256 pins those exact bytes; it does not establish who published a downloaded binary.

## macOS and Linux

From the workspace root, for a binary you just built yourself:

```sh
cargo build --locked --release -p opx-connect
binary="$PWD/target/release/opx-connect"
if command -v shasum >/dev/null; then digest=$(shasum -a 256 < "$binary"); else digest=$(sha256sum < "$binary"); fi
bash installers/install.sh --version 0.1.0 --binary "$binary" --sha256 "${digest%% *}"
```

For distribution, instead supply the **independently trusted expected binary digest** for the chosen target and version. The installer checks the staged file before running it, checks its native format and version, initializes configuration and renames a verified executable into `.opx/bin`. On macOS it then reconciles the saved `background_manager.auto_start` preference with a current-user LaunchAgent in `~/Library/LaunchAgents`; no administrator privileges are used. A false preference removes the managed agent without changing the preference. A mismatch or failed initialization does not replace a previous installation. Rerun after fixing a failure. Use native tools (`bash`, `uname`, `file`, `stat`, `mktemp`, core Unix utilities, a SHA-256 tool; Perl for removing managed lines). No package manager or network access during install.

PATH behavior: Zsh uses `~/.zshrc` for interactive terminals with the normal `ZDOTDIR`. Bash uses `~/.bashrc` and the first existing login profile (`.bash_profile`, `.bash_login`, `.profile`, falling back to `.profile`). The installer announces each file before adding a labeled line. That line adds `.opx/bin` only when absent. Existing content is not sourced or replaced during installation. Linked profiles, modified permissions, a missing final newline, nonstandard Zsh directories and other shells may require manual setup. Bash/Zsh/sh: `export PATH="$HOME/.opx/bin:$PATH"`. Fish: `fish_add_path --prepend "$HOME/.opx/bin"`. Put the appropriate command in your shell's actual startup file for persistence. Absolute path: `"$HOME/.opx/bin/opx-connect"`. If an old command shadows it, inspect `type -a opx-connect`.

Uninstall: `bash installers/uninstall.sh`. This removes the executable and exact OPX Connect-managed lines in supported profiles **only if no other files remain in bin**. Manually added lines aren't owned by the installer. Shells already running retain their environment. Open a new terminal to retest.

## Phase 1.7 folder synchronization personal test (macOS)

Rebuild and reinstall the current local release as your ordinary user from the workspace root:

```sh
cargo build --locked --release -p opx-connect
binary="$PWD/target/release/opx-connect"
digest=$(shasum -a 256 < "$binary")
bash installers/install.sh --version 0.1.0 --binary "$binary" --sha256 "${digest%% *}"
```

Use the existing registered server; no new authentication setup is needed. Ensure the manager can keep its managed connection active after the interactive dashboard closes: select the server's connection settings and enable its automatic connection if desired. If manager startup is intentionally disabled, start it manually with `opx-connect daemon start`; sync still stops when the manager stops or the server is manually disconnected. For automatic operation after login, use the existing preference-controlled `opx-connect daemon enable` flow. Manager connection auto-start and each sync profile's automatic setting are distinct preferences.

A quick reversible test uses a unique local folder and a unique remote folder. Find the remote default path using `opx-connect files list SERVER_ID . --json`; choose a folder under that returned path, create it with `opx-connect files mkdir SERVER_ID REMOTE_DIRECTORY --json`, then:

```sh
SERVER_ID='your-registered-server-uuid'
LOCAL_DIR="$HOME/OPX-Sync-Test-$(date +%Y%m%d-%H%M%S)"
REMOTE_DIR='/your/verified/remote/home/OPX-Sync-Test-unique'
mkdir -p "$LOCAL_DIR"
opx-connect sync add "$SERVER_ID" --name 'Personal sync test' \
  --local "$LOCAL_DIR" --remote "$REMOTE_DIR" \
  --direction bidirectional --json
```

Use the returned sync profile UUID:

```sh
SYNC_ID='returned-sync-profile-uuid'
opx-connect sync plan "$SYNC_ID" --json
opx-connect sync initialize "$SYNC_ID" --confirm --enable --json
printf 'from Mac\n' > "$LOCAL_DIR/from-mac.txt"
```

Wait for the next scan (up to about 30 seconds). Confirm `/from-mac.txt` exists in the remote test directory. To test the opposite direction, create a disposable local source file, upload it with `opx-connect files upload SERVER_ID LOCAL_FILE "$REMOTE_DIR/from-linux.txt" --json`, then wait for `$LOCAL_DIR/from-linux.txt` to appear and compare contents. Do not use an existing populated folder for initial testing: differing same-name files are deliberately left as conflicts. Pause and later remove the test profile using its menu, or `opx-connect sync pause "$SYNC_ID" --json` and `opx-connect sync remove "$SYNC_ID" --confirm --json`; profile removal leaves both folders intact. Remove only the unique test folders manually when you have confirmed they contain no needed data.

## Native Windows (PowerShell)

Use a local Windows x64 or ARM64 executable matching the OS. From the workspace root, for your own trusted build only:

```powershell
cargo build --locked --release -p opx-connect
$binary = (Resolve-Path target/release/opx-connect.exe).Path
$sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $binary).Hash
.\installers\install.ps1 -Version 0.1.0 -Binary $binary -Sha256 $sha
& "$env:USERPROFILE\.opx\bin\opx-connect.exe" status --json
```

For a prebuilt release omit Cargo and use an authenticated expected digest instead. Only HKCU's `Environment\Path` is changed; unexpanded entries and registry value type are preserved. A marker records a PATH entry added by Connect. Optional `-NoPath` leaves the user environment alone. Sign out and back in for fresh applications to inherit the persisted change. For a current PowerShell session: `$env:Path += ";$env:USERPROFILE\.opx\bin"`. Uninstall with `.\installers\uninstall.ps1`. It removes only an owned, unchanged entry when no other tools need it. Neither platform deletes configuration, SSH data, user files or `.opx`.

## Phase 1.3 MacBook acceptance (Zsh)

1. From the workspace root, rebuild and reinstall using the macOS commands above. In a new terminal verify the installed binary and start OPX Connect:

   ```sh
   command -v opx-connect
   opx-connect --version
   opx-connect
   ```

   With an empty registry, the welcome screen offers only Setup and Exit. Choose Setup, complete local diagnostics, enter a custom label and your own authorized Linux server's address/login/SSH port, and verify any new host-key fingerprint through your provider console before explicitly answering `y`. Do not approve a key you cannot independently verify. Default local OpenSSH identities and agent access are used; identity paths supplied only by `~/.ssh/config` are intentionally bypassed. Setup never requests a password, installs packages, or changes remote configuration.

2. After SSH authentication, read-only command verification and information retrieval succeed, OPX Connect saves the profile locally and waits for Enter before opening the dashboard. Confirm it is present and contains only profile metadata and retrieved facts (never private key material):

   ```sh
   opx-connect list --json
   opx-connect info YOUR_SERVER_UUID --json
   cat "$HOME/.opx/config/servers.json"
   ```

   Exit and restart `opx-connect`; the server should remain on the dashboard. Select it to inspect cached information, open and close the SSH terminal, test the connection, and refresh server information. The interactive terminal always uses an independent direct OpenSSH connection (not the manager's multiplexed transport); OPX Connect does not read or forward remote-shell keystrokes. Before SSH takes control, it explains `exit`, Ctrl+D at the shell prompt, and the OpenSSH emergency escape: press Enter, then type `~.` at the start of a line. Ctrl+C retains its ordinary remote-terminal behavior; it is not a disconnect shortcut. Closing the session returns to the selected server screen. Persistent manager connections remain separate and can be reused for supported noninteractive operations. Choose Edit server details to open the field submenu; select only the field to change and press Enter at its prompt to keep that field unchanged. A rename should save locally without reconnecting. A changed address, username or port must verify before replacing the original endpoint; failure must leave the original profile intact. Add a second server to check duplicate detection and multi-profile navigation. Remove a profile only after reading the confirmation; this deletes only the local OPX profile, not SSH trust or remote files. Removing the last profile returns the application to onboarding.

3. Phase 1.5.3 dashboard acceptance uses two disposable localhost OpenSSH fixtures and a fresh isolated home. Do not replace an approved installation or point the test binary at a personal registry, identity, SSH agent, or production server. With Docker Desktop running, from the workspace root use:

   ```sh
   cargo build --locked --release -p opx-connect
   OPX_CONNECT_BIN="$PWD/target/release/opx-connect" bash tools/opx-connect/tests/linux-ssh/acceptance.sh
   ```

   The launcher starts only the two fixture containers, displays both fingerprints obtained independently through Docker, and waits for explicit confirmation before pinning those host keys. It generates two new test-only SSH identities under an isolated temporary home, installs only their public keys into the corresponding disposable containers, starts the manager, and opens the release interactive interface. It unsets `SSH_AUTH_SOCK`; it does not read the user's SSH keys or registry. Use the menu to inspect dashboard refresh, Connect/Disconnect, connection settings, manager pause/resume, event history, and terminal open/exit. The launcher requests manager shutdown when the interface exits, retains the isolated home for review, and prints its exact path. Remove only that printed directory after confirming it is disposable, then stop the fixtures with `tools/opx-connect/tests/linux-ssh/environment.sh stop`. Read the fixture README for the host-key approval and restore/cleanup details. Manager events are in-memory only. The acceptance launcher starts its isolated manager explicitly; the installed macOS LaunchAgent is user-level and follows the saved automatic-start preference. This prepares controlled personal visual acceptance; it is not personal aesthetic approval. Docker fixture use does not change production SSH authorization or settings.

4. To exercise safe failure recovery, use only a server you own or are authorized to test. Enter an incorrect SSH port or username in setup or profile editing. Temporary network failures retry three times per cycle (2-second, then 5-second waits); `q` cancels a wait, while the final options allow unlimited manual retry, edit, or cancel. Authentication rejection and changed host identity are not auto-retried. Existing known-host trust is never bypassed or silently replaced.

5. The explicit endpoint command is independent and never registers a profile:

   ```sh
   opx-connect test --host YOUR_HOST --username YOUR_USER --port 22
   opx-connect test --host YOUR_HOST --username YOUR_USER --port 22 --json
   opx-connect test --host YOUR_HOST --username YOUR_USER --port 1 --no-animation
   ```

   JSON never prompts or accepts an unknown identity; it returns a structured `HOST_KEY_UNTRUSTED` error instead. Profile-based machine commands include `opx-connect test YOUR_SERVER_UUID --json` and `opx-connect refresh YOUR_SERVER_UUID --json`; `list`, `status` and `info` also support JSON and perform no unexpected prompting. Check local tools/config with:

   ```sh
   opx-connect doctor
   opx-connect doctor --json
   opx-connect status --json
   opx-connect list --json
   opx-connect config show --json
   opx-connect config path
   pgrep -x opx-connect || printf '%s\n' 'No opx-connect process running'
   ```

The previous acceptance reports do not substitute for a new real-server test. Do not contact unrelated infrastructure or alter production SSH configuration for automated testing. See [verification](verification.md) for platform and integration evidence. Uninstallation preserves the config directory and approved OpenSSH `known_hosts` entries.

## Phase 1.5.2 internal connection-reuse milestone

The Unix background manager supervises pinned OpenSSH control masters. Registered-server `test` and `refresh` may reuse a profile- and generation-bound managed transport; interactive `ssh` always uses independent direct authentication so the foreground OpenSSH process owns the terminal without muxed shell I/O. Reuse-only OpenSSH invocations fail locally if the master disappears; they do not silently open a direct SSH transport. `test SERVER_ID --fresh` always establishes independent authentication. A readiness session occupies one remote SSH session channel; the server must permit sufficient concurrent session channels for the manager and foreground operations. On macOS the installer adds or removes the user LaunchAgent according to `background_manager.auto_start`; use `opx-connect daemon enable` or `opx-connect daemon disable` to change that saved preference. `opx-connect daemon uninstall` removes the managed agent while preserving configuration.

The macOS installer now provides current-user LaunchAgent startup integration according to the saved preference; `daemon enable`/`disable` manage it, while `daemon install` reconciles it without overriding the preference and `daemon uninstall` removes it without changing configuration. Linux-client startup services, Windows manager support, sleep/wake behavior and full platform lifecycle verification remain unavailable or unverified. See [verification](verification.md) for actual test evidence and limits. Docker is only disposable development infrastructure; do not use these test profiles or keys for personal servers.

## Phase 1.4 SSH access acceptance

Run `opx-connect`, select **Setup**, and provide an endpoint you own or are authorized to test. Existing SSH access continues without forcing key creation. If authentication is rejected, select an existing local/agent identity or generate an Ed25519 identity. For a protected key, `ssh-keygen` owns the passphrase prompt; for an unencrypted key, OPX requires a separate explicit confirmation. Verify any new server fingerprint using your provider console or another trusted source before approving it.

Automatic public-key authorization is an explicit choice and requires the server to permit password SSH. Enter the server password only in the native OpenSSH prompt. Otherwise use the manual instructions: the `authorized_keys` installation command is intended to be copied and run **inside the remote provider console**, not on the local Mac. OPX never transmits a private key. After either method, OPX verifies authentication with the selected identity before completing setup. Authorization can remain on the server if later verification or local saving fails; OPX intentionally does not remove it automatically.

To inspect or generate local identities, use Settings → Manage SSH keys, or `opx-connect keys list`. Removing a server profile does not delete local SSH keys or revoke server authorization. Test with a disposable or otherwise safe account/server; do not disable existing access or modify production SSH daemon policy.

For controlled Linux authorization testing, see [`tools/opx-connect/tests/linux-ssh/README.md`](../../tools/opx-connect/tests/linux-ssh/README.md). It requires Docker Desktop started by the developer and confines the test server to localhost port 2222. Use its isolated test `HOME` and unset `SSH_AUTH_SOCK`; do not point the test binary at your normal registry, agent or keys. The fixture has not been run until the Docker engine is available and the actual flows are exercised.

