import { asOpxError, OpxError } from "../errors.js";
import type { OpxOperation, OpxTransport } from "../types.js";

export type TauriInvoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** Narrow Tauri adapter: frontend operations map only to named native commands, never to arbitrary processes. */
export class TauriOpxTransport implements OpxTransport {
  constructor(private readonly invoke: TauriInvoke) {}

  async request<T>(operation: OpxOperation): Promise<T> {
    switch (operation.kind) {
      case "system.info": return this.call<T>("get_opx_connect_info");
      case "servers.list": return this.call<T>("list_servers");
      case "servers.get": throw unsupported("Server detail lookup is not exposed by the registered Tauri commands.");
      case "manager.status": return this.call<T>("get_manager_status");
      case "connection.connect":
        await this.call<void>("connect_server", { serverId: operation.serverId });
        return this.call<T>("get_manager_status");
      case "connection.disconnect":
        await this.call<void>("disconnect_server", { serverId: operation.serverId });
        return this.call<T>("get_manager_status");
      case "connection.reconnect": throw unsupported("Reconnect is not exposed by the registered Tauri commands.");
      case "connection.testFresh": throw unsupported("Fresh-authentication testing is not exposed by the registered Tauri commands.");
      case "files.list":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        return this.call<T>("list_directory", { serverId: operation.serverId, path: operation.path });
      case "files.stat":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        return this.call<T>("stat_remote_file", { serverId: operation.serverId, path: operation.path });
      case "files.readText":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        return this.call<T>("read_text_file", { serverId: operation.serverId, path: operation.path });
      case "files.createText": throw unsupported("This Tauri backend does not expose a bounded JSON-file creation command.");
      case "files.uploadVerified": case "files.downloadVerified": throw unsupported("Verified staged transfer, progress and cancellation are not registered by this Tauri backend.");
      case "files.upload":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        if (operation.overwrite) throw unsupported("This Tauri backend does not expose explicit upload replacement.");
        return this.call<T>("upload_file", { serverId: operation.serverId, localPath: operation.localPath, remotePath: operation.remotePath });
      case "files.download":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        if (operation.overwrite) throw unsupported("This Tauri backend does not expose explicit download replacement.");
        return this.call<T>("download_file", { serverId: operation.serverId, remotePath: operation.remotePath, localPath: operation.localPath });
      case "files.mkdir":
        if (operation.storageRoot !== undefined) throw unsupported("Storage-root-scoped operations are not registered by this Tauri backend.");
        return this.call<T>("create_directory", { serverId: operation.serverId, path: operation.path });
      case "files.delete": throw unsupported("Storage-scoped deletion is not registered by this Tauri backend.");
      case "sync.list": case "sync.add": case "sync.plan": case "sync.initialize": case "sync.status": case "sync.run": case "sync.pause": case "sync.resume": case "sync.remove":
        throw unsupported("Synchronization requires narrow native Tauri commands that this application has not registered.");
      case "storage.readBindings": return this.call<T>("read_app_storage_bindings");
      case "storage.writeBindings": return this.call<T>("write_app_storage_bindings", { bindings: operation.bindings });
    }
  }

  private async call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    try { return await this.invoke<T>(command, args); }
    catch (error) { throw asOpxError(error); }
  }
}
function unsupported(message: string): OpxError { return new OpxError("OPX_UNSUPPORTED_OPERATION", message); }
