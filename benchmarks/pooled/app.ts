import { DurableObject } from "cloudflare:workers";
import { objects, type Binding } from "ramdb-workerd";

type State = { body: string; count: number; id: number };
function payload(i: number, size: number) {
  let x = i + 1;
  const bytes = new Uint8Array(size);
  for (let j = 0; j < size; j++) {
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    bytes[j] = 48 + (x & 63);
  }
  return new TextDecoder().decode(bytes);
}

function visit(s: State, i: number, size: number, write: boolean) {
  if (s.id !== i || s.body.length !== size) throw Error("bad seed");
  return write ? ++s.count : s.count;
}

export class Counter extends DurableObject {
  seed(start: number, size: number) {
    const kv = this.ctx.storage.kv;
    for (let i = start; i < start + 512; i++)
      kv.put("k" + i, { body: payload(i, size), count: 0, id: i });
    return 512;
  }
  access(i: number, size: number, write: boolean) {
    const key = "k" + i;
    const kv = this.ctx.storage.kv;
    const state = kv.get(key) as State;
    const count = visit(state, i, size, write);
    if (write) kv.put(key, state);
    return count;
  }
}

export default {
  async fetch(req: Request, env: { STORE?: Binding }, ctx) {
    const [, op, index, bytes] = new URL(req.url).pathname.split("/");
    const i = Number(index), size = Number(bytes);
    const write = req.method === "POST";
    let count: number;
    if (env.STORE) {
      const pool = objects<State>(env.STORE, () => { throw Error("absent"); });
      count = write ? await pool.update("k" + i, s => visit(s, i, size, true))
                    : visit(await pool.read("k" + i), i, size, false);
    } else {
      const pool = ctx.exports.Counter.getByName("pool");
      count = op === "seed" ? await pool.seed(i, size) : await pool.access(i, size, write);
    }
    return new Response(String(count));
  }
};
