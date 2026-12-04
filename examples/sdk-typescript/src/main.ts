import { OPXConnect, OpxError } from "@atia-studios/opx-connect";
import { randomUUID } from "node:crypto";
import { basename } from "node:path";
import { createInterface } from "node:readline/promises";
import { stdin, stdout } from "node:process";

const terminal = createInterface({ input: stdin, output: stdout });
const ask = (label: string) => terminal.question(label);
try {
  const opx = await OPXConnect.create();
  const info = await opx.system.info();
  console.log(`OPX Connect ${info.version}`);

  const servers = await opx.servers.list();
  for (const server of servers) console.log(`${server.id}  ${server.name}`);
  const serverId = (await ask("Select a registered server UUID: ")).trim();
  if (!servers.some((server) => server.id === serverId)) throw new Error("Choose a UUID from the registered server list.");
  const cloud = opx.server(serverId);
  console.log("Connection status:", await cloud.connection.status());

  const approvedRemoteRoot = await ask("Enter the remote OPX storage root approved by the user: ");
  const storage = await opx.storage.open({ appId: "com.opx.business", serverId, approvedRemoteRoot });
  const reopened = await opx.storage.open({ appId: "com.opx.business", serverId });
  if (reopened.binding.remoteRoot !== storage.binding.remoteRoot) throw new Error("The existing storage binding changed unexpectedly.");

  if (process.argv.includes("--initialize-storage")) {
    for (const directory of ["Documents", "Data", "Attachments", "Backups"]) await storage.mkdir(directory);
  }

  const localDocument = await ask("Local document to upload: ");
  const documentPath = `Documents/${basename(localDocument)}-${randomUUID()}`;
  await storage.upload(localDocument, documentPath);
  const localDownload = await ask("Local destination for the download: ");
  await reopened.download(documentPath, localDownload);

  const recordPath = `Data/onboarding-${randomUUID()}.json`;
  await storage.writeJson(recordPath, { schemaVersion: 1, ready: true });
  console.log("Created and read application data:", await reopened.readJson(recordPath));
} catch (error) {
  if (error instanceof OpxError) console.error(`${error.code}: ${error.message}`);
  else throw error;
} finally {
  terminal.close();
}
