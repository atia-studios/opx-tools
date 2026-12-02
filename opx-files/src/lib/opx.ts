import { invoke } from "@tauri-apps/api/core";
import type {
  DirectoryListing,
  ManagerStatus,
  OpxFailure,
  OpxInfo,
  RemoteStat,
  ServerProfile,
  TransferResult,
} from "./types";

export function failureFrom(error: unknown): OpxFailure {
  if (error && typeof error === "object") {
    const candidate = error as Partial<OpxFailure>;
    if (typeof candidate.code === "string" && typeof candidate.message === "string") {
      return { code: candidate.code, message: candidate.message };
    }
  }
  return { code: "OPX_OPERATION_FAILED", message: typeof error === "string" ? error : "The operation could not be completed." };
}

export const opx = {
  info: () => invoke<OpxInfo>("get_opx_connect_info"),
  selectExecutable: (path: string) => invoke<OpxInfo>("select_opx_connect", { path }),
  servers: () => invoke<ServerProfile[]>("list_servers"),
  manager: () => invoke<ManagerStatus>("get_manager_status"),
  connect: (serverId: string) => invoke<void>("connect_server", { serverId }),
  disconnect: (serverId: string) => invoke<void>("disconnect_server", { serverId }),
  list: (serverId: string, path: string) => invoke<DirectoryListing>("list_directory", { serverId, path }),
  stat: (serverId: string, path: string) => invoke<RemoteStat>("stat_remote_file", { serverId, path }),
  readText: (serverId: string, path: string) => invoke<{ path: string; size_bytes: number; content: string }>("read_text_file", { serverId, path }),
  upload: (serverId: string, localPath: string, remotePath: string) => invoke<TransferResult>("upload_file", { serverId, localPath, remotePath }),
  download: (serverId: string, remotePath: string, localPath: string) => invoke<TransferResult>("download_file", { serverId, remotePath, localPath }),
  mkdir: (serverId: string, path: string) => invoke("create_directory", { serverId, path }),
  delete: (serverId: string, path: string) => invoke("delete_remote_entry", { serverId, path }),
  rename: (serverId: string, sourcePath: string, destinationPath: string) => invoke("rename_remote_entry", { serverId, sourcePath, destinationPath }),
};

export function remoteJoin(directory: string, name: string): string {
  if (directory === "/") return `/${name}`;
  return `${directory.replace(/\/+$/, "")}/${name}`;
}

export function remoteParent(path: string): string {
  const normalized = path.replace(/\/+$/, "");
  if (!normalized || normalized === "." || normalized === "/") return "/";
  const separator = normalized.lastIndexOf("/");
  if (separator < 0) return ".";
  return separator === 0 ? "/" : normalized.slice(0, separator);
}

export function basename(localPath: string): string {
  return localPath.split("/").filter(Boolean).at(-1) ?? localPath;
}
