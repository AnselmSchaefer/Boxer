// Starts Firefox with its own profile. Defaults to the components-v4 build the Rust twin needs, so
// both projects are measured in the same browser; FIREFOX=/path/to/firefox picks another one.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const v4 = join(homedir(), "Projects/firefox-components-v4/obj-opt/dist/bin/firefox");
export const binary = process.env.FIREFOX ?? (existsSync(v4) ? v4 : "firefox");

const prefs = {
  "javascript.options.wasm_components": true,
  "javascript.options.experimental.wasm_esm_integration": true,
  "browser.aboutwelcome.enabled": false,
  "browser.shell.checkDefaultBrowser": false,
  "datareporting.policy.dataSubmissionEnabled": false,
  "termsofuse.bypassNotification": true,
};

/** `extra` adds prefs, e.g. { "layout.frame_rate": 0 } for uncapped (ASAP) frames. */
export function launch(profile, args, extra = {}) {
  mkdirSync(profile, { recursive: true });
  writeFileSync(join(profile, "user.js"),
    Object.entries({ ...prefs, ...extra }).map(([k, v]) => `user_pref(${JSON.stringify(k)}, ${v});\n`).join(""));
  return spawn(binary, ["--no-remote", "--profile", profile, ...args], { stdio: ["ignore", "ignore", "pipe"] });
}
