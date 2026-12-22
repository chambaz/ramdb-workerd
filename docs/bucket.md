# Move an app to a bucket

Use an existing private S3-compatible bucket with strongly consistent
reads and conditional writes (`If-None-Match: *` and `If-Match`). Reserve a
new prefix per app. Use a trusted host with a role or temporary AWS
credentials scoped to listing that prefix and reading and writing its
objects. The launcher passes storage credentials to the owner. The Worker
gets only its private service binding.

## Seed once

Stop local writers. In the checkout that contains the local data, run

```sh
npm run build
export AWS_REGION=us-west-2
export RAMDB_BUCKET=your-existing-bucket
export RAMDB_PREFIX=your-app/test-1
npm run bucket:init -- local
npm run bucket:status
```

Use `npm run bucket:init -- empty` **instead** for a new empty app.
Initialization requires an unused prefix. Import copies the published
filesystem state once. It does not keep the two stores synchronized.

## Start or replace an owner

On the serving machine use the same revision and environment. If this is
a new checkout, run `npm ci --ignore-scripts` and `npm run build` there too.
Drain traffic to any previous owner. Compare `npm run bucket:status` with
the last position you expect. For example, if both report `0:7`, run

```sh
npm start -- 0:7
```

The first number is the ownership epoch. The second is the published log
sequence number. Claiming changes the epoch. A write advances the log.
A stale position fails the claim. Never automatically claim whatever
position you find. If interrupted, check status before deciding who should
serve. Verify a known record before routing traffic.

The example listens on `127.0.0.1:8787` (override `PORT`). Put authentication,
request limits and routing in front of it. A storage error may leave the
outcome uncertain. Reconcile before resubmitting. Keep the prefix private
and plan for storage growth. This prototype does not garbage-collect S3
objects. Expiring live WAL, manifests or snapshots can break recovery.
