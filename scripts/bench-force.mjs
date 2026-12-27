// Run after a release build. Exercise the full server path without loading a database.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startServer } from "./server.mjs";

const dir = mkdtempSync(join(tmpdir(), "boxer-force-"));
let server;
try {
  const driver = join(dir, "layout");
  execFileSync("rustc", ["--edition=2024", "-O", join(import.meta.dirname, "layout.rs"), "-o", driver]);
  const bytes = execFileSync(driver, ["--edges"], { maxBuffer: 32 << 20 });
  const nodes = 1_000_000;
  const body = JSON.stringify({ nodes, compact: true, edges: bytes.toString("base64") });
  server = await startServer({ db: ":memory:", sample: 0, port: 0 });
  const start = performance.now();
  const response = await fetch(server.url + "api/layout", {
    method: "POST", headers: { "content-type": "application/json" }, body,
  });
  if (!response.ok) throw new Error(`layout failed (${response.status}): ${(await response.text()).slice(0, 100)}`);
  const positions = Buffer.from(await response.json(), "base64");
  const xy = new Float32Array(positions.buffer, positions.byteOffset, positions.length / 4);
  const elapsed = (performance.now() - start) / 1000;
  if (positions.length !== 8 * nodes || !xy.every(Number.isFinite)) throw new Error("invalid coordinates");
  console.log(`${nodes} nodes, ${bytes.length / 8} edges, full force request and decode in ${elapsed.toFixed(2)} s`);
} finally {
  server?.kill();
  rmSync(dir, { recursive: true, force: true });
}
