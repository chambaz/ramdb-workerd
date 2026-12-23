// The release contains only public application settings. Storage credentials
// travel separately on SSH stdin on the first deploy.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";

const usage = "Usage: ramdb-workerd deploy HOST (--init | --at EPOCH:LSN) [--env-file PATH]\n" +
  "       ramdb-workerd status|stop|ca HOST";

export function plan(args) {
  const [command, host, ...options] = args;
  if (!/^(?:[a-zA-Z0-9_.-]+@)?[a-zA-Z0-9][a-zA-Z0-9.-]*$/.test(host ?? "") || host.startsWith("-"))
    throw Error(usage);
  if (command !== "deploy") {
    if (options.length || !["stop", "status", "ca"].includes(command)) throw Error(usage);
    return { command, host };
  }
  const action = options.shift();
  const at = action === "--at" ? options.shift() : null;
  if (action !== "--init" && (action !== "--at" || !/^(0|[1-9]\d*):(0|[1-9]\d*)$/.test(at)))
    throw Error(usage);
  if (at && at.split(":").some(v => BigInt(v) >= 2n ** 64n)) throw Error(usage);
  if (options.length && (options.length !== 2 || options[0] !== "--env-file" || !options[1]))
    throw Error(usage);
  return { command, host, at, file: options[1] };
}

export function vm(args, build) {
  const { command, host, at, file } = plan(args);
  let config, settings, archive;
  if (command === "deploy") {
    console.log("Building the Worker for Linux x64...");
    const project = JSON.parse(readFileSync("ramdb.json", "utf8"));
    const { entry, ...rest } = project;
    config = rest;
    if (file) settings = readFileSync(file, "utf8");
    const tmp = mkdtempSync(".ramdb-deploy-");
    try {
      build(entry, "linux-x64", { directory: tmp, httpsProxy: true });
      archive = readFileSync(join(tmp, "ramdb-linux-x64.tar.gz"));
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  }
  if (archive) console.log("Uploading to " + host + "...");
  const script = readFileSync(new URL("./vm.py", import.meta.url));
  const input = Buffer.concat([
    script,
    Buffer.from(JSON.stringify({ command, at, config, settings, size: archive?.length }) + "\n"),
    archive ?? Buffer.alloc(0),
  ]);
  const cfg = process.env.RAMDB_SSH_CONFIG;
  try {
    execFileSync("ssh", [
      "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes", ...(cfg ? ["-F", cfg] : []),
      host, "sudo -n python3 -c 'import sys; exec(sys.stdin.buffer.read(" + script.length + "))'",
    ], { input, stdio: ["pipe", "inherit", "inherit"] });
  } catch {
    throw Error(command === "deploy" || command === "stop"
      ? "Check the host and run ramdb-workerd status " + host + " before another claim."
      : "Check SSH access, passwordless sudo and the host configuration.");
  }
}
