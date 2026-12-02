<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { open, save } from "@tauri-apps/plugin-dialog";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { basename, failureFrom, opx, remoteJoin, remoteParent } from "./lib/opx";
import type { DirectoryListing, ManagerStatus, OpxFailure, OpxInfo, RemoteEntry, ServerProfile } from "./lib/types";

const opxInfo = ref<OpxInfo | null>(null);
const servers = ref<ServerProfile[]>([]);
const manager = ref<ManagerStatus>({ available: false, state: "stopped", paused: false, servers: [] });
const selectedServerId = ref("");
const currentPath = ref("");
const entries = ref<RemoteEntry[]>([]);
const selectedPath = ref("");
const loading = ref(false);
const booting = ref(true);
const error = ref<OpxFailure | null>(null);
const sortBy = ref<"name" | "size" | "modified">("name");
const sortAscending = ref(true);
const pathDraft = ref("");
const folderDialog = ref(false);
const folderName = ref("");
const renameDialog = ref(false);
const renameName = ref("");
const renameTarget = ref<RemoteEntry | null>(null);
const deleteTarget = ref<RemoteEntry | null>(null);
const contextMenu = ref<{ x: number; y: number; entry: RemoteEntry } | null>(null);
const remoteDragSource = ref<{ serverId: string; entry: RemoteEntry } | null>(null);
const remoteDropTarget = ref("");
const settingsDialog = ref(false);
const previewOpen = ref(false);
const previewName = ref("");
const previewPath = ref("");
const previewText = ref("");
const previewSize = ref<number | null>(null);
const previewLoading = ref(false);
const previewError = ref<OpxFailure | null>(null);
const dragHover = ref(false);
const transferCount = ref(0);
const transferLabel = ref("");
const transferDone = ref(0);
const transferTotal = ref(0);
const transferNotice = ref("");
const historyVersion = ref(0);
const generation = ref(0);
const histories = new Map<string, { paths: string[]; index: number }>();
let unlistenDrop: (() => void) | undefined;
let unlistenClose: (() => void) | undefined;

const selectedServer = computed(() => servers.value.find((server) => server.id === selectedServerId.value) ?? null);
const connectedState = computed(() => manager.value.servers.find((server) => server.id === selectedServerId.value)?.state ?? "unknown");
const canGoBack = computed(() => {
  historyVersion.value;
  const history = histories.get(selectedServerId.value);
  return Boolean(history && history.index > 0);
});
const canGoForward = computed(() => {
  historyVersion.value;
  const history = histories.get(selectedServerId.value);
  return Boolean(history && history.index < history.paths.length - 1);
});
const selectedEntry = computed(() => entries.value.find((entry) => entry.path === selectedPath.value) ?? null);
const sortedEntries = computed(() => {
  const direction = sortAscending.value ? 1 : -1;
  return [...entries.value].sort((a, b) => {
    const rank = (type: string) => type === "directory" ? 0 : type === "file" ? 1 : 2;
    if (rank(a.type) !== rank(b.type)) return rank(a.type) - rank(b.type);
    let compare = 0;
    if (sortBy.value === "size") compare = (a.size_bytes ?? -1) - (b.size_bytes ?? -1);
    else if (sortBy.value === "modified") compare = (a.modified_at ?? "").localeCompare(b.modified_at ?? "");
    else compare = a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true });
    return compare * direction || a.name.localeCompare(b.name, undefined, { numeric: true });
  });
});
const locationParts = computed(() => currentPath.value === "/" ? ["/"] : currentPath.value.split("/").filter(Boolean));
const managerLabel = computed(() => {
  if (!manager.value.available) return manager.value.state === "unavailable" ? "Manager unavailable" : "Manager stopped";
  return manager.value.paused ? "Manager paused" : "Manager running";
});

function pushError(value: unknown) {
  error.value = failureFrom(value);
  transferNotice.value = "";
}
function clearError() { error.value = null; }
function errorHint(code: string): string {
  if (code === "HOST_KEY_CHANGED") return "OPX Connect blocked this server because its saved host identity changed. Review the host identity in OPX Connect; never bypass this check.";
  if (code === "HOST_KEY_UNTRUSTED") return "Verify and approve the server identity through OPX Connect before retrying. OPX Files will not accept an unknown host key.";
  if (code === "AUTHENTICATION_FAILED" || code === "AUTHENTICATION_TIMEOUT") return "Use OPX Connect's SSH access management to check the selected identity and unlock a protected key in your SSH agent.";
  return "";
}

async function loadApp() {
  booting.value = true;
  clearError();
  try {
    opxInfo.value = await opx.info();
    if (opxInfo.value.available && opxInfo.value.file_api_available) {
      await loadServers();
      await refreshManager();
    }
  } catch (reason) {
    pushError(reason);
  } finally {
    booting.value = false;
  }
}

async function loadServers() {
  try {
    servers.value = await opx.servers();
    const saved = localStorage.getItem("opx-files-server");
    const next = servers.value.some((server) => server.id === selectedServerId.value)
      ? selectedServerId.value
      : servers.value.some((server) => server.id === saved)
        ? saved!
        : servers.value[0]?.id ?? "";
    if (next !== selectedServerId.value) selectedServerId.value = next;
    if (next) {
      const history = histories.get(next);
      await navigate(next, history?.paths[history.index] ?? ".", "none");
    } else {
      currentPath.value = "";
      entries.value = [];
    }
  } catch (reason) {
    pushError(reason);
  }
}

async function refreshManager() {
  try {
    manager.value = await opx.manager();
  } catch {
    manager.value = { available: false, state: "unavailable", paused: false, servers: [] };
  }
}

async function chooseExecutable() {
  const chosen = await open({
    title: "Select OPX Connect",
    multiple: false,
    directory: false,
    filters: [{ name: "OPX Connect", extensions: ["*"] }],
  });
  if (typeof chosen !== "string") return;
  try {
    opxInfo.value = await opx.selectExecutable(chosen);
    clearError();
    await loadServers();
    await refreshManager();
  } catch (reason) {
    pushError(reason);
  }
}

async function navigate(serverId: string, path: string, historyMode: "push" | "none" | number = "push") {
  const request = ++generation.value;
  loading.value = true;
  clearError();
  try {
    const result: DirectoryListing = await opx.list(serverId, path);
    if (request !== generation.value || serverId !== selectedServerId.value) return;
    currentPath.value = result.path;
    pathDraft.value = result.path;
    entries.value = result.entries;
    selectedPath.value = "";
    if (historyMode === "push") {
      const history = histories.get(serverId) ?? { paths: [], index: -1 };
      const before = history.paths.slice(0, history.index + 1);
      if (before.at(-1) !== result.path) before.push(result.path);
      histories.set(serverId, { paths: before, index: before.length - 1 });
      historyVersion.value++;
    } else if (typeof historyMode === "number") {
      const history = histories.get(serverId);
      if (history) {
        history.index = historyMode;
        historyVersion.value++;
      }
    } else if (!histories.has(serverId)) {
      histories.set(serverId, { paths: [result.path], index: 0 });
      historyVersion.value++;
    }
    localStorage.setItem("opx-files-server", serverId);
  } catch (reason) {
    if (request === generation.value && serverId === selectedServerId.value) pushError(reason);
  } finally {
    if (request === generation.value) loading.value = false;
  }
}

function selectServer(serverId: string) {
  if (!serverId || serverId === selectedServerId.value) return;
  selectedServerId.value = serverId;
  selectedPath.value = "";
  const history = histories.get(serverId);
  void navigate(serverId, history?.paths[history.index] ?? ".", "none");
}

function goBack() {
  const history = histories.get(selectedServerId.value);
  if (history && history.index > 0) void navigate(selectedServerId.value, history.paths[history.index - 1], history.index - 1);
}
function goForward() {
  const history = histories.get(selectedServerId.value);
  if (history && history.index < history.paths.length - 1) void navigate(selectedServerId.value, history.paths[history.index + 1], history.index + 1);
}
function breadcrumbTarget(index: number): string {
  const parts = locationParts.value.slice(0, index + 1).filter((part) => part !== "/");
  if (currentPath.value.startsWith("/")) return parts.length ? `/${parts.join("/")}` : "/";
  return parts.join("/") || ".";
}
function goHome() { if (selectedServerId.value) void navigate(selectedServerId.value, "."); }
function goRoot() { if (selectedServerId.value) void navigate(selectedServerId.value, "/"); }
function goParent() { if (selectedServerId.value) void navigate(selectedServerId.value, remoteParent(currentPath.value)); }
function refreshDirectory() { if (selectedServerId.value) void navigate(selectedServerId.value, currentPath.value, "none"); }
function submitPath() {
  if (!selectedServerId.value || !pathDraft.value.trim()) return;
  void navigate(selectedServerId.value, pathDraft.value, "push");
}
function sort(column: "name" | "size" | "modified") {
  if (sortBy.value === column) sortAscending.value = !sortAscending.value;
  else { sortBy.value = column; sortAscending.value = true; }
}
function selectEntry(entry: RemoteEntry) { selectedPath.value = entry.path; }

const textExtensions = new Set(["txt", "md", "markdown", "json", "yaml", "yml", "toml", "ini", "conf", "log", "csv", "tsv", "xml", "html", "css", "js", "ts", "rs", "sh", "py", "rb", "go", "java", "c", "h", "sql", "env", "gitignore", "properties"]);
function isTextEntry(entry: RemoteEntry): boolean {
  const extension = entry.name.includes(".") ? entry.name.split(".").at(-1)!.toLowerCase() : "";
  return textExtensions.has(extension) || [".bashrc", ".zshrc", ".profile", ".gitignore"].includes(entry.name);
}
function entryIcon(entry: RemoteEntry): string {
  if (entry.type === "directory") return "folder";
  if (entry.type === "symlink") return "link";
  if (entry.type !== "file") return "file";
  const ext = entry.name.split(".").at(-1)?.toLowerCase() ?? "";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "heic"].includes(ext)) return "image";
  if (["pdf"].includes(ext)) return "pdf";
  if (["zip", "gz", "tar", "7z", "dmg"].includes(ext)) return "archive";
  if (isTextEntry(entry)) return "text";
  return "file";
}
function formatBytes(bytes: number | null): string {
  if (bytes === null || !Number.isFinite(bytes)) return "—";
  if (bytes < 1000) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1000;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) { value /= 1000; unit++; }
  return `${new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 }).format(value)} ${units[unit]}`;
}
function formatDate(value: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "—" : new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(date);
}
function stateLabel(state: string): string {
  const labels: Record<string, string> = {
    connected: "Connected", connecting: "Connecting", reconnecting: "Reconnecting",
    authentication_required: "Authentication required", security_blocked: "Security blocked",
    unreachable: "Unreachable", disconnected: "Disconnected", paused: "Paused", error: "Error",
  };
  return labels[state] ?? "Not connected";
}

async function openPreview(entry: RemoteEntry) {
  if (entry.type !== "file" || !isTextEntry(entry)) {
    transferNotice.value = entry.type === "file" ? "This file type is not previewed. Choose Download to save it." : "Only regular files can be previewed or downloaded.";
    return;
  }
  previewOpen.value = true;
  previewLoading.value = true;
  previewError.value = null;
  previewName.value = entry.name;
  previewPath.value = entry.path;
  previewText.value = "";
  previewSize.value = entry.size_bytes;
  const serverId = selectedServerId.value;
  try {
    const result = await opx.readText(serverId, entry.path);
    if (previewPath.value !== entry.path || selectedServerId.value !== serverId) return;
    previewText.value = result.content;
    previewSize.value = result.size_bytes;
  } catch (reason) {
    previewError.value = failureFrom(reason);
  } finally {
    previewLoading.value = false;
  }
}

function selectedRemoteFile(): RemoteEntry | null {
  const entry = selectedEntry.value;
  return entry?.type === "file" ? entry : null;
}

function supportsFileOperation(operation: string): boolean {
  return opxInfo.value?.file_operations.includes(operation) ?? false;
}

function showContextMenu(event: MouseEvent, entry: RemoteEntry) {
  if (!supportsFileOperation("delete") && !supportsFileOperation("rename")) return;
  event.preventDefault();
  selectEntry(entry);
  contextMenu.value = {
    x: Math.min(event.clientX, window.innerWidth - 170),
    y: Math.min(event.clientY, window.innerHeight - 100),
    entry,
  };
}

function beginRename(entry: RemoteEntry) {
  contextMenu.value = null;
  renameTarget.value = entry;
  renameName.value = entry.name;
  renameDialog.value = true;
}

async function renameRemoteEntry() {
  const entry = renameTarget.value;
  const name = renameName.value;
  if (!entry || !selectedServerId.value) return;
  if (!name.trim() || name === "." || name === ".." || name.includes("/") || name.includes("\0")) {
    pushError({ code: "REMOTE_PATH_INVALID", message: "Enter a valid single filename without slash characters." });
    return;
  }
  const serverId = selectedServerId.value;
  const sourcePath = entry.path;
  const destinationPath = remoteJoin(remoteParent(sourcePath), name);
  clearError();
  try {
    await opx.rename(serverId, sourcePath, destinationPath);
    renameDialog.value = false;
    renameTarget.value = null;
    transferNotice.value = `“${entry.name}” renamed to “${name}”.`;
    if (serverId === selectedServerId.value && remoteParent(sourcePath) === currentPath.value) {
      await navigate(serverId, currentPath.value, "none");
    }
  } catch (reason) { pushError(reason); }
}

function requestDelete(entry: RemoteEntry) {
  contextMenu.value = null;
  deleteTarget.value = entry;
}

async function deleteRemoteEntry() {
  const entry = deleteTarget.value;
  if (!entry || !selectedServerId.value) return;
  const serverId = selectedServerId.value;
  const parentDirectory = remoteParent(entry.path);
  clearError();
  try {
    await opx.delete(serverId, entry.path);
    deleteTarget.value = null;
    transferNotice.value = `“${entry.name}” deleted.`;
    if (serverId === selectedServerId.value && parentDirectory === currentPath.value) {
      await navigate(serverId, parentDirectory, "none");
    }
  } catch (reason) { pushError(reason); }
}

function startRemoteDrag(event: DragEvent, entry: RemoteEntry) {
  if (!supportsFileOperation("rename") || !event.dataTransfer) return;
  remoteDragSource.value = { serverId: selectedServerId.value, entry };
  event.dataTransfer.effectAllowed = "move";
  event.dataTransfer.setData("application/x-opx-files-entry", entry.path);
  event.dataTransfer.setData("text/plain", entry.name);
}

function endRemoteDrag() {
  remoteDragSource.value = null;
  remoteDropTarget.value = "";
}

async function dropRemoteEntry(event: DragEvent, folder: RemoteEntry) {
  event.preventDefault();
  event.stopPropagation();
  remoteDropTarget.value = "";
  const source = remoteDragSource.value;
  if (!source || folder.type !== "directory" || source.serverId !== selectedServerId.value) return;
  const item = source.entry;
  if (item.path === folder.path || (item.type === "directory" && folder.path.startsWith(`${item.path.replace(/\/+$/, "")}/`))) {
    transferNotice.value = "A folder cannot be moved into itself or one of its subfolders.";
    return;
  }
  const serverId = source.serverId;
  const destinationPath = remoteJoin(folder.path, item.name);
  const sourceParent = remoteParent(item.path);
  clearError();
  transferCount.value++;
  transferLabel.value = `Moving ${item.name}`;
  try {
    await opx.rename(serverId, item.path, destinationPath);
    transferNotice.value = `“${item.name}” moved to “${folder.name}”.`;
    if (serverId === selectedServerId.value && (currentPath.value === sourceParent || currentPath.value === folder.path)) {
      await navigate(serverId, currentPath.value, "none");
    }
  } catch (reason) { pushError(reason); }
  finally {
    transferCount.value--;
    if (transferCount.value === 0) transferLabel.value = "";
    endRemoteDrag();
  }
}

async function downloadEntry(entry: RemoteEntry | null) {
  if (!entry || entry.type !== "file" || !selectedServerId.value) return;
  const destination = await save({ title: "Download remote file", defaultPath: entry.name });
  if (!destination) return;
  const serverId = selectedServerId.value;
  const remotePath = entry.path;
  transferCount.value++;
  transferLabel.value = `Downloading ${entry.name}`;
  transferNotice.value = "";
  clearError();
  try {
    const result = await opx.download(serverId, remotePath, destination);
    transferNotice.value = `${entry.name} downloaded · ${formatBytes(result.bytes_transferred)} transferred`;
  } catch (reason) {
    pushError(reason);
  } finally {
    transferCount.value--;
    if (transferCount.value === 0) transferLabel.value = "";
  }
}

async function uploadPaths(paths: string[]) {
  if (!selectedServerId.value || !currentPath.value || paths.length === 0) return;
  const serverId = selectedServerId.value;
  const destinationDir = currentPath.value;
  transferTotal.value = paths.length;
  transferDone.value = 0;
  transferCount.value++;
  transferLabel.value = paths.length === 1 ? `Uploading ${basename(paths[0])}` : "Uploading files";
  transferNotice.value = "";
  clearError();
  const results: string[] = [];
  for (const localPath of paths) {
    const name = basename(localPath);
    const destination = remoteJoin(destinationDir, name);
    try {
      const result = await opx.upload(serverId, localPath, destination);
      results.push(`${name} uploaded · ${formatBytes(result.bytes_transferred)} transferred`);
    } catch (reason) {
      const failure = failureFrom(reason);
      results.push(`${name}: ${failure.message}${["TRANSFER_INTERRUPTED", "TRANSFER_INCOMPLETE", "SFTP_PROTOCOL_ERROR"].includes(failure.code) ? " An incomplete remote file may remain; OPX Files did not delete it." : failure.code === "LOCAL_FILE_INVALID" ? " Folders cannot be uploaded." : ""}`);
    }
    transferDone.value++;
  }
  transferCount.value--;
  transferLabel.value = "";
  transferNotice.value = results.join(" · ");
  if (serverId === selectedServerId.value && destinationDir === currentPath.value) await navigate(serverId, destinationDir, "none");
}

async function chooseUpload() {
  const chosen = await open({ title: "Upload files", multiple: true, directory: false });
  if (!chosen) return;
  await uploadPaths(Array.isArray(chosen) ? chosen : [chosen]);
}

async function createFolder() {
  const name = folderName.value;
  if (!name.trim() || name === "." || name === ".." || name.includes("/") || name.includes("\0")) {
    pushError({ code: "REMOTE_PATH_INVALID", message: "Enter a folder name without slash characters. The name cannot be empty, . or ..." });
    return;
  }
  const serverId = selectedServerId.value;
  const parentDirectory = currentPath.value;
  const path = remoteJoin(parentDirectory, name);
  clearError();
  try {
    await opx.mkdir(serverId, path);
    folderDialog.value = false;
    folderName.value = "";
    transferNotice.value = `Folder “${name}” created.`;
    if (serverId === selectedServerId.value && parentDirectory === currentPath.value) await navigate(serverId, parentDirectory, "none");
  } catch (reason) { pushError(reason); }
}

async function toggleManagerConnection() {
  if (!selectedServerId.value || !manager.value.available) return;
  const serverId = selectedServerId.value;
  clearError();
  try {
    if (connectedState.value === "connected") await opx.disconnect(serverId);
    else await opx.connect(serverId);
    await refreshManager();
  } catch (reason) { pushError(reason); }
}

async function handleDrop(paths: string[]) {
  dragHover.value = false;
  if (!paths.length) return;
  await uploadPaths(paths);
}

watch(selectedServerId, (value) => {
  if (value) localStorage.setItem("opx-files-server", value);
});

onMounted(async () => {
  await loadApp();
  try {
    unlistenDrop = await getCurrentWindow().onDragDropEvent(({ payload }) => {
      if (payload.type === "over" || payload.type === "enter") dragHover.value = true;
      else if (payload.type === "leave") dragHover.value = false;
      else if (payload.type === "drop") void handleDrop(payload.paths);
    });
    unlistenClose = await getCurrentWindow().onCloseRequested((event) => {
      if (transferCount.value > 0) {
        event.preventDefault();
        window.alert("A file transfer is active. Please wait for it to finish before closing OPX Files. If the application is force-quit, an incomplete remote upload may remain.");
      }
    });
  } catch {
    // Native drag/drop and close confirmation are best-effort window features.
  }
});
onUnmounted(() => { unlistenDrop?.(); unlistenClose?.(); });
</script>

<template>
  <main class="app-shell" @click="contextMenu = null">
    <section v-if="booting" class="splash"><div class="opx-mark">O</div><span class="loader"></span><p>Preparing your workspace…</p></section>

    <section v-else-if="!opxInfo?.available || !opxInfo.file_api_available" class="setup-screen">
      <div class="setup-card">
        <div class="opx-mark">O</div>
        <div class="eyebrow">REMOTE FILES · SECURELY CONNECTED</div>
        <h1>OPX Connect is required</h1>
        <p>OPX Files uses OPX Connect to access your registered Linux servers and securely transfer files through native OpenSSH.</p>
        <p class="setup-instructions">Install OPX Connect or select your existing installation to continue.</p>
        <div class="setup-actions"><button class="button primary" @click="chooseExecutable">Locate OPX Connect</button><button class="button secondary" @click="loadApp">Retry</button></div>
        <p v-if="error" class="setup-error">{{ error.message }}</p>
        <div class="setup-foot">Your SSH identities and server profiles remain managed by OPX Connect.</div>
      </div>
    </section>

    <template v-else>
      <header class="titlebar">
        <div class="brand"><span class="brand-mark">O</span><span>OPX <b>Files</b></span><span class="version-tag">0.1</span></div>
        <div class="titlebar-center"><span class="secure-dot"></span> Secure SFTP workspace</div>
        <div class="titlebar-actions"><button class="icon-button" title="Settings" aria-label="Settings" @click="settingsDialog = true"><svg viewBox="0 0 24 24"><path d="M12 8.2a3.8 3.8 0 1 0 0 7.6 3.8 3.8 0 0 0 0-7.6Z"/><path d="m19.3 13.4 1.1.9-1.5 2.6-1.4-.5a7.8 7.8 0 0 1-1.4.8l-.3 1.5h-3l-.3-1.5a7.8 7.8 0 0 1-1.5-.8l-1.3.5-1.5-2.6 1.1-.9a7.6 7.6 0 0 1 0-1.7l-1.1-.9 1.5-2.6 1.3.5a7.8 7.8 0 0 1 1.5-.8l.3-1.5h3l.3 1.5a7.8 7.8 0 0 1 1.4.8l1.4-.5 1.5 2.6-1.1.9a7.6 7.6 0 0 1 0 1.7Z"/></svg></button></div>
      </header>

      <div class="workspace">
        <aside class="sidebar">
          <div class="sidebar-heading"><span>LOCATIONS</span><button class="tiny-icon" title="Refresh server list" @click="loadServers"><svg viewBox="0 0 24 24"><path d="M20 7v5h-5M4 17v-5h5"/><path d="M5.6 9A7 7 0 0 1 18 6l2 2M4 16l2 2a7 7 0 0 0 12.4-3"/></svg></button></div>
          <div class="sidebar-label">SERVERS</div>
          <div v-if="servers.length" class="server-list">
            <button v-for="server in servers" :key="server.id" class="server-item" :class="{ active: selectedServerId === server.id }" @click="selectServer(server.id)">
              <span class="server-glyph"><svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="7" rx="2"/><rect x="4" y="13" width="16" height="7" rx="2"/><path d="M8 7.5h.01M8 16.5h.01M12 7.5h4M12 16.5h4"/></svg></span>
              <span class="server-copy"><span class="server-name">{{ server.name }}</span><span class="server-state"><i class="state-dot" :class="`state-${manager.servers.find((item) => item.id === server.id)?.state ?? 'unknown'}`"></i>{{ stateLabel(manager.servers.find((item) => item.id === server.id)?.state ?? "unknown") }}</span></span>
              <span v-if="selectedServerId === server.id" class="selected-chevron">›</span>
            </button>
          </div>
          <div v-else class="sidebar-empty"><span class="empty-icon">⌁</span><p>No servers registered</p><small>Add a verified server in OPX Connect.</small></div>
          <div class="sidebar-bottom">
            <button class="location-button" :disabled="!selectedServerId" @click="goHome"><span class="location-icon">⌂</span> Home</button>
            <button class="location-button" :disabled="!selectedServerId" @click="goRoot"><span class="location-icon">◫</span> Root</button>
            <div class="sidebar-about"><span class="secure-dot"></span><span>{{ opxInfo.version }} · API v{{ opxInfo.file_api_version }}</span></div>
          </div>
        </aside>

        <section class="browser-panel">
          <div class="toolbar">
            <div class="nav-actions">
              <button class="icon-button" :disabled="!canGoBack" title="Back" @click="goBack"><svg viewBox="0 0 24 24"><path d="m14.5 5-7 7 7 7"/></svg></button>
              <button class="icon-button" :disabled="!canGoForward" title="Forward" @click="goForward"><svg viewBox="0 0 24 24"><path d="m9.5 5 7 7-7 7"/></svg></button>
              <button class="icon-button" :disabled="!currentPath" title="Parent folder" @click="goParent"><svg viewBox="0 0 24 24"><path d="m5 12 7-7 7 7M12 5v14"/></svg></button>
            </div>
            <div class="path-control"><span class="path-lock">⌑</span><input v-model="pathDraft" :disabled="!selectedServerId" aria-label="Remote path" @keydown.enter="submitPath" @keydown.esc="pathDraft = currentPath" /><button class="path-go" title="Go to path" :disabled="!selectedServerId" @click="submitPath">↵</button></div>
            <div class="toolbar-actions">
              <button class="icon-button" title="Refresh" :disabled="!selectedServerId || loading" @click="refreshDirectory"><svg viewBox="0 0 24 24"><path d="M20 7v5h-5M4 17v-5h5"/><path d="M5.6 9A7 7 0 0 1 18 6l2 2M4 16l2 2a7 7 0 0 0 12.4-3"/></svg></button>
              <span class="toolbar-divider"></span>
              <button class="button secondary compact" :disabled="!selectedServerId || transferCount > 0" @click="chooseUpload"><span class="button-symbol">↑</span> Upload</button>
              <button class="button primary compact" :disabled="!selectedRemoteFile() || transferCount > 0" @click="downloadEntry(selectedRemoteFile())"><span class="button-symbol">↓</span> Download</button>
              <button class="icon-button" title="New folder" :disabled="!selectedServerId || loading" @click="folderDialog = true"><svg viewBox="0 0 24 24"><path d="M3 7.5A1.5 1.5 0 0 1 4.5 6H10l2 2h7.5A1.5 1.5 0 0 1 21 9.5v8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z"/><path d="M12 11v6M9 14h6"/></svg></button>
            </div>
          </div>

          <div class="context-row"><div class="breadcrumbs"><template v-for="(part, index) in locationParts" :key="`${part}-${index}`"><button class="crumb" :class="{ current: index === locationParts.length - 1 }" @click="navigate(selectedServerId, breadcrumbTarget(index))">{{ part }}</button><span v-if="index < locationParts.length - 1" class="crumb-separator">/</span></template></div><div class="folder-count">{{ loading ? "Loading directory…" : `${entries.length} ${entries.length === 1 ? "item" : "items"}` }}</div></div>

          <div class="file-area" :class="{ 'drag-active': dragHover && selectedServerId }" @click.self="selectedPath = ''">
            <div v-if="dragHover && selectedServerId" class="drop-overlay"><div class="drop-card"><span class="drop-arrow">↓</span><strong>Drop files to upload</strong><small>Files will be placed in {{ currentPath || "the current folder" }}</small></div></div>
            <div v-if="loading" class="loading-strip"><span class="loader small"></span><span>Connecting to remote directory…</span></div>
            <div v-if="error" class="error-banner" :class="{ security: error.code.includes('HOST_KEY') }"><span class="error-symbol">!</span><div><strong>{{ error.code.includes("HOST_KEY") ? "Connection blocked for your security" : error.code.replaceAll("_", " ") }}</strong><p>{{ error.message }}<template v-if="errorHint(error.code)"> {{ errorHint(error.code) }}</template></p></div><button class="tiny-icon" aria-label="Dismiss error" @click="clearError">×</button></div>
            <div v-if="transferNotice" class="notice-banner"><span>✓</span><p>{{ transferNotice }}</p><button class="tiny-icon" aria-label="Dismiss message" @click="transferNotice = ''">×</button></div>

            <template v-if="!selectedServerId">
              <div class="welcome-state"><div class="state-illustration">⌁</div><h2>Your files, in one place</h2><p>Register and verify a server in OPX Connect to begin browsing.</p><button class="button secondary" @click="settingsDialog = true">OPX Connect settings</button></div>
            </template>
            <template v-else-if="!loading && entries.length === 0 && !error">
              <div class="empty-folder"><div class="folder-illustration"><svg viewBox="0 0 64 52"><path d="M4 13a5 5 0 0 1 5-5h17l6 6h23a5 5 0 0 1 5 5v24a5 5 0 0 1-5 5H9a5 5 0 0 1-5-5z"/><path d="M4 20h56"/></svg></div><h2>This folder is empty</h2><p>Upload files or create a new folder to get started.</p><div class="empty-actions"><button class="button secondary" @click="chooseUpload">↑ Upload files</button><button class="button ghost" @click="folderDialog = true">＋ New folder</button></div></div>
            </template>
            <template v-else-if="entries.length">
              <div class="table-head"><button class="name-column" @click="sort('name')">Name <span v-if="sortBy === 'name'">{{ sortAscending ? "↑" : "↓" }}</span></button><button class="size-column" @click="sort('size')">Size <span v-if="sortBy === 'size'">{{ sortAscending ? "↑" : "↓" }}</span></button><button class="date-column" @click="sort('modified')">Date modified <span v-if="sortBy === 'modified'">{{ sortAscending ? "↑" : "↓" }}</span></button></div>
              <div class="file-list" role="listbox" aria-label="Remote directory contents">
                <button v-for="entry in sortedEntries" :key="entry.path" :draggable="supportsFileOperation('rename')" class="file-row" :class="{ chosen: selectedPath === entry.path, 'drop-target': remoteDropTarget === entry.path }" role="option" :aria-selected="selectedPath === entry.path" @click="selectEntry(entry)" @dblclick="entry.type === 'directory' ? navigate(selectedServerId, entry.path) : openPreview(entry)" @contextmenu.prevent="showContextMenu($event, entry)" @dragstart="startRemoteDrag($event, entry)" @dragend="endRemoteDrag" @dragover.prevent="entry.type === 'directory' && supportsFileOperation('rename') && (remoteDropTarget = entry.path)" @dragleave="remoteDropTarget = ''" @drop="dropRemoteEntry($event, entry)">
                  <span class="name-cell"><span class="file-icon" :class="`icon-${entryIcon(entry)}`"><svg v-if="entry.type === 'directory'" viewBox="0 0 24 24"><path d="M3 7.5A1.5 1.5 0 0 1 4.5 6H10l2 2h7.5A1.5 1.5 0 0 1 21 9.5v8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z"/></svg><svg v-else-if="entry.type === 'symlink'" viewBox="0 0 24 24"><path d="M10 13a5 5 0 0 0 7.1 0l2-2a5 5 0 0 0-7.1-7.1l-1.1 1.1M14 11a5 5 0 0 0-7.1 0l-2 2A5 5 0 0 0 12 20.1l1.1-1.1"/></svg><svg v-else viewBox="0 0 24 24"><path d="M6 3h8l5 5v13H6zM14 3v5h5M9 13h7M9 17h7"/></svg></span><span class="file-name" :title="entry.name">{{ entry.name }}</span><span v-if="entry.type === 'symlink'" class="type-chip">Alias</span></span>
                  <span class="size-cell">{{ entry.type === "directory" ? "—" : formatBytes(entry.size_bytes) }}</span><span class="date-cell">{{ formatDate(entry.modified_at) }}</span><span class="row-action">{{ entry.type === "directory" ? "›" : "" }}</span>
                </button>
              </div>
            </template>
            <div v-if="contextMenu" class="context-menu" role="menu" :style="{ left: `${contextMenu.x}px`, top: `${contextMenu.y}px` }" @click.stop>
              <button v-if="supportsFileOperation('rename')" role="menuitem" @click="beginRename(contextMenu.entry)">Rename</button>
              <button v-if="supportsFileOperation('delete')" role="menuitem" class="destructive" @click="requestDelete(contextMenu.entry)">Delete</button>
            </div>
          </div>

          <footer class="statusbar"><div class="status-left"><span class="status-indicator" :class="{ running: manager.available }"></span><span>{{ managerLabel }}</span><template v-if="selectedServer"><span class="status-separator">·</span><span class="status-server">{{ selectedServer.name }}: {{ stateLabel(connectedState) }}</span></template></div><div class="status-right"><span class="transport-indicator"></span><span>File access uses independent direct SFTP</span><template v-if="selectedServer && manager.available"><button class="manager-action" @click="toggleManagerConnection">{{ connectedState === "connected" ? "Disconnect manager" : "Connect manager" }}</button></template><span v-if="transferCount" class="transfer-status"><span class="loader tiny"></span>{{ transferLabel }}<template v-if="transferTotal > 1"> · {{ transferDone }} of {{ transferTotal }}</template></span></div></footer>
        </section>
      </div>
    </template>

    <div v-if="folderDialog" class="modal-backdrop" @click.self="folderDialog = false"><section class="modal small-modal"><div class="modal-top"><div><span class="eyebrow">REMOTE DIRECTORY</span><h2>New folder</h2></div><button class="icon-button close-button" aria-label="Close" @click="folderDialog = false">×</button></div><p class="modal-description">Create a folder in <span class="mono">{{ currentPath }}</span>.</p><label class="field-label" for="folder-name">Folder name</label><input id="folder-name" v-model="folderName" class="text-input" autofocus @keydown.enter="createFolder" @keydown.esc="folderDialog = false" /><p v-if="error" class="inline-error">{{ error.message }}</p><div class="modal-actions"><button class="button secondary" @click="folderDialog = false">Cancel</button><button class="button primary" :disabled="!folderName.trim()" @click="createFolder">Create folder</button></div></section></div>

    <div v-if="renameDialog && renameTarget" class="modal-backdrop" @click.self="renameDialog = false"><section class="modal small-modal"><div class="modal-top"><div><span class="eyebrow">REMOTE ITEM</span><h2>Rename</h2></div><button class="icon-button close-button" aria-label="Close" @click="renameDialog = false">×</button></div><p class="modal-description">Rename <span class="mono">{{ renameTarget.name }}</span>. Existing items will not be replaced.</p><label class="field-label" for="rename-name">New name</label><input id="rename-name" v-model="renameName" class="text-input" autofocus @keydown.enter="renameRemoteEntry" @keydown.esc="renameDialog = false" /><p v-if="error" class="inline-error">{{ error.message }}</p><div class="modal-actions"><button class="button secondary" @click="renameDialog = false">Cancel</button><button class="button primary" :disabled="!renameName.trim()" @click="renameRemoteEntry">Rename</button></div></section></div>

    <div v-if="deleteTarget" class="modal-backdrop" @click.self="deleteTarget = null"><section class="modal small-modal"><div class="modal-top"><div><span class="eyebrow">REMOTE ITEM</span><h2>Delete item?</h2></div><button class="icon-button close-button" aria-label="Close" @click="deleteTarget = null">×</button></div><p class="modal-description">Delete <span class="mono">{{ deleteTarget.name }}</span>? This cannot be undone. Directories must be empty; no recursive deletion is performed.</p><p v-if="error" class="inline-error">{{ error.message }}</p><div class="modal-actions"><button class="button secondary" @click="deleteTarget = null">Cancel</button><button class="button danger" @click="deleteRemoteEntry">Delete</button></div></section></div>

    <div v-if="previewOpen" class="modal-backdrop" @click.self="previewOpen = false"><section class="modal preview-modal"><div class="modal-top"><div class="preview-heading"><span class="file-icon icon-text"><svg viewBox="0 0 24 24"><path d="M6 3h8l5 5v13H6zM14 3v5h5M9 13h7M9 17h7"/></svg></span><div><span class="eyebrow">READ-ONLY PREVIEW</span><h2>{{ previewName }}</h2><div class="preview-path" :title="previewPath">{{ previewPath }} · {{ formatBytes(previewSize) }}</div></div></div><button class="icon-button close-button" aria-label="Close preview" @click="previewOpen = false">×</button></div><div v-if="previewLoading" class="preview-wait"><span class="loader"></span>Reading text file…</div><div v-else-if="previewError" class="preview-unavailable"><span class="error-symbol">!</span><div><strong>Preview unavailable</strong><p>{{ previewError.message }}</p><p v-if="previewError.code === 'FILE_TOO_LARGE_FOR_JSON' || previewError.code === 'FILE_NOT_UTF8'">Download the file to open it with another application.</p></div></div><pre v-else class="preview-content">{{ previewText }}</pre><div class="modal-actions preview-actions"><span class="preview-limit">UTF-8 text · maximum 1 MiB</span><button class="button secondary" @click="previewOpen = false">Close</button><button class="button primary" :disabled="previewLoading" @click="downloadEntry({ name: previewName, path: previewPath, type: 'file', size_bytes: previewSize, modified_at: null })">↓ Download</button></div></section></div>

    <div v-if="settingsDialog" class="modal-backdrop" @click.self="settingsDialog = false"><section class="modal settings-modal"><div class="modal-top"><div><span class="eyebrow">PREFERENCES</span><h2>Settings</h2></div><button class="icon-button close-button" aria-label="Close settings" @click="settingsDialog = false">×</button></div><div class="setting-block"><div class="setting-heading">OPX Connect</div><p class="setting-copy">OPX Files uses the installed executable for registered servers, identity selection, host verification and all SFTP operations.</p><div class="setting-info"><span>Version</span><strong>{{ opxInfo?.version ?? "Not detected" }}</strong><span>File API</span><strong>{{ opxInfo?.file_api_available ? `Available · v${opxInfo.file_api_version}` : "Unavailable" }}</strong><span>Remote actions</span><strong>{{ supportsFileOperation("delete") && supportsFileOperation("rename") ? "Rename, move, delete available" : "Update OPX Connect to enable" }}</strong><span>Executable</span><code :title="opxInfo?.path ?? ''">{{ opxInfo?.path ?? "Not selected" }}</code></div><div class="setting-actions"><button class="button secondary" @click="chooseExecutable">Change executable</button><button class="button ghost" @click="loadApp">Refresh servers</button></div></div><div class="settings-note">File connections are independent direct SFTP sessions. A running manager connection is optional and never required to browse files.</div></section></div>
  </main>
</template>
