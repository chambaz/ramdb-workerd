using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name="app", worker=(
      compatibilityDate="2026-10-01",
      modules=[(name="worker.js",esModule=embed "worker.js")],
      durableObjectNamespaces=[(className="Counter",uniqueKey="counter-Counter",enableSql=true)],
      durableObjectStorage=(localDisk="do-storage")
    )),
    (name="do-storage",disk=(writable=true))
  ],
  sockets=[(name="front",http=(),service="app")]
);
