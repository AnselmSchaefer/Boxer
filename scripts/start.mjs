// Runs the server (PORT=8096 by default) and, with --open, Firefox components-v4 on the page.
//   [BOXER_DB=storage/other] [BOXER_SAMPLE=1000] node scripts/start.mjs [--open]
import { join } from "node:path";
import { launch } from "./firefox.mjs";
import { startServer } from "./server.mjs";

process.env.PORT ??= "8096";
const server = await startServer();
console.log(server.log());
console.log(server.url);
for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => { server.kill(); process.exit(0); });
if (process.argv.includes("--open")) {
  const port = new URL(server.url).port;
  launch(join(import.meta.dirname, `.firefox-profile-${port}`), [server.url]).on("exit", () => server.kill());
}
