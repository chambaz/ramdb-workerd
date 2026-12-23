# Run this Worker

Unpack and run as the same unprivileged user. No npm install is needed.
Use a trusted machine, a writable /tmp, a free loopback port (PORT defaults
to 8787), and a private writable directory for this app's local state.
On Linux use glibc 2.38+ and libgcc_s.so.1.

To test module loading without a bucket, run `./run check`. It starts
workerd on a private socket with empty scratch state and then exits.

Set AWS_REGION, RAMDB_BUCKET and RAMDB_PREFIX in the shell and supply
credentials or a host role. For another S3-compatible store set AWS_ENDPOINT.
Use AWS_ALLOW_HTTP=true only on a private loopback test service.
The bucket must support consistent reads and conditional writes.
Use a dedicated prefix. Keep credentials outside the release.

1. For a new empty store only, run `./run init empty` once. To import
   development data instead, stop dev and run `npx ramdb-workerd init local`
   once in the original project with the same bucket settings.
2. Run `./run status`. Compare EPOCH:LSN with the import or the recorded
   position after draining the outgoing host. If both say 0:0, run
   `./run start 0:0`. Substitute your actual verified position.
3. Wait for `Listening on`, check a known record and route HTTP to
   127.0.0.1 on the selected port. Ctrl-C or SIGTERM stops the launcher.
   Verify status after any interruption. A claim can finish after exit.

Only STORE follows the bucket. A takeover fences the previous owner's
RamDB reads and writes. Other routes can still run. Drain the old host.
Local SQLite data lives in state beside run. Set RAMDB_STATE_DIR to a
persistent private directory for upgrades. Never share it between hosts.
This directory also holds a temporary copy of the restored RamDB database.
Keep enough free disk space for it. The live records must fit in RAM.
Use at least 512 open files per process. The launcher forwards up to
96 simultaneous loopback connections. Set an idle timeout on your proxy.
Use a process manager that stops the whole process group on supervisor
failure. If the launcher dies abruptly, stop any remaining children
before restarting. You supply ingress, authentication, routing and retention.
Only inbound HTTP waits for ownership. Module initialization and local
alarms can run before the bucket claim.

Includes stock Cloudflare workerd and ramdb-workerd under Apache-2.0.
The compiled Worker contains application code and configured public vars.

## Linux reverse proxy

For an HTTP proxy running under the same account on this host, unset
`PORT` and set `RAMDB_HTTP_DIR` to a new absolute directory under a
private runtime directory, separate from state. For example, use
`RAMDB_HTTP_DIR=/run/kudos/blue` if the service owns `/run/kudos`.
The launcher creates `blue` with mode 0700. It publishes
`/run/kudos/blue/http.sock` only after the bucket confirms ownership.
The proxy follows a symlink to the private socket in /tmp. It must
share the launcher's /tmp namespace. Separate private /tmp mounts will
break the link. The proxy talks directly to stock workerd. There is no
TCP listener.
Before readiness a connection to this name fails immediately.

Use one new directory per instance. Configure connection limits and
idle timeouts in the proxy. Switch the upstream after readiness and
drain old connections, including keep-alive sessions. The 96-connection
limit above applies only to the TCP relay. A clean shutdown removes
the endpoint. After an abrupt stop check that both children exited
before removing a stale endpoint directory or restoring traffic.
