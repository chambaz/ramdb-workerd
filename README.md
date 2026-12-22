# RamDB for workerd

This service binding lets a Worker update JSON records in
[RamDB](https://github.com/thruputchain/ramdb) on stock workerd. It's
useful when many requests update small records at the same time and
the data fits in memory.

Your handler updates one record per call. The SDK runs updates to the
same record in order within a Worker instance. Updates to different
records can proceed independently and **share one durable commit**.
Each caller gets its own result after the write is durable.

In the [counter example](app/worker.ts), `POST /blue` increments one
counter and `GET /blue` reads it. In [ten local runs](docs/binding.md#reproduce-the-commit-count),
120 increments across 12 counters took **21 to 28 commits** per run.
The application didn't have to build batches or set a flush interval.

The launcher starts workerd and a Rust process called `objectd`. The
Worker calls `objectd` through a private service binding, `STORE`.
All the counters share one RamDB database.

```ts
import { objects } from "@ramdb/runtime";

const counters = objects(env.STORE, () => ({ count: 0 }));
const count = await counters.update("blue", draft => ++draft.count);
```

`@ramdb/runtime` is a local module included in this repo. The callback
can run twice if there's a version conflict. Keep the callback synchronous
and only change the draft.

## Run the counter

Use macOS or Linux with Node 22+, npm, Rust 1.96+ and a native build
toolchain. No cloud account or bucket setup is required.

```sh
npm ci --ignore-scripts
npm run dev
```

When the server prints its URL, run these in another terminal.

```sh
curl -X POST http://127.0.0.1:8787/blue
curl http://127.0.0.1:8787/blue
curl http://127.0.0.1:8787/green
```

On a fresh checkout you'll see counts of 1, 1 and 0. Restart the server
and read `/blue` again. Local data lives in `.ramdb/`. Set `PORT` to
change the port.

## Count the commits

Stop the dev server and run `npm run demo`. This terminal demo also builds
the S3 client, which needs CMake. It uses a temporary, in-memory bucket on
your machine and leaves your local counters alone.

- Twelve concurrent updates to one counter return 1 through 12 once each.
- Ten bursts of writes to twelve different counters produce 120 updates.
  The demo prints how many commits they used. In
  [ten runs on one Mac](docs/binding.md#reproduce-the-commit-count),
  that took 21–28 commits. The demo doesn't measure latency or cloud cost.
- A new process recovers the counters from the bucket. The previous process
  is still running but refuses a read with HTTP 503. The ownership loss
  message is expected.

## Try your own Worker

Edit [app/worker.ts](app/worker.ts) and restart `npm run dev`. If you
change the record format, start with a fresh checkout. The counter demo
and `npm test` expect the original routes and responses.

[Use the binding in another Worker](docs/worker.md) explains how to
register modules, connect the service and run your own code.
[Pitch In](https://github.com/vmunix/pitch-in) is a volunteer signup
app that uses the binding and can recover the same data in native Rust.

## When does this make sense?

Try this for many small, active records that fit in memory. The SDK orders
updates to the same ID within a loaded module. In [bucket mode](docs/bucket.md)
you can recover the whole database on another machine. Each call updates
one ID. You can't write a transaction across two IDs.

Use Durable Objects if you need an actor per ID, SQL or alarms. This binding
leaves the Durable Object API and its storage alone. You run the Rust
process and manage routing and takeover. The sample server listens on
loopback and has no authentication. Only trusted code should have the binding.

See [how updates work](docs/binding.md) for size limits, reads and retries.
`npm test` exercises the SDK and the counter demo. Run
`cargo test --locked --all-features` for the Rust tests.
