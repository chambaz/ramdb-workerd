# Move an existing Wrangler Worker to a bucket

2026-12-22 · ramdb-workerd 0.1.0-preview.3

Can a Worker that already uses RamDB move to a new machine without
changing the app or Wrangler config? Yes, for records in `env.STORE`.
The [Kudos app](WRANGLER.md#existing-durable-object) also keeps visits
in a SQLite Durable Object. That counter stayed on each machine.

Follow [the package guide](README.md#move-the-same-worker-to-a-bucket)
to try it. The package and lockfile changed from preview.2. The Worker
source and `wrangler.jsonc` matched the previous example byte for byte.

## What ran

We used Node 26.13.1, Wrangler 4.176.0, stock workerd 1.20261216.1
and a package with the macOS arm64 and Linux x64 storage binaries.
Both machines used the same private, disk-backed MinIO bucket
(revision `07c3a429bfed`). We copied the Worker source, config, npm
manifests and tarball. Linux ran `npm ci --ignore-scripts` with no
local RamDB or Wrangler data.

| Step | RamDB kudos for Alice | SQLite visit |
| --- | --- | --- |
| Mac, dev | 12 concurrent POSTs returned 1–12 | 1 |
| Mac, import once and start from bucket | Read 12, then 12 POSTs returned 13–24 | 2 |
| Linux, take ownership at the published position | Read 24, then 12 POSTs returned 25–36 | 1, then 2 |
| Kill the Linux storage process, restart MinIO on the same disk, start on Mac | Read 36, next POST returned 37 | 3 |

After Linux took over, a RamDB read and write on the old Mac instance
both returned HTTP 500. Kudos lets storage errors propagate. A handler
that catches the error can return 503, as in [the test](../tests/deploy.mjs).
The old instance can still run routes that use only local bindings.
Drain traffic before moving and route it yourself.

A separate walkthrough used the packaged guide, preinstalled dependencies
and two clean directories on one machine. It took about two minutes
from opening the guide to checking shutdown. Starting at two kudos, eight
concurrent updates to one ID and sixteen to other IDs survived takeover.
The position went from `0:2` to `1:8`. The epoch changed once and the
24 requests shared six commits. The original dev copy still held two.
Use the recorded position for a move. Request counts can't tell you the LSN.

## Check the handoff

After [building the package](../README.md#add-storage-to-an-existing-worker),
run `npm run test:deploy`. This installs the tarball in a temporary
project and uses a loopback bucket. It checks that a broken module,
a binding collision, an assets-only config and a stale position leave
ownership unchanged. While the bucket holds the conditional write, an
HTTP request to a route that doesn't use RamDB waits. The test also
interrupts a claim, lets the bucket complete it and recovers at the
published position. The deployment test passed on both platforms.
A macOS run with Wrangler 4.124.0 used compatibility date 2026-04-01.

The launcher uses Wrangler's unstable development API. It pauses HTTP
forwarding on initial load, starts the storage owner, then releases HTTP
after ownership is confirmed. Keep Wrangler pinned and rerun the test
when upgrading. Loading a module can have side effects before the claim.

This tests self-hosted recovery on loopback. It doesn't cover public
ingress, automatic failover, power loss or a hosted Worker deployment.
We didn't test AWS S3 in this trial.
