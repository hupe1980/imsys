#![forbid(unsafe_code)]

mod background;
mod commission;
mod events;
mod ops;
mod store;
mod ui;
mod workforce;

use gwa_core::{ProfileWindow, parse_recipient};
use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    net::SocketAddr,
    process::ExitCode,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use store::{Job, State, Store, Worker};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HELP: &str = "Usage:
  gwad ui LISTEN_TCP [--desk DIR] [--ops-listen ADDR]
  gwad init
  gwad inventory preview MANIFEST
  gwad inventory apply REVIEW REQUEST_ID --reason TEXT
  gwad inventory receipt REQUEST_ID
  gwad grant EMPLOYEE viewer|dispatcher RECIPIENT...|--all
  gwad revoke EMPLOYEE
  gwad workforce grant ISSUER SUBJECT EMPLOYEE_ID LABEL viewer|dispatcher RECIPIENT...|--all|--none
  gwad workforce rename EMPLOYEE_ID LABEL
  gwad workforce disable ISSUER SUBJECT
  gwad submit KEY RECIPIENT [--window-start UTC]
  gwad run JOB_ID
  gwad get JOB_ID
  gwad supersede JOB_ID REVISION --reason TEXT
  gwad installation set RECIPIENT --metering-point ID [--unit ID]...
  gwad installation get RECIPIENT
  gwad erase metering-point|unit|device ID --basis BASIS [--client-reference REF]
  gwad events list [--limit N]
  gwad events show EVENT_ID

Set GWAD_DATABASE_URL and initialize a fresh database with gwad init.
The desk serves its REST API under /api/v1 (OpenAPI at /api/v1/openapi.json).
--desk serves the built desk (web/desk/dist, `just desk`); without it the desk is API-only.
--ops-listen serves /livez, /readyz and /metrics; they carry counts only.
Set GWAD_PROVISIONING to the trusted local policy when commissioning or dispatching.
Preview the manifest before applying it. The receipt records the reviewed changes.
Submit binds the current active gateway revision. A read covers three quarter-hours.
After a route change, review the current revision before creating a successor.
Run uses the commissioned addresses. A read that fails in transit remains pending.
Bind a gateway's installation before reading it, so read events name the metering point.
Erase deletes the installation's readings and binding and emits erasure@1.
BASIS is request, retention-ended, consent-withdrawn, objection, order or other.";

fn loopback(value: &OsStr) -> Result<SocketAddr> {
    let address: SocketAddr = value
        .to_str()
        .ok_or("socket address must be ASCII")?
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("expected a literal loopback socket address".into());
    }
    Ok(address)
}

fn job_id(value: &OsStr) -> Result<i64> {
    value
        .to_str()
        .filter(|text| text.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|text| text.parse().ok())
        .filter(|&id| id > 0)
        .ok_or_else(|| "JOB_ID must be a positive integer".into())
}

fn write_hex(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    for byte in bytes {
        write!(out, "{byte:02x}")?;
    }
    Ok(())
}

fn print_job(job: &Job) -> io::Result<()> {
    let mut output = io::stdout().lock();
    let state = match &job.state {
        State::Pending => "pending",
        State::Superseded { .. } => "superseded",
        State::Succeeded(_) => "completed",
        State::MeterUnavailable => "failed",
    };
    writeln!(
        output,
        "JOB id={} state={state} revision={}",
        job.id, job.revision
    )?;
    if let Some(point) = &job.metering_point {
        writeln!(output, "INSTALLATION metering_point={point:?}")?;
    }
    if job.erased {
        writeln!(output, "ERASED readings and metering point removed")?;
    }
    if let Some(predecessor) = job.predecessor {
        writeln!(output, "ORIGIN predecessor={predecessor}")?;
    }
    match &job.state {
        State::Superseded {
            successor,
            replacement_pin,
            reason,
        } => {
            write!(output, "ROLLOVER successor={successor} recipient=")?;
            write_hex(&mut output, &job.recipient)?;
            write!(output, " previous_pin=")?;
            write_hex(&mut output, &job.pin)?;
            write!(output, " replacement_pin=")?;
            write_hex(&mut output, replacement_pin)?;
            writeln!(output, " reason={reason:?}")?;
        }
        State::Pending => {}
        State::MeterUnavailable => writeln!(output, "ERROR meter-unavailable")?,
        State::Succeeded(records) => {
            writeln!(output, "PROFILE records={}", records.len())?;
            for record in records {
                let status = record
                    .meter_status
                    .map_or_else(|| "none".into(), |n| n.to_string());
                writeln!(
                    output,
                    "RECORD reference_utc={} measured_utc={} coefficient={} scale={} status={status}",
                    record.reference_utc, record.measured_utc, record.coefficient, record.scale,
                )?;
            }
        }
    }
    output.flush()
}

fn print_installation(installation: &store::installation::Installation) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "INSTALLATION metering_point={:?}",
        installation.metering_point
    )?;
    for unit in &installation.units {
        writeln!(out, "UNIT id={unit:?}")?;
    }
    Ok(())
}

fn configured_subscribers() -> Vec<String> {
    commission::Provisioning::load()
        .ok()
        .and_then(|p| p.events)
        .map(|e| e.subscribers.into_iter().map(|s| s.name).collect())
        .unwrap_or_default()
}

fn list_or_dash(names: &[String]) -> String {
    if names.is_empty() {
        "-".into()
    } else {
        names.join(",")
    }
}

fn report_run(job: &Job) -> Result<()> {
    print_job(job)?;
    if matches!(job.state, State::MeterUnavailable) {
        return Err("gateway could not read its commissioned meter".into());
    }
    Ok(())
}

async fn reserve_timestamp(worker: &mut Worker) -> Result<i64> {
    // A second run, including after a crash, can arrive in the same UTC second.
    // Wait for the real clock once. Manufacturing a future timestamp would
    // compromise freshness and repeated retries could outrun the gateway.
    for attempt in 0..2 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        if let Some(timestamp) = worker.reserve(now.as_secs().try_into()?).await? {
            return Ok(timestamp);
        }
        if attempt == 0 {
            let until_next = Duration::from_nanos(1_000_000_000 - u64::from(now.subsec_nanos()));
            tokio::time::sleep(until_next + Duration::from_millis(1)).await;
        }
    }
    Err("UTC did not advance to the next wake-up timestamp; retry the pending job".into())
}

fn commissioned(
    job: &Job,
    route: &store::inventory::Route,
) -> Result<gwa_core::CommissionedGateway> {
    let policy = commission::Provisioning::load().map_err(
        |_| "gateway provisioning is unavailable; contact the commissioning administrator",
    )?;
    if !policy.listeners.contains(&route.callback) {
        return Err("gateway callback is no longer provisioned".into());
    }
    policy
        .gateway(job.recipient, &route.bundle, job.pin)
        .map_err(|_| {
            "gateway identity no longer matches the provisioned bundle; review the target".into()
        })
}

async fn dispatch(
    mut store: Store,
    id: i64,
    ready: impl FnOnce(SocketAddr) -> io::Result<()>,
) -> Result<Job> {
    let job = store.get(id).await?;
    if !matches!(job.state, State::Pending) {
        return Ok(job);
    }
    let mut worker = store.try_worker(&job).await?;
    let job = worker.get().await?;
    if !matches!(job.state, State::Pending) {
        return Ok(job);
    }
    worker.ensure_one_shot_available().await?;
    let route = worker.target(&job).await?;
    let gateway = commissioned(&job, &route)?;
    let exchange = gateway.bind(route.callback, route.wakeup).await?;
    let timestamp = reserve_timestamp(&mut worker).await?;
    ready(exchange.local_addr()?)?;
    let read = exchange.read(timestamp, job.window, |e| {
        eprintln!("gwad: gateway handshake rejected: {e}")
    });
    let outcome = worker
        .guard_exchange(read)
        .await?
        .map_err(|error| format!("job {id} remains pending: {error}"))?;
    worker.finish(outcome).await?;
    worker.get().await
}

fn argument(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| "expected a UTF-8 argument".into())
}

fn permissions(role: &OsStr, scope: &[std::ffi::OsString]) -> Result<(bool, Option<Vec<Vec<u8>>>)> {
    let writable = match role.to_str() {
        Some("dispatcher") => true,
        Some("viewer") => false,
        _ => return Err("choose viewer or dispatcher".into()),
    };
    let recipients = match scope {
        [all] if all == "--all" => None,
        [none] if none == "--none" => Some(Vec::new()),
        ids => Some(
            ids.iter()
                .map(|id| Ok(parse_recipient(argument(id)?)?.to_vec()))
                .collect::<Result<Vec<_>>>()?,
        ),
    };
    Ok((writable, recipients))
}

async fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let help = |arg: &OsStr| arg == "--help" || arg == "-h";
    match args.as_slice() {
        [arg] if help(arg) => println!("{HELP}"),
        [cmd, arg]
            if matches!(
                cmd.to_str(),
                Some(
                    "inventory"
                        | "workforce"
                        | "grant"
                        | "revoke"
                        | "ui"
                        | "init"
                        | "submit"
                        | "run"
                        | "get"
                        | "supersede"
                        | "installation"
                        | "erase"
                        | "events"
                )
            ) && help(arg) =>
        {
            println!("{HELP}");
        }
        [cmd, employee, role, scope @ ..] if cmd == "grant" && !scope.is_empty() => {
            let (writable, recipients) = permissions(role, scope)?;
            let token = Store::open()
                .await?
                .grant(
                    employee.to_str().ok_or("invalid employee ID")?,
                    writable,
                    recipients,
                )
                .await?;
            println!("{token}");
        }
        [
            cmd,
            action,
            issuer,
            subject,
            employee,
            label,
            role,
            scope @ ..,
        ] if cmd == "workforce" && action == "grant" && !scope.is_empty() => {
            let (writable, recipients) = permissions(role, scope)?;
            Store::open()
                .await?
                .workforce_grant(
                    argument(issuer)?,
                    argument(subject)?,
                    argument(employee)?,
                    argument(label)?,
                    writable,
                    recipients,
                )
                .await?;
        }
        [cmd, action, issuer, subject] if cmd == "workforce" && action == "disable" => {
            Store::open()
                .await?
                .disable_identity(argument(issuer)?, argument(subject)?)
                .await?;
        }
        [cmd, action, employee, label] if cmd == "workforce" && action == "rename" => {
            Store::open()
                .await?
                .rename_identity(argument(employee)?, argument(label)?)
                .await?;
        }
        [cmd, employee] if cmd == "revoke" => {
            Store::open()
                .await?
                .revoke(employee.to_str().ok_or("invalid employee ID")?)
                .await?;
        }
        [cmd] if cmd == "init" => Store::open().await?.init().await?,
        [cmd, rest @ ..] if cmd == "inventory" => commission::command(rest).await?,
        [cmd, key, recipient, rest @ ..] if cmd == "submit" => {
            let window = match rest {
                [] => ProfileWindow::default(),
                [flag, value] if flag == "--window-start" => {
                    ProfileWindow::new(value.to_str().ok_or("expected UTC seconds")?.parse()?)?
                }
                _ => return Err(HELP.into()),
            };
            let job = Store::open()
                .await?
                .submit(
                    key.to_str().ok_or("invalid read key")?,
                    parse_recipient(recipient.to_str().ok_or("invalid recipient")?)?,
                    None,
                    window,
                )
                .await?;
            print_job(&job)?;
        }
        [cmd, id] if cmd == "run" => {
            let job = dispatch(Store::open().await?, job_id(id)?, |address| {
                let mut out = io::stdout().lock();
                writeln!(out, "READY gwad tcp={address}")?;
                out.flush()
            })
            .await?;
            report_run(&job)?;
        }
        [cmd, id, revision, flag, reason] if cmd == "supersede" && flag == "--reason" => {
            let revision = revision
                .to_str()
                .and_then(|r| r.parse::<i64>().ok())
                .filter(|&r| r > 0)
                .ok_or("REVISION must be a positive integer")?;
            let successor = Store::open()
                .await?
                .supersede(
                    job_id(id)?,
                    revision,
                    reason.to_str().ok_or("reason must be valid UTF-8")?,
                )
                .await?;
            print_job(&successor)?;
        }
        [cmd, action, recipient, flag, point, units @ ..]
            if cmd == "installation" && action == "set" && flag == "--metering-point" =>
        {
            let mut ids = Vec::new();
            for pair in units.chunks(2) {
                match pair {
                    [flag, unit] if flag == "--unit" => ids.push(argument(unit)?.to_owned()),
                    _ => return Err(HELP.into()),
                }
            }
            let installation = Store::open()
                .await?
                .bind_installation(
                    parse_recipient(argument(recipient)?)?,
                    argument(point)?,
                    &ids,
                )
                .await?;
            print_installation(&installation)?;
        }
        [cmd, action, recipient] if cmd == "installation" && action == "get" => {
            match Store::open()
                .await?
                .installation(parse_recipient(argument(recipient)?)?)
                .await?
            {
                Some(installation) => print_installation(&installation)?,
                None => println!("INSTALLATION none"),
            }
        }
        [cmd, kind, id, flag, basis, rest @ ..] if cmd == "erase" && flag == "--basis" => {
            let kind = match kind.to_str() {
                Some(kind @ ("metering-point" | "unit" | "device")) => kind,
                _ => {
                    return Err(
                        "erase a metering-point, a unit or a device (gateway recipient)".into(),
                    );
                }
            };
            let client_reference = match rest {
                [] => None,
                [flag, value] if flag == "--client-reference" => Some(argument(value)?),
                _ => return Err(HELP.into()),
            };
            let erased = Store::open()
                .await?
                .erase(
                    events::store::Reference {
                        kind: kind.into(),
                        id: argument(id)?.into(),
                        scheme: None,
                    },
                    argument(basis)?,
                    client_reference,
                )
                .await?;
            if erased.is_empty() {
                println!("ERASED none: no installation has this {kind}");
            }
            for e in erased {
                println!(
                    "ERASED metering_point={:?} units={} readings={}",
                    e.metering_point,
                    e.units.len(),
                    e.readings
                );
            }
        }
        [cmd, action, rest @ ..] if cmd == "events" && action == "list" => {
            let limit = match rest {
                [] => 50,
                [flag, n] if flag == "--limit" => argument(n)?
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or("--limit must be 1 to 1000")?,
                _ => return Err(HELP.into()),
            };
            let subscribers = configured_subscribers();
            let mut out = io::stdout().lock();
            let rows = events::store::list(Store::open().await?.connection(), limit).await?;
            if rows.is_empty() {
                writeln!(out, "EVENTS none")?;
            }
            for (row, delivered) in rows {
                let pending: Vec<_> = subscribers
                    .iter()
                    .filter(|s| !delivered.contains(s))
                    .cloned()
                    .collect();
                writeln!(
                    out,
                    "EVENT seq={} id={} type={} time={} partitionkey={:?} delivered={} pending={}",
                    row.seq,
                    row.fact.id,
                    row.fact.kind.name,
                    row.time,
                    row.fact.partitionkey,
                    list_or_dash(&delivered),
                    list_or_dash(&pending),
                )?;
            }
        }
        [cmd, action, id] if cmd == "events" && action == "show" => {
            let source = commission::Provisioning::load()
                .ok()
                .and_then(|p| p.events.map(|e| e.source))
                .ok_or(
                    "set GWAD_PROVISIONING to a policy with events.source to show an envelope",
                )?;
            let row = events::store::find(Store::open().await?.connection(), argument(id)?)
                .await?
                .ok_or("unknown event ID")?;
            println!(
                "{}",
                serde_json::to_string_pretty(&events::envelope(&source, &row))?
            );
        }
        [cmd, id] if cmd == "get" => {
            let job = Store::open().await?.get(job_id(id)?).await?;
            print_job(&job)?;
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}

/// `ui LISTEN_TCP [--desk DIR] [--ops-listen ADDR]`, flags in any order, each once.
fn ui_options(args: &[std::ffi::OsString]) -> Result<ui::Options> {
    let (addr, mut flags) = args.split_first().ok_or(HELP)?;
    if addr == "--help" || addr == "-h" {
        return Err(HELP.into());
    }
    let mut options = ui::Options {
        address: loopback(addr)?,
        desk: None,
        ops: None,
    };
    while let [flag, value, rest @ ..] = flags {
        match flag.to_str() {
            Some("--desk") if options.desk.is_none() => options.desk = Some(value.into()),
            Some("--ops-listen") if options.ops.is_none() => {
                options.ops = Some(
                    value
                        .to_str()
                        .ok_or("socket address must be ASCII")?
                        .parse()?,
                )
            }
            _ => return Err(HELP.into()),
        }
        flags = rest;
    }
    if !flags.is_empty() {
        return Err(HELP.into());
    }
    Ok(options)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let ui = match args.split_first() {
        Some((cmd, rest)) if cmd == "ui" && !rest.is_empty() => Some(ui_options(rest)),
        _ => None,
    };
    let outcome = if let Some(options) = ui {
        match options {
            Ok(options) => ui::serve(options).await,
            Err(error) => Err(error),
        }
    } else {
        tokio::time::timeout(Duration::from_secs(30), run())
            .await
            .map_err(|_| {
                Box::<dyn std::error::Error + Send + Sync>::from(
                    "command timed out; inspect the job before retrying",
                )
            })
            .and_then(|result| result)
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gwad: {error}");
            ExitCode::FAILURE
        }
    }
}
