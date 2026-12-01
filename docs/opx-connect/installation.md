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

For distribution, instead supply the **independently trusted expected binary digest** for the chosen target and version. The installer checks the staged file before running it, checks its native format and version, initializes configuration and renames a verified executable into `.opx/bin`. A mismatch or failed initialization does not replace a previous installation. Rerun after fixing a failure. Use native tools (`bash`, `uname`, `file`, `stat`, `mktemp`, core Unix utilities, a SHA-256 tool; Perl for removing managed lines). No package manager or network access during install.

PATH behavior: Zsh uses `~/.zshrc` for interactive terminals with the normal `ZDOTDIR`. Bash uses `~/.bashrc` and the first existing login profile (`.bash_profile`, `.bash_login`, `.profile`, falling back to `.profile`). The installer announces each file before adding a labeled line. That line adds `.opx/bin` only when absent. Existing content is not sourced or replaced during installation. Linked profiles, modified permissions, a missing final newline, nonstandard Zsh directories and other shells may require manual setup. Bash/Zsh/sh: `export PATH="$HOME/.opx/bin:$PATH"`. Fish: `fish_add_path --prepend "$HOME/.opx/bin"`. Put the appropriate command in your shell's actual startup file for persistence. Absolute path: `"$HOME/.opx/bin/opx-connect"`. If an old command shadows it, inspect `type -a opx-connect`.

Uninstall: `bash installers/uninstall.sh`. This removes the executable and exact OPX Connect-managed lines in supported profiles **only if no other files remain in bin**. Manually added lines aren't owned by the installer. Shells already running retain their environment. Open a new terminal to retest.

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

   Exit and restart `opx-connect`; the server should remain on the dashboard. Select it to inspect cached information, open and close the SSH terminal, test the connection, and refresh server information. Before SSH takes control, OPX Connect explains `exit`, Ctrl+D at the shell prompt, and the OpenSSH emergency escape: press Enter, then type `~.` at the start of a line. Ctrl+C retains its ordinary remote-terminal behavior; it is not a disconnect shortcut. Closing the session returns to the selected server screen. Choose Edit server details to open the field submenu; select only the field to change and press Enter at its prompt to keep that field unchanged. A rename should save locally without reconnecting. A changed address, username or port must verify before replacing the original endpoint; failure must leave the original profile intact. Add a second server to check duplicate detection and multi-profile navigation. Remove a profile only after reading the confirmation; this deletes only the local OPX profile, not SSH trust or remote files. Removing the last profile returns the application to onboarding.

3. To exercise safe failure recovery, use only a server you own or are authorized to test. Enter an incorrect SSH port or username in setup or profile editing. Temporary network failures retry three times per cycle (2-second, then 5-second waits); `q` cancels a wait, while the final options allow unlimited manual retry, edit, or cancel. Authentication rejection and changed host identity are not auto-retried. Existing known-host trust is never bypassed or silently replaced.

4. The explicit endpoint command is independent and never registers a profile:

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

