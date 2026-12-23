import { DurableObject } from "cloudflare:workers";
import { objects, type Binding } from "ramdb-workerd";

type State = { count: number };
const initial = (): State => ({ count: 0 });
const add = (state: State) => ++state.count;

export class Counter extends DurableObject {
  visit(write: boolean) {
    const kv = this.ctx.storage.kv;
    const state = (kv.get("value") as State | undefined) ?? initial();
    if (write) {
      add(state);
      kv.put("value", state);
    }
    return state.count;
  }
}

export default {
  async fetch(request: Request, env: { STORE?: Binding }, ctx) {
    const id = new URL(request.url).pathname.slice(1);
    if (!/^[a-z0-9-]{1,40}$/.test(id)) return new Response(null, { status: 400 });
    const write = request.method === "POST";
    if (!write && request.method !== "GET") return new Response(null, { status: 405 });
    let count: number;
    if (env.STORE) {
      const counters = objects(env.STORE, initial);
      count = write ? await counters.update(id, add) : (await counters.read(id)).count;
    } else {
      count = await ctx.exports.Counter.getByName(id).visit(write);
    }
    return Response.json({ count });
  },
};
