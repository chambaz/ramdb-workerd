# Adding RamDB to an existing Wrangler project

2026-12-22. The [first package](TRIAL.md) could only provide `STORE`.
This trial asked whether we could add it to an existing Worker while
keeping the project's Wrangler configuration, other bindings and data.

## Try it

Use [the preview](README.md) with Wrangler installed in the app. Run
`npx ramdb-workerd dev` from the directory with the config. Omit the
entry file so Wrangler handles the build.

The launcher starts the existing storage process and a supervised
Wrangler child. It uses Wrangler's
[startWorker API](https://github.com/cloudflare/workers-sdk/blob/main/packages/wrangler/src/api/startDevWorker/types.ts)
and passes a Miniflare external service through a default fetcher
binding. This last step relies on an implementation detail of Wrangler.
Stock workerd sends storage requests directly to the private Unix socket.
No application code or credentials go through a new HTTP proxy.
The launcher waits for both the proxy and the Worker to load.

This preview covers local development with one HTTP Worker in the
default environment. It starts no remote binding sessions. The Worker
can still make outbound requests. Shell variables other than PATH and
HOME aren't forwarded to Wrangler, including for custom builds. Keep
private files outside asset trees and symlinks. Use the manual setup
for a custom workerd service graph. This trial used preview.2. In
[preview.3](DEPLOYMENT.md) the same Wrangler project can also start
from a bucket. Ordinary Wrangler deployment won't supply `STORE`.

## Existing Durable Object

We copied the [workerd example](https://github.com/cloudflare/workerd/tree/12d79f4236ce9115700f348e7fb9dbd31246c6fc/samples/wrangler)
into a fresh project with Wrangler 4.176.0. Under `wrangler dev --local`
the first two GETs to `/alice` returned visits 1 and 2. The Worker reads
a GREETING variable and keeps visits in a SQLite Durable Object.

A fresh session used only this project, the tarball and its README.
It added GET and POST on `/kudos/{name}`, changed the app's Env type
and left `wrangler.jsonc` byte-for-byte identical. The first pass took
about 56 seconds from opening the project through restart checks on
an Apple M4 Max with Node 26.13.1. This was one automated walkthrough
with local caches. The initial install needed permission to write to
the npm cache. The test sent no retries.

| Action | Observed |
| --- | --- |
| GET /alice | Hello, alice! (visit 3) |
| Read Alice, then add a kudos | 0, 1 |
| 40 concurrent POSTs, alternating recipients | 40 HTTP 200s, Alice 2–21, Bob 1–20, each exactly once |
| Stop and restart, then read | Alice 21, Bob 20, visit 4 |
| Another POST for Alice | 22 |

Wrangler's binding table omitted STORE. The launcher now prints it
separately. We repeated the test from a clean ZIP after the fixes,
regenerated the types with `wrangler types` and checked the Worker
with strict TypeScript 5.9.3. The same counts passed.

## Reproduce the integration checks

Build the package per [the root README](../README.md#add-storage-to-an-existing-worker)
and run `npm run test:wrangler` and `npm run test:package`.
The combined preview used the same Linux owner as preview 1. Its tarball
SHA-256 was `9efb73138e06593b4bb460c867fc4e445f6917b074eaa10f2f80de3d330c453b`.

The [catalog test](../tests/wrangler.mjs) seeds D1 and KV with stock
Wrangler before installing the tarball. On macOS arm64 and Linux x64,
Wrangler 4.176.0 retained both, static assets, vars, .dev.vars and
nodejs_compat. Twelve increments returned 1–12. An independent counter
returned 1. Both survived restart with a redirected config, generated assets and
KV marked remote, still reading the local fixture. Binding collisions,
asset overlap, subdirectory startup, extra listeners and broken modules
failed before the launcher reported readiness.

A secondary macOS check used Wrangler 4.124.0, compatibility date
2026-04-01 and the same core workload. That version ignores the newer
connect field, so the TCP trigger rejection test didn't apply. The
secondary check preceded the legacy Workers Sites and config redirect checks.
The [standalone tests](../tests/package.mjs) checked takeover, recovery
and stale owner rejection against the local S3 fixture. No hosted
Worker, live bucket, provider comparison or power-loss test was involved.
