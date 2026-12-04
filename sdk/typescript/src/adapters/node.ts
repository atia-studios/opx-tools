import { execFile as execFileCallback, spawn } from "node:child_process";
import { chmod, lstat, mkdir, open, readFile, realpath, rename, rm, rmdir, stat, unlink, writeFile } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import { homedir, tmpdir } from "node:os";
import { delimiter, isAbsolute, join, resolve, sep } from "node:path";
import { promisify } from "node:util";
import { OpxError } from "../errors.js";
import type { Capabilities, OpxOperation, OpxTransport, StorageBinding } from "../types.js";

const execFile = promisify(execFileCallback);
const OUTPUT_LIMIT = 24 * 1024 * 1024;
const SAFE_PATHS = [join(homedir(), ".opx", "bin", "opx-connect"), "/opt/homebrew/bin/opx-connect", "/usr/local/bin/opx-connect"];

export class NodeOpxTransport implements OpxTransport {
  private constructor(readonly executablePath: string) {}

  static async discover(explicitPath?: string): Promise<NodeOpxTransport> {
    if (explicitPath && !isAbsolute(explicitPath)) throw new OpxError("OPX_CONNECT_INVALID_PATH", "An explicit OPX Connect path must be absolute.");
    const candidates = explicitPath ? [explicitPath] : [...SAFE_PATHS, ...(process.env.PATH ?? "").split(delimiter).filter(Boolean).map((dir) => join(dir, "opx-connect"))];
    let lastError: unknown;
    for (const candidate of candidates) {
      try {
        const path = await realpath(resolve(candidate));
        const metadata = await stat(path);
        if (!metadata.isFile()) throw new OpxError("OPX_CONNECT_INVALID", "The selected OPX Connect path is not a regular executable file.");
        if (!explicitPath && !await safeExecutable(path, metadata.mode, metadata.uid)) continue;
        const output = await execFile(path, ["--version"], { encoding: "utf8", timeout: 5000, maxBuffer: 64 * 1024 });
        if (!output.stdout.trim().startsWith("opx-connect ")) throw new OpxError("OPX_CONNECT_INVALID", "The selected executable did not identify itself as OPX Connect.");
        const transport = new NodeOpxTransport(path);
        await transport.request<unknown>({ kind: "system.info" });
        return transport;
      } catch (error) {
        lastError = error;
        if (explicitPath) throw error instanceof OpxError ? error : new OpxError("OPX_CONNECT_CANNOT_RUN", "The selected OPX Connect executable could not be validated.");
      }
    }
    if (lastError instanceof OpxError) throw lastError;
    throw new OpxError("OPX_CONNECT_NOT_INSTALLED", "OPX Connect was not found in a safe documented installation location or PATH entry.");
  }

  async request<T>(operation: OpxOperation): Promise<T> {
    if (operation.kind === "system.info") {
      const versionOutput = await execFile(this.executablePath, ["--version"], { encoding: "utf8", timeout: 5000, maxBuffer: 64 * 1024 });
      const capabilities = await this.json<Capabilities>("capabilities", ["capabilities", "--json"], 5000);
      const requiredFiles = ["list", "stat", "read", "upload", "download", "mkdir"];
      if (capabilities.file_access?.available && (capabilities.file_access.api_version !== 1 || requiredFiles.some((item) => !capabilities.file_access?.operations.includes(item)))) throw new OpxError("OPX_CONNECT_INCOMPATIBLE", "OPX Connect does not expose the required file API v1 operations.");
      if (capabilities.synchronization?.available && capabilities.synchronization.api_version !== 1) throw new OpxError("OPX_CONNECT_INCOMPATIBLE", "This SDK supports synchronization API version 1 only.");
      const version = versionOutput.stdout.trim().replace(/^opx-connect\s+/, "");
      return { version, capabilities } as T;
    }
    if (operation.kind === "files.uploadVerified" || operation.kind === "files.downloadVerified") {
      const info = await this.request<{ capabilities?: Capabilities }>({ kind: "system.info" });
      const files = info.capabilities?.file_access;
      const capability = operation.kind === "files.uploadVerified" ? "verified_upload" : "verified_download";
      if (!files?.available || files.transfer_api_version !== 2 || files.transfer_progress !== true || !files.operations.includes(capability)) {
        throw new OpxError("OPX_UNSUPPORTED_CAPABILITY", `The installed OPX Connect engine does not support required file capability ${capability}.`);
      }
      if (operation.storageRoot !== undefined && files.storage_scope_version !== 1) {
        throw new OpxError("OPX_UNSUPPORTED_CAPABILITY", "The installed OPX Connect engine does not support enforced storage-root-scoped file operations.");
      }
      const args = operation.kind === "files.uploadVerified"
        ? ["files", "upload", operation.serverId, operation.localPath, operation.remotePath]
        : ["files", "download", operation.serverId, operation.remotePath, operation.localPath];
      args.push("--staged", "--progress", "--json");
      if (operation.storageRoot !== undefined) args.push("--storage-root", operation.storageRoot);
      return this.transfer<T>(args, operation.kind === "files.uploadVerified" ? "files upload" : "files download", operation.options);
    }
    if (operation.kind === "files.delete") {
      const info = await this.request<{ capabilities?: Capabilities }>({ kind: "system.info" });
      const files = info.capabilities?.file_access;
      if (!files?.available || files.storage_scope_version !== 1 || !files.operations.includes("storage_scoped_delete")) {
        throw new OpxError("OPX_UNSUPPORTED_CAPABILITY", "The installed OPX Connect engine does not support storage-scoped deletion.");
      }
    }
    if (operation.kind === "manager.status") {
      try { return await this.json<T>("status", ["daemon", "status", "--json"]); }
      catch (error) {
        if (error instanceof OpxError && ["MANAGER_NOT_RUNNING", "IPC_CONNECTION_FAILED"].includes(error.code)) return { manager: { available: false, state: "stopped", paused: false }, servers: [] } as T;
        throw error;
      }
    }
    if (operation.kind === "storage.readBindings") return this.readBindings() as Promise<T>;
    if (operation.kind === "storage.writeBindings") return this.writeBindings(operation.bindings) as Promise<T>;
    if (operation.kind === "storage.managedCapabilities") return this.json<T>("storage managed capabilities", ["managed-storage", "capabilities", operation.serverId, "--json"]);
    if (operation.kind === "storage.openManaged") return this.json<T>("storage managed open", ["managed-storage", "open", operation.serverId, operation.appId, "--storage-class", operation.storageClass, "--json"]);
    if (operation.kind === "storage.managedList") return this.json<T>("storage managed list", ["managed-storage", "list", operation.serverId, operation.appId, ...(operation.afterName ? ["--after-name", operation.afterName] : []), ...(operation.limit === undefined ? [] : ["--limit", String(operation.limit)]), "--json"]);
    if (operation.kind === "storage.managedStat") return this.json<T>("storage managed stat", ["managed-storage", "stat", operation.serverId, operation.appId, operation.name, "--json"]);
    if (operation.kind === "storage.managedDelete") return this.json<T>("storage managed delete", ["managed-storage", "delete", operation.serverId, operation.appId, operation.name, "--json"]);
    if (operation.kind === "storage.managedTransferStatus") return this.json<T>("storage managed transfer-status", ["managed-storage", "transfer-status", operation.serverId, operation.appId, operation.transferId, "--json"]);
    if (operation.kind === "storage.managedDiagnostics") return this.json<T>("storage managed diagnostics", ["managed-storage", "diagnostics", operation.serverId, "--json"]);
    if (operation.kind === "storage.managedUpload") {
      const args = ["managed-storage", "upload", operation.serverId, operation.appId, operation.name, operation.localPath, "--storage-class", operation.storageClass, "--progress", ...(operation.expectedSha256 ? ["--expected-sha256", operation.expectedSha256] : []), "--json"];
      return this.transfer<T>(args, "storage managed upload", operation.options);
    }
    if (operation.kind === "storage.managedDownload") {
      return this.transfer<T>(["managed-storage", "download", operation.serverId, operation.appId, operation.name, operation.localPath, "--progress", "--json"], "storage managed download", operation.options);
    }
    if (operation.kind === "files.createText") {
      const bytes = Buffer.from(operation.content, "utf8");
      if (bytes.byteLength > 1024 * 1024) throw new OpxError("APP_STORAGE_JSON_TOO_LARGE", "Application JSON records are limited to 1 MiB.");
      const localPath = join(tmpdir(), `opx-sdk-record-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}.json`);
      try {
        const file = await open(localPath, "wx", 0o600);
        try {
          await file.writeFile(bytes);
          await file.sync();
        } finally { await file.close(); }
        if (operation.storageRoot !== undefined) {
          const info = await this.request<{ capabilities?: Capabilities }>({ kind: "system.info" });
          const files = info.capabilities?.file_access;
          if (!files?.available || files.storage_scope_version !== 1 || files.transfer_api_version !== 2 || files.transfer_progress !== true || !files.operations.includes("verified_upload")) {
            throw new OpxError("OPX_UNSUPPORTED_CAPABILITY", "The installed OPX Connect engine does not support verified storage-root-scoped text creation.");
          }
          return await this.transfer<T>(["files", "upload", operation.serverId, localPath, operation.remotePath, "--staged", "--progress", "--storage-root", operation.storageRoot, "--json"], "files upload", operation.options);
        }
        return await this.json<T>("files upload", ["files", "upload", operation.serverId, localPath, operation.remotePath, "--json"]);
      } finally { await unlink(localPath).catch(() => undefined); }
    }
    if (operation.kind === "sync.initialize") {
      const plan = await this.request<{ plan_token: string }>({ kind: "sync.plan", profileId: operation.profileId });
      if (plan.plan_token !== operation.planToken) throw new OpxError("SYNC_PLAN_CHANGED", "The synchronization plan changed after review. Review it again before approval.");
      const args = ["sync", "initialize", operation.profileId, "--confirm", ...(operation.enable ? ["--enable"] : []), "--json"];
      return this.json<T>("sync initialize", args);
    }
    const command = commandFor(operation);
    return this.json<T>(command.expected, command.args);
  }

  private async transfer<T>(args: string[], expected: string, options: { signal?: AbortSignal; onProgress?: (progress: { bytes_transferred: number; total_bytes: number | null }) => void } = {}): Promise<T> {
    const directory = join(tmpdir(), `opx-sdk-transfer-${process.pid}-${randomUUID()}`);
    const cancelFile = join(directory, "cancel");
    await mkdir(directory, { mode: 0o700 });
    let markerWrite: Promise<void> | undefined;
    let markerError: unknown;
    const requestCancel = () => {
      markerWrite ??= writeFile(cancelFile, "cancel", { flag: "wx", mode: 0o600 }).catch((error: unknown) => { markerError = error; });
      return markerWrite;
    };
    const signal = options.signal;
    const onAbort = () => { void requestCancel(); };
    signal?.addEventListener("abort", onAbort, { once: true });
    if (signal?.aborted) await requestCancel();
    return new Promise<T>((resolvePromise, rejectPromise) => {
      const child = spawn(this.executablePath, [...args, "--cancel-file", cancelFile], { stdio: ["ignore", "pipe", "pipe"] });
      const stdout: Buffer[] = [];
      let stdoutBytes = 0;
      let stderrBytes = 0;
      let stderrBuffer = "";
      let overflow = false;
      let forceTimer: NodeJS.Timeout | undefined;
      const timeout = setTimeout(() => {
        void requestCancel().finally(() => { forceTimer = setTimeout(() => child.kill(), 2500); });
      }, 30 * 60 * 1000);
      child.stdout.on("data", (chunk: Buffer) => {
        stdoutBytes += chunk.byteLength;
        if (stdoutBytes > OUTPUT_LIMIT) {
          overflow = true;
          child.kill();
        } else stdout.push(chunk);
      });
      child.stderr.setEncoding("utf8");
      child.stderr.on("data", (chunk: string) => {
        stderrBytes += Buffer.byteLength(chunk);
        if (stderrBytes > OUTPUT_LIMIT) {
          overflow = true;
          child.kill();
          return;
        }
        stderrBuffer += chunk;
        let newline = stderrBuffer.indexOf("\n");
        while (newline >= 0) {
          const line = stderrBuffer.slice(0, newline).replace(/\r$/, "");
          stderrBuffer = stderrBuffer.slice(newline + 1);
          if (line.startsWith("OPX_PROGRESS ")) {
            try { options.onProgress?.(JSON.parse(line.slice("OPX_PROGRESS ".length)) as { bytes_transferred: number; total_bytes: number | null }); } catch { /* Progress observers cannot fail a transfer. */ }
          }
          newline = stderrBuffer.indexOf("\n");
        }
      });
      child.once("error", (error) => {
        clearTimeout(timeout);
        if (forceTimer) clearTimeout(forceTimer);
        signal?.removeEventListener("abort", onAbort);
        void rm(directory, { recursive: true, force: true });
        rejectPromise(new OpxError("OPX_CONNECT_CANNOT_RUN", error.message));
      });
      child.once("close", async (code) => {
        clearTimeout(timeout);
        if (forceTimer) clearTimeout(forceTimer);
        signal?.removeEventListener("abort", onAbort);
        await markerWrite;
        await rm(directory, { recursive: true, force: true });
        if (overflow) return rejectPromise(new OpxError("OPX_RESPONSE_TOO_LARGE", "OPX Connect returned more output than the SDK limit."));
        if (markerError) return rejectPromise(new OpxError("TRANSFER_CANCEL_CONTROL_INVALID", "Could not create the transfer cancellation marker."));
        let response: unknown;
        try { response = JSON.parse(Buffer.concat(stdout).toString("utf8")); }
        catch { return rejectPromise(new OpxError("OPX_INVALID_RESPONSE", "OPX Connect returned invalid transfer JSON.")); }
        if (!response || typeof response !== "object") return rejectPromise(new OpxError("OPX_INVALID_RESPONSE", "OPX Connect returned an invalid transfer response."));
        const envelope = response as { schema_version?: number; command?: string; ok?: boolean; data?: T; error?: { code?: string; message?: string; details?: unknown } };
        if (envelope.schema_version !== 1 || envelope.command !== expected || typeof envelope.ok !== "boolean") return rejectPromise(new OpxError("OPX_CONNECT_INCOMPATIBLE", "OPX Connect returned an unsupported CLI response schema."));
        if (!envelope.ok || code !== 0) return rejectPromise(new OpxError(envelope.error?.code ?? "OPX_OPERATION_FAILED", envelope.error?.message ?? "OPX Connect transfer failed.", envelope.error?.details));
        if (envelope.data === undefined) return rejectPromise(new OpxError("OPX_INVALID_RESPONSE", "OPX Connect omitted transfer data."));
        resolvePromise(envelope.data);
      });
    });
  }

  private async json<T>(expected: string, args: string[], timeout = 120_000): Promise<T> {
    const { stdout } = await this.run(args, timeout);
    let response: unknown;
    try { response = JSON.parse(stdout); } catch { throw new OpxError("OPX_INVALID_RESPONSE", "OPX Connect returned invalid JSON."); }
    if (!response || typeof response !== "object") throw new OpxError("OPX_INVALID_RESPONSE", "OPX Connect returned an invalid response envelope.");
    const envelope = response as { schema_version?: unknown; command?: unknown; ok?: unknown; data?: T; error?: { code?: string; message?: string; details?: unknown } };
    if (envelope.schema_version !== 1 || envelope.command !== expected || typeof envelope.ok !== "boolean") throw new OpxError("OPX_CONNECT_INCOMPATIBLE", "OPX Connect returned an unsupported CLI response schema.");
    if (!envelope.ok) throw new OpxError(envelope.error?.code ?? "OPX_OPERATION_FAILED", envelope.error?.message ?? "OPX Connect operation failed.", envelope.error?.details);
    if (envelope.data === undefined) throw new OpxError("OPX_INVALID_RESPONSE", "OPX Connect omitted response data.");
    return envelope.data;
  }
  private async run(args: string[], timeout = 120_000) {
    try { return await execFile(this.executablePath, args, { encoding: "utf8", timeout, maxBuffer: OUTPUT_LIMIT }); }
    catch (error) {
      const e = error as { code?: string; stdout?: string; stderr?: string; killed?: boolean };
      if (e.killed) throw new OpxError("OPX_CONNECT_TIMEOUT", "OPX Connect did not respond within the allowed time.");
      if (typeof e.stdout === "string") {
        try {
          const response = JSON.parse(e.stdout) as { schema_version?: number; error?: { code?: string; message?: string; details?: unknown } };
          if (response.schema_version === 1 && response.error) throw new OpxError(response.error.code ?? "OPX_OPERATION_FAILED", response.error.message ?? "OPX Connect operation failed.", response.error.details);
        } catch (parseError) { if (parseError instanceof OpxError) throw parseError; }
      }
      throw new OpxError("OPX_CONNECT_CANNOT_RUN", "OPX Connect could not be executed or returned invalid command output.");
    }
  }
  private async ensureStorageDirectories(create: boolean): Promise<boolean> {
    for (const directory of [join(homedir(), ".opx"), join(homedir(), ".opx", "config")]) {
      let metadata;
      try { metadata = await lstat(directory); }
      catch (error) {
        const code = (error as { code?: string }).code;
        if (code === "ENOENT" && !create) return false;
        if (code !== "ENOENT") throw new OpxError("APP_STORAGE_CONFIG_UNAVAILABLE", "Could not inspect the OPX application-storage directory.");
        await mkdir(directory, { mode: 0o700 }).catch(async () => { metadata = await lstat(directory); });
        if (!metadata) metadata = await lstat(directory);
      }
      if (!metadata.isDirectory() || metadata.isSymbolicLink()) throw new OpxError("APP_STORAGE_CONFIG_UNAVAILABLE", "The OPX application-storage directory is not a normal directory.");
      if (typeof process.getuid === "function" && metadata.uid !== process.getuid()) throw new OpxError("APP_STORAGE_CONFIG_UNAVAILABLE", "The OPX application-storage directory is not owned by the current user.");
      await chmod(directory, 0o700).catch(() => undefined);
    }
    return true;
  }
  private bindingPath(): string { return join(homedir(), ".opx", "config", "application-storage.json"); }
  private async readBindings(): Promise<StorageBinding[]> {
    try {
      if (!(await this.ensureStorageDirectories(false))) return [];
      const path = this.bindingPath();
      const metadata = await lstat(path);
      if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.size > 1024 * 1024) throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage configuration is not a bounded regular file.");
      if (typeof process.getuid === "function" && metadata.uid !== process.getuid()) throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage configuration is not owned by the current user.");
      await chmod(path, 0o600).catch(() => { throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Could not secure application storage configuration permissions."); });
      const envelope = JSON.parse(await readFile(path, "utf8")) as { schema_version?: number; bindings?: unknown[] };
      if (envelope.schema_version !== 1 || !Array.isArray(envelope.bindings)) throw new OpxError("APP_STORAGE_CONFIG_VERSION", "Application storage configuration has an unsupported schema.");
      if (!envelope.bindings.every(isStorageBinding) || new Set(envelope.bindings.map((item) => (item as StorageBinding).appId)).size !== envelope.bindings.length) throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage bindings contain invalid or duplicate entries.");
      return envelope.bindings as StorageBinding[];
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      if (error instanceof OpxError) throw error;
      throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage configuration is invalid or unreadable.");
    }
  }
  private async writeBindings(bindings: StorageBinding[]): Promise<void> {
    if (!bindings.every(isStorageBinding) || new Set(bindings.map((item) => item.appId)).size !== bindings.length) throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage bindings contain invalid or duplicate entries.");
    await this.ensureStorageDirectories(true);
    const path = this.bindingPath();
    const directory = join(homedir(), ".opx", "config");
    const lockPath = await acquireStorageLock(directory);
    const temporary = join(directory, `.application-storage-${randomUUID()}.tmp`);
    try {
      const merged = await this.readBindings();
      for (const requested of bindings) {
        const existing = merged.find((item) => item.appId === requested.appId);
        if (existing) {
          if (existing.serverId !== requested.serverId || existing.remoteRoot !== requested.remoteRoot) throw new OpxError("APP_STORAGE_BINDING_CONFLICT", "A concurrent update registered this application with a different server or storage root.");
        } else {
          merged.push(requested);
        }
      }
      if (Buffer.byteLength(JSON.stringify({ schema_version: 1, bindings: merged }), "utf8") > 1024 * 1024) throw new OpxError("APP_STORAGE_CONFIG_INVALID", "Application storage configuration exceeds its size limit.");
      const file = await open(temporary, "wx", 0o600);
      try {
        await file.writeFile(JSON.stringify({ schema_version: 1, bindings: merged }, null, 2), "utf8");
        await file.sync();
      } finally { await file.close(); }
      await rename(temporary, path);
    } catch (error) {
      await rm(temporary, { force: true });
      if (error instanceof OpxError) throw error;
      throw new OpxError("APP_STORAGE_CONFIG_WRITE_FAILED", "Could not persist application storage bindings.");
    } finally {
      await rmdir(lockPath).catch(() => undefined);
    }
  }
}

async function acquireStorageLock(directory: string): Promise<string> {
  const lockPath = join(directory, "application-storage.mutex");
  const deadline = Date.now() + 10_000;
  while (true) {
    let created = false;
    try {
      await mkdir(lockPath, { mode: 0o700 });
      created = true;
      const metadata = await lstat(lockPath);
      if (!metadata.isDirectory() || metadata.isSymbolicLink() || (typeof process.getuid === "function" && metadata.uid !== process.getuid())) throw new OpxError("APP_STORAGE_LOCK_FAILED", "The application-storage lock is not a private directory owned by the current user.");
      await chmod(lockPath, 0o700);
      return lockPath;
    } catch (error) {
      if (created) await rmdir(lockPath).catch(() => undefined);
      if (error instanceof OpxError) throw error;
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw new OpxError("APP_STORAGE_LOCK_FAILED", "Could not create the application-storage lock.");
      if (Date.now() >= deadline) throw new OpxError("APP_STORAGE_LOCK_FAILED", "Another process is updating application storage, or a stale lock needs manual review.");
      await new Promise((resolveWait) => setTimeout(resolveWait, 50));
    }
  }
}

function commandFor(operation: Exclude<OpxOperation, { kind: "storage.readBindings" | "storage.writeBindings" | "storage.managedCapabilities" | "storage.openManaged" | "storage.managedList" | "storage.managedStat" | "storage.managedUpload" | "storage.managedDownload" | "storage.managedDelete" | "storage.managedTransferStatus" | "storage.managedDiagnostics" | "sync.initialize" | "files.uploadVerified" | "files.downloadVerified" }>): { expected: string; args: string[] } {
  switch (operation.kind) {
    case "system.info": return { expected: "capabilities", args: ["capabilities", "--json"] };
    case "servers.list": return { expected: "list", args: ["list", "--json"] };
    case "servers.get": return { expected: "info", args: ["info", operation.serverId, "--json"] };
    case "manager.status": return { expected: "status", args: ["daemon", "status", "--json"] };
    case "connection.testFresh": return { expected: "test", args: ["test", operation.serverId, "--fresh", "--json"] };
    case "connection.connect": case "connection.disconnect": case "connection.reconnect": {
      const action = operation.kind.slice("connection.".length);
      return { expected: action, args: [action, operation.serverId, "--json"] };
    }
    case "files.list": case "files.stat": case "files.readText": case "files.mkdir": case "files.delete": {
      const action = operation.kind === "files.readText" ? "read" : operation.kind.slice("files.".length);
      return { expected: `files ${action}`, args: ["files", action, operation.serverId, operation.path, ...(operation.storageRoot ? ["--storage-root", operation.storageRoot] : []), "--json"] };
    }
    case "files.upload": return { expected: "files upload", args: ["files", "upload", operation.serverId, operation.localPath, operation.remotePath, ...(operation.overwrite ? ["--overwrite"] : []), ...(operation.storageRoot ? ["--storage-root", operation.storageRoot] : []), "--json"] };
    case "files.createText": throw new OpxError("OPX_UNSUPPORTED_OPERATION", "Text creation must use the bounded exclusive-create adapter path.");
    case "files.download": return { expected: "files download", args: ["files", "download", operation.serverId, operation.remotePath, operation.localPath, ...(operation.overwrite ? ["--overwrite"] : []), ...(operation.storageRoot ? ["--storage-root", operation.storageRoot] : []), "--json"] };
    case "sync.list": return { expected: "sync list", args: ["sync", "list", "--json"] };
    case "sync.add": return { expected: "sync add", args: ["sync", "add", operation.profile.serverId, "--name", operation.profile.name, "--local", operation.profile.localPath, "--remote", operation.profile.remotePath, "--direction", operation.profile.direction ?? "bidirectional", "--json"] };
    case "sync.plan": case "sync.status": case "sync.run": case "sync.pause": case "sync.resume": case "sync.remove": {
      const action = operation.kind.slice("sync.".length);
      return { expected: `sync ${action}`, args: ["sync", action, operation.profileId, ...(action === "remove" ? ["--confirm"] : []), "--json"] };
    }
  }
}
function isStorageBinding(value: unknown): value is StorageBinding {
  if (!value || typeof value !== "object") return false;
  const binding = value as Partial<StorageBinding>;
  const root = binding.remoteRoot;
  return typeof binding.appId === "string" && isAppId(binding.appId)
    && typeof binding.serverId === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(binding.serverId)
    && typeof root === "string" && validStorageRoot(root)
    && typeof binding.createdAt === "number" && Number.isSafeInteger(binding.createdAt) && binding.createdAt >= 0
    && binding.schemaVersion === 1;
}
function isAppId(value: string): boolean { return value.length <= 255 && value.split(".").length >= 2 && value.split(".").every((part) => /^[a-z0-9_-]+$/.test(part)); }
function validStorageRoot(path: string): boolean {
  if (!path || path.includes("\0")) return false;
  if (path === "." || path === "/") return true;
  const relative = path.startsWith("/") ? path.slice(1) : path;
  return !relative.endsWith("/") && relative.split("/").every((part) => part !== "" && part !== "." && part !== "..");
}
async function safeExecutable(path: string, mode: number, uid: number): Promise<boolean> {
  if (process.platform !== "darwin" && process.platform !== "linux") return false;
  const temporary = resolve(tmpdir());
  if (path === temporary || path.startsWith(`${temporary}${sep}`)) return false;
  const currentUid = typeof process.getuid === "function" ? process.getuid() : -1;
  if (uid !== currentUid || (mode & 0o022) !== 0 || (mode & 0o111) === 0) return false;
  let directory = resolve(path, "..");
  while (true) {
    try {
      const metadata = await stat(directory);
      if (!metadata.isDirectory() || (metadata.mode & 0o022) !== 0) return false;
    } catch { return false; }
    const parent = resolve(directory, "..");
    if (parent === directory) break;
    directory = parent;
  }
  return true;
}

export type { Capabilities };
