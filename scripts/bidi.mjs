// Headless Firefox over WebDriver BiDi: open(url) -> { evaluate, until, perform, screenshot, resize, reload, close }.
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { launch } from "./firefox.mjs";

export async function open(url, prefs = {}) {
  const profile = mkdtempSync(join(tmpdir(), "boxer-"));
  const firefox = launch(profile, ["--headless", "--remote-debugging-port=0"], prefs);
  const close = async () => {
    const exited = new Promise((r) => firefox.once("exit", r));
    if (firefox.exitCode === null && firefox.kill()) await exited;
    rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  };
  try {
    const send = await connect(firefox);
    await send("session.new", { capabilities: {} });
    const context = (await send("browsingContext.getTree", {})).contexts[0].context;
    const evaluate = async (expression) => {
      const r = await send("script.evaluate", { expression, target: { context }, awaitPromise: true });
      if (r.type === "exception") throw new Error(`${expression.slice(0, 200)}: ${r.exceptionDetails.text}`);
      return r.result.value;
    };
    const until = async (expression, ms = 60_000) => {
      const deadline = Date.now() + ms;
      while (!(await evaluate(expression))) {
        if (Date.now() > deadline) throw new Error(`timed out: ${expression}\npage: ${await evaluate("document.body.innerText")}`);
        await new Promise((r) => setTimeout(r, 50));
      }
    };
    const screenshot = async () => Buffer.from((await send("browsingContext.captureScreenshot", { context })).data, "base64");
    /** Real input (pointer, wheel, keys) as WebDriver BiDi input.performActions sources. */
    const perform = (actions) => send("input.performActions", { context, actions });
    const resize = (width, height, devicePixelRatio) => send("browsingContext.setViewport", { context, viewport: { width, height }, devicePixelRatio });
    const reload = () => send("browsingContext.reload", { context, wait: "complete" });
    await send("browsingContext.navigate", { context, url, wait: "complete" });
    return { evaluate, until, perform, screenshot, resize, reload, close };
  } catch (e) {
    await close();
    throw e;
  }
}

async function connect(firefox) {
  const address = await new Promise((resolve, reject) => {
    createInterface({ input: firefox.stderr }).on("line", (line) => {
      const m = line.match(/WebDriver BiDi listening on (ws:\S+)/);
      if (m) resolve(m[1]);
    });
    firefox.once("exit", (code) => reject(new Error(`Firefox exited early (${code})`)));
    setTimeout(() => reject(new Error("Firefox did not start within 60 s")), 60_000).unref();
  });
  const socket = new WebSocket(address + "/session");
  await new Promise((ok, fail) => { socket.onopen = ok; socket.onerror = () => fail(new Error("BiDi connection failed")); });
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const msg = JSON.parse(data);
    const call = waiting.get(msg.id);
    if (!call) return;
    waiting.delete(msg.id);
    msg.type === "error" ? call.reject(new Error(`${msg.error}: ${msg.message}`)) : call.resolve(msg.result);
  };
  let id = 0;
  return (method, params) => new Promise((resolve, reject) => {
    waiting.set(++id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params }));
  });
}
