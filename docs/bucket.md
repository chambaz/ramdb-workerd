# Move an app to a bucket

Use an existing private S3-compatible bucket with strongly consistent
reads and conditional writes (`If-None-Match: *` and `If-Match`). Reserve a
new prefix per app. Use a trusted host with a role or temporary AWS
credentials scoped to listing that prefix and reading and writing its
objects. The launcher passes storage credentials to `objectd`. The Worker
gets only its private service binding.

## Import your local data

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

## Start the server or move it to another machine

On the serving machine use the same revision and environment. If this is
a new checkout, run `npm ci --ignore-scripts` and `npm run build` there too.
Stop sending requests to the previous server. Compare `npm run bucket:status` with
the last position you expect. For example, if both report `0:7`, run

```sh
npm start -- 0:7
```

The first number is the ownership epoch. It changes when a new server
takes over. The second is the log sequence number. It advances with each
commit. If either number has changed, the server refuses to take over.
Check which server should be running before you retry. Read a known
record before sending traffic to the new server.

The example listens on `127.0.0.1:8787` (override `PORT`). Add authentication,
request limits and routing before exposing it. A write may succeed even
if the reply fails. Check what was saved before retrying.

The server doesn't delete old S3 objects. Plan for storage growth. Keep
the write-ahead log, manifests and snapshots needed for recovery.
