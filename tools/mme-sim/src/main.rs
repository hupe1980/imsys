#![forbid(unsafe_code)]
mod control;
mod state;
mod ui;

use smgw_lmn::simulator::{History, Protocol, serve_meter};
use std::{
    env,
    error::Error,
    io,
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const HELP: &str =
    "Usage: mme-sim [--listen LOOPBACK:PORT] [--protocol dlms|sml] [--ui LOOPBACK:PORT] [--history gap|filled | --interactive | --state FILE] [--profile-delay-ms 0..3000]
Serve a virtual electricity meter over loopback DLMS/COSEM or SML.
Use --interactive for disposable state or --state FILE to resume a local meter.
Defaults: 127.0.0.1:4059, dlms, filled, 0 ms. Use port 0 for an ephemeral listener.";

fn run() -> Result<(), Box<dyn Error>> {
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 4059));
    let mut ui_address = None;
    let mut history = None;
    let mut interactive = false;
    let mut state_path = None;
    let mut delay = Duration::ZERO;
    let mut protocol = Protocol::Dlms;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}\n{}", control::HELP);
                return Ok(());
            }
            "--listen" => listen = args.next().ok_or("--listen needs LOOPBACK:PORT")?.parse()?,
            "--protocol" => {
                protocol = args
                    .next()
                    .ok_or("--protocol needs dlms or sml")?
                    .parse()
                    .map_err(|_| "--protocol needs dlms or sml")?;
            }
            "--ui" => ui_address = Some(args.next().ok_or("--ui needs LOOPBACK:PORT")?.parse()?),
            "--history" => {
                history = Some(match args.next().as_deref() {
                    Some("filled") => History::Filled,
                    Some("gap") => History::Gap,
                    _ => return Err("--history needs gap or filled".into()),
                });
            }
            "--interactive" => interactive = true,
            "--state" => {
                let path = args.next().ok_or("--state needs a database path")?;
                if path.is_empty() {
                    return Err("--state needs a database path".into());
                }
                state_path = Some(PathBuf::from(path));
                interactive = true;
            }
            "--profile-delay-ms" => {
                let ms = args
                    .next()
                    .ok_or("--profile-delay-ms needs 0..3000")?
                    .parse::<u64>()?;
                if ms > 3000 {
                    return Err("--profile-delay-ms needs 0..3000".into());
                }
                delay = Duration::from_millis(ms);
            }
            _ => return Err(HELP.into()),
        }
    }
    if !listen.ip().is_loopback() {
        return Err("--listen must be a loopback address".into());
    }
    if interactive && history.is_some() {
        return Err("interactive state and --history select different starting states".into());
    }
    let writable = history.is_none();
    let seed = history.unwrap_or(if interactive || ui_address.is_some() {
        History::Opening
    } else {
        History::Filled
    });
    let meter = Arc::new(Mutex::new(state::State::open(seed, state_path.as_deref())?));
    let listener = TcpListener::bind(listen)?;
    if let Some(address) = ui_address {
        sim_console::Console::bind(
            address,
            sim_console::Page {
                role: "meter",
                script: include_str!("../web/meter.js"),
            },
        )?
        .spawn(ui::routes(ui::Device {
            meter: Arc::clone(&meter),
            address: listener.local_addr()?,
            protocol,
            writable,
            persistent: state_path.is_some(),
        }))?;
    }
    println!("LISTEN {}", listener.local_addr()?);
    if interactive {
        let meter = Arc::clone(&meter);
        thread::Builder::new()
            .name("meter-console".into())
            .spawn(move || {
                if let Err(error) = control::run(io::stdin().lock(), io::stdout(), &meter) {
                    eprintln!("mme-sim: local input ended: {error}");
                }
            })?;
    }
    for connection in listener.incoming() {
        let stream = match connection {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        let snapshot = meter
            .lock()
            .map_err(|_| "meter lock poisoned")?
            .meter
            .clone();
        if let Err(error) = serve_meter(stream, protocol, snapshot, |deadline| {
            println!("PROFILE-READ");
            thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
        }) {
            eprintln!("mme-sim: association ended: {error}");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mme-sim: {error}");
            ExitCode::FAILURE
        }
    }
}
