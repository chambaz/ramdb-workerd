import { counter, defineStore, integer, set, type Binding } from "ramdb-workerd/typed";

declare const binding: Binding;
declare const dynamic: boolean;
const mixed = defineStore({ x: dynamic ? counter() : set() }).bind(binding);
// @ts-expect-error x may be a set
(await mixed.read(1)).x.toFixed();
const db = defineStore({
  stock: counter(),
  returns: counter(),
  price: integer(),
  purchasers: set(),
}).bind(binding);
const opts = { id: "sale" };
const row = await db.read(1);
await db.assign(1, { price: row.stock }, opts);
await db.add(1, { purchasers: "ana" }, opts);
// @ts-expect-error read-only
row.purchasers.push("ana");
// @ts-expect-error one field per operation
db.increment(1, { stock: 1, returns: 1 }, opts);
// @ts-expect-error wrong field kind
db.decrement(1, { price: 1 }, opts);
// @ts-expect-error unknown field
db.increment(1, { stok: 1 }, opts);
// @ts-expect-error missing receipt ID
db.increment(1, { stock: 1 });
// @ts-expect-error string members only
db.add(1, { purchasers: 1 }, opts);
