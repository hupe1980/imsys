#![forbid(unsafe_code)]

mod background;
mod commission;
mod events;
mod mcp;
mod ops;
mod quota;
mod store;
mod ui;
mod workforce;

use smgw_wan::{ProfileWindow, parse_recipient};
use std::{
    env,
    ffi::OsStr,
    io::{self, Write},
    net::SocketAddr,
    process::ExitCode,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use store::{Job, Kind, State, Store, Worker};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const HELP: &str = "Usage:
  gwad ui LISTEN_TCP [--desk DIR] [--ops-listen ADDR] [--mcp]
  gwad init
  gwad inventory preview MANIFEST
  gwad inventory apply REVIEW REQUEST_ID --reason TEXT
  gwad inventory receipt REQUEST_ID
  gwad grant EMPLOYEE viewer|dispatcher RECIPIENT...|--all
  gwad revoke EMPLOYEE
  gwad account create NAME LABEL viewer|submitter --issuer ISSUER --client CLIENT_ID RECIPIENT...|--all
  gwad account list
  gwad account revoke NAME
  gwad workforce grant ISSUER SUBJECT EMPLOYEE_ID LABEL viewer|dispatcher RECIPIENT...|--all|--none
  gwad workforce rename EMPLOYEE_ID LABEL
  gwad workforce disable ISSUER SUBJECT
  gwad submit KEY RECIPIENT [--on-demand] [--window-start UTC]
  gwad submit KEY RECIPIENT --state|--system-log|--calibration-log
  gwad submit KEY RECIPIENT --limit consumption|production WATTS --duration SECONDS [--test]
  gwad submit KEY RECIPIENT --limit consumption|production none [--test]
  gwad run ORDER_ID
  gwad get ORDER_ID
  gwad supersede ORDER_ID REVISION --reason TEXT
  gwad installation set RECIPIENT --metering-point ID [--unit ID]... [--control-path box|direct]
      [--relay-contacts] [--zero-feed-in YYYY-MM-DD]
  gwad installation get RECIPIENT
  gwad quota PORTFOLIO [--json]
  gwad erase metering-point|unit|device ID --basis BASIS [--client-reference REF]
  gwad events list [--limit N]
  gwad events show EVENT_ID

Set GWAD_DATABASE_URL and initialize a fresh database with gwad init.
The desk serves its REST API under /api/v1 (OpenAPI at /api/v1/openapi.json).
--desk serves the built desk (web/desk/dist, `just desk`); without it the desk is API-only.
--ops-listen serves /livez, /readyz and /metrics; they carry counts only.
--mcp serves the read operations as MCP tools at /mcp, for viewer credentials.
An account binds a platform's OAuth client to a role: a viewer reads, a submitter also
places orders. Only its power limits are dispatched without a person. Its token comes from an issuer in GWAD_ACCOUNTS_CONFIG.
Set GWAD_PROVISIONING to the trusted local policy when commissioning or dispatching.
Preview the manifest before applying it. The receipt records the reviewed changes.
Submit orders the gateway to deliver to its EMT, bound to the current active revision:
by default the three quarter-hours from its history, with --on-demand the current reading.
The readings go from the gateway to the EMT; gwad records only whether it accepted.
--state reads the gateway's firmware, clock, security module and visible meters; the log
flags read its new log entries. GWAD_ALARM_EVENTS lists the codes that raise an alarm.
--limit has the gateway limit the site's devices from now on and records whether they
confirmed; none lifts the limit. The site's record must name its control path: a control box,
or the gateway directly, which switches no relay contacts. Quota compares a list of due
metering locations with the installed gateways (§ 45 MsbG) and stores none of it.
After a route change, review the current revision before creating a successor.
Run uses the commissioned addresses. An order that fails in transit remains pending.
Bind a gateway's installation first, so events name the metering point. Setting it replaces
the whole record.
Erase removes the installation's binding and order snapshots and emits erasure@1.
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
        .ok_or_else(|| "ORDER_ID must be a positive integer".into())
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
        State::Accepted => "accepted",
        State::Completed => "completed",
        State::Failed(_) => "failed",
        State::Superseded { .. } => "superseded",
    };
    writeln!(
        output,
        "ORDER id={} kind={} state={state} revision={}",
        job.id,
        job.kind.as_str(),
        job.revision
    )?;
    if let Some(point) = &job.metering_point {
        writeln!(output, "INSTALLATION metering_point={point:?}")?;
    }
    if job.erased {
        writeln!(output, "ERASED metering point removed")?;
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
        State::Accepted => writeln!(output, "DELIVERY the gateway sends the readings to its EMT")?,
        State::Completed if job.limit.is_some() => {}
        State::Completed => writeln!(
            output,
            "STORED what the gateway reported; see its page on the desk"
        )?,
        State::Failed(refusal) => {
            let code = refusal.as_ref().map(ToString::to_string);
            let reason = if job.kind == Kind::Limit {
                store::limit::Failure::of(code.as_deref()).as_str()
            } else if refusal.as_ref().is_some_and(|r| r.is_meter_unavailable()) {
                "meter-unavailable"
            } else {
                "refused"
            };
            let code = code.as_deref().unwrap_or("-");
            writeln!(output, "REFUSED reason={reason} refusal={code}")?
        }
    }
    if let Some(order) = &job.limit {
        print_limit(&mut output, order)?;
    }
    output.flush()
}

fn print_limit(out: &mut impl Write, order: &store::limit::Order) -> io::Result<()> {
    let limit = &order.request.limit;
    write!(
        out,
        "LIMIT direction={} path={}",
        limit.direction,
        order.control_path.as_str()
    )?;
    match limit.cap {
        Some(cap) => write!(out, " watts={} duration={}", cap.watts, cap.seconds)?,
        None => write!(out, " watts=none")?,
    }
    writeln!(out, " test={}", order.request.test)?;
    let time = |at| events::instant(at).unwrap_or_else(|_| at.to_string());
    if let Some(sent) = order.sent {
        writeln!(out, "SENT sequence={} at={}", sent.record, time(sent.at))?;
    }
    if let Some(answer) = order.answered {
        writeln!(
            out,
            "ANSWERED sequence={} at={}",
            answer.record,
            time(answer.at)
        )?;
    }
    match (order.ended_at, &order.end_reason, order.ends_at) {
        (Some(at), Some(reason), _) => writeln!(out, "ENDED reason={reason} at={}", time(at)),
        (_, _, Some(at)) => writeln!(out, "ENDS at={}", time(at)),
        _ => Ok(()),
    }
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
    writeln!(
        out,
        "CONTROL path={} relay_contacts={} zero_feed_in_since={}",
        installation.control_path.map_or("none", |p| p.as_str()),
        installation.relay_contacts,
        installation.zero_feed_in_since.as_deref().unwrap_or("-")
    )?;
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
    if let State::Failed(refusal) = &job.state {
        let code = refusal.as_ref().map(ToString::to_string);
        return Err(match job.kind {
            Kind::Limit => format!(
                "the limit was not confirmed ({})",
                store::limit::Failure::of(code.as_deref()).as_str()
            ),
            _ => format!(
                "the gateway refused the order ({})",
                code.unwrap_or_default()
            ),
        }
        .into());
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
    Err("UTC did not advance to the next wake-up timestamp; retry the pending order".into())
}

fn commissioned(
    job: &Job,
    route: &store::inventory::Route,
) -> Result<smgw_wan::gwa::CommissionedGateway> {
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
    store::management::watched()?;
    let exchange = gateway.bind(route.callback, route.wakeup).await?;
    let timestamp = reserve_timestamp(&mut worker).await?;
    ready(exchange.local_addr()?)?;
    let mut position = worker.log_start(job.kind).await?;
    let sent = exchange.exchange(
        timestamp,
        |e| eprintln!("gwad: gateway handshake rejected: {e}"),
        async |tls| store::management::exchange(tls, &job, &mut position).await,
    );
    match worker.guard_exchange(sent).await? {
        Ok(answer) => worker.finish(answer).await?,
        Err(error) => {
            worker.keep_position(&position).await?;
            return Err(format!("order {id} remains pending: {error}").into());
        }
    }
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
    Ok((writable, recipients(scope)?))
}

fn recipients(scope: &[std::ffi::OsString]) -> Result<Option<Vec<Vec<u8>>>> {
    Ok(match scope {
        [all] if all == "--all" => None,
        [none] if none == "--none" => Some(Vec::new()),
        ids => Some(
            ids.iter()
                .map(|id| Ok(parse_recipient(argument(id)?)?.to_vec()))
                .collect::<Result<Vec<_>>>()?,
        ),
    })
}

/// `WATTS --duration SECONDS [--test]` or `none [--test]`.
fn limit_request(
    direction: &str,
    power: &str,
    rest: &[std::ffi::OsString],
) -> Result<store::limit::Request> {
    let (test, rest) = match rest {
        [rest @ .., flag] if flag == "--test" => (true, rest),
        rest => (false, rest),
    };
    let (watts, seconds) = match (power, rest) {
        ("none", []) => (None, None),
        (watts, [flag, seconds]) if flag == "--duration" => (
            Some(watts.parse().map_err(|_| "WATTS is a whole number")?),
            Some(
                argument(seconds)?
                    .parse()
                    .map_err(|_| "SECONDS is a whole number")?,
            ),
        ),
        _ => return Err(HELP.into()),
    };
    Ok(store::limit::Request {
        limit: smgw_wan::control::Limit::new(direction.parse()?, watts, seconds)?,
        test,
    })
}

/// The site record from `installation set`'s flags.
fn site(
    point: &str,
    mut flags: &[std::ffi::OsString],
) -> Result<store::installation::Installation> {
    let mut site = store::installation::Installation {
        metering_point: point.to_owned(),
        ..Default::default()
    };
    while let [flag, rest @ ..] = flags {
        flags = match (flag.to_str(), rest) {
            (Some("--unit"), [unit, rest @ ..]) => {
                site.units.push(argument(unit)?.to_owned());
                rest
            }
            (Some("--control-path"), [path, rest @ ..]) if site.control_path.is_none() => {
                site.control_path = Some(
                    store::limit::ControlPath::parse(argument(path)?)
                        .ok_or("choose box or direct as the control path")?,
                );
                rest
            }
            (Some("--relay-contacts"), rest) => {
                site.relay_contacts = true;
                rest
            }
            (Some("--zero-feed-in"), [day, rest @ ..]) if site.zero_feed_in_since.is_none() => {
                site.zero_feed_in_since = Some(quota::day(argument(day)?)?.to_string());
                rest
            }
            _ => return Err(HELP.into()),
        };
    }
    Ok(site)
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
                        | "account"
                        | "ui"
                        | "init"
                        | "submit"
                        | "run"
                        | "get"
                        | "supersede"
                        | "installation"
                        | "quota"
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
        [
            cmd,
            action,
            name,
            label,
            role,
            issuer_flag,
            issuer,
            client_flag,
            client,
            scope @ ..,
        ] if cmd == "account"
            && action == "create"
            && issuer_flag == "--issuer"
            && client_flag == "--client"
            && !scope.is_empty()
            && !scope.iter().any(|s| s == "--none") =>
        {
            let role = argument(role)
                .ok()
                .and_then(store::accounts::Role::parse)
                .ok_or("choose viewer or submitter")?;
            Store::open()
                .await?
                .create_account(
                    argument(name)?,
                    argument(label)?,
                    role,
                    (argument(issuer)?, argument(client)?),
                    recipients(scope)?,
                )
                .await?;
        }
        [cmd, action] if cmd == "account" && action == "list" => {
            let mut out = io::stdout().lock();
            for a in Store::open().await?.accounts().await? {
                let gateways = a.gateways.map_or("all".into(), |n| n.to_string());
                let state = if a.revoked { "revoked" } else { "active" };
                writeln!(
                    out,
                    "ACCOUNT name={} role={} gateways={gateways} state={state} issuer={} client={} label={:?}",
                    a.name, a.role, a.issuer, a.client_id, a.label
                )?;
            }
        }
        [cmd, action, name] if cmd == "account" && action == "revoke" => {
            Store::open().await?.revoke_account(argument(name)?).await?;
        }
        [cmd, employee] if cmd == "revoke" => {
            Store::open()
                .await?
                .revoke(employee.to_str().ok_or("invalid employee ID")?)
                .await?;
        }
        [cmd] if cmd == "init" => Store::open().await?.init().await?,
        [cmd, rest @ ..] if cmd == "inventory" => commission::command(rest).await?,
        [cmd, portfolio, rest @ ..] if cmd == "quota" => {
            quota::command(portfolio.as_ref(), rest).await?;
        }
        [cmd, key, recipient, flag, direction, power, rest @ ..]
            if cmd == "submit" && flag == "--limit" =>
        {
            let job = Store::open()
                .await?
                .submit_limit(
                    argument(key)?,
                    parse_recipient(argument(recipient)?)?,
                    None,
                    limit_request(argument(direction)?, argument(power)?, rest)?,
                )
                .await?;
            print_job(&job)?;
        }
        [cmd, key, recipient, rest @ ..] if cmd == "submit" => {
            let (kind, rest) = match rest {
                [flag, rest @ ..] if flag == "--on-demand" => (Kind::OnDemand, rest),
                [flag] if flag == "--state" => (Kind::State, &[][..]),
                [flag] if flag == "--system-log" => (Kind::SystemLog, &[][..]),
                [flag] if flag == "--calibration-log" => (Kind::CalibrationLog, &[][..]),
                rest => (Kind::Historic, rest),
            };
            let window = match rest {
                [] if !kind.delivers() => None,
                [] if kind == Kind::OnDemand => Some(ProfileWindow::containing(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)?
                        .as_secs()
                        .try_into()?,
                )?),
                [] => Some(ProfileWindow::default()),
                [flag, value] if flag == "--window-start" => Some(ProfileWindow::new(
                    value.to_str().ok_or("expected UTC seconds")?.parse()?,
                )?),
                _ => return Err(HELP.into()),
            };
            let job = Store::open()
                .await?
                .submit(
                    key.to_str().ok_or("invalid client reference")?,
                    parse_recipient(recipient.to_str().ok_or("invalid recipient")?)?,
                    None,
                    kind,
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
        [cmd, action, recipient, flag, point, rest @ ..]
            if cmd == "installation" && action == "set" && flag == "--metering-point" =>
        {
            let site = site(argument(point)?, rest)?;
            let installation = Store::open()
                .await?
                .bind_installation(parse_recipient(argument(recipient)?)?, site)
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
                    "ERASED metering_point={:?} units={} orders={}",
                    e.metering_point,
                    e.units.len(),
                    e.orders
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
                    row.id,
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
                serde_json::to_string_pretty(&events::envelope(&source, &row)?)?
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

/// `ui LISTEN_TCP [--desk DIR] [--ops-listen ADDR] [--mcp]`, flags in any order, each once.
fn ui_options(args: &[std::ffi::OsString]) -> Result<ui::Options> {
    let (addr, mut flags) = args.split_first().ok_or(HELP)?;
    if addr == "--help" || addr == "-h" {
        return Err(HELP.into());
    }
    let mut options = ui::Options {
        address: loopback(addr)?,
        desk: None,
        ops: None,
        mcp: false,
    };
    while let [flag, rest @ ..] = flags {
        flags = match (flag.to_str(), rest) {
            (Some("--mcp"), rest) if !options.mcp => {
                options.mcp = true;
                rest
            }
            (Some("--desk"), [value, rest @ ..]) if options.desk.is_none() => {
                options.desk = Some(value.into());
                rest
            }
            (Some("--ops-listen"), [value, rest @ ..]) if options.ops.is_none() => {
                options.ops = Some(
                    value
                        .to_str()
                        .ok_or("socket address must be ASCII")?
                        .parse()?,
                );
                rest
            }
            _ => return Err(HELP.into()),
        };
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
