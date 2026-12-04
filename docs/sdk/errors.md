# SDK errors

Rust operations return `Result<T, opx_connect_sdk::OpxError>`; TypeScript throws `OpxError` with `code`, `message` and optional sanitized `details`. Error codes from OPX Connect's version-1 JSON envelope are preserved. Do not parse human-readable stderr for program logic. The SDK does not include authentication prompts, host-key approval, passwords or private-key access.

Common SDK-side codes include:

| Code | Meaning |
|---|---|
| `OPX_CONNECT_NOT_INSTALLED` | Automatic discovery found no installed binary. |
| `OPX_CONNECT_CANNOT_RUN` | The selected executable could not start or validate. |
| `OPX_CONNECT_INCOMPATIBLE` | Versioned response/capability schema is unsupported. |
| `OPX_INVALID_RESPONSE` | Response JSON or required fields are invalid. |
| `OPX_CONNECT_TIMEOUT` | A bounded validation or CLI operation timed out. |
| `OPX_RESPONSE_TOO_LARGE` | Captured JSON exceeded the 24 MiB bound. |
| `OPX_UNSUPPORTED_OPERATION` | The selected transport does not expose the operation. |
| `OPX_UNSUPPORTED_CAPABILITY` | The installed engine or native adapter does not advertise a required v0.2 capability. |
| `TRANSFER_CANCELLED` | A cooperative transfer cancellation was observed; staged output is discarded/cleaned where the connection remains available. |
| `TRANSFER_VERIFICATION_FAILED` | Staged bytes did not match the streaming SHA-256 digest; finalization was refused. |
| `TRANSFER_OVERWRITE_UNSUPPORTED` | Verified v2 transfers never replace an existing destination. |
| `APP_STORAGE_SYMLINK_REJECTED` / `APP_STORAGE_PATH_OUTSIDE_ROOT` | A scoped path contained an observed symlink or resolved outside the bound root. |
| `APP_STORAGE_ROOT_INVALID` / `APP_STORAGE_TYPE_UNSUPPORTED` | The bound root could not be canonically or unambiguously verified. |
| `APP_STORAGE_APPROVAL_REQUIRED` | A new binding was requested without an explicitly approved root. |
| `APP_STORAGE_PATH_INVALID` | Relative application path was absolute, ambiguous or traversing. |
| `APP_STORAGE_JSON_TOO_LARGE` / `APP_STORAGE_JSON_INVALID` | Application JSON exceeded 1 MiB or could not be parsed. |
| `APP_STORAGE_SAFE_REPLACE_UNAVAILABLE` | No safe staged mutable JSON replacement exists; nothing was overwritten. |
| `SYNC_PLAN_CHANGED` | The reviewed synchronization plan no longer matches. Review again. |

Examples of preserved CLI codes include `SERVER_NOT_FOUND`, `SERVER_AMBIGUOUS`, `HOST_KEY_UNTRUSTED`, `HOST_KEY_CHANGED`, `AUTHENTICATION_FAILED`, `REMOTE_PERMISSION_DENIED`, `REMOTE_FILE_ALREADY_EXISTS`, `REMOTE_FILE_NOT_FOUND`, `FILE_TOO_LARGE_FOR_JSON`, `FILE_NOT_UTF8`, `SYNC_CONFLICT`, `SYNC_MANAGER_PAUSED`, and manager-unavailable errors. Exact CLI error families are described in [CLI contract](../opx-connect/cli-contract.md), [file API](../opx-connect/file-access-interface.md), and [synchronization](../opx-connect/synchronization.md).
