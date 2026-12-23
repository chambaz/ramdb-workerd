using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name="app", worker=(
      compatibilityDate="2026-10-01",
      modules=[(name="worker.js",esModule=embed "worker.js"),(name="index.html",text=embed "index.html")],
      durableObjectNamespaces=[(className="Inventory",uniqueKey="inventory-v1",enableSql=true)],
      durableObjectStorage=(localDisk="storage")
    )),
    (name="storage",disk=(writable=true))
  ],
  sockets=[(name="front",http=(),service="app")]
);
