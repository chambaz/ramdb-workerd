// Install the npm preview, then exercise only the files in its release archive.
import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { bucket } from "../demo/bucket.mjs";
import { available } from "../tools/hosts.mjs";

const root = mkdtempSync("/tmp/ramdb release-");
const project = join(root, "project");
const name = "ramdb-" + process.platform + "-" + process.arch;
const app = `
import { Buffer } from "node:buffer";
import { DurableObject } from 'cloudflare:workers';
import { objects } from "ramdb-workerd";
export class Visits extends DurableObject {
  next() {
    const sql = this.ctx.storage.sql;
    sql.exec('CREATE TABLE IF NOT EXISTS visits(n INTEGER PRIMARY KEY)');
    return sql.exec("INSERT INTO visits DEFAULT VALUES RETURNING n").one().n;
  }
}
export default { async fetch(req, env, ctx) {
  if (new URL(req.url).pathname === "/visit")
    return Response.json([Buffer.from(env.LABEL).toString(), env.LIMIT, await ctx.exports.Visits.getByName("a").next(),
      "AWS_SECRET_ACCESS_KEY" in env, "SECRET" in env]);
  const counter = objects(env.STORE, () => ({ n: 0 }));
  try {
    return Response.json(req.method === "POST" ?
      await counter.update("key", x => ++x.n) : (await counter.read("key")).n);
  } catch { return new Response(null, { status: 503 }); }
}};`;
const cfg = {
  name: "salute",
  main: "src.ts",
  compatibility_date: "2026-10-01",
  vars: { LABEL: 'Hello "there"', LIMIT: 7 },
  exports: { Visits: { type: "durable-object", storage: "sqlite" } },
};
const cli = join(project, "node_modules/.bin/ramdb-workerd");
const build = (...args) =>
  execFileSync(cli, ["build", ...args], { cwd: project, stdio: "pipe", timeout: 60000 });
const config = (c) => writeFileSync(join(project, "wrangler.jsonc"), JSON.stringify(c));
let entered = Promise.withResolvers(),
  release = Promise.withResolvers();
let hold = false;
const fixture = await bucket(async () => {
  if (hold) {
    entered.resolve();
    await release.promise;
  }
});
const env = { ...fixture.env, PATH: "/no-tools-here" };
const active = new Set();
const command = async (dir, args, vars = {}) =>
  (
    await promisify(execFile)(join(dir, "run"), args, {
      cwd: root,
      env: { ...env, ...vars },
      timeout: 12000,
    })
  ).stdout.trim();
const start = async (dir, position) => {
  const port = await available();
  const child = spawn(join(dir, "run"), ["start", position], {
    cwd: root,
    env: { ...env, PORT: String(port) },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const done = once(child, "close");
  const ready = (async () => {
    for await (const line of createInterface({ input: child.stdout }))
      if (line.startsWith("Listening on ")) return;
    throw Error("Exited before listening");
  })();
  const host = {
    ready,
    port,
    fetch: (path = "/", method = "GET") =>
      fetch("http://127.0.0.1:" + port + path, { method, signal: AbortSignal.timeout(8000) }),
    async stop() {
      child.kill("SIGTERM");
      const [code] = await done;
      active.delete(host);
      await available(port);
      return code;
    },
  };
  active.add(host);
  return host;
};
let timer;
try {
  mkdirSync(project);
  writeFileSync(join(project, "package.json"), '{"private":true}');
  copyFileSync(
    resolve(process.argv[2] ?? "dist/ramdb-workerd-0.1.0-preview.4.tgz"),
    join(project, "preview.tgz"),
  );
  execFileSync(
    "npm",
    ["install", "--ignore-scripts", "--no-audit", "--no-fund", "wrangler@4.176.0", "./preview.tgz"],
    { cwd: project },
  );
  writeFileSync(join(project, "src.ts"), app);
  for (const file of [".env", ".dev.vars"])
    writeFileSync(join(project, file), "SECRET=not-in-this-release\n");
  config({ ...cfg, kv_namespaces: [{ binding: "KV", id: "unused" }] });
  assert.throws(() => build(), /Unsupported Wrangler build settings: kv_namespaces/);
  config({ ...cfg, vars: { STORE: "occupied" } });
  assert.throws(() => build(), /STORE already exists/);
  config({ ...cfg, compatibility_flags: ["no_nodejs_compat"] });
  assert.throws(() => build(), /node:buffer/);
  config(cfg);
  writeFileSync(join(project, "legacy.cjs"), 'module.exports = () => require("node:buffer");');
  writeFileSync(
    join(project, "src.ts"),
    'import load from "./legacy.cjs"; export default {fetch(){return load()}}',
  );
  assert.throws(() => build(), /ESM import for node:buffer/);
  writeFileSync(join(project, "src.ts"), app);
  build();
  assert.throws(() => build(), /Move the existing release first/);
  const archive = join(root, "app.tar.gz");
  renameSync(join(project, name + ".tar.gz"), archive);
  const directArchive = join(root, "direct.tar.gz");
  writeFileSync(
    join(project, "direct.ts"),
    "export default { fetch(req, env) { return Response.json(Object.keys(env)) } };",
  );
  build("direct.ts");
  renameSync(join(project, name + ".tar.gz"), directArchive);
  rmSync(project, { force: true, recursive: true });
  function unpack(id, file = archive) {
    const cwd = join(root, id);
    mkdirSync(cwd);
    execFileSync("tar", ["-xzf", file], { cwd });
    const dir = join(cwd, name);
    assert.deepEqual(readdirSync(dir).sort(), [
      "LICENSE",
      "README.md",
      "app.bin",
      "objectd",
      "run",
      "workerd",
    ]);
    assert(!readFileSync(join(dir, "app.bin")).includes("not-in-this-release"));
    return dir;
  }
  const a = unpack("one"),
    b = unpack("two");
  console.log("PASS built, rejected unsupported settings and ran without a project or tools");
  const status = () => command(a, ["status"]);
  assert.equal(await command(a, ["init", "empty"]), "0:0");
  await assert.rejects(command(a, ["start", "0"]), /EPOCH:LSN/);
  // A Worker binding check cannot detect environment leakage to the host
  // process. Interpose a test executable before the real runtime starts.
  const engine = join(b, "workerd");
  renameSync(engine, engine + ".stock");
  writeFileSync(
    engine,
    '#!/bin/sh\nif [ -z "$RAMDB_BUCKET$AWS_SECRET_ACCESS_KEY" ]; then echo isolated >&2; fi\nexit 1\n',
    { mode: 0o700 },
  );
  await assert.rejects(
    command(b, ["start", "0:0"], { PORT: String(await available()) }),
    /isolated/,
  );
  renameSync(engine + ".stock", engine);
  const bin = join(b, "app.bin");
  const saved = readFileSync(bin);
  writeFileSync(bin, "corrupt");
  await assert.rejects(
    command(b, ["start", "0:0"], { PORT: String(await available()) }),
    /workerd exited/,
  );
  writeFileSync(bin, saved);
  assert.equal(await status(), "0:0");
  hold = true;
  timer = setTimeout(() => release.resolve(), 15000);
  const first = await start(a, "0:0");
  await Promise.race([entered.promise, first.ready.then(() => assert.fail("ready before claim"))]);
  let replied = false;
  const pending = first.fetch("/visit").then((r) => {
    replied = true;
    return r.json();
  });
  await delay(150);
  assert(!replied);
  hold = false;
  release.resolve();
  await first.ready;
  assert.deepEqual(await pending, [cfg.vars.LABEL, 7, 1, false, false]);
  assert.equal(await (await first.fetch("/", "POST")).json(), 1);
  assert.equal(await status(), "1:1");
  await assert.rejects(
    command(b, ["start", "1:1"], { PORT: String(first.port) }),
    /Address already in use/,
  );
  await assert.rejects(
    command(b, ["start", "1:0"], { PORT: String(await available()) }),
    /LSN changed/,
  );
  await assert.rejects(
    command(a, ["start", "1:1"], { PORT: String(await available()) }),
    /Cannot lock local state/,
  );
  assert.equal(await status(), "1:1");
  console.log("PASS failed load, busy port and stale claim, no HTTP before ownership");
  const second = await start(b, "1:1");
  await second.ready;
  assert.equal(await (await second.fetch()).json(), 1);
  assert.equal((await first.fetch()).status, 503);
  assert.equal((await first.fetch("/", "POST")).status, 503);
  assert.equal(await (await second.fetch("/", "POST")).json(), 2);
  assert.equal((await (await second.fetch("/visit")).json())[2], 1);
  await second.stop();
  await first.stop();
  const restarted = await start(a, "2:2");
  await restarted.ready;
  assert.equal(await (await restarted.fetch()).json(), 2);
  assert.equal((await (await restarted.fetch("/visit")).json())[2], 2);
  await restarted.stop();
  const direct = await start(unpack("direct", directArchive), "3:2");
  await direct.ready;
  assert.deepEqual(await (await direct.fetch()).json(), ["STORE"]);
  await direct.stop();
  console.log("PASS explicit entry with STORE only");
  clearTimeout(timer);
  entered = Promise.withResolvers();
  release = Promise.withResolvers();
  hold = true;
  timer = setTimeout(() => release.resolve(), 15000);
  const interrupted = await start(a, "4:2");
  await Promise.race([entered.promise, interrupted.ready.then(() => assert.fail("early claim"))]);
  const failed = assert.rejects(interrupted.ready, /Exited before listening/);
  assert.equal(await interrupted.stop(), 1);
  await failed;
  hold = false;
  release.resolve();
  assert.equal(await status(), "5:2");
  console.log("PASS interrupted claim and cleanup");
  console.log("PASS takeover, stale read/write rejection, SQLite isolation and restart");
} finally {
  clearTimeout(timer);
  release.resolve();
  await Promise.all([...active].map((h) => h.stop()));
  fixture.close();
  rmSync(root, { recursive: true, force: true });
}
