// Starts the release server (a Laravel for Rust app) on a free port and resolves its URL once
// the database is open. It runs from server/, where Laravel finds .env and public/ (→ ../web).
//   startServer({ db: ":memory:", sample: 1000 })  sets BOXER_DB and BOXER_SAMPLE
//   `port`, or PORT in the environment, sets SERVER_PORT; 0 = a free port
import { spawn } from "node:child_process";
import { join } from "node:path";
import { createInterface } from "node:readline";

export function startServer({ db, sample, port } = {}) {
  const dir = join(import.meta.dirname, "../server");
  const env = { ...process.env, SERVER_HOST: "127.0.0.1", SERVER_PORT: String(port ?? process.env.PORT ?? 0) };
  if (db != null) env.BOXER_DB = db;
  if (sample != null) env.BOXER_SAMPLE = String(sample);
  const proc = spawn(join(dir, "target/release/boxer-server"), [], { cwd: dir, env, stdio: ["ignore", "pipe", "pipe"] });
  let log = "";
  const collect = (d) => (log += d);
  proc.stdout.on("data", collect);
  return new Promise((ok, fail) => {
    proc.once("exit", (code) => fail(new Error(`server exited (${code}):\n${log}`)));
    // Laravel logs to stderr: "Server running at `http://127.0.0.1:PORT`. Press Ctrl+C to stop."
    createInterface({ input: proc.stderr }).on("line", (line) => {
      log += line + "\n";
      const m = line.match(/Server running at `(http:\/\/[^`]+)`/);
      if (m) ok({ url: m[1] + "/", log: () => log.trim(), kill: () => proc.kill() });
    });
  });
}
