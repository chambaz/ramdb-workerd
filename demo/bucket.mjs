// A private, volatile subset of S3 for this demo only. The Rust client still
// performs the actual WAL, manifest, checksum and ownership operations.
import { createServer } from "node:http";
import { once } from "node:events";
import { randomUUID } from "node:crypto";

export async function bucket(beforeReplace) {
  const data = new Map();
  const prefix = "demo-" + randomUUID();
  let sequence = 0;
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://localhost");
    const key = url.pathname;
    function send(code, body = "", headers = {}) {
      res.writeHead(code, { "Content-Length": Buffer.byteLength(body), ...headers });
      res.end(body);
    }
    if ((key === "/sample" || key === "/sample/") && url.searchParams.has("list-type")) {
      if (data.size !== 0) return send(409);
      return send(200, "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>");
    }
    if (!key.startsWith("/sample/" + prefix + "/")) return send(404);
    if (req.method === "GET" || req.method === "HEAD") {
      const row = data.get(key);
      if (!row) return send(404, "<Error><Code>NoSuchKey</Code></Error>");
      return send(200, row.body, { ETag: row.etag, "Last-Modified": row.time });
    }
    if (req.method !== "PUT") return send(405);
    const chunks = [];
    try {
      for await (const b of req) chunks.push(b);
    } catch {
      return;
    }
    // Test the precondition and install the new bytes without yielding.
    if (req.headers["if-match"] && beforeReplace) await beforeReplace();
    const old = data.get(key);
    const match =
      req.headers["if-none-match"] === "*" ? !old : old && req.headers["if-match"] === old.etag;
    if (!match) return send(412, "<Error><Code>PreconditionFailed</Code></Error>");
    const etag = '"' + ++sequence + '"';
    data.set(key, { etag, body: Buffer.concat(chunks), time: new Date().toUTCString() });
    send(200, "", { ETag: etag });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return {
    env: {
      AWS_ACCESS_KEY_ID: "demo",
      AWS_SECRET_ACCESS_KEY: "demo",
      AWS_ALLOW_HTTP: "true",
      AWS_REGION: "us-west-2",
      AWS_ENDPOINT: "http://127.0.0.1:" + server.address().port,
      RAMDB_BUCKET: "sample",
      RAMDB_PREFIX: prefix,
    },
    close() {
      server.close();
      server.closeAllConnections();
    },
  };
}
