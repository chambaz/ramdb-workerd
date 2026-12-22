# What happens during an update?

```text
HTTP → stock workerd → STORE (Unix socket) → objectd → RamDB
                                                 ↳ directory or S3
```

The Worker owns the rules. The [SDK](../runtime/objects.ts) orders updates
to the same ID within a loaded module. It reads the current version and
runs synchronous callbacks on independent drafts in order. If three
increments arrive together, callers can get 1, 2 and 3 from a single
conditional write of 3. A reader can see 0 or 3 during that publication.

The [owner](../runtime/src/service.rs) takes up to 32 ready operations at a
time. Each replacement must match its version. Two replacements for the same
ID cannot both win against the same base. The owner writes accepted edits
together, then releases replies. Readers in that group get the published
state at entry. A full queue can reject requests. One hot ID can still
affect other IDs sharing the pool.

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

The SDK admits 32 updates per ID and 1,024 per module. Separate isolates
can conflict. A binding can replace any record in its pool, so the app must
check authorization before calling it. This sample exposes only a counter.

## What owns durability?

[RamDB](https://github.com/thruputchain/ramdb) supplies the in-memory map,
committed views, WAL and snapshots. The
[archive crate](https://github.com/vmunix/ramdb-archiver) publishes them.
The [adapter](../runtime/src/batch.rs) holds replies until publication
succeeds. In bucket mode even a read-only group must confirm current
ownership after admission. A fresh process restores from the bucket, then
conditionally replaces HEAD to claim ownership. An older owner can still
have a running process and an invalid claim.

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
