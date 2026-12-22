import assert from "node:assert/strict";
import { admin, available, shutdown, start } from "../tools/hosts.mjs";
import { bucket } from "./bucket.mjs";

export async function demo() {
  const fixture = await bucket();
  const { env } = fixture;
  const position = () => admin(env, "position");
  const claim = async () => start("worker", await available(), env, await position());
  async function counter(host, id, method = "GET") {
    const response = await fetch(host.url + "/" + id, { method });
    assert.equal(response.status, 200);
    return (await response.json()).count;
  }

  try {
    await admin(env, "init", "empty");
    const first = await claim();
    const ids = Array.from({ length: 12 }, (_, i) => "room-" + i);
    const burst = await Promise.all(ids.map(() => counter(first, "blue", "POST")));
    assert.deepEqual(
      burst.sort((a, b) => a - b),
      ids.map((_, i) => i + 1),
    );
    console.log("One counter       12 concurrent increments returned 1 through 12, once each.");

    const lsn = async () => Number((await position()).split(":")[1]);
    const before = await lsn();
    const rounds = 10;
    for (let n = 1; n <= rounds; n++) {
      const replies = await Promise.all(ids.map((id) => counter(first, id, "POST")));
      assert.deepEqual(
        replies,
        ids.map(() => n),
      );
    }
    const commits = (await lsn()) - before;
    const writes = ids.length * rounds;
    assert.ok(commits > 0 && commits < writes, "No shared commit observed");
    console.log(
      "12 counters       %d independent updates used %d commits on the loopback bucket.",
      writes,
      commits,
    );

    const next = await claim();
    assert.equal(await counter(next, "blue"), 12);
    for (const id of ids) assert.equal(await counter(next, id), rounds);
    console.log(
      "Fresh directory   All 13 counters recovered. Checking for expected ownership loss on the old host.",
    );
    const stale = await fetch(first.url + "/blue");
    assert.equal(stale.status, 503);
    assert.equal(await counter(next, "blue", "POST"), 13);
    console.log("Takeover          Former owner returned HTTP 503. New owner advanced blue to 13.");
  } finally {
    await shutdown();
    fixture.close();
  }
}
