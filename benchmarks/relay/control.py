"""Generate a benchmark-only relay with a Unix upstream for a matched transport."""

import sys
from pathlib import Path

if sys.argv[1:] != ["--scratch"] or Path("runtime/src/control.rs").exists():
    sys.exit("Run once with --scratch in a disposable copy. This edits Cargo.toml.")

src = Path("runtime/src/run.rs").read_text()
a = src.index("        let port = env::var(")
b = src.index("\n    }", a)
src = (
    src[:a]
    + '        Ok(Self::Relay(tokio::net::UnixListener::bind(env::var_os("BENCH_SOCKET").unwrap())?))'
    + src[b:]
)
src = src.replace("Relay(TcpListener)", "Relay(tokio::net::UnixListener)").replace(
    "net::{TcpListener, UnixStream}", "net::UnixStream"
)
src = src.replace(
    'println!("Listening on http://{}", listener.local_addr()?);',
    'println!("Listening on relay control");',
)
Path("runtime/src/control.rs").write_text(src)
with Path("Cargo.toml").open("a") as f:
    f.write(
        '\n[[bin]]\nname="relay-unix"\npath="runtime/src/control.rs"\nrequired-features=["launcher"]\n'
    )
