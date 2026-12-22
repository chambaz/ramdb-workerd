# RamDB for stock workerd

**Give each room its own state. Let busy rooms share the cost of a commit.**
Write a synchronous update to one JSON object in TypeScript. A Rust service
groups independent writes and can recover the whole pool from a bucket.

```ts
import { objects } from "@ramdb/runtime";

const rooms = objects(env.STORE, () => ({ count: 0 }));
const count = await rooms.update("blue", room => ++room.count);
const latest = await rooms.read("blue");
```

[The complete Worker](app/worker.ts) uses an ordinary private service
binding. No workerd patches, Cloudflare account or extra checkout.

## See it work

On macOS or Linux with Node 22+, npm, Rust 1.96+ and a native build toolchain
(including CMake for the S3 client), run

```sh
npm ci --ignore-scripts
npm run demo
```

The first run compiles Rust. The [demo](demo/counters.mjs) then runs three checks.

1. **One busy room.** Twelve concurrent increments return 1 through 12 once each.
2. **Twelve separate rooms.** Ten bursts of twelve updates used **21–28 commits
   for 120 writes** in ten runs on one Mac. Your run prints the actual count
   from the change in log sequence number. A lone write never waits on a batch timer.
3. **Takeover.** A fresh owner restores all 13 counters. The previous owner
   stays alive and returns HTTP 503 on a read. The ownership loss log is expected.

The demo uses real workerd processes and the S3 client against a temporary
[in-memory HTTP server](demo/bucket.mjs) on loopback. It measures grouping.
It says nothing about cloud latency, power loss or hosted Durable Objects pricing.

## Why use this instead of a Durable Object?

| | Self-hosted workerd with local-disk Durable Objects | This binding |
|---|---|---|
| Application model | A class instance with storage per object | A Worker and a synchronous function over a private draft |
| Storage | Separate SQLite files per object | Many small records in one in-memory RamDB pool with a shared WAL |
| Recovery unit | Object storage managed by workerd | One pool at a time, also readable by a native Rust app |

Use this for many small, active records that fit in RAM, like room scores,
vote counts or signup sheets. Independent updates can share a publication.
Each call still changes **one ID**. There is no multi-object transaction API.

Stick with Durable Objects if you need per-object SQL, alarms or the actor
lifecycle. This prototype uses a service binding, so you operate the owner
process and handle routing. Cloudflare's hosted service handles deployment
and placement for you. See [Pitch In](https://github.com/vmunix/pitch-in)
for a working app that switches between TypeScript and Rust.

## Make it yours

```sh
npm run dev
# In a second shell
curl -X POST http://127.0.0.1:8787/blue
curl http://127.0.0.1:8787/blue
```

Edit [app/worker.ts](app/worker.ts) and restart. The launcher keeps data in
`.ramdb/`. Use a fresh directory if you change the schema. Local development
uses a filesystem bucket and skips the S3 build. The same Worker can
[run against a bucket](docs/bucket.md).

- [How it works](docs/binding.md) covers concurrency, visibility and retries.
- [workerd.capnp](workerd.capnp) wires `STORE` to [objectd](runtime/src/cli.rs)
  over a private Unix socket. Only trusted code should have this binding.
- `npm test` runs the SDK checks and demo. `cargo test --locked --all-features`
  checks grouping, failure and recovery.

Apache-2.0. Experimental. The HTTP example binds to loopback and has no authentication.
