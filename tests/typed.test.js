import assert from "node:assert/strict";
import test from "node:test";
import { counter, defineStore, integer, set } from "../dist/runtime/typed.js";

const fields = { stock: counter({ min: 0 }), price: integer(), names: set() };
const store = defineStore(fields);
const opts = { id: "order" };

test("one operation, no callback read or automatic retry", async () => {
  const requests = [];
  const db = store.bind({
    async fetch(url, init) {
      requests.push([url, init.method, JSON.parse(init.body)]);
      throw Error("lost reply");
    },
  });
  await assert.rejects(db.decrement(7, { stock: 1 }, opts), { code: "outcome_unknown" });
  assert.deepEqual(requests, [
    [
      "http://store/typed/v1/submit",
      "POST",
      {
        schema: fields,
        key: 7,
        id: "order",
        op: { kind: "decrement", field: "stock", by: 1 },
      },
    ],
  ]);
});

test("invalid JS input does not reach storage", async () => {
  const db = store.bind({ fetch: assert.fail });
  assert.throws(() => counter({ min: 1 }), { code: "invalid" });
  assert.throws(() => counter({ minimum: 0 }), { code: "invalid" });
  assert.throws(() => defineStore(null), { code: "invalid" });
  for (const call of [
    db.read(0xffffffff),
    db.assign(1, { stock: 3 }, opts),
    db.increment(7, { stock: 0 }, opts),
    db.increment(7, { stock: 2 ** 53 }, opts),
    db.add(7, { names: "😀".repeat(13) }, opts),
    db.remove(7, { names: "\ud800" }, opts),
    db.assign(7, { price: 1 }, { id: "" }),
  ])
    await assert.rejects(call, { code: "invalid" });
});

test("malformed responses cannot confirm a write or a read", async () => {
  for (const data of [[], { status: "applied" }, { status: "rejected", reason: "oops" }]) {
    const db = store.bind({ fetch: async () => Response.json(data) });
    await assert.rejects(db.read(7), { code: "unavailable" });
    await assert.rejects(db.increment(7, { stock: 1 }, opts), { code: "outcome_unknown" });
  }
});

test("only explicit refusal guarantees a write was not admitted", async () => {
  for (const [code, expected] of [
    ["busy", "busy"],
    ["unavailable", "outcome_unknown"],
  ]) {
    const db = store.bind({ fetch: async () => Response.json({ code }, { status: 503 }) });
    await assert.rejects(db.increment(7, { stock: 1 }, opts), { code: expected });
  }
});
