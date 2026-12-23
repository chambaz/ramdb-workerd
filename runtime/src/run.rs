//! Standalone release supervisor. Only objectd gets the bucket environment.
use std::{
    env, fs, io,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::UnixStream as StdStream,
        },
    },
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader, copy_bidirectional},
    net::{TcpListener, UnixStream},
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
};

const USAGE: &str = "Usage: ./run check | init empty | status | start EPOCH:LSN";

fn setting(name: &str) -> io::Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other(format!("Set {name}")))
}

fn position(s: &str) -> bool {
    let number = |n: &str| n.parse::<u64>().is_ok_and(|v| v.to_string() == n);
    s.split_once(':')
        .is_some_and(|(a, b)| number(a) && number(b))
}

fn main() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

#[derive(Default)]
struct Supervisor {
    web: Option<Child>,
    db: Option<Child>,
    // Hold through cancellation and reaping, even when serve() is dropped.
    state_lock: Option<fs::File>,
    cache: Option<tempfile::TempDir>,
    listening: bool,
}

async fn run() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let root = env::current_exe()?.parent().unwrap().to_owned();
    let scratch = tempfile::Builder::new()
        .prefix("ramdb-run-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let mut owner = Command::new(root.join("objectd"));
    owner
        .kill_on_drop(true)
        .env("TMPDIR", scratch.path())
        .env_remove("NOTIFY_SOCKET")
        .stdin(Stdio::null());
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;
    let mut host = Supervisor::default();
    let work = async {
        if args == ["check"] {
            let state = scratch.path().join("state");
            fs::create_dir(&state)?;
            return load_worker(
                &root,
                &scratch.path().join("store"),
                &state,
                false,
                &mut host.web,
            )
            .await;
        }
        let bucket = setting("RAMDB_BUCKET")?;
        let prefix = setting("RAMDB_PREFIX")?;
        match args.as_slice() {
            [cmd] if cmd == "status" => {
                owner.args(["--position", &bucket, &prefix]);
            }
            [cmd, mode] if cmd == "init" && mode == "empty" => {
                owner
                    .args(["--init", &bucket, &prefix])
                    .arg(scratch.path().join("seed"));
            }
            [cmd, pos] if cmd == "start" && position(pos) => {
                let socket = scratch.path().join("store");
                owner.arg(&socket).args([&bucket, &prefix, pos]);
                return serve(&root, &socket, owner, &mut host).await;
            }
            _ => return Err(io::Error::other(USAGE)),
        }
        let child = host.db.insert(owner.spawn()?);
        let status = child.wait().await?;
        if !status.success() {
            return Err(io::Error::other(format!("objectd exited: {status}")));
        }
        Ok(())
    };
    let result = tokio::select! {
        result = work => Some(result),
        _ = term.recv() => None,
        _ = interrupt.recv() => None,
        _ = hup.recv() => None,
    };
    // Reap both before removing scratch, including during an interrupted claim.
    for mut child in [host.web, host.db].into_iter().flatten() {
        let _ = child.kill().await;
    }
    if host.state_lock.is_some() {
        eprintln!("Before another takeover, verify the published position with ./run status.");
    }
    match result {
        Some(status) => status,
        None if host.listening => Ok(()),
        None => Err(io::Error::other(
            "Interrupted. Check ./run status before retrying.",
        )),
    }
}

// Check a release in a private scratch directory before stopping a working VM.
// The same control event gates the real startup and the offline check.
async fn load_worker(
    root: &Path,
    socket: &Path,
    state: &Path,
    direct: bool,
    web: &mut Option<Child>,
) -> io::Result<()> {
    let front = socket.with_file_name("http");
    // Give workerd a dedicated control socket as fd 0. Worker logs cannot
    // impersonate a listen event.
    let (control, child_fd) = StdStream::pair()?;
    control.set_nonblocking(true)?;
    let mut events = BufReader::new(UnixStream::from_std(control)?).lines();
    let mut engine = Command::new(root.join("workerd"));
    if direct {
        tie_to_launcher(&mut engine);
    }
    *web = Some(
        engine
            .env_clear()
            .args(["serve", "-b"])
            .arg(root.join("app.bin"))
            .arg("-s")
            .arg(format!("front=unix:{}", front.display()))
            .arg("-d")
            .arg(format!("state={}", state.display()))
            .arg("-e")
            .arg(format!("objects=unix:{}", socket.display()))
            .arg("--control-fd=0")
            .stdin(Stdio::from(OwnedFd::from(child_fd)))
            .kill_on_drop(true)
            .spawn()?,
    );
    // Command retains the child's end of the control channel after spawn.
    // Close our copy so a module load failure yields EOF before the claim.
    drop(engine);
    let line = events
        .next_line()
        .await?
        .ok_or_else(|| io::Error::other("workerd exited before listening"))?;
    let event: serde_json::Value = serde_json::from_str(&line)?;
    if event["event"] != "listen" || event["socket"] != "front" {
        return Err(io::Error::other("Unexpected workerd startup event"));
    }
    Ok(())
}

async fn serve(
    root: &Path,
    socket: &Path,
    mut owner: Command,
    host: &mut Supervisor,
) -> io::Result<()> {
    let front = socket.with_file_name("http");
    let state = env::var_os("RAMDB_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("state"));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state)?;
    // Create state first, so even a relative or aliased state path beneath
    // the proposed endpoint makes its exclusive reservation fail pre-claim.
    let mut ingress = Ingress::reserve().await?;
    let lock = host.state_lock.insert(fs::File::open(&state)?);
    lock.try_lock()
        .map_err(|e| io::Error::other(format!("Cannot lock local state directory: {e}")))?;

    // Keep the restored database on the operator's data volume. Only the
    // short Unix socket names need to be under /tmp.
    let cache = host.cache.insert(
        tempfile::Builder::new()
            .prefix(".ramdb-cache-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&state)?,
    );
    owner.arg(cache.path());

    let direct = matches!(ingress, Ingress::Direct(_));
    if direct {
        tie_to_launcher(&mut owner);
    }
    load_worker(root, socket, &state, direct, &mut host.web).await?;
    let worker = host.web.as_mut().unwrap();
    let store = host.db.insert(owner.stdout(Stdio::piped()).spawn()?);
    let mut ready = BufReader::new(store.stdout.take().unwrap()).lines();
    tokio::select! {
        status = worker.wait() => return Err(io::Error::other(format!("workerd exited: {}", status?))),
        line = ready.next_line() => if line?.as_deref() != Some("READY") {
            return Err(io::Error::other("objectd exited before activation"));
        }
    }
    // workerd has loaded, and the exact bucket claim succeeded. No public
    // HTTP endpoint can forward a request before this point.
    let listener = match &mut ingress {
        Ingress::Direct(endpoint) => {
            std::os::unix::fs::symlink(&front, &endpoint.socket)?;
            endpoint.published = true;
            notify_ready()?;
            host.listening = true;
            println!("Listening on unix:{}", endpoint.socket.display());
            return tokio::select! {
                status = worker.wait() => Err(io::Error::other(format!("workerd exited: {}", status?))),
                status = store.wait() => Err(io::Error::other(format!("objectd exited: {}", status?))),
            };
        }
        Ingress::Relay(listener) => listener,
    };
    notify_ready()?;
    host.listening = true;
    println!("Listening on http://{}", listener.local_addr()?);
    // Each active connection holds two sockets. Leave excess clients queued
    // on the listener rather than consuming the owner's file descriptor budget.
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            status = worker.wait() => return Err(io::Error::other(format!("workerd exited: {}", status?))),
            status = store.wait() => return Err(io::Error::other(format!("objectd exited: {}", status?))),
            _ = connections.join_next(), if !connections.is_empty() => {}
            request = listener.accept(), if connections.len() < 96 => {
                let (mut client, _) = match request {
                    Ok(client) => client,
                    Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset | io::ErrorKind::Interrupted) => continue,
                    Err(e) => return Err(e),
                };
                let path = front.clone();
                connections.spawn(async move {
                    if let Ok(mut app) = UnixStream::connect(path).await {
                        let _ = copy_bidirectional(&mut client, &mut app).await;
                    }
                });
            }
        }
    }
}

// The VM service uses systemd Type=notify with a filesystem socket.
// A successful TCP connect alone would also pass before activation.
fn notify_ready() -> io::Result<()> {
    if let Some(path) = env::var_os("NOTIFY_SOCKET") {
        std::os::unix::net::UnixDatagram::unbound()?.send_to(b"READY=1", path)?;
    }
    Ok(())
}

// Reserve an entire private directory. Two launchers cannot both proceed
// to a claim for this endpoint, and we never replace an existing pathname.
struct Endpoint {
    socket: PathBuf,
    published: bool,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if self.published {
            let _ = fs::remove_file(&self.socket);
        }
        let _ = fs::remove_dir(self.socket.parent().unwrap());
    }
}

enum Ingress {
    Relay(TcpListener),
    Direct(Endpoint),
}

impl Ingress {
    async fn reserve() -> io::Result<Self> {
        if let Some(dir) = env::var_os("RAMDB_HTTP_DIR") {
            if !cfg!(target_os = "linux") {
                return Err(io::Error::other("RAMDB_HTTP_DIR requires Linux"));
            }
            if env::var_os("PORT").is_some() {
                return Err(io::Error::other("Set PORT or RAMDB_HTTP_DIR, not both"));
            }
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                return Err(io::Error::other("Use an absolute RAMDB_HTTP_DIR"));
            }
            let socket = dir.join("http.sock");
            std::os::unix::net::SocketAddr::from_pathname(&socket)?;
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            return Ok(Self::Direct(Endpoint {
                socket,
                published: false,
            }));
        }
        let port = env::var("PORT").unwrap_or_else(|_| "8787".into());
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|&n| n != 0)
            .ok_or_else(|| io::Error::other("Invalid PORT"))?;
        Ok(Self::Relay(TcpListener::bind(("127.0.0.1", port)).await?))
    }
}

// An ungated orphan could keep serving the published Unix socket after a
// launcher SIGKILL. Register before exec and cover death before registration.
#[cfg(target_os = "linux")]
fn tie_to_launcher(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: the child only calls Linux prctl/getppid and constructs errors
    // from errno; no allocation, logging, or locks between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn tie_to_launcher(_: &mut Command) {
    unreachable!()
}
