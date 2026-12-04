import { invoke } from "@tauri-apps/api/core";
import { OPXConnect, TauriOpxTransport } from "@atia-studios/opx-connect";

// This adapter calls only the app's named native commands; it does not expose shell execution.
export const opx = OPXConnect.fromTransport(new TauriOpxTransport(invoke));

export async function listUserSelectedServerHome(): Promise<void> {
  const servers = await opx.servers.list();
  // Present these IDs/names in the application's normal server picker; do not select implicitly.
  console.table(servers.map(({ id, name }) => ({ id, name })));
  const selectedServerId = await requestSelectedServerUuidFromYourUi(servers.map(({ id }) => id));
  const home = await opx.server(selectedServerId).files.list(".");
  console.table(home.entries);
}

async function requestSelectedServerUuidFromYourUi(_registeredIds: string[]): Promise<string> {
  throw new Error("Replace with the application's explicit user selection UI.");
}
