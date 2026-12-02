# OPX Files 0.1.0

OPX Files is a macOS-first desktop SFTP file browser built with Tauri, Rust, Vue 3 and TypeScript. It invokes the separately installed OPX Connect executable using fixed subprocess argument arrays. OPX Connect remains responsible for server profiles, selected SSH identities, host-key verification and native OpenSSH SFTP; OPX Files stores only its selected executable path and last-selected server in its own application preferences.

## Requirements

- macOS Apple Silicon for the initial target.
- Node.js 20.19+ and npm.
- Rust stable and the Apple command-line build tools.
- OPX Connect 0.1.0 or newer with SFTP file API v1, installed at `~/.opx/bin/opx-connect` or selected in OPX Files.

## Develop

From this directory:

```sh
npm install
npm run tauri dev
```

## Release build

```sh
npm run tauri build
```

The macOS application bundle is generated at:

```text
src-tauri/target/release/bundle/macos/OPX Files.app
```

This local build is ad-hoc signed and not notarized for public distribution. It includes the macOS Local Network usage description. The product owner verified that the packaged app launches normally through Launch Services and can browse and upload files to his registered Linux server. No system security controls need to be disabled.

Launch the built application with:

```sh
open "src-tauri/target/release/bundle/macos/OPX Files.app"
```

## Using OPX Files

1. Open OPX Files. It checks a previously selected valid executable, the documented `~/.opx/bin/opx-connect` installation, then executable discovery through `PATH`.
2. If it does not find OPX Connect, choose **Locate OPX Connect** and select the executable. The application checks `--version` and `capabilities --json` before saving that path.
3. Register and verify servers in OPX Connect as usual. OPX Files lists their saved names and stable IDs; no SSH details or credentials are entered here.
4. Select a server to list its SFTP home directory. Use Home, Root, the path field, breadcrumbs, Back/Forward, and Parent to navigate.
5. Create folders, upload individual local files using the toolbar or Finder drag-and-drop, preview supported UTF-8 text, or download regular files using the save dialog.
6. Right-click a remote item to rename or delete it. Drag a remote item onto a listed remote folder to move it there. These actions appear when the selected OPX Connect executable advertises `delete` and `rename` support.

All browsing and file transfers use independent direct SFTP sessions. A running OPX Connect manager and a connected persistent manager connection are optional; manager Connect/Disconnect controls are separate and are not prerequisites for file access. Unknown or changed host identities remain blocked by OPX Connect.

## Safety and current limitations

- The UI uses native open/save dialogs and narrow Tauri commands. There is no generic shell command, SSH key access, remote agent, web server, analytics, or cloud service.
- The initial application supports one-file downloads and non-recursive uploads. Multi-file uploads run sequentially. Remote files are never automatically overwritten by upload; rename/move checks that its destination does not exist, though SFTP v3 cannot make that check-and-rename atomic against another concurrent client.
- Delete is confirmed in the UI, removes only a single file/symlink or an empty directory, never recurses, and protects the remote root and account home. Rename/move uses OPX Connect's SFTP API; directory moves into themselves or descendants are rejected. Operations still obey remote account permissions.
- OPX Connect's current upload replacement behavior is not atomic and is intentionally not offered here. Failed/interrupted uploads can leave a partial remote file; OPX Files warns about this and does not automatically remove partial uploads.
- Transfers have an indeterminate activity indicator because the OPX Connect API has no progress events. There is no cancellation or transfer resume. Closing during a transfer requests confirmation; an interrupted remote partial upload may remain.
- Text preview is read-only, UTF-8 only and limited to 1 MiB by OPX Connect. Binary, unsupported-extension, oversized and non-UTF-8 files should be downloaded.
- JSON filename/path representation requires UTF-8, as defined by OPX Connect API v1. The remote account's SFTP-visible filesystem is accessed as-is, not sandboxed by OPX Files.
- The app stores no server registry, keys, host trust, credentials, or passwords. It does not copy or modify OPX Connect configuration.

## Integration contract

The Rust backend validates the selected executable and its version-1 file capabilities. Every operation uses an explicit fixed argument list and validates OPX Connect's response envelope (`schema_version: 1`, command, `ok`, data/error). JSON stdout is capped to 24 MiB, diagnostics are capped to 64 KiB, and process work runs off the frontend thread. The Vue UI receives typed server, manager, directory-entry and transfer data only.

Manager state shown in the sidebar is a snapshot, not a live polling feed. It never implies that direct SFTP availability is equivalent to the persistent manager connection state.
