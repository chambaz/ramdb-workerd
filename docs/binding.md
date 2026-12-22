# What happens during an update?

```text
HTTP → stock workerd → STORE (Unix socket) → objectd → RamDB
                                                 ↳ directory or S3
```

Suppose `/blue` starts at zero and three clients increment it at once.
The [SDK](../runtime/objects.ts) can read the counter once, run the three
callbacks in order and write 3. Each callback gets a private copy with
the previous callback's changes. The callers get 1, 2 and 3. A separate
reader sees 0 before that write or 3 after it.

That ordering applies within one loaded SDK module. If another isolate
changes the same record first, the version check fails. The SDK can run
the callbacks once more on the new value.

Meanwhile a fourth client might increment `/green`. The [Rust service](../runtime/src/service.rs)
takes up to 32 ready requests at a time. It can put the changes to
`/blue` and `/green` in one commit. It checks each record's version and
rejects a second replacement for the same ID in that group. Reads in the
group see the state at the start of the group. All replies wait until
the accepted changes are saved.

## What can I put in a callback?

- Use one trusted schema per store. IDs contain 1–40 lowercase ASCII letters,
  digits or hyphens. Use small JSON records, finite numbers and safe integers.
  The 64 KiB limit includes the key and framing. Use strings for large numbers.
- Return the result you want the caller to see. Throw to discard a draft.
  Leave the draft unchanged to reject a request without throwing.
- Keep it deterministic. A confirmed version conflict can run the callback
  a second time. Never send an email or charge a card inside it.
- A lost response can follow a successful write. Retrying a plain increment
  can count twice. For a retryable command, store a request ID and its result
  in the same object and define how long receipts stay valid.

The SDK allows 32 outstanding updates per ID and 1,024 per module.
A busy counter can delay other counters. A full queue can reject requests.
The binding can replace any record in the database, so the Worker must
check permissions before calling it.

## When is it safe to reply?

RamDB keeps the current records in memory and writes a log and snapshots
to disk. The [archive crate](https://github.com/vmunix/ramdb-archiver)
copies committed data to a directory or an S3-compatible bucket. The
[service](../runtime/src/batch.rs) waits for that copy before confirming
an update. In local mode both directories live on the same disk. Losing
the disk can lose both copies.

In bucket mode, one object in the bucket, `HEAD`, identifies the current
writer and the latest published commit. A new server restores the database,
then claims it by updating `HEAD` only if it hasn't changed. The old server
can no longer publish a write. Even for a group of reads, the server checks
that it still owns the database before sending replies.

## Reproduce the commit count

Run `npm run demo` after installation. On an Apple M4 Max with Node 26.13.1,
stock workerd 1.20261216.1 and RamDB 0.3.2, ten runs of the
[counter workload](../demo/counters.mjs) recorded the following numbers
of commits for 120 updates each.

```text
23  21  22  23  23  26  24  22  22  28
```

Each of ten bursts updates twelve distinct IDs once. The driver checks
each reply, waits for the burst to finish, then starts the next one.
It subtracts the initial published LSN from the final LSN, excluding
setup, the single-ID test and takeover. Without grouping, those 120
changes would need 120 commits. Count logical commits separately from HTTP
requests. The local fixture keeps data only for the life of the demo.
