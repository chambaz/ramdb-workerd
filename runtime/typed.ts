import type { Binding } from "./objects.js";
export type { Binding };

type Field = ReturnType<typeof counter | typeof integer | typeof set>;
type Schema = Record<string, Field>;
type Keys<S extends Schema, K> = {
  [P in keyof S]: S[P]["kind"] extends K ? P : never;
}[keyof S];
type One<S extends Schema, K> = {
  [P in Keys<S, K>]: Record<P, K extends "set" ? string : number> &
    Partial<Record<Exclude<keyof S, P>, never>>;
}[Keys<S, K>];
type FieldValue<F extends Field> = F extends { kind: "set" } ? readonly string[] : number;
type Row<S extends Schema> = {
  readonly [P in keyof S]: FieldValue<S[P]>;
};
type RequestId = { id: string };
type Action = "increment" | "decrement" | "assign" | "add" | "remove";
type Kind<A> = A extends "assign" ? "integer" : A extends "add" | "remove" ? "set" : "counter";
type Result<A> =
  | ({ status: "applied" } & (Kind<A> extends "set" ? { changed: boolean } : { value: number }))
  | { status: "rejected"; reason: "below_min" | "above_max" | "set_full" }
  | { status: "conflict" };

type Code = "invalid" | "schema_mismatch" | "busy" | "unavailable" | "outcome_unknown";
export class StoreError extends Error {
  constructor(
    readonly code: Code,
    message: string = code,
  ) {
    super(message);
  }
}

function check(condition: boolean, message: string): asserts condition {
  if (!condition) throw new StoreError("invalid", message);
}

export function counter(options: { min?: number; max?: number } = {}) {
  check(
    options != null &&
      typeof options === "object" &&
      !Array.isArray(options) &&
      Object.keys(options).every((k) => k === "min" || k === "max"),
    "Expected min or max",
  );
  const { min = Number.MIN_SAFE_INTEGER, max = Number.MAX_SAFE_INTEGER } = options;
  check(
    Number.isSafeInteger(min) && Number.isSafeInteger(max) && min <= 0 && max >= 0,
    "Counter bounds must be safe integers and include zero",
  );
  return { kind: "counter", min, max } as const;
}
export function integer() {
  return { kind: "integer" } as const;
}
export function set() {
  return { kind: "set" } as const;
}

function validateKey(key: number) {
  check(Number.isInteger(key) && key >= 0 && key < 0xffffffff, "Invalid record key");
}

function operation(schema: Schema, kind: Action, change: object) {
  check(
    change != null && typeof change === "object" && Object.keys(change).length === 1,
    "Specify one field",
  );
  const [field, value] = Object.entries(change)[0];
  const type = Object.hasOwn(schema, field) && schema[field].kind;
  if (kind === "add" || kind === "remove") {
    check(
      type === "set" &&
        typeof value === "string" &&
        value.length > 0 &&
        !/[\p{Cc}\p{Cs}]/u.test(value) &&
        new TextEncoder().encode(value).length <= 48,
      "Expected a set member of 1–48 UTF-8 bytes without control characters",
    );
    return { kind, field, value };
  }
  check(Number.isSafeInteger(value), "Expected a safe integer");
  if (kind === "assign") {
    check(type === "integer", "Expected an integer field");
    return { kind, field, value };
  }
  check(type === "counter" && value > 0, "Expected a counter and a positive amount");
  return { kind, field, by: value };
}

function validRow(schema: Schema, data: Record<string, unknown>) {
  return (
    !Array.isArray(data) &&
    Object.keys(data).length === Object.keys(schema).length &&
    Object.entries(schema).every(([key, field]) => {
      const value = data[key];
      if (field.kind === "set")
        return Array.isArray(value) && value.every((v) => typeof v === "string");
      return (
        typeof value === "number" &&
        Number.isSafeInteger(value) &&
        (field.kind === "integer" || (value >= field.min && value <= field.max))
      );
    })
  );
}

function validDecision(kind: Action, data: Record<string, unknown>) {
  const member = kind === "add" || kind === "remove";
  if (data.status === "applied")
    return member ? typeof data.changed === "boolean" : Number.isSafeInteger(data.value);
  return (
    data.status === "rejected" &&
    ((kind === "add" && data.reason === "set_full") ||
      (kind === "increment" && data.reason === "above_max") ||
      (kind === "decrement" && data.reason === "below_min"))
  );
}

async function send(
  binding: Binding,
  body: { schema: Schema; key: number; id?: string; op?: ReturnType<typeof operation> },
) {
  const route = body.op ? "submit" : "read";
  try {
    const response = await binding.fetch(`http://store/typed/v1/${route}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = await response.json();
    if (response.status === 200 && data && typeof data === "object") {
      if (body.op ? validDecision(body.op.kind, data) : validRow(body.schema, data)) return data;
    }
    if (body.op && response.status === 409 && data.code === "conflict")
      return { status: "conflict" };
    if (response.status === 409 && data.code === "schema_mismatch")
      throw new StoreError("schema_mismatch", "Schema differs from .ramdb/typed/");
    if (response.status === 400 && data.code === "invalid") throw new StoreError("invalid");
    if (response.status === 503 && data.code === "busy") throw new StoreError("busy");
  } catch (error) {
    if (error instanceof StoreError) throw error;
  }
  throw new StoreError(route === "read" ? "unavailable" : "outcome_unknown");
}

/** One local typed store per Worker. Bind inside the request handler. */
export function defineStore<const S extends Schema>(fields: S) {
  check(fields != null && typeof fields === "object", "Expected a schema");
  const names = Object.keys(fields);
  check(names.length > 0 && names.length <= 8, "Specify 1–8 fields");
  const schema: Schema = Object.create(null);
  for (const name of names) {
    check(/^[A-Za-z][A-Za-z0-9_]{0,31}$/.test(name), "Invalid field name");
    const field = fields[name];
    check(
      field != null &&
        Object.keys(field).every(
          (k) => k === "kind" || (field.kind === "counter" && (k === "min" || k === "max")),
        ),
      `Invalid field: ${name}`,
    );
    switch (field?.kind) {
      case "counter":
        schema[name] = counter({ min: field.min, max: field.max });
        break;
      case "integer":
        schema[name] = integer();
        break;
      case "set":
        schema[name] = set();
        break;
      default:
        throw new StoreError("invalid", `Invalid field: ${name}`);
    }
  }
  return {
    bind(binding: Binding) {
      function mutation<A extends Action>(kind: A) {
        return async (
          key: number,
          change: One<S, Kind<A>>,
          options: RequestId,
        ): Promise<Result<A>> => {
          validateKey(key);
          const id = options?.id;
          check(typeof id === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(id), "Invalid request ID");
          const op = operation(schema, kind, change);
          return send(binding, { schema, key, id, op });
        };
      }
      return {
        async read(key: number): Promise<Row<S>> {
          validateKey(key);
          return send(binding, { schema, key });
        },
        increment: mutation("increment"),
        decrement: mutation("decrement"),
        assign: mutation("assign"),
        add: mutation("add"),
        remove: mutation("remove"),
      };
    },
  };
}
