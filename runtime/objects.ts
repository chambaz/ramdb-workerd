import { waitUntil } from "./lifetime.js";

// Private workerd service binding. Only trusted code may access the binding.
export interface Binding {
  fetch(url: string, init?: RequestInit): Promise<Response>;
}

function checkId(id: string) {
  if (typeof id !== "string" || !/^[a-z0-9-]{1,40}$/.test(id)) throw Error("Invalid ID");
}

function encode(value: object) {
  return JSON.stringify(value, function (key, item) {
    // The owner accepts Unicode scalar values. Isolate a malformed edit
    // before it can make every other decision in the group unpublishable.
    if (/[\uD800-\uDFFF]/u.test(key) || (typeof item === "string" && /[\uD800-\uDFFF]/u.test(item)))
      throw Error("Invalid Unicode");
    const raw = this[key];
    if (raw !== null && typeof raw === "object") {
      const proto = Object.getPrototypeOf(raw);
      if (
        (!Array.isArray(raw) && proto !== Object.prototype && proto !== null) ||
        (Array.isArray(raw) && Object.keys(raw).length !== raw.length) ||
        typeof raw.toJSON === "function" ||
        Object.getOwnPropertySymbols(raw).length
      ) {
        throw Error("Expected plain JSON");
      }
    }
    if (
      typeof item === "number" &&
      (!Number.isFinite(item) || (Number.isInteger(item) && !Number.isSafeInteger(item)))
    )
      throw Error("Invalid JSON number");
    if (["undefined", "function", "symbol"].includes(typeof item)) throw Error("Non-JSON data");
    return item;
  });
}

// Only encoded JSON crosses request contexts. Each callback keeps its own
// draft and reply, even when it returns the draft itself.
type State = { json: string | null; changed: boolean };

function attempt() {
  let start!: (value: State | null) => void;
  const end = new Promise<State | null>((resolve) => {
    start = resolve;
  });
  return { start, end };
}

type Batch = {
  binding: Binding;
  open: boolean;
  rounds: ReturnType<typeof attempt>[];
  committed: Promise<void>;
};

const lanes = new Map<string, { last: Batch; count: number }>();
const maxPerObject = 32;
const maxPending = 1024;
let pending = 0;

async function load(binding: Binding, id: string) {
  const response = await binding.fetch("http://store/" + id);
  if (response.status !== 200) throw Error("Read unavailable");
  const { version, data } = (await response.json()) as { version: string; data: object | null };
  if (typeof version !== "string" || typeof data !== "object" || Array.isArray(data))
    throw Error("Invalid record");
  if (data === null && !version.endsWith(":0")) throw Error("Missing object data");
  return { version, data };
}

async function publish(id: string, batch: Batch) {
  // Freeze before the GET. Even an all-no-op batch must read after admission.
  batch.open = false;
  let started = 0;
  try {
    for (const round of batch.rounds) {
      const { version, data } = await load(batch.binding, id);
      const json = data === null ? null : encode(data);
      round.start({ json, changed: false });
      started++;
      const state = await round.end;
      if (!state) throw Error("Missing decision");
      if (!state.changed) return;
      const result = await batch.binding.fetch("http://store/" + id, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: '{"version":' + JSON.stringify(version) + ',"data":' + state.json + "}",
      });
      if (result.status === 204) return;
      if (result.status !== 409) break;
    }
    throw Error("Update unavailable");
  } finally {
    // Retire unused continuations without running any more callbacks.
    for (const round of batch.rounds.slice(started)) {
      round.start(null);
      await round.end;
    }
  }
}

function enqueue<R>(
  binding: Binding,
  id: string,
  apply: (state: State) => { state: State; reply: R },
): Promise<R> {
  const lane = lanes.get(id);
  if (pending >= maxPending || (lane && lane.count >= maxPerObject)) throw Error("Update queue full");
  let batch = lane?.last;
  // Different wrappers share FIFO order, never data or authorization.
  if (!batch?.open || batch.binding !== binding) {
    const prior = batch?.committed.catch(() => {}) ?? Promise.resolve();
    const next: Batch = {
      binding,
      open: true,
      rounds: [attempt(), attempt()],
      committed: prior.then(() => publish(id, next)),
    };
    batch = next;
  }

  const entry = lane ?? { last: batch, count: 0 };
  entry.last = batch;
  entry.count++;
  lanes.set(id, entry);
  pending++;
  let finish!: () => R;
  // Register in the caller's own request, not the publisher's. A confirmed
  // conflict replays the same frozen list and replaces all tentative results.
  for (const round of batch.rounds) {
    round.end = round.end.then((state) => {
      if (!state) return null;
      try {
        const { reply, state: next } = apply(state);
        finish = () => reply;
        return next;
      } catch (error) {
        finish = () => {
          throw error;
        };
        return state;
      }
    });
  }
  const result = batch.committed
    .then(() => finish())
    .finally(() => {
      pending--;
      if (--entry.count === 0) lanes.delete(id);
    });
  waitUntil(
    result.then(
      () => {},
      () => {},
    ),
  );
  return result;
}

/** One dedicated binding per trusted JSON schema. Use a fresh initial object. */
export function objects<T extends object>(binding: Binding, initial: () => T) {
  function draft(data: object | null): T {
    const value = data ?? initial();
    if (!value || typeof value !== "object" || Array.isArray(value))
      throw Error("Expected a JSON object");
    return value as T;
  }
  return {
    async read(id: string): Promise<T> {
      checkId(id);
      return draft((await load(binding, id)).data);
    },

    // No external effects. One confirmed conflict can run decide twice.
    async update<R>(
      id: string,
      decide: (draft: T) => R extends PromiseLike<unknown> ? never : R,
    ): Promise<R> {
      checkId(id);
      return enqueue<R>(binding, id, (state) => {
        const value = draft(state.json === null ? null : JSON.parse(state.json));
        const before = state.json ?? encode(value);
        const reply = decide(value);
        if (typeof (reply as { then?: unknown } | null)?.then === "function")
          throw Error("Updates must be synchronous");
        const after = encode(value);
        return { reply, state: before === after ? state : { json: after, changed: true } };
      });
    },
  };
}
