import { objects, type Binding } from "@ramdb/runtime";

export default {
  async fetch(request: Request, env: { STORE: Binding }) {
    const id = new URL(request.url).pathname.slice(1);
    if (!/^[a-z0-9-]{1,40}$/.test(id)) return new Response("Try GET or POST /blue", { status: 404 });
    if (!["GET", "POST"].includes(request.method)) return new Response(null, { status: 405 });

    const counters = objects(env.STORE, () => ({ count: 0 }));
    try {
      const count =
        request.method === "POST"
          ? await counters.update(id, (draft) => ++draft.count)
          : (await counters.read(id)).count;
      return Response.json({ count }, { headers: { "Cache-Control": "no-store" } });
    } catch {
      return new Response("Outcome unknown. Retrying may increment twice.", { status: 503 });
    }
  },
};
