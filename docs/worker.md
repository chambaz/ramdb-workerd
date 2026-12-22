# Use the binding in another Worker

The [npm package](../npm/README.md) runs an existing Wrangler project
or a standalone Worker locally. This guide covers two other cases.
You can modify the example in this repo or keep your existing workerd
configuration. All three run a separate Rust process, `objectd`, on the
same machine.

## Start with the counter

In a fresh checkout, run `npm ci --ignore-scripts`. Replace
[app/worker.ts](../app/worker.ts) with your Worker. Here's a complete
example. Two people can ask for the same drill. Whoever gets there
first gets the loan. This example leaves out returns.

```ts
import { objects, type Binding } from "@ramdb/runtime";

export default {
  async fetch(req: Request, env: { STORE: Binding }) {
    const id = new URL(req.url).pathname.slice(1);
    if (!/^[a-z0-9-]{1,40}$/.test(id)) return new Response(null, { status: 400 });

    const loans = objects(env.STORE, () => ({ borrower: "" }));
    try {
      if (req.method === "GET") return Response.json(await loans.read(id));
      if (req.method !== "POST") return new Response(null, { status: 405 });

      const name = (await req.text()).trim();
      if (!/^[A-Za-z]{1,30}$/.test(name)) return new Response(null, { status: 400 });
      const borrower = await loans.update(id, loan => {
        if (!loan.borrower) loan.borrower = name;
        return loan.borrower;
      });
      return Response.json({ borrower }, { status: borrower === name ? 200 : 409 });
    } catch {
      return new Response("Check the loan before retrying.", { status: 503 });
    }
  },
};
```

Run `npm run dev`. From another terminal, try

```sh
curl -i -d Ana http://127.0.0.1:8787/drill
curl -i -d Leo http://127.0.0.1:8787/drill
curl http://127.0.0.1:8787/drill
```

Ana gets HTTP 200. Leo gets 409. Stop and restart the app and read
`/drill` again. Ana should still have it. Names here are just test data.
A real app needs to authenticate users.

The launcher keeps the database and local archive in `.ramdb/`. Keep
different schemas in separate directories. If you reuse a checkout, stop
the server and move the entire `.ramdb/` directory to a safe, unused
location first. The SDK doesn't validate existing records against your types.

## Add a module

If you move your callback to `app/loan.ts`, import it as `./loan.js` in
`app/worker.ts`. TypeScript compiles the file, but workerd also needs
a module entry. Add this line to `modules` in [workerd.capnp](../workerd.capnp)
after the entry for `worker.js` and restart the launcher.

```capnp
(name = "loan.js", esModule = embed "dist/app/loan.js"),
```

## Keep your own workerd setup

The name `@ramdb/runtime` needs to resolve in two places.

1. **TypeScript.** Copy [objects.ts](../runtime/objects.ts) and
   [lifetime.ts](../runtime/lifetime.ts) into `runtime/`. Copy the
   `paths` entry from [tsconfig.json](../tsconfig.json) and include both
   files in your build. A missing mapping or source file gives TS2307.
2. **workerd.** Copy the two `@ramdb/` module entries from
   [workerd.capnp](../workerd.capnp), adjusting the compiled paths.
   Keep the `cloudflare:workers` export for `waitUntil`. The TypeScript
   stub is for tests outside workerd. Copy the `STORE` binding and the
   external service named `objects`.

Build the service from the same revision with
`cargo build --locked --release --bin objectd`. For local development
the [launcher](../tools/hosts.mjs) does the following.

- Starts `dist/objectd SOCKET DB_DIR BUCKET_DIR` using a copy of the
  release binary. Give the socket a unique path in
  a private directory. Use separate persistent directories for the
  database and its local archive.
- Waits for `READY`, then starts workerd with
  `--external-addr "objects=unix:$SOCKET"`. If you use the launcher's
  `--control-fd=3`, open descriptor 3 in the child and invoke the binary
  from `require("workerd").default`. The npm wrapper can lose that descriptor.
- Stops both processes together. Give the binding only to trusted code.
  It can replace any record in the database.

[Pitch In's launcher](https://github.com/vmunix/pitch-in/blob/main/tools/run.mjs)
shows how to get the SDK and service from one pinned Cargo dependency.
