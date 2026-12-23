# Deploy a Worker to a Linux VM

Run from your project. You'll need the combined npm preview, your Worker
and a dedicated Ubuntu 24.04 x64 VM. The VM needs outbound HTTPS and
Ubuntu package access, OpenSSH, Python 3 and passwordless sudo. Verify
the SSH host key first. Wait for cloud-init to finish on a new VM. Use an SSH alias or user@hostname. Set
`RAMDB_SSH_CONFIG` for a separate OpenSSH config file.

On the VM, Caddy serves HTTPS and proxies to stock workerd on
127.0.0.1:8787. systemd manages the processes. No Node or Rust on the VM.
Only STORE moves to another host. Each host keeps its own SQLite data.

## First deploy

Create a bucket with consistent reads and conditional writes. Give the VM
access through its role or use a private credentials file as described
below. Point your DNS name at the VM and allow TCP 80 and 443. Caddy
requests a public certificate automatically. For a private trial see below.

Save `ramdb.json` beside your Wrangler config.

```json
{
  "domain": "visits.example.org",
  "region": "us-west-2",
  "bucket": "my-worker-data",
  "prefix": "visits"
}
```

With only STORE, add `"entry": "src/index.ts"` to skip Wrangler.
The build supports the same [bindings and limits](README.md#build-a-release)
as the standalone archive.

```sh
npx ramdb-workerd deploy blue --init
npx ramdb-workerd status blue
```

Replace blue with your SSH target. Use `--init` **once on a new prefix**.
For an existing bucket database use `--at EPOCH:LSN` with the position you
verified. The CLI builds and uploads the release, installs Caddy and
starts the app. On a fresh VM, package installation can take a minute.
It waits for ownership and a verified local TLS handshake.
Check a known record over HTTPS before switching traffic.

### Credentials

The CLI never forwards your shell's AWS settings. If the VM has no role,
append `--env-file /private/path/storage.env` on the first deployment to
**each** host. Use a file outside the project, mode 0600, one unquoted
KEY=value per line. Use AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY,
optionally AWS_SESSION_TOKEN. Set AWS_ENDPOINT for S3-compatible storage.
AWS_ALLOW_HTTP=true is for isolated tests only. The VM stores the settings
in /opt/ramdb-worker/bucket.env, readable only by root. To rotate credentials,
stop the service, use sudoedit on that file and run `deploy HOST --at EPOCH:LSN`.
Settings become fixed during setup, even if the first claim fails. For
bad credentials, correct the file on the VM and check status. Only repeat
`--init` if you confirmed the prefix was never initialized. For a different
domain, bucket or prefix, start with a fresh VM.
Use a separate VM per app. Deploy only trusted application code.

### Private HTTPS

Use a test hostname such as visits.test and add `"tls": "internal"` to
ramdb.json. Export each host's own public CA to verify TLS. With a VM at
192.0.2.2 and port 443 accessible you can skip public DNS.

```sh
npx ramdb-workerd ca blue > blue.pem
curl --cacert blue.pem --resolve visits.test:443:192.0.2.2 https://visits.test/visits
```

For local port forwarding replace `--resolve ...` with
`--connect-to visits.test:443:127.0.0.1:8443`, using your forwarded port.

## Upgrade or move

Stop incoming writes before upgrading. Record the position after draining.
For example, if status says 1:7, rebuild and replace the service in place.

```sh
npx ramdb-workerd status blue
npx ramdb-workerd deploy blue --at 1:7
```

This has downtime. The VM loads the Worker once against empty scratch
state without a bucket or exposed listener before replacing anything.
Module initialization runs again at startup. The CLI checks the position before stopping the live
app. If another write wins the race the final claim can still fail.
For a planned move, remove the old host from routing, then stop it.
Use the position printed by stop, for example 2:9.

```sh
npx ramdb-workerd stop blue
npx ramdb-workerd deploy green --at 2:9
```

If blue died, check the bucket directly with `npx ramdb-workerd status`
using local bucket settings as in the [package guide](README.md).
Verify the bucket identity and last acknowledged writes before takeover.
A replacement can fence a running old owner. Local routes can still
respond there. Switch DNS or your load balancer yourself. Public TLS
issuance may need DNS routed to the new machine before it succeeds.

## Recovery and limits

This preview uses transient systemd services with Restart=no. They disappear
on reboot. Do not use systemctl restart or let maintenance tools restart
these services. A restart reuses the consumed position and can leave the
app down. Use `deploy HOST --at EPOCH:LSN` after checking the bucket.
After a failure or lost SSH session check
`npx ramdb-workerd status HOST` and `sudo journalctl -u ramdb-app -u ramdb-https`
on the VM. A claim may have completed even if HTTPS failed. Verify the
position before another deploy. Rebuild the previous code at the new
position for a rollback. There is no automatic retry or rollback.

Keep ramdb.json settings stable for a host. Caddy's stock example service
is masked. Releases stay in /opt/ramdb-worker/release-* for inspection.
While stopped, remove unneeded releases except the one linked by current.
Local state lives at /var/lib/ramdb-app. Budget disk for releases, restore
caches and local SQLite. You own access control, backups, retention and
host maintenance. Remove abandoned .ramdb-cache-* directories only when
the app and both children are stopped. Startup has a five-minute timeout.
This is an early prototype for a trusted VM.
