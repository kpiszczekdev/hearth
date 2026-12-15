//! Hearth server: one small binary that hosts text channels, voice channels and DMs.

mod conn;
mod db;
mod state;
mod tls;
mod util;
mod voice;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use tokio::net::{TcpListener, UdpSocket};
use tokio_rustls::TlsAcceptor;

use crate::state::{HASHES_AT_ONCE, Inner, Server, Slot};

struct Args {
    bind: IpAddr,
    port: u16,
    data: PathBuf,
    name: String,
    closed: bool,
    signup_code: Option<String>,
}

const HELP: &str = "hearth-server — the Hearth chat server

USAGE: hearth-server [OPTIONS]

OPTIONS:
  --port <PORT>   TCP and UDP port to listen on (default 7310)
  --bind <IP>     Address to bind (default 0.0.0.0)
  --data <DIR>    Where the database and TLS identity live (default ./hearth-data)
  --name <NAME>   Server name shown to clients (default \"Hearth\")
  --closed        Only the first account can register; nobody else can sign up
  --signup-code <CODE>
                  New accounts must give this code (also HEARTH_SIGNUP_CODE, or the
                  file signup-code in the data folder, which wins and is re-read on
                  every sign-up, so you can change it without a restart)
  -h, --help      Show this help

  hearth-server reset-password <USERNAME> [--data <DIR>]
                  Sets a new password for an account, typed in the terminal (it is
                  not shown), and signs that account out everywhere. On a VPS:
                  sudo -u hearth hearth-server reset-password NAME --data /var/lib/hearth

A copy of the database is written to backups/ in the data folder every day, and the
last 14 are kept.

Open TCP and UDP on the chosen port in your firewall/router so people can connect.
Anyone with an account can create spaces and invite friends with a code.";

fn parse_args() -> Result<Args> {
    let mut a = Args {
        bind: "0.0.0.0".parse()?,
        port: hearth_proto::DEFAULT_PORT,
        data: PathBuf::from("hearth-data"),
        name: "Hearth".into(),
        closed: false,
        signup_code: std::env::var("HEARTH_SIGNUP_CODE")
            .ok()
            .filter(|s| !s.trim().is_empty()),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().with_context(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--port" => {
                a.port = value("--port")?
                    .parse()
                    .context("--port must be a number")?
            }
            "--bind" => {
                a.bind = value("--bind")?
                    .parse()
                    .context("--bind must be an IP address")?
            }
            "--data" => a.data = value("--data")?.into(),
            "--name" => a.name = value("--name")?,
            "--closed" => a.closed = true,
            "--signup-code" => a.signup_code = Some(value("--signup-code")?),
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => bail!("unknown option {other}\n\n{HELP}"),
        }
    }
    Ok(a)
}

/// `hearth-server reset-password NAME [--data DIR]`: the owner sets a new password
/// for someone who lost theirs. The password is read from the terminal, never from
/// the command line, so it stays out of shell history and the process list.
fn reset_password(rest: &[String]) -> Result<()> {
    let mut name = None;
    let mut data = PathBuf::from("hearth-data");
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--data" => data = it.next().context("--data needs a value")?.into(),
            other if name.is_none() && !other.starts_with('-') => name = Some(other.to_string()),
            other => bail!("unknown option {other}\n\n{HELP}"),
        }
    }
    let name = name.context("which account? hearth-server reset-password NAME")?;
    let db_path = data.join("hearth.db");
    if !db_path.exists() {
        bail!("no database at {} (pass --data)", db_path.display());
    }
    let db = db::Db::open(&db_path, "Hearth")?;
    if db.user_by_name(&name)?.is_none() {
        bail!("there is no account named {name}");
    }
    let pw = rpassword::prompt_password(format!("New password for {name}: "))?;
    if !hearth_proto::valid_password(&pw) {
        bail!("passwords need at least 8 characters; nothing changed");
    }
    if rpassword::prompt_password("Type it again: ")? != pw {
        bail!("the two passwords differ; nothing changed");
    }
    let hash = conn::hash_password(&pw)?;
    db.set_password(&name, &hash)?;
    println!("Done. {name} can sign in with the new password; other sign-ins were ended.");
    Ok(())
}

fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("reset-password") {
        return reset_password(&argv[1..]);
    }
    let args = parse_args()?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(args))
}

/// Once a day, and at start: a copy of the database in `backups`, and old sign-ins gone.
async fn housekeeping(server: Arc<Server>, data: PathBuf) {
    // Hourly, so a server that was asleep or restarted still gets its daily copy.
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
    loop {
        tick.tick().await;
        let (server, data) = (server.clone(), data.clone());
        let done = tokio::task::spawn_blocking(move || {
            let now = util::now_ms();
            server.db.purge_sessions(now)?;
            db::backup(&data.join("hearth.db"), &data.join("backups"), now)
        })
        .await;
        if let Ok(Err(e)) = done {
            eprintln!("daily backup failed: {e:#}");
        }
    }
}

async fn run(args: Args) -> Result<()> {
    std::fs::create_dir_all(&args.data)
        .with_context(|| format!("creating {}", args.data.display()))?;
    let (tls, fingerprint) = tls::load_or_create(&args.data)?;
    let db = db::Db::open(&args.data.join("hearth.db"), &args.name)?;

    let tcp = TcpListener::bind((args.bind, args.port))
        .await
        .context("binding TCP port")?;
    let udp = UdpSocket::bind((args.bind, args.port))
        .await
        .context("binding UDP port")?;

    let server = Arc::new(Server {
        name: args.name.clone(),
        port: args.port,
        registration_open: !args.closed,
        signup_code_file: args.data.join("signup-code"),
        signup_code: args.signup_code.clone(),
        db,
        hashing: Arc::new(tokio::sync::Semaphore::new(HASHES_AT_ONCE)),
        inner: Mutex::new(Inner::default()),
    });
    tokio::spawn(voice::run(server.clone(), udp));
    tokio::spawn(housekeeping(server.clone(), args.data.clone()));

    println!(
        "Hearth server \"{}\" listening on {}:{} (TCP + UDP)",
        args.name, args.bind, args.port
    );
    println!("Data directory: {}", args.data.display());
    if server.signup_code().is_some() {
        println!("Sign-ups need a code (only people you give it to can make an account).");
    } else if !args.closed {
        println!(
            "Anyone who reaches this server can make an account. Set a code with --signup-code."
        );
    }
    println!("Certificate fingerprint (SHA-256): {fingerprint}");
    println!("Clients see this fingerprint on first connect; share it so friends can check it.");

    let acceptor = TlsAcceptor::from(tls);
    loop {
        let (sock, peer) = match tcp.accept().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(slot) = Slot::take(&server, peer.ip()) else {
            continue; // too many open; dropping the socket closes it
        };
        let _ = sock.set_nodelay(true);
        let acceptor = acceptor.clone();
        let server = server.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let stream = match tokio::time::timeout(
                std::time::Duration::from_secs(10),
                acceptor.accept(sock),
            )
            .await
            {
                Ok(Ok(s)) => s,
                _ => return,
            };
            if let Err(e) = conn::handle(server, stream, peer).await {
                eprintln!("connection {peer}: {e:#}");
            }
        });
    }
}
