export interface OpxInfo {
  available: boolean;
  path: string | null;
  version: string | null;
  file_api_available: boolean;
  file_api_version: number | null;
  file_operations: string[];
  message: string | null;
}

export interface ServerProfile {
  id: string;
  name: string;
}

export type EntryType = "file" | "directory" | "symlink" | "other" | "unknown";

export interface RemoteEntry {
  name: string;
  path: string;
  type: EntryType;
  size_bytes: number | null;
  modified_at: string | null;
}

export interface DirectoryListing {
  server_id: string;
  path: string;
  connection_mode: "direct" | string;
  entries: RemoteEntry[];
}

export interface ManagerStatus {
  available: boolean;
  state: string;
  paused: boolean;
  servers: Array<{ id: string; state: string }>;
}

export interface RemoteStat {
  server_id: string;
  path: string;
  type: EntryType;
  size_bytes: number | null;
  modified_at: string | null;
  permissions: string | null;
  connection_mode: string;
}

export interface TransferResult {
  server_id: string;
  local_path: string;
  remote_path: string;
  bytes_transferred: number;
  duration_ms: number;
  connection_mode: string;
}

export interface OpxFailure {
  code: string;
  message: string;
}
