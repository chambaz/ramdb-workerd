// Exercise the installed artifact in an unrelated project. No sibling checkout,
// Cargo, custom runtime alias, generated config or install hooks in that app.
import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { promisify } from "node:util";
import { available } from "../tools/hosts.mjs";
import { bucket } from "../demo/bucket.mjs";

const tarball = resolve(process.argv[2] ?? "dist/ramdb-workerd-0.1.0-preview.3.tgz");
const root = mkdtempSync("/tmp/package check-");
const cli = join(root, "node_modules/.bin/ramdb-workerd");
const entry = "src/main.ts";
const write = (path, data) => writeFileSync(join(root, path), data);
const running = new Set();
const fixture = await bucket();
const env = { PATH: process.env.PATH, HOME: root, ...fixture.env };
const exec = promisify(execFile);
const command = async (...args) =>
  (await exec(cli, args, { cwd: root, env, timeout: 15000 })).stdout.trim();
const status = () => command("status");

async function serve(...args) {
  const port = await available();
  const child = spawn(cli, args, {
    cwd: root,
    env: { ...env, PORT: String(port) },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const done = once(child, "close");
  const base = "http://127.0.0.1:" + port;
  const host = {
    get(path = "/value", method = "GET") {
      return fetch(base + path, { method });
    },
    async stop() {
      child.kill("SIGTERM");
      await done;
      running.delete(host);
    },
  };
  running.add(host);
  const lines = createInterface({ input: child.stdout });
  const [line] = await Promise.race([once(lines, "line"), done]);
  lines.close();
  assert.ok(String(line).includes(base), "Expected startup message, got " + line);
  return host;
}

try {
  copyFileSync(tarball, join(root, "preview.tgz"));
  write("package.json", JSON.stringify({ name: "existing-worker", private: true, type: "module" }));
  mkdirSync(join(root, "src/routes"), { recursive: true });
  mkdirSync(join(root, "dist"));
  write("dist/app.bin", "unrelated");
  write("dist/objectd", "unrelated");
  write("workerd.capnp", "unrelated");
  write("src/page.html", "<h1>Existing app</h1>");
  write(
    "src/routes/count.ts",
    `
    import {objects, type Binding} from "ramdb-workerd";
    export async function counter(store: Binding, write: boolean) {
      const counters = objects(store, () => ({n:0}));
      try {
        const n = write ? await counters.update("id", draft => ++draft.n) : (await counters.read("id")).n;
        return Response.json(n);
      } catch { return new Response(null,{status:503}); }
    }`,
  );
  write(
    entry,
    `
    import page from "./page.html";
    import {counter} from "./routes/count.js";
    import type {Binding} from "ramdb-workerd";
    export default {
      async fetch(req:Request,env:{STORE:Binding}){
        if(new URL(req.url).pathname==="/")return new Response(page);
        if(new URL(req.url).pathname==="/bindings")return Response.json(Object.keys(env));
        return counter(env.STORE,req.method==="POST");
      }
    };`,
  );
  write("src/html.d.ts", 'declare module "*.html" {const page:string;export default page;}');
  execFileSync("npm", ["install", "--ignore-scripts", "--no-audit", "--no-fund", "./preview.tgz"], {
    cwd: root,
  });
  execFileSync(
    process.execPath,
    [
      resolve("node_modules/typescript/bin/tsc"),
      "--noEmit",
      "--strict",
      "--target",
      "es2022",
      "--module",
      "es2022",
      "--moduleResolution",
      "bundler",
      "--lib",
      "es2022,webworker",
      entry,
      "src/html.d.ts",
    ],
    { cwd: root, stdio: "inherit" },
  );
  const local = await serve("dev", entry);
  assert.equal(await (await local.get("/")).text(), "<h1>Existing app</h1>");
  assert.deepEqual(await (await local.get("/bindings")).json(), ["STORE"]);
  const counts = await Promise.all(
    Array.from({ length: 12 }, async () => (await local.get("/value", "POST")).json()),
  );
  assert.deepEqual(
    counts.sort((a, b) => a - b),
    Array.from({ length: 12 }, (_, i) => i + 1),
  );
  await local.stop();
  assert.equal(readFileSync(join(root, ".ramdb/.gitignore"), "utf8"), "*\n");
  const restart = await serve("dev", entry);
  assert.equal(await (await restart.get()).json(), 12);
  await restart.stop();
  for (const path of ["dist/app.bin", "dist/objectd", "workerd.capnp"])
    assert.equal(readFileSync(join(root, path), "utf8"), "unrelated");
  console.log(
    "PASS existing route, local modules, types, 12 concurrent writes, restart and project files",
  );

  const initial = await command("init", "local");
  assert.match(initial, /^0:[1-9]\d*$/);
  await assert.rejects(command("init", "empty"));
  await assert.rejects(command("start", "0", entry), /EPOCH:LSN/);
  await assert.rejects(command("start", "0:0", entry), /LSN changed/);
  write("src/broken.ts", "export default {");
  await assert.rejects(command("start", initial, "src/broken.ts"), /ERROR/);
  assert.equal(await status(), initial);
  const first = await serve("start", initial, entry);
  assert.deepEqual(await (await first.get("/bindings")).json(), ["STORE"]);
  assert.equal(await (await first.get()).json(), 12);
  assert.equal(await (await first.get("/value", "POST")).json(), 13);
  const position = await status();
  await assert.rejects(command("start", initial, entry), /ownership lost/);
  assert.equal(await status(), position);
  const next = await serve("start", position, entry);
  assert.equal(await (await next.get()).json(), 13);
  console.log("Expect ownership loss on the previous server");
  assert.equal((await first.get()).status, 503);
  assert.equal((await first.get("/value", "POST")).status, 503);
  assert.equal(await (await next.get()).json(), 13);
  console.log("PASS local import, failed build, exact claim, takeover, stale reads and writes");

  // Module evaluation happens after activation. A failed start can fence the old owner.
  const previous = await status();
  write("src/throws.ts", 'throw Error("bad boot"); export default {fetch(){return new Response()}};');
  await assert.rejects(
    command("start", previous, "src/throws.ts"),
    /bad boot[\s\S]*ramdb-workerd status/,
  );
  const after = await status();
  const [epoch, lsn] = previous.split(":");
  assert.equal(after, Number(epoch) + 1 + ":" + lsn);
  assert.equal((await next.get()).status, 503);
  const recovered = await serve("start", after, entry);
  assert.equal(await (await recovered.get()).json(), 13);
  console.log("PASS module failure after takeover, fencing and recovery");
} finally {
  await Promise.all([...running].map((host) => host.stop()));
  fixture.close();
  rmSync(root, { recursive: true, force: true });
}
