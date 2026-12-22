#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { accessSync, copyFileSync, existsSync, mkdtempSync, rmSync } from "node:fs";
import { buildSync } from "esbuild";
import { admin, start, supervise, workerd } from "./hosts.mjs";

process.umask(0o077);
const [command, arg, entry, ...extra] = process.argv.slice(2);
const help = `Usage: ramdb-workerd dev [worker.ts|js]
       ramdb-workerd init local|empty
       ramdb-workerd status
       ramdb-workerd start EPOCH:LSN [worker.ts|js]

dev starts workerd and a local store in .ramdb/ on 127.0.0.1 (PORT defaults to 8787).
Omit the entry file to use the current project’s Wrangler config and bindings.
The other commands use RAMDB_BUCKET, RAMDB_PREFIX and the owner's AWS environment.
Verify the expected position before a takeover. See the package README.`;

// Keep compile output out of the project's dist and never reuse an old bundle.
function compile(file) {
  const tmp = mkdtempSync("/tmp/ramdb-build-");
  try {
    accessSync(file);
    buildSync({
      entryPoints: [file],
      outfile: tmp + "/worker.js",
      bundle: true,
      format: "esm",
      target: "es2022",
      external: ["cloudflare:*"],
      conditions: ["workerd", "worker"],
      loader: { ".html": "text", ".txt": "text" },
    });
    copyFileSync(new URL("worker.capnp", import.meta.url), tmp + "/worker.capnp");
    return execFileSync(workerd(), ["compile", "--config-only", "worker.capnp"], {
      cwd: tmp,
      env: {},
      maxBuffer: 32 * 1024 * 1024,
    });
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

supervise(command, async () => {
  if (!command || ["--help", "-h"].includes(command)) return console.log(help);
  const remote = command !== "dev";
  if (
    extra.length ||
    !(
      (command === "dev" && entry === undefined) ||
      (command === "init" && ["local", "empty"].includes(arg) && entry === undefined) ||
      (command === "status" && arg === undefined) ||
      (command === "start" && /^(0|[1-9]\d{0,19}):(0|[1-9]\d{0,19})$/.test(arg) && entry !== "")
    )
  )
    throw Error(help);

  const { RAMDB_BUCKET: bucket, RAMDB_PREFIX: prefix, PORT = "8787" } = process.env;
  if (remote && (!bucket || !prefix || !/^[a-zA-Z0-9_-]+(\/[a-zA-Z0-9_-]+)*$/.test(prefix)))
    throw Error("Set RAMDB_BUCKET and a dedicated RAMDB_PREFIX.");
  const platform = process.platform + "-" + process.arch;
  const binary = new URL("./objectd-" + platform, import.meta.url);
  try {
    accessSync(binary);
  } catch {
    throw Error("This tarball does not include objectd for " + platform + ".");
  }
  if (command === "init" || command === "status") {
    console.log(await admin(process.env, command === "init" ? "init" : "position", arg, binary));
    return;
  }
  if (!/^[1-9]\d{0,4}$/.test(PORT) || Number(PORT) > 65535) throw Error("Invalid PORT");
  const file = remote ? entry : arg;
  const wrangler = file === undefined;
  if (wrangler) {
    if (!["wrangler.jsonc", "wrangler.json", "wrangler.toml"].some(existsSync))
      throw Error("Run from the directory with your Wrangler config or pass an entry file.");
    if (process.env.CLOUDFLARE_ENV)
      throw Error(
        "RamDB supports the default Wrangler environment only. Unset CLOUDFLARE_ENV to use it.",
      );
  }
  const options = wrangler ? { wrangler: true } : { bundle: compile(file) };
  const host = await start(
    "worker",
    Number(PORT),
    remote ? process.env : { PATH: process.env.PATH },
    remote ? arg : undefined,
    { binary, ...options },
  ).catch((error) => {
    if (remote)
      console.error(
        "Ownership may have changed. Run npx ramdb-workerd status before attempting another claim.",
      );
    throw error;
  });
  if (wrangler) {
    console.log(
      remote
        ? "Only env.STORE uses the bucket. Other Wrangler bindings keep their local state."
        : "RamDB added env.STORE to the local Wrangler bindings.",
    );
  }
  console.log(`Listening on ${host.url}   STORE = ${remote ? bucket + "/" + prefix : ".ramdb/"}`);
  throw await host.exited;
});
