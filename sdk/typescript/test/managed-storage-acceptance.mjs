import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { OPXConnect, OpxError } from "../dist/index.js";

const clientPath = process.env.OPX_ACCEPTANCE_CLIENT;
const serverId = process.env.OPX_ACCEPTANCE_SERVER_ID;
const localSource = process.env.OPX_ACCEPTANCE_SOURCE;
assert.ok(clientPath && serverId && localSource, "Set OPX_ACCEPTANCE_CLIENT, OPX_ACCEPTANCE_SERVER_ID and OPX_ACCEPTANCE_SOURCE.");
const appId = process.env.OPX_ACCEPTANCE_APP_ID ?? "com.opx.acceptance";
const temp = await mkdtemp(join(tmpdir(), "opx-ts-managed-acceptance-"));
let storage;
let objectName;
try {
  const opx = await OPXConnect.create({ executablePath: resolve(clientPath) });
  const profiles = await opx.servers.list();
  assert.ok(profiles.some((profile) => profile.id === serverId), "The acceptance server must be registered in OPX Connect.");

  const capabilities = await opx.storage.managedCapabilities(serverId);
  assert.equal(capabilities.available, true);
  assert.ok(capabilities.protocol_version === 1);
  assert.ok(capabilities.storage_classes.includes("default"));

  storage = await opx.storage.openManaged({ serverId, appId, storageClass: "default" });
  assert.ok(storage.namespaceId);
  objectName = `sdk-typescript/${randomUUID()}.bin`;
  const sourceBytes = await readFile(localSource);
  const expectedSha256 = createHash("sha256").update(sourceBytes).digest("hex");
  const upload = await storage.upload(localSource, objectName, { expectedSha256 });
  assert.equal(upload.state, "completed");
  assert.equal(upload.size_bytes, sourceBytes.byteLength);
  assert.equal(upload.sha256, expectedSha256);

  const transfer = await storage.transferStatus(upload.transfer_id);
  assert.equal(transfer.state, "completed");
  const diagnostics = await storage.diagnostics();
  assert.ok(Array.isArray(diagnostics.volumes));

  const stat = await storage.stat(objectName);
  assert.equal(stat.id, upload.object_id);
  assert.equal(stat.sha256, expectedSha256);
  const page = await storage.list({ limit: 100 });
  assert.ok(page.objects.some((object) => object.id === upload.object_id));

  const downloaded = join(temp, "roundtrip.bin");
  await storage.download(objectName, downloaded);
  assert.equal(createHash("sha256").update(await readFile(downloaded)).digest("hex"), expectedSha256);

  let denied = false;
  try {
    await opx.storage.openManaged({ serverId, appId: "com.opx.acceptance-denied", storageClass: "default" });
  } catch (error) {
    denied = error instanceof OpxError && error.code === "OPX_STORAGE_AUTHORIZATION_DENIED";
  }
  assert.equal(denied, true, "The SDK should preserve structured namespace authorization errors.");

  const legacy = await opx.storage.open({ appId: "com.opx.legacy.acceptance", serverId, approvedRemoteRoot: "/home/opx-test" });
  const reopened = await opx.storage.open({ appId: "com.opx.legacy.acceptance", serverId });
  assert.equal(reopened.binding.remoteRoot, legacy.binding.remoteRoot);
  await reopened.list();

  const missingServerId = process.env.OPX_ACCEPTANCE_NO_MANAGED_SERVER_ID;
  if (missingServerId) {
    await assert.rejects(
      opx.storage.managedCapabilities(missingServerId),
      (error) => error instanceof OpxError && error.code === "OPX_MANAGED_STORAGE_UNSUPPORTED",
    );
    await assert.rejects(
      opx.storage.openManaged({ serverId: missingServerId, appId, storageClass: "default" }),
      (error) => error instanceof OpxError && error.code === "OPX_MANAGED_STORAGE_UNSUPPORTED",
    );
  }

  await storage.delete(objectName);
  await assert.rejects(storage.stat(objectName), (error) => error instanceof OpxError && error.code === "OPX_STORAGE_OBJECT_NOT_FOUND");
  objectName = undefined;
  console.log(JSON.stringify({ sdk: "typescript", capabilities: true, upload: upload.size_bytes, sha256: upload.sha256, listStatDownloadDelete: true, authorization: "denied as expected", legacyBinding: "preserved", missingService: process.env.OPX_ACCEPTANCE_NO_MANAGED_SERVER_ID ? "unsupported as expected" : "not tested" }));
} finally {
  if (storage && objectName) await storage.delete(objectName).catch(() => undefined);
  await rm(temp, { recursive: true, force: true });
}
