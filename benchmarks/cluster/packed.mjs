// Control: one SQLite Durable Object owns every key, like one RamDB pool.
// Keep the HTTP handler, record encoding and update function identical.
import { buildSync } from "esbuild";
import { readFileSync, writeFileSync } from "node:fs";
const source = readFileSync("app.ts", "utf8")
  .replace("visit(write: boolean)", "visit(id: string, write: boolean)")
  .replace('kv.get("value")', "kv.get(id)")
  .replace('kv.put("value",', "kv.put(id,")
  .replace("getByName(id).visit(write)", 'getByName("pool").visit(id, write)');
const dir = "ramdb-linux-x64/";
buildSync({
  stdin: { contents: source, loader: "ts", resolveDir: process.cwd() },
  bundle: true, format: "esm", target: "es2022", external: ["cloudflare:*"],
  conditions: ["workerd", "worker"], outfile: dir + "packed.js"
});
const config = readFileSync("stock.capnp", "utf8").replace('embed "worker.js"', 'embed "packed.js"');
writeFileSync(dir + "packed.capnp", config);
