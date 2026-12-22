// Run Wrangler in a child so the same supervisor owns both launch modes.
import { realpathSync, existsSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve, join } from "node:path";

const [socket, port, mode] = process.argv.slice(2);
const project = createRequire(resolve("package.json"));
async function run() {
  let path;
  try {
    path = project.resolve("wrangler");
  } catch {
    throw Error("Install Wrangler in this project or pass an entry file for standalone dev.");
  }
  const { version } = project("wrangler/package.json");
  const [major, minor] = version.split(".").map(Number);
  if (major !== 4 || minor < 124)
    throw Error("Unsupported Wrangler version " + version + ". Tested with 4.124.0 and 4.176.0.");
  const { unstable_readConfig, unstable_DevEnv } = project(path);
  const config = unstable_readConfig({}, { useRedirectIfAvailable: true });
  if (!config.configPath) throw Error("Run dev from a Wrangler project or pass a Worker entry file.");
  if (mode === "bucket" && !config.main) throw Error("Bucket start requires a Worker entry point.");
  if (config.site) throw Error("Legacy Workers Sites cannot serve the RamDB project directory.");
  if (config.no_bundle) throw Error("The RamDB import needs Wrangler bundling. Remove no_bundle.");
  if (config.connect?.length)
    throw Error("RamDB dev supports HTTP only. Remove TCP/UDP connect triggers.");
  if (config.containers?.length) throw Error("RamDB dev does not start containers.");

  // Wrangler passes fetchers through to Miniflare's serviceBindings. Use its
  // native external service so workerd talks directly to the private socket.
  const store = { type: "fetcher", fetcher: { external: { address: "unix:" + socket, http: {} } } };
  // Wrangler normally forwards requests as soon as reloadComplete arrives.
  // Keep the first load paused until the storage owner has claimed the bucket.
  const loaded = Promise.withResolvers();
  class StagedWorker extends unstable_DevEnv {
    active = false;
    dispatch(event) {
      if (!this.active && event.type === "reloadComplete") {
        loaded.resolve(event);
        return;
      }
      super.dispatch(event);
    }
  }
  const raw = new StagedWorker();
  const worker = await raw.startWorker({
    config,
    sendMetrics: false,
    defaultBindings: { STORE: store },
    dev: {
      remote: false,
      watch: false,
      inspector: false,
      enableContainers: false,
      server: { hostname: "127.0.0.1", port: Number(port), secure: false },
    },
  });

  let stopping;
  const stop = (code) => (stopping ??= raw.teardown().finally(() => process.exit(code)));
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.once(signal, () => stop(0));
  process.once("disconnect", () => stop(1));
  const failed = (event) => {
    console.error(event.cause?.message ?? event.message ?? event.reason);
    stop(1);
  };
  raw.on("error", failed);
  raw.on("buildFailed", failed);
  if (worker.config.bindings.STORE !== store || config.secrets?.required?.includes("STORE")) {
    console.error("STORE already exists in the Wrangler project. RamDB needs a free STORE binding.");
    return stop(1);
  }
  // Wrangler resolves this path after the project's custom build has run.
  const directory = worker.config.assets?.directory;
  if (directory) {
    const assets = join(realpathSync(directory), "/");
    const data = join(existsSync(".ramdb") ? realpathSync(".ramdb") : resolve(".ramdb"), "/");
    if (data.startsWith(assets) || assets.startsWith(data)) {
      console.error("Keep .ramdb outside the static assets directory.");
      return stop(1);
    }
  }
  // The HTTP proxy can listen before the user's module has loaded.
  const [, event] = await Promise.all([worker.ready, loaded.promise]);
  if (stopping) return;
  if (mode === "bucket") {
    // Exercise the private proxy API before changing ownership.
    await raw.proxy.runtimeMessageMutex.drained();
    if (stopping) return;
    const go = new Promise((resolve) => process.once("message", resolve));
    process.send("PREPARED");
    if ((await go) !== "ACTIVATE") throw Error("Expected storage activation");
  }
  if (stopping) return;
  raw.active = true;
  raw.dispatch(event);
  await raw.proxy.runtimeMessageMutex.drained();
  if (!stopping) process.send("READY");
}

run().catch((error) => {
  console.error(error.cause?.message ?? error.message);
  process.exit(1);
});
