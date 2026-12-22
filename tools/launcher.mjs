import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, copyFileSync, renameSync, writeFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { admin, shutdown, start, workerd } from "./hosts.mjs";

function build(native, command) {
  const remote = command !== "native" && command !== "dev";
  const target = process.env.CARGO_TARGET_DIR ?? "target";
  // A failed rebuild must not leave an older Worker eligible for takeover.
  rmSync("dist/ready", { force: true });
  const args = ["build", "--locked", "--release", "--bins"];
  if (remote) args.push("--features", "s3");
  execFileSync("cargo", args, { stdio: "inherit" });
  mkdirSync("dist", { recursive: true });
  function install(file, name) {
    copyFileSync(join(target, "release", file), "dist/" + name + ".new");
    renameSync("dist/" + name + ".new", "dist/" + name);
  }
  if (native) install(native, "native");
  if (command === "native") return;
  execFileSync(process.execPath, ["node_modules/typescript/bin/tsc"], { stdio: "inherit" });
  const compiled = execFileSync(workerd(), ["compile", "--config-only", "workerd.capnp"], { env: {} });
  writeFileSync("dist/app.bin.new", compiled);
  renameSync("dist/app.bin.new", "dist/app.bin");
  install("objectd", "objectd");
  if (remote) writeFileSync("dist/ready", "");
}

export function run({ title, native, demo, test }) {
  process.umask(0o077);
  const [command, arg, host, ...extra] = process.argv.slice(2);
  const { RAMDB_BUCKET: bucket, RAMDB_PREFIX: prefix, PORT = "8787" } = process.env;
  const port = Number(PORT);
  const local = { PATH: process.env.PATH };

  async function main() {
    if (extra.length || (host && command !== "start")) throw Error("Unexpected arguments.");
    if (command === "init" || command === "status" || command === "start") {
      if (!bucket || !prefix || !/^[a-zA-Z0-9_-]+(\/[a-zA-Z0-9_-]+)*$/.test(prefix))
        throw Error("Set RAMDB_BUCKET and a dedicated RAMDB_PREFIX.");
      if (!existsSync("dist/ready")) throw Error("Run npm run build first.");
      if (command === "init" || command === "status") {
        if (command === "init" ? !["empty", "local"].includes(arg) : arg !== undefined)
          throw Error("Use bucket:init -- local or bucket:init -- empty. Status takes no arguments.");
        console.log(await admin(process.env, command === "status" ? "position" : "init", arg));
        return;
      }
      if (
        !/^(0|[1-9]\d{0,19}):(0|[1-9]\d{0,19})$/.test(arg ?? "") ||
        (host && host !== "worker" && !(native && host === "native"))
      )
        throw Error(
          "Use npm start -- EPOCH:LSN" +
            (native ? " [worker|native]" : "") +
            ". Verify the position before takeover.",
        );
    } else {
      if (
        arg !== undefined ||
        !(["dev", "demo", "test", "build"].includes(command) || (native && command === "native"))
      )
        throw Error("Unknown command or unexpected arguments.");
      build(native, command);
      if (command === "build") return;
    }
    if (!/^[1-9]\d{0,4}$/.test(PORT) || port > 65535) throw Error("Invalid PORT");
    if (command === "demo") return demo(port);
    if (command === "test") return test();
    const kind = command === "native" ? "native" : (host ?? "worker");
    const session = await start(kind, port, command === "start" ? process.env : local, arg);
    console.log(
      `${title}   ${session.url}   ${kind === "worker" ? "stock workerd" : "native Rust"}   ${arg ? bucket + "/" + prefix : ".ramdb"}`,
    );
    throw await session.exited;
  }

  let stopping = false;
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"])
    process.on(signal, async () => {
      if (stopping) return;
      stopping = true;
      await shutdown();
      if (command === "init" || command === "status" || command === "start")
        console.error("Interrupted. Check bucket:status before the next claim.");
      process.exit(signal === "SIGINT" ? 130 : 1);
    });
  main().catch(async (error) => {
    if (!stopping) {
      console.error(command === "test" ? error : error.message);
      await shutdown();
      process.exitCode = 1;
    }
  });
}
