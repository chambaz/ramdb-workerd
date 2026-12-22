# Adding storage to a Worker

On 2026-12-22 we tried the [package](README.md) in a separate project.
The baseline was the [manual setup at 639c9a2](https://github.com/vmunix/ramdb-workerd/blob/639c9a290d1904d7b34a0363793293bdcd6c6888/docs/worker.md).
That path requires wiring the SDK modules, binding and owner into workerd.
The test was whether someone could keep an existing route, add a persistent
one and restart without reading the implementation or editing config.

## First use

A fresh session started with a two-file TypeScript Worker serving
`/greet`, the tarball and its README. It added `/vote` with a single poll
ID and two counts. It installed with scripts disabled and used
`PORT=18788 npx ramdb-workerd dev src/index.ts`. No checkout, Rust build,
config edits or package source inspection. Strict TypeScript 7.1.2 passed.

On an Apple M4 Max with Node 26.13.1 and npm 11.20, the first successful
write came about 32 seconds after opening the README. This is one automated
walkthrough with tools already installed. It says little about human setup
time or cold downloads.

| Request | Observed |
| --- | --- |
| GET /greet?name=Jo | 200, Hello, Jo! |
| GET /vote | yes 0, no 0 |
| One no, then two concurrent yes votes | no 1, yes totals 1 and 2 |
| Restart, then read both routes | Hello, Jo! and yes 2, no 1 |
| Twelve more concurrent yes votes | 12 successful replies, totals 3 through 14, final yes 14, no 1 |

The walkthrough raised a question about accidentally committing local
state. The launcher writes a nested `.gitignore` when it creates `.ramdb/`.
We verified both subdirectories with `git check-ignore`. After clarifying
the instructions and startup diagnostics we repeated the same voting
code with the final tarball and got the same results.

## Reproduce the package checks

Use the [build commands](../README.md#add-storage-to-an-existing-worker).
For a combined archive we also built `objectd` on Linux x64 from the same
Rust sources with `cargo build --locked --release --features s3 --bin objectd`.
We copied that executable to the Mac as `../linux-x64` and ran
`npm run pack:worker -- ../linux-x64`. Extra binaries must come from a
trusted build of the same revision. The packer uses their filenames as
platform labels. The combined tarball had SHA-256
`ab84f4f3cb5742829043cc485e177a4f335996fa28e4873c5038ed442817c205`.

We ran [the installed-package test](../tests/package.mjs) with that file on
macOS arm64 and Linux x64 (Node 26.13.1, npm 12.2.3 on Linux). Both passed.
The test uses a fresh project, a loopback server and an in-memory S3
fixture. The Worker only receives `STORE`. Local replies wait for the
filesystem archive. In bucket mode the owner must publish before replying.

- Local writes returned 1 through 12, then 12 after restart. Existing
  files in `dist/` and the app's workerd config stayed intact.
- Import preserved 12. A syntax error left the ownership position unchanged.
  One more write returned 13. Takeover recovered 13. The test app returned
  503 for reads and writes through the previous owner.
- A module that threw on load advanced the ownership epoch by one without
  advancing the log. The previous owner refused reads. Starting the working
  Worker at the verified position recovered 13.

This is enough for a standalone fetch handler. [The follow-up](WRANGLER.md)
adds RamDB to a Wrangler project with other bindings. These checks cover neither
hosted deployment nor a live S3 service.
