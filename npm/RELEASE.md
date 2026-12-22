# Deploy the Kudos Worker from one archive

2026-12-22 · ramdb-workerd 0.1.0-preview.4

The [previous deployment](DEPLOYMENT.md) needed the project, Wrangler
and npm on both machines. We took the same TypeScript Worker and
`wrangler.jsonc`, updated the package, and built the Linux release on
an Apple silicon Mac. The server received a 53 MiB archive and a private
bucket environment.

## What to send

Follow the [build guide](README.md#build-a-release) in the app. The archive
includes the compiled Worker, stock workerd 1.20261216.1, objectd, a
native launcher, the license and [instructions](RUN.md). It contains
the bundled JavaScript and public vars. It leaves out the source tree,
npm dependencies, developer credentials and local databases.

The native launcher first reserves a loopback port. It loads workerd
on a private Unix socket with an empty environment. Once workerd reports
that it's listening, objectd attempts the requested takeover. Only
after the owner signals readiness does the launcher forward connections.
Each connection goes through a local byte relay. We haven't measured its
overhead. Only HTTP waits for activation. Initialization and SQLite
alarms can run before it.

The storage owner still checks the bucket epoch and log position and
publishes writes before acknowledging them. No launcher polls the bucket
to decide whether to take ownership. The operator chooses the position.

## Trial

We used a disk-backed MinIO server on Linux x64, reachable over a private
tunnel from the Mac. The development Worker handled 12 concurrent POSTs
to `/kudos/alice`. After stopping it, `init local` imported position
`0:2`. A separate walkthrough started with the archive, the prepared
environment and the expected count. It took about a minute including
transfer and shutdown. The host had glibc 2.44.

| Check | Result |
| --- | --- |
| First start | Read 12 kudos and SQLite visit 1 |
| 32 POSTs with eight clients | Every count from 13 through 44 appeared once |
| Restart the same release at `1:13` | Read 44 kudos and SQLite visit 3 |
| Start a second copy at `2:13` | Read 44 kudos and a fresh SQLite visit 1, then wrote 45 |
| Old copy after takeover | Both RamDB reads and writes failed with HTTP 500. SQLite still answered. |

The first archive carried macOS metadata that GNU tar warned about. The
builder now writes a ustar archive with normalized ownership. Extract it
as the account that will run it.

The revised release unpacked cleanly on Linux. Two fresh copies took
ownership in turn. The second handled another 32 POSTs at concurrency
eight, returning each count from 46 to 77 once. We killed its objectd
process with SIGKILL after those replies. The launcher and workerd
exited. A fresh extraction recovered 77 at position `5:27` and started
its own SQLite visit count at 1. We then started the macOS archive at
`6:27`, read 77 and wrote 78. The final bucket position was `7:28`.
The bucket server stayed up throughout.

## Reproduce the package tests

From this repo run `npm ci --ignore-scripts`, `npm run pack:worker` and
`npm run test:build`. This builds for your machine. The test installs
the package and Wrangler 4.176.0, builds an archive, removes the app
directory and runs the release with an empty tool search path. It
uses a disposable S3 fixture. It covers both entry modes, an occupied
port, an invalid bundle, directory locking, a delayed and an interrupted
claim, stale owners, SQLite and restart.

To make a package that can also target Linux x64, build on that Linux
host from this same revision with
`cargo build --locked --release --features s3,launcher --bins`.
Copy `target/release/objectd` and `target/release/ramdb-run` to the Mac
as `../linux-x64` and `../linux-x64.run`. Run
`npm run pack:worker -- ../linux-x64` on the Mac. This step is for the
package maintainer. App developers install the resulting tarball.

The test used loopback HTTP and manual routing. It didn't measure public
ingress, automatic failover, real AWS S3 or power loss. This build supports
a smaller set of Wrangler settings than local development. It rejects
unsupported bindings before creating the archive.
