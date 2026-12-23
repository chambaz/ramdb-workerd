import assert from "node:assert/strict";
import { plan } from "../npm/vm.mjs";

for (const args of [
  "deploy blue", "deploy blue --at", "deploy blue --at 01:2",
  "deploy blue --at 1:18446744073709551616", "deploy blue --init --at 1:0",
  "deploy -F --init", "deploy root@-o --init", "deploy blue --init --env-file",
  "stop blue --at 1:2", "ca blue more", "status bad/host",
]) assert.throws(() => plan(args.split(" ")), /Usage/);
assert.deepEqual(plan(["deploy", "ubuntu@vm", "--at", "2:3", "--env-file", "private"]), {
  command: "deploy", host: "ubuntu@vm", at: "2:3", file: "private",
});
assert.equal(plan(["deploy", "blue", "--init"]).at, null);
console.log("PASS explicit VM deployment arguments");
