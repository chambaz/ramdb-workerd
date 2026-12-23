import { buildSync } from "esbuild";
import { execFileSync } from "node:child_process";
import { readFileSync, copyFileSync } from "node:fs";
const cfg = JSON.parse(readFileSync("wrangler.json"));
execFileSync("node_modules/.bin/ramdb-workerd", ["build", "--target", "linux-x64"], {stdio:"inherit"});
execFileSync("tar", ["xzf", "ramdb-linux-x64.tar.gz"]);
buildSync({entryPoints:[cfg.main],bundle:true,format:"esm",target:"es2022",external:["cloudflare:*"],
  conditions:["workerd","worker"],outfile:"ramdb-linux-x64/worker.js"});
const dir = "ramdb-linux-x64/";
if (!readFileSync(dir+"app.bin").includes(readFileSync(dir+"worker.js")))
  throw Error("The two Worker bundles differ");
copyFileSync("stock.capnp", dir+"stock.capnp");
