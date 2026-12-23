# VM deployment trial

December 22, 2026. Preview.6 builds on [9846001](https://github.com/vmunix/ramdb-workerd/tree/98460014e6a53834c5786ccee84006622c815a81).
Use the [VM guide](../npm/VM.md) for setup and recovery.

## What ran

A Mac built the TypeScript Worker for stock Linux x64 workerd 1.20261216.1.
The targets were fresh Ubuntu 24.04 cloud images under KVM on one host.
Each VM used two vCPUs and 2 GiB of RAM. We used OpenSSH, systemd 255,
Caddy 2.6.2 and a separate MinIO process on the same physical machine.
The test used private HTTP to MinIO and verified HTTPS with a separate
Caddy CA for each VM. External DNS, ACME, public traffic, regional
outages and real S3 were outside the trial.

Start with the [Kudos source](../benchmarks/relay/kudos).
Install the combined preview and Wrangler 4.176.0. Set tls to internal
and follow the guide with two SSH aliases. We used a separate settings
file per operator with a private endpoint and AWS_POOL_MAX_IDLE_PER_HOST=0.
Check status after each step. Positions below are observations from
sequential writes. Concurrent writes can share one LSN.

| Step | Observed result |
| --- | --- |
| Deploy blue with --init. GET /alice and POST /kudos/bob. | Visit 1, count 1, position 1:1. |
| Change GREETING. Try --at 1:0, then --at 1:1. | Stale upgrade refused. New greeting with visit 2 and count 1. |
| POST again. Deploy green at 2:2 while blue still serves. | Green read 2. Its first local visit was 1. Both STORE operations on blue returned HTTP 500 because Kudos lets the rejected binding throw. |
| Write twice on green. Stop blue before the second write. | Count 3 at 3:3, then HTTPS acknowledged 4. |
| Kill the green VM process. Read the bucket from stopped blue. | Both local processes inactive. Position 3:4. |
| Deploy blue at 3:4. | Read count 4 and local visit 3. Next POST returned 5 at 4:5. |
| Add a top-level throw and deploy at 4:5. | The scratch startup check failed. Blue still served 5 at 4:5. |
| Remove the throw and deploy at 4:5. | Count 5, local visit 4, position 5:5. |

An independent walkthrough used just the guides, package and two other
clean guests. A new TypeScript pantry app stored flour and sugar quantities,
added a kilograms field to the response in an upgrade, moved at 2:4 and
wrote again at 3:5. The walkthrough took about 2 minutes 20 seconds with
SSH aliases, port forwards, bucket and npm cache already available.

The walkthrough preceded the offline startup check and forwarded scheme
fix. We tested the new startup check on an upgrade and a fifth clean VM.
On that VM we upgraded to a route returning request.url. HTTPS returned
the original https URL even with a client-supplied X-Forwarded-Proto of
http. Standalone builds ignore the header. The credential file was root
0600 and local state was private to the app user.

## Repeat the automated checks

Run `npm run test:vm` with Node 22.19+ and Python 3.11+.
After packing the preview run `npm run test:build` on macOS and Linux.
The package tests check scratch loading, HTTP origin, pre-claim visibility,
stale sessions and recovery. The VM trials above also exercised Caddy,
systemd, abrupt guest loss and HTTPS. A guest kill leaves the bucket
running. It does not test loss of the underlying disk.

## Limits worth keeping visible

Each deployment uploads the full archive, about 53 MiB here, and leaves
about 162 MiB on the VM. The first Caddy install was the longest visible
wait. Upgrades stop traffic during handoff. A successful process check
on an old VM cannot prove ownership. Route clients only after verifying
a known record on the replacement. The operator owns routing and recovery.
