import { DurableObject } from "cloudflare:workers";
import page from "index.html";

const integer = (n, lo, hi) => Number.isInteger(n) && n >= lo && n <= hi;
const sku = n => integer(n, 0, 2097151);
const units = n => integer(n, 1, 1_000_000_000);
const fields = (o, names) => o && typeof o === "object" &&
  Object.keys(o).every(k => names.includes(k));

function valid(c) {
  return fields(c, ["id","op","sku","units","cents"]) &&
    typeof c.id === "string" && /^[a-zA-Z0-9-]{1,64}$/.test(c.id) &&
    sku(c.sku) && units(c.units) &&
    ((c.op === "restock" && (c.cents === undefined || c.cents === 0)) ||
     (c.op === "reserve" && integer(c.cents, 1, 4294967295)));
}

export class Inventory extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    ctx.storage.transactionSync(() => {
      this.sql.exec("CREATE TABLE IF NOT EXISTS offers(sku INTEGER PRIMARY KEY, cents INTEGER, stock INTEGER)");
      this.sql.exec("CREATE TABLE IF NOT EXISTS receipts(id TEXT PRIMARY KEY, data TEXT NOT NULL) WITHOUT ROWID");
      if (!this.sql.exec("SELECT 1 FROM offers LIMIT 1").toArray().length) {
        this.sql.exec(`WITH RECURSIVE ids(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM ids WHERE i<2097151)
          INSERT INTO offers SELECT i, 100+(i*48271)%10007, 16 FROM ids`);
      }
    });
  }

  quote({ids, units}) {
    const rows = this.sql.exec(`SELECT sku,cents,stock FROM offers WHERE stock >= ?
      AND sku IN (SELECT value FROM json_each(?)) ORDER BY cents,sku LIMIT 1`,
      units, JSON.stringify(ids));
    return rows.toArray()[0] ?? null;
  }

  basket({id, items}) {
    return this.ctx.storage.transactionSync(() => {
      const input = JSON.stringify(items.map(i => [i.sku, i.units, i.cents]));
      const prior = this.sql.exec("SELECT data FROM receipts WHERE id=?", id).toArray()[0];
      if (prior) {
        const saved = JSON.parse(prior.data);
        return saved.input === input ? saved.result : {status:"conflict"};
      }
      const drafts = new Map();
      const remaining = [];
      let result = {status:"reserved", remaining};
      for (const [index, {sku, units, cents}] of items.entries()) {
        if (!drafts.has(sku))
          drafts.set(sku, this.sql.exec("SELECT cents,stock FROM offers WHERE sku=?", sku).one());
        const offer = drafts.get(sku);
        if (offer.cents !== cents || offer.stock < units) {
          result = {status:"rejected", index,
            reason:{status:offer.cents !== cents ? "requote" : "unavailable"}};
          break;
        }
        offer.stock -= units;
        remaining.push(offer.stock);
      }
      if (result.status === "reserved") {
        for (const [sku, {stock}] of drafts)
          this.sql.exec("UPDATE offers SET stock=? WHERE sku=?", stock, sku);
      }
      this.sql.exec("INSERT INTO receipts VALUES(?,?)", id, JSON.stringify({input, result}));
      return result;
    });
  }

  changes(commands) {
    return this.ctx.storage.transactionSync(() => {
      const drafts = new Map();
      const replies = commands.map(({id, op, sku, units, cents = 0}) => {
        const input = JSON.stringify([op, sku, units, cents]);
        const prior = this.sql.exec("SELECT data FROM receipts WHERE id=?", id).toArray()[0];
        if (prior) {
          const saved = JSON.parse(prior.data);
          return saved.input === input ? saved.result : {status: "conflict"};
        }
        if (!drafts.has(sku))
          drafts.set(sku, this.sql.exec("SELECT cents,stock FROM offers WHERE sku=?", sku).one());
        const offer = drafts.get(sku);
        let result;
        if (op === "reserve" && offer.cents !== cents) result = {status: "requote"};
        else if (op === "reserve" && offer.stock < units) result = {status: "unavailable"};
        else if (op === "restock" && offer.stock + units > 1_000_000_000) result = {status: "overflow"};
        else {
          offer.stock += op === "reserve" ? -units : units;
          result = {status: "applied", remaining: offer.stock};
        }
        this.sql.exec("INSERT INTO receipts VALUES(?,?)", id, JSON.stringify({input, result}));
        return result;
      });
      for (const [sku, {stock}] of drafts)
        this.sql.exec("UPDATE offers SET stock=? WHERE sku=?", stock, sku);
      return replies;
    });
  }
}

export default {
  async fetch(request, env, ctx) {
    const path = new URL(request.url).pathname;
    if (path === "/" && request.method === "GET")
      return new Response(page, {headers: {"content-type": "text/html; charset=utf-8"}});
    if (request.method !== "POST" || !["/api/quote", "/api/changes", "/api/basket"].includes(path))
      return new Response(null, {status:404});
    const bad = () => new Response("Invalid request", {status:400});
    if (request.headers.get("content-type")?.split(";")[0] !== "application/json") return bad();
    if (!request.body || Number(request.headers.get("content-length")) > 65536) return bad();
    if (env.STORE) return env.STORE.fetch(request);
    const bytes = new Uint8Array(65536);
    let used = 0;
    for await (const chunk of request.body) {
      if (used + chunk.length > bytes.length) return bad();
      bytes.set(chunk, used);
      used += chunk.length;
    }
    let body;
    try { body = JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(bytes.subarray(0,used))); }
    catch { return bad(); }
    const pool = ctx.exports.Inventory.getByName("inventory");
    if (path === "/api/basket") {
      if (!fields(body, ["id","items"]) || typeof body.id !== "string" ||
          !/^[a-zA-Z0-9-]{1,64}$/.test(body.id) || !Array.isArray(body.items) ||
          !integer(body.items.length, 1, 256) || !body.items.every(i =>
            fields(i, ["sku","units","cents"]) && sku(i.sku) && units(i.units) &&
            integer(i.cents, 1, 4294967295))) return bad();
      return Response.json(await pool.basket(body));
    }
    if (path === "/api/quote") {
      if (!fields(body, ["ids","units"]) || !units(body.units) || !Array.isArray(body.ids) ||
          !integer(body.ids.length, 1, 1024) || !body.ids.every(sku)) return bad();
      return Response.json(await pool.quote(body));
    }
    if (!Array.isArray(body) || !integer(body.length, 1, 256) || !body.every(valid)) return bad();
    return Response.json(await pool.changes(body));
  }
};
