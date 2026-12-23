// Local demo only: anyone on loopback can restock or buy.
import { counter, defineStore, integer, set, StoreError, type Binding } from "ramdb-workerd/typed";

const inventory = defineStore({
  stock: counter({ min: 0 }),
  price: integer(),
  purchasers: set(),
});

export default {
  async fetch(request: Request, env: { STORE: Binding }) {
    const db = inventory.bind(env.STORE);
    const path = new URL(request.url).pathname;
    try {
      if (request.method === "GET") return Response.json(await db.read(7));
      if (request.method !== "POST") return new Response(null, { status: 405 });
      const id = request.headers.get("Idempotency-Key");
      if (!id) return new Response("Supply an order ID", { status: 400 });
      switch (path) {
        case "/restock":
          return Response.json(await db.increment(7, { stock: 1 }, { id }));
        case "/buy":
          return Response.json(await db.decrement(7, { stock: 1 }, { id }));
        default:
          return new Response(null, { status: 404 });
      }
    } catch (error) {
      if (!(error instanceof StoreError)) throw error;
      return Response.json({ error: error.code }, { status: error.code === "invalid" ? 400 : 503 });
    }
  },
};
