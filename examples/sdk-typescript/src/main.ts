import { OPXConnect, OpxError } from "@opx/connect";
import { createInterface } from "node:readline/promises";
import { stdin, stdout } from "node:process";

try {
  const opx = await OPXConnect.create();
  for (const server of await opx.servers.list()) console.log(`${server.id}  ${server.name}`);
  const terminal = createInterface({ input: stdin, output: stdout });
  const selectedId = await terminal.question("Select a registered server UUID: ");
  terminal.close();
  const entries = await opx.server(selectedId.trim()).files.list(".");
  for (const entry of entries.entries) console.log(`${entry.type}\t${entry.name}`);
} catch (error) {
  if (error instanceof OpxError) console.error(`${error.code}: ${error.message}`);
  else throw error;
}
