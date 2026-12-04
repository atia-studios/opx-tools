import { OpxError } from "./errors.js";
import type { Capabilities, DirectoryListing, ManagedStorageCapabilities, ManagedStorageObject, ManagedStoragePage, ManagedUploadResult, NewSyncProfile, OpxInfo, OpxOperation, OpxTransport, ServerProfile, StorageBinding, TransferOptions, TransferResult } from "./types.js";

export interface OpxConnectOptions { executablePath?: string; transport?: OpxTransport }
export interface SystemInformation { version: string; capabilities: Capabilities }

export class OPXConnect {
  private constructor(private readonly transport: OpxTransport) {}
  static async create(options: OpxConnectOptions = {}): Promise<OPXConnect> {
    if (options.transport) return new OPXConnect(options.transport);
    if (typeof process === "undefined" || !process.versions?.node) throw new OpxError("OPX_UNSUPPORTED_ENVIRONMENT", "Browser code cannot execute OPX Connect. Use Node.js or a narrow native Tauri transport.");
    const { NodeOpxTransport } = await import("./adapters/node.js");
    return new OPXConnect(await NodeOpxTransport.discover(options.executablePath));
  }
  static fromTransport(transport: OpxTransport): OPXConnect { return new OPXConnect(transport); }
  get system() { return new SystemApi(this.transport); }
  get servers() { return new ServersApi(this.transport); }
  get sync() { return new SyncApi(this.transport); }
  get storage() { return new StorageApi(this.transport); }
  server(serverId: string): ServerApi {
    if (!isUuid(serverId)) throw new OpxError("SERVER_ID_INVALID", "Select a registered server using its UUID.");
    return new ServerApi(this.transport, serverId);
  }
}

class SystemApi {
  constructor(private readonly transport: OpxTransport) {}
  async info(): Promise<SystemInformation> {
    const result = await this.transport.request<SystemInformation | OpxInfo>({ kind: "system.info" });
    let info: SystemInformation;
    if ("capabilities" in result) info = result;
    else {
      if (!result.available || !result.version) throw new OpxError("OPX_CONNECT_NOT_INSTALLED", result.message ?? "OPX Connect is unavailable in the native backend.");
      const capabilities = {
        file_access: { available: result.file_api_available, api_version: result.file_api_version, operations: result.file_operations },
      };
      info = { version: result.version, capabilities };
    }
    const files = info.capabilities.file_access;
    const requiredFiles = ["list", "stat", "read", "upload", "download", "mkdir"];
    if (files?.available && (files.api_version !== 1 || requiredFiles.some((operation) => !files.operations.includes(operation)))) throw new OpxError("OPX_CONNECT_INCOMPATIBLE", "OPX Connect does not expose the required file API v1 operations.");
    const sync = info.capabilities.synchronization;
    if (sync?.available && sync.api_version !== 1) throw new OpxError("OPX_CONNECT_INCOMPATIBLE", "This SDK supports synchronization API version 1 only.");
    return info;
  }
  async version(): Promise<string> { return (await this.info()).version; }
  async capabilities(): Promise<Capabilities> { return (await this.info()).capabilities; }
  async managerStatus(): Promise<unknown> { return this.transport.request({ kind: "manager.status" }); }
}
class ServersApi {
  constructor(private readonly transport: OpxTransport) {}
  async list(): Promise<ServerProfile[]> {
    const response = await this.transport.request<ServerProfile[] | { servers: ServerProfile[] }>({ kind: "servers.list" });
    return Array.isArray(response) ? response : response.servers;
  }
  async get(serverId: string): Promise<unknown> {
    if (!isUuid(serverId)) throw new OpxError("SERVER_ID_INVALID", "Use a registered server UUID.");
    return this.transport.request({ kind: "servers.get", serverId });
  }
}
class ServerApi {
  readonly connection: ConnectionApi;
  readonly files: FilesApi;
  constructor(transport: OpxTransport, readonly id: string) {
    this.connection = new ConnectionApi(transport, id);
    this.files = new FilesApi(transport, id);
  }
}
class ConnectionApi {
  constructor(private readonly transport: OpxTransport, private readonly serverId: string) {}
  async status(): Promise<unknown> { return this.transport.request({ kind: "manager.status" }); }
  async connect(): Promise<unknown> { return this.transport.request({ kind: "connection.connect", serverId: this.serverId }); }
  async disconnect(): Promise<unknown> { return this.transport.request({ kind: "connection.disconnect", serverId: this.serverId }); }
  async reconnect(): Promise<unknown> { return this.transport.request({ kind: "connection.reconnect", serverId: this.serverId }); }
  async testFreshAuthentication(): Promise<unknown> { return this.transport.request({ kind: "connection.testFresh", serverId: this.serverId }); }
}
class FilesApi {
  constructor(private readonly transport: OpxTransport, private readonly serverId: string) {}
  async list(path = "."): Promise<DirectoryListing> { return this.transport.request({ kind: "files.list", serverId: this.serverId, path }); }
  async stat(path: string): Promise<unknown> { return this.transport.request({ kind: "files.stat", serverId: this.serverId, path }); }
  async readText(path: string): Promise<unknown> { return this.transport.request({ kind: "files.readText", serverId: this.serverId, path }); }
  async upload(localPath: string, remotePath: string, options: { overwrite?: boolean } = {}): Promise<unknown> { return this.transport.request({ kind: "files.upload", serverId: this.serverId, localPath, remotePath, overwrite: options.overwrite }); }
  async download(remotePath: string, localPath: string, options: { overwrite?: boolean } = {}): Promise<unknown> { return this.transport.request({ kind: "files.download", serverId: this.serverId, remotePath, localPath, overwrite: options.overwrite }); }
  async uploadVerified(localPath: string, remotePath: string, options: TransferOptions = {}): Promise<TransferResult> {
    await requireCapability(this.transport, "verified_upload");
    return this.transport.request({ kind: "files.uploadVerified", serverId: this.serverId, localPath, remotePath, options });
  }
  async downloadVerified(remotePath: string, localPath: string, options: TransferOptions = {}): Promise<TransferResult> {
    await requireCapability(this.transport, "verified_download");
    return this.transport.request({ kind: "files.downloadVerified", serverId: this.serverId, remotePath, localPath, options });
  }
  async mkdir(path: string): Promise<unknown> { return this.transport.request({ kind: "files.mkdir", serverId: this.serverId, path }); }
}
class SyncApi {
  constructor(private readonly transport: OpxTransport) {}
  async list(): Promise<unknown> { return this.transport.request({ kind: "sync.list" }); }
  async create(profile: NewSyncProfile): Promise<unknown> {
    if (!isUuid(profile.serverId)) throw new OpxError("SERVER_ID_INVALID", "Select a registered server using its UUID.");
    return this.transport.request({ kind: "sync.add", profile });
  }
  async plan(profileId: string): Promise<{ id: string; plan_token: string; plan: unknown }> { return this.transport.request({ kind: "sync.plan", profileId }); }
  async approve(profileId: string, reviewedPlanToken: string, enable: boolean): Promise<unknown> { return this.transport.request({ kind: "sync.initialize", profileId, planToken: reviewedPlanToken, enable }); }
  async status(profileId: string): Promise<unknown> { return this.transport.request({ kind: "sync.status", profileId }); }
  async run(profileId: string): Promise<unknown> { return this.transport.request({ kind: "sync.run", profileId }); }
  async pause(profileId: string): Promise<unknown> { return this.transport.request({ kind: "sync.pause", profileId }); }
  async resume(profileId: string): Promise<unknown> { return this.transport.request({ kind: "sync.resume", profileId }); }
  async remove(profileId: string): Promise<unknown> { return this.transport.request({ kind: "sync.remove", profileId }); }
}
class StorageApi {
  constructor(private readonly transport: OpxTransport) {}
  async open(options: { appId: string; serverId: string; approvedRemoteRoot?: string }): Promise<AppStorage> {
    validateAppId(options.appId);
    if (!isUuid(options.serverId)) throw new OpxError("SERVER_ID_INVALID", "Select a registered server using its UUID.");
    const registered = await new ServersApi(this.transport).list();
    if (!registered.some((server) => server.id === options.serverId)) throw new OpxError("SERVER_NOT_FOUND", "The selected server is not currently registered in OPX Connect.");
    const bindings = await this.transport.request<StorageBinding[]>({ kind: "storage.readBindings" });
    let binding = bindings.find((item) => item.appId === options.appId);
    if (binding) {
      if (binding.serverId !== options.serverId) throw new OpxError("APP_STORAGE_BINDING_SERVER_MISMATCH", "This application is already bound to a different server; review the existing binding before changing it.");
      if (options.approvedRemoteRoot !== undefined && options.approvedRemoteRoot !== binding.remoteRoot) throw new OpxError("APP_STORAGE_BINDING_ROOT_MISMATCH", "This application already has a different approved remote storage root.");
    } else {
      if (!options.approvedRemoteRoot) throw new OpxError("APP_STORAGE_APPROVAL_REQUIRED", "Select and approve a remote OPX storage root before creating this application's binding.");
      if (!validStorageRoot(options.approvedRemoteRoot)) throw new OpxError("APP_STORAGE_ROOT_INVALID", "The approved remote storage root is invalid or ambiguous.");
      binding = { appId: options.appId, serverId: options.serverId, remoteRoot: options.approvedRemoteRoot, createdAt: Math.floor(Date.now() / 1000), schemaVersion: 1 };
      await this.transport.request<void>({ kind: "storage.writeBindings", bindings: [...bindings, binding] });
    }
    return new AppStorage(this.transport, binding);
  }
  async managedCapabilities(serverId: string): Promise<ManagedStorageCapabilities> {
    if (!isUuid(serverId)) throw new OpxError("SERVER_ID_INVALID", "Select a registered server using its UUID.");
    return this.transport.request({ kind: "storage.managedCapabilities", serverId });
  }
  async openManaged(options: { appId: string; serverId: string; storageClass?: string }): Promise<ManagedAppStorage> {
    validateAppId(options.appId);
    if (!isUuid(options.serverId)) throw new OpxError("SERVER_ID_INVALID", "Select a registered server using its UUID.");
    const registered = await new ServersApi(this.transport).list();
    if (!registered.some((server) => server.id === options.serverId)) throw new OpxError("SERVER_NOT_FOUND", "The selected server is not currently registered in OPX Connect.");
    const capabilities = await this.managedCapabilities(options.serverId);
    if (!capabilities.available || capabilities.protocol_version !== 1) throw new OpxError("OPX_MANAGED_STORAGE_UNSUPPORTED", "The selected server does not offer a compatible OPX managed-storage service.");
    const storageClass = options.storageClass ?? "default";
    if (!capabilities.storage_classes.includes(storageClass)) throw new OpxError("OPX_STORAGE_CLASS_UNAVAILABLE", "The requested storage class is not currently available on this server.");
    const binding = await this.transport.request<{ app_id: string; namespace_id: string; storage_class: string }>({ kind: "storage.openManaged", serverId: options.serverId, appId: options.appId, storageClass });
    return new ManagedAppStorage(this.transport, options.serverId, options.appId, binding.storage_class, binding.namespace_id);
  }
}
export class ManagedAppStorage {
  constructor(private readonly transport: OpxTransport, readonly serverId: string, readonly appId: string, readonly storageClass: string, readonly namespaceId: string) {}
  list(options: { afterName?: string; limit?: number } = {}): Promise<ManagedStoragePage> { return this.transport.request({ kind: "storage.managedList", serverId: this.serverId, appId: this.appId, ...options }); }
  stat(name: string): Promise<ManagedStorageObject> { return this.transport.request({ kind: "storage.managedStat", serverId: this.serverId, appId: this.appId, name }); }
  upload(localPath: string, name: string, options: { expectedSha256?: string; onProgress?: (progress: { bytes_transferred: number; total_bytes: number | null }) => void; signal?: AbortSignal } = {}): Promise<ManagedUploadResult> {
    return this.transport.request({ kind: "storage.managedUpload", serverId: this.serverId, appId: this.appId, name, localPath, storageClass: this.storageClass, ...options });
  }
  download(name: string, localPath: string, options: { onProgress?: (progress: { bytes_transferred: number; total_bytes: number | null }) => void; signal?: AbortSignal } = {}): Promise<ManagedStorageObject> {
    return this.transport.request({ kind: "storage.managedDownload", serverId: this.serverId, appId: this.appId, name, localPath, ...options });
  }
  delete(name: string): Promise<unknown> { return this.transport.request({ kind: "storage.managedDelete", serverId: this.serverId, appId: this.appId, name }); }
  transferStatus(transferId: string): Promise<unknown> { return this.transport.request({ kind: "storage.managedTransferStatus", serverId: this.serverId, appId: this.appId, transferId }); }
  diagnostics(): Promise<unknown> { return this.transport.request({ kind: "storage.managedDiagnostics", serverId: this.serverId }); }
}
export class AppStorage {
  constructor(private readonly transport: OpxTransport, readonly binding: StorageBinding) {}
  private path(relativePath: string): string {
    validateRelativePath(relativePath);
    return relativePath === "." ? this.binding.remoteRoot : `${this.binding.remoteRoot.replace(/\/$/, "")}/${relativePath}`;
  }
  async list(path = "."): Promise<DirectoryListing> { return this.transport.request({ kind: "files.list", serverId: this.binding.serverId, path: this.path(path) }); }
  async mkdir(path: string): Promise<unknown> { return this.transport.request({ kind: "files.mkdir", serverId: this.binding.serverId, path: this.path(path) }); }
  async upload(localPath: string, relativePath: string): Promise<unknown> { return this.transport.request({ kind: "files.upload", serverId: this.binding.serverId, localPath, remotePath: this.path(relativePath) }); }
  async download(relativePath: string, localPath: string): Promise<unknown> { return this.transport.request({ kind: "files.download", serverId: this.binding.serverId, remotePath: this.path(relativePath), localPath }); }
  async listScoped(path = "."): Promise<DirectoryListing> {
    await requireCapability(this.transport, "storage_scope_version");
    validateRelativePath(path);
    return this.transport.request({ kind: "files.list", serverId: this.binding.serverId, path, storageRoot: this.binding.remoteRoot });
  }
  async mkdirScoped(path: string): Promise<unknown> {
    await requireCapability(this.transport, "storage_scope_version");
    validateRelativePath(path);
    return this.transport.request({ kind: "files.mkdir", serverId: this.binding.serverId, path, storageRoot: this.binding.remoteRoot });
  }
  async uploadVerified(localPath: string, relativePath: string, options: TransferOptions = {}): Promise<TransferResult> {
    validateRelativePath(relativePath);
    await requireCapability(this.transport, "storage_scope_version");
    await requireCapability(this.transport, "verified_upload");
    return this.transport.request({ kind: "files.uploadVerified", serverId: this.binding.serverId, localPath, remotePath: relativePath, storageRoot: this.binding.remoteRoot, options });
  }
  async downloadVerified(relativePath: string, localPath: string, options: TransferOptions = {}): Promise<TransferResult> {
    validateRelativePath(relativePath);
    await requireCapability(this.transport, "storage_scope_version");
    await requireCapability(this.transport, "verified_download");
    return this.transport.request({ kind: "files.downloadVerified", serverId: this.binding.serverId, remotePath: relativePath, localPath, storageRoot: this.binding.remoteRoot, options });
  }
  async delete(relativePath: string): Promise<unknown> {
    await requireCapability(this.transport, "storage_scoped_delete");
    validateRelativePath(relativePath);
    return this.transport.request({ kind: "files.delete", serverId: this.binding.serverId, path: relativePath, storageRoot: this.binding.remoteRoot });
  }
  async readJsonScoped<T>(relativePath: string): Promise<T> {
    await requireCapability(this.transport, "storage_scope_version");
    validateRelativePath(relativePath);
    const result = await this.transport.request<{ content: string }>({ kind: "files.readText", serverId: this.binding.serverId, path: relativePath, storageRoot: this.binding.remoteRoot });
    if (new TextEncoder().encode(result.content).byteLength > 1024 * 1024) throw new OpxError("APP_STORAGE_JSON_TOO_LARGE", "Application JSON records are limited to 1 MiB.");
    try { return JSON.parse(result.content) as T; } catch { throw new OpxError("APP_STORAGE_JSON_INVALID", "The remote application record is not valid JSON."); }
  }
  async writeJsonVerified<T>(relativePath: string, value: T, options: TransferOptions = {}): Promise<TransferResult> {
    await requireCapability(this.transport, "storage_scope_version");
    await requireCapability(this.transport, "verified_upload");
    validateRelativePath(relativePath);
    const content = JSON.stringify(value);
    if (content === undefined) throw new OpxError("APP_STORAGE_JSON_INVALID", "The value cannot be serialized as JSON.");
    if (new TextEncoder().encode(content).byteLength > 1024 * 1024) throw new OpxError("APP_STORAGE_JSON_TOO_LARGE", "Application JSON records are limited to 1 MiB.");
    return this.transport.request({ kind: "files.createText", serverId: this.binding.serverId, remotePath: relativePath, content, storageRoot: this.binding.remoteRoot, options });
  }
  async readJson<T>(relativePath: string): Promise<T> {
    const result = await this.transport.request<{ content: string }>({ kind: "files.readText", serverId: this.binding.serverId, path: this.path(relativePath) });
    if (new TextEncoder().encode(result.content).byteLength > 1024 * 1024) throw new OpxError("APP_STORAGE_JSON_TOO_LARGE", "Application JSON records are limited to 1 MiB.");
    try { return JSON.parse(result.content) as T; } catch { throw new OpxError("APP_STORAGE_JSON_INVALID", "The remote application record is not valid JSON."); }
  }
  async writeJson<T>(relativePath: string, value: T): Promise<unknown> {
    const encoded = JSON.stringify(value);
    if (encoded === undefined) throw new OpxError("APP_STORAGE_JSON_INVALID", "The value cannot be serialized as JSON.");
    if (new TextEncoder().encode(encoded).byteLength > 1024 * 1024) throw new OpxError("APP_STORAGE_JSON_TOO_LARGE", "Application JSON records are limited to 1 MiB.");
    return this.transport.request({ kind: "files.createText", serverId: this.binding.serverId, remotePath: this.path(relativePath), content: encoded });
  }
  async replaceJson<T>(_relativePath: string, _value: T): Promise<never> { throw new OpxError("APP_STORAGE_SAFE_REPLACE_UNAVAILABLE", "Safe staged remote replacement is not available; the existing record was not overwritten."); }
}
async function requireCapability(transport: OpxTransport, capability: string): Promise<void> {
  const result = await transport.request<SystemInformation | OpxInfo>({ kind: "system.info" });
  const capabilities: Capabilities = "capabilities" in result ? result.capabilities : {
    file_access: { available: result.file_api_available, api_version: result.file_api_version, operations: result.file_operations },
  };
  const files = capabilities.file_access;
  const supported = capability === "storage_scope_version"
    ? files?.available === true && files.storage_scope_version === 1
    : files?.available === true && files.transfer_api_version === 2
      && files.transfer_progress === true && files.operations.includes(capability);
  if (!supported) throw new OpxError("OPX_UNSUPPORTED_CAPABILITY", `The installed OPX Connect engine does not support required file capability ${capability}.`);
}
function validStorageRoot(path: string): boolean {
  if (!path || path.includes("\0") || path.includes("\\") || /^[a-z]:/i.test(path)) return false;
  if (path === "." || path === "/") return true;
  const relative = path.startsWith("/") ? path.slice(1) : path;
  return !relative.endsWith("/") && relative.split("/").every((part) => part !== "" && part !== "." && part !== "..");
}
function validateAppId(id: string): void {
  if (id.length > 255 || id.split(".").length < 2 || id.split(".").some((part) => !/^[a-z0-9_-]+$/.test(part))) throw new OpxError("APP_STORAGE_APP_ID_INVALID", "Application identifiers must be reverse-domain-style lowercase ASCII identifiers.");
}
function validateRelativePath(path: string): void {
  if (!path || path.startsWith("/") || /^[a-z]:/i.test(path) || path.includes("\\") || path.includes("\0") || (path !== "." && path.split("/").some((part) => !part || part === "." || part === ".."))) throw new OpxError("APP_STORAGE_PATH_INVALID", "Application-storage paths must be unambiguous relative POSIX paths without traversal.");
}
function isUuid(value: string): boolean { return /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(value); }
