import { run } from "./launcher.mjs";
run({
  title: "RamDB on stock workerd",
  demo: async () => (await import("../demo/counters.mjs")).demo(),
  test: async () => (await import("../tests/check.mjs")).check(),
});
