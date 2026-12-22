using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "counter", worker = (
      compatibilityDate = "2026-08-01",
      modules = [
        (name = "worker.js", esModule = embed "dist/app/worker.js"),
        (name = "@ramdb/runtime", esModule = embed "dist/runtime/objects.js"),
        (name = "@ramdb/lifetime.js", esModule = "export { waitUntil } from 'cloudflare:workers';")
      ],
      bindings = [(name = "STORE", service = "objects")]
    )),
    (name = "objects", external = (http = ()))
  ],
  sockets = [(name = "front", http = (), service = "counter")]
);
