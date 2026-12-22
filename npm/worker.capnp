using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "app", worker = (
      compatibilityDate = "2026-08-01",
      modules = [(name = "worker.js", esModule = embed "worker.js")],
      bindings = [(name = "STORE", service = "objects")]
    )),
    (name = "objects", external = (http = ()))
  ],
  sockets = [(name = "front", http = (), service = "app")]
);
