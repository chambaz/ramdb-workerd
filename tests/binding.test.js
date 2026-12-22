import { test } from "node:test";
import assert from "node:assert/strict";
import { objects } from "../dist/runtime/objects.js";

function fixture(put) {
  let reads = 0,
    writes = 0;
  const pool = objects(
    {
      async fetch(url, options) {
        if (!options) return Response.json({ version: "4:" + reads, data: { points: reads++ } });
        return put(++writes, JSON.parse(options.body));
      },
    },
    () => ({ points: 0 }),
  );
  return { pool, counts: () => [reads, writes] };
}
const increment = (room) => ++room.points;

test("no reply until the conditional update succeeds", async () => {
  const { promise, resolve } = Promise.withResolvers();
  const { pool, counts } = fixture(() => promise);
  let visible = false;
  const pending = pool.update("a", increment).then((n) => {
    visible = true;
    return n;
  });
  await new Promise(setImmediate);
  assert.deepEqual(counts(), [1, 1]);
  assert.equal(visible, false);
  resolve(new Response(null, { status: 204 }));
  assert.equal(await pending, 1);
});

test("conflict recomputes from a new read, at most once", async () => {
  const { pool, counts } = fixture((i, row) => {
    assert.deepEqual(row, { version: "4:" + (i - 1), data: { points: i } });
    return new Response(null, { status: i === 1 ? 409 : 204 });
  });
  assert.equal(await pool.update("a", increment), 2);
  assert.deepEqual(counts(), [2, 2]);
  const busy = fixture(() => new Response(null, { status: 409 }));
  await assert.rejects(busy.pool.update("a", increment));
  assert.deepEqual(busy.counts(), [2, 2]);
});

test("no retry of a lost or unavailable publication", async () => {
  for (const fail of [
    () => {
      throw Error("reset");
    },
    () => new Response(null, { status: 503 }),
  ]) {
    const { pool, counts } = fixture(fail);
    await assert.rejects(pool.update("a", increment));
    assert.deepEqual(counts(), [1, 1]);
  }
});

test("decisions use fresh state, errors never publish", async () => {
  const { pool, counts } = fixture(() => assert.fail());
  assert.equal(await pool.update("a", (r) => r.points), 0);
  assert.equal((await pool.read("a")).points, 1);
  await assert.rejects(
    pool.update("a", (r) => {
      r.points++;
      throw Error("abort");
    }),
  );
  await assert.rejects(pool.update("a", async (r) => ++r.points));
  await assert.rejects(pool.update("a", (r) => (r.points = Infinity)));
  await assert.rejects(pool.read("../a"));
  assert.deepEqual(counts(), [5, 0]);
});

test("a non-JSON change cannot disappear behind the no-op check", async () => {
  const map = objects(
    {
      async fetch() {
        return Response.json({ version: "0:0", data: null });
      },
    },
    () => ({ scores: new Map() }),
  );
  await assert.rejects(
    map.update("a", (r) => {
      r.scores.set("p1", 42);
      return 42;
    }),
  );
  const { pool, counts } = fixture(() => assert.fail());
  await assert.rejects(pool.update("a", (r) => (r.created = new Date())));
  assert.deepEqual(counts(), [1, 0]);
});

test("unreadable existing state never becomes a new object", async () => {
  const store = objects(
    {
      async fetch() {
        return Response.json({ version: "1:42", data: null });
      },
    },
    () => ({ points: 0 }),
  );
  await assert.rejects(store.read("a"));
});

test("same ID queues across request handles, with independent reads and other IDs", async () => {
  const { promise, resolve } = Promise.withResolvers();
  const state = new Map();
  const events = [];
  function handle() {
    return objects(
      {
        async fetch(url, init) {
          const id = new URL(url).pathname.slice(1);
          const points = state.get(id) ?? 0;
          events.push(id + (init ? ":put" : ":read"));
          if (!init) return Response.json({ version: "1:" + points, data: { points } });
          const edit = JSON.parse(init.body);
          assert.equal(edit.version, "1:" + points);
          if (id === "a" && !points) await promise;
          state.set(id, edit.data.points);
          return new Response(null, { status: 204 });
        },
      },
      () => ({ points: 0 }),
    );
  }
  const first = handle().update("a", increment);
  const second = handle().update("a", increment);
  const third = handle().update("a", increment);
  await new Promise(setImmediate);
  assert.deepEqual(events, ["a:read", "a:put"]);
  assert.equal((await handle().read("a")).points, 0);
  assert.equal(await handle().update("b", increment), 1);
  resolve();
  assert.deepEqual(await Promise.all([first, second, third]), [1, 2, 3]);
  assert.deepEqual(events.slice(-4), ["a:read", "a:put", "a:read", "a:put"]);
});

test("an uncertain write releases no tentative results and does not replay", async () => {
  const { pool, counts } = fixture((i) => new Response(null, { status: i === 1 ? 503 : 204 }));
  const calls = [
    increment,
    (r) => r.points,
    (r) => {
      throw Error("seen " + r.points);
    },
    increment,
  ];
  await Promise.all(calls.map((fn) => assert.rejects(pool.update("a", fn), /Update unavailable/)));
  assert.deepEqual(counts(), [1, 1]);
  assert.equal(await pool.update("a", increment), 2);
  assert.deepEqual(counts(), [2, 2]);
});

test("each reply sees its own prefix and waits for the final conditional write", async () => {
  const gate = Promise.withResolvers();
  const { pool, counts } = fixture((i, row) => {
    assert.deepEqual(row, { version: "4:0", data: { points: 2 } });
    return gate.promise;
  });
  const edit = (r) => {
    r.points++;
    return r;
  };
  const calls = [
    edit,
    (r) => {
      r.points = 99;
      throw Error("abort");
    },
    (r) => r.points,
    (r) => {
      r.points = Infinity;
    },
    edit,
  ];
  let settled = 0;
  const pending = Promise.allSettled(calls.map((fn) => pool.update("a", fn).finally(() => settled++)));
  await new Promise(setImmediate);
  assert.deepEqual(counts(), [1, 1]);
  assert.equal(settled, 0);
  gate.resolve(new Response(null, { status: 204 }));
  const replies = await pending;
  assert.deepEqual(
    replies.map((r) => r.reason?.message ?? r.value),
    [{ points: 1 }, "abort", 1, "Invalid JSON number", { points: 2 }],
  );
});

test("only a confirmed conflict recomputes the entire group once", async () => {
  for (const last of [204, 409]) {
    const { pool, counts } = fixture((i, row) => {
      assert.deepEqual(row, { version: "4:" + (i - 1), data: { points: i + 1 } });
      return new Response(null, { status: i === 1 ? 409 : last });
    });
    const calls = [
      increment,
      (r) => {
        if (r.points === 1) throw Error("discard me");
        return r.points;
      },
      increment,
    ];
    const replies = await Promise.allSettled(calls.map((fn) => pool.update("a", fn)));
    if (last === 204)
      assert.deepEqual(
        replies.map((r) => r.value),
        [2, 2, 3],
      );
    else for (const reply of replies) assert.match(reply.reason.message, /Update unavailable/);
    assert.deepEqual(counts(), [2, 2]);
  }
});

test("an unchanged group freezes before GET and a later caller gets a new read", async () => {
  const gate = Promise.withResolvers();
  let reads = 0;
  const binding = {
    async fetch(_, options) {
      assert.equal(options, undefined);
      const n = ++reads;
      if (n === 1) await gate.promise;
      return Response.json({ version: n + ":0", data: null });
    },
  };
  const read = (n) => objects(binding, () => ({ points: n })).update("a", (r) => r.points);
  const first = [read(7), read(8)];
  await new Promise(setImmediate);
  assert.equal(reads, 1);
  const next = read(9);
  gate.resolve();
  assert.deepEqual(await Promise.all([...first, next]), [7, 8, 9]);
  assert.equal(reads, 2);
});

test("even offsetting changes must pass the write fence", async () => {
  const { pool, counts } = fixture((_, row) => {
    assert.equal(row.data.points, 0);
    return new Response(null, { status: 204 });
  });
  assert.deepEqual(
    await Promise.all([pool.update("a", increment), pool.update("a", (r) => --r.points)]),
    [1, 0],
  );
  assert.deepEqual(counts(), [1, 1]);
});

test("per-ID and module bounds reject before reading and recover on drain", async () => {
  const { promise, resolve } = Promise.withResolvers();
  const { pool, counts } = fixture(() => promise);
  const batch = (id) => Array.from({ length: 32 }, () => pool.update(id, increment));
  const pending = batch("a");
  await assert.rejects(pool.update("a", increment), /queue full/);
  for (let i = 1; i < 32; i++) pending.push(...batch("id" + i));
  await assert.rejects(pool.update("new", increment), /queue full/);
  assert.equal(counts()[0], 32);
  resolve(new Response(null, { status: 204 }));
  await Promise.all(pending);
  assert.deepEqual(counts(), [32, 32]);
  await pool.update("a", increment);
  assert.deepEqual(counts(), [33, 33]);
});

test("invalid Unicode cannot poison neighboring decisions", async () => {
  const { pool, counts } = fixture((_, row) => {
    assert.deepEqual(row.data, { points: 2, name: "🌙" });
    return new Response(null, { status: 204 });
  });
  const a = pool.update("a", increment);
  const badKey = assert.rejects(
    pool.update("a", (r) => (r["\ud800"] = 1)),
    /Invalid Unicode/,
  );
  const badValue = assert.rejects(
    pool.update("a", (r) => (r.name = "\udc00")),
    /Invalid Unicode/,
  );
  const b = pool.update("a", (r) => {
    r.name = "🌙";
    return increment(r);
  });
  assert.deepEqual(await Promise.all([a, b]), [1, 2]);
  await Promise.all([badKey, badValue]);
  assert.deepEqual(counts(), [1, 1]);
});

test("named array properties cannot disappear on a successful update", async () => {
  const { pool, counts } = fixture(() => Response.json(null));
  await assert.rejects(
    pool.update("a", (draft) => {
      draft.users = [];
      draft.users.bob = 4;
    }),
    /plain JSON/,
  );
  assert.equal(counts()[1], 0);
});
