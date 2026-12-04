export interface OpxErrorShape { code: string; message: string }
export type EntryType = "file" | "directory" | "symlink" | "other" | "unknown";
export interface ServerProfile { id: string; name: string; [field: string]: unknown }
export interface RemoteEntry { name: string; path: string; type: EntryType; size_bytes: number | null; modified_at: string | null }
export interface DirectoryListing { server_id: string; path: string; connection_mode: string; entries: RemoteEntry[] }
export interface Capabilities {
  protocol_version?: number;
  file_access?: { available: boolean; protocol?: string; api_version: number | null; operations: string[]; managed_reuse?: boolean; transfer_api_version?: number; storage_scope_version?: number; transfer_progress?: boolean };
  synchronization?: { available: boolean; api_version: number; directions?: string[]; [field: string]: unknown };
  persistent_connection?: boolean;
  connection_reuse?: boolean;
  [field: string]: unknown;
}
export interface OpxInfo { available: boolean; path: string | null; version: string | null; file_api_available: boolean; file_api_version: number | null; file_operations: string[]; message: string | null }
export interface TransferProgress { bytes_transferred: number; total_bytes: number | null }
export interface TransferResult { server_id: string; local_path: string; remote_path: string; bytes_transferred: number; sha256: string; verified: true; duration_ms: number; connection_mode: string }
export interface TransferOptions { signal?: AbortSignal; onProgress?: (progress: TransferProgress) => void }
export interface NewSyncProfile { serverId: string; name: string; localPath: string; remotePath: string; direction?: "bidirectional" | "local_to_remote" | "remote_to_local" }
export interface StorageBinding { appId: string; serverId: string; remoteRoot: string; createdAt: number; schemaVersion: 1 }
export interface ManagedStorageCapabilities { protocol_version: number; available: boolean; operations: string[]; storage_classes: string[]; authorization_boundary?: string; maximum_concurrent_transfers?: number; maximum_object_bytes?: number | null }
export interface ManagedStorageObject { id: string; name: string; size_bytes: number; sha256: string; available: boolean; lifecycle_state?: string }
export interface ManagedStoragePage { objects: ManagedStorageObject[]; next_after: string | null; limit: number }
export interface ManagedUploadResult { transfer_id: string; object_id: string; name: string; size_bytes: number; sha256: string; state: string }

export type OpxOperation =
  | { kind: "system.info" }
  | { kind: "servers.list" }
  | { kind: "servers.get"; serverId: string }
  | { kind: "manager.status" }
  | { kind: "connection.connect" | "connection.disconnect" | "connection.reconnect" | "connection.testFresh"; serverId: string }
  | { kind: "files.list" | "files.stat" | "files.readText" | "files.mkdir"; serverId: string; path: string; storageRoot?: string }
  | { kind: "files.delete"; serverId: string; path: string; storageRoot: string }
  | { kind: "files.upload"; serverId: string; localPath: string; remotePath: string; overwrite?: boolean; storageRoot?: string }
  | { kind: "files.uploadVerified"; serverId: string; localPath: string; remotePath: string; storageRoot?: string; options?: TransferOptions }
  | { kind: "files.createText"; serverId: string; remotePath: string; content: string; storageRoot?: string; options?: TransferOptions }
  | { kind: "files.download"; serverId: string; remotePath: string; localPath: string; overwrite?: boolean; storageRoot?: string }
  | { kind: "files.downloadVerified"; serverId: string; remotePath: string; localPath: string; storageRoot?: string; options?: TransferOptions }
  | { kind: "sync.list" }
  | { kind: "sync.add"; profile: NewSyncProfile }
  | { kind: "sync.plan" | "sync.status" | "sync.run" | "sync.pause" | "sync.resume" | "sync.remove"; profileId: string }
  | { kind: "sync.initialize"; profileId: string; planToken: string; enable: boolean }
  | { kind: "storage.readBindings" }
  | { kind: "storage.writeBindings"; bindings: StorageBinding[] }
  | { kind: "storage.managedCapabilities"; serverId: string }
  | { kind: "storage.openManaged"; serverId: string; appId: string; storageClass: string }
  | { kind: "storage.managedList"; serverId: string; appId: string; afterName?: string; limit?: number }
  | { kind: "storage.managedStat"; serverId: string; appId: string; name: string }
  | { kind: "storage.managedUpload"; serverId: string; appId: string; name: string; localPath: string; storageClass: string; expectedSha256?: string; options?: TransferOptions }
  | { kind: "storage.managedDownload"; serverId: string; appId: string; name: string; localPath: string; options?: TransferOptions }
  | { kind: "storage.managedDelete"; serverId: string; appId: string; name: string }
  | { kind: "storage.managedTransferStatus"; serverId: string; appId: string; transferId: string }
  | { kind: "storage.managedDiagnostics"; serverId: string };

export interface OpxTransport { request<T>(operation: OpxOperation): Promise<T> }
