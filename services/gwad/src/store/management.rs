//! State, logs and alarms read from a gateway: running the order on its
//! callback, committing the answer, and the desk's scoped views of it.
use super::{Job, Kind, Result, Store, Worker, access};
use crate::events;
use serde::Serialize;
use serde_json::{Value, json};
use smgw_wan::{
    logical_device,
    management::{GatewayState, read_log, read_state},
    state::{LogEntry, MAX_LOG_ENTRIES, Object},
    transport::{Answer, send_order},
    trigger::{LAB_DEVICE, LAB_EMT, Refusal, Trigger, lab_profile},
};
use sqlx::{Connection, PgConnection, Postgres, QueryBuilder, Row};
use std::io;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::io::{AsyncRead, AsyncWrite};

/// Log pages one order reads. The next order continues where this one stopped.
const MAX_PAGES: usize = 5;

/// What an order brought back.
pub(crate) enum Outcome {
    Delivery(Answer),
    Read(Reading),
    /// The gateway refused a read.
    Refused(Refusal),
}

impl From<Answer> for Outcome {
    fn from(answer: Answer) -> Self {
        Self::Delivery(answer)
    }
}

/// A complete answer to a read, normalized to what the desk stores.
pub(crate) enum Reading {
    State(Value),
    Log {
        log: &'static str,
        entries: Vec<Entry>,
    },
}

/// One log entry.
pub(crate) struct Entry {
    sequence: i64,
    at: i64,
    code: String,
    repetitions: Option<i64>,
    arguments: Vec<String>,
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// `xs:dateTime` in Unix seconds. One without a zone is UTC, the gateway's time base.
fn unix(text: &str) -> io::Result<i64> {
    OffsetDateTime::parse(text, &Rfc3339)
        .or_else(|_| OffsetDateTime::parse(&format!("{text}Z"), &Rfc3339))
        .map(OffsetDateTime::unix_timestamp)
        .map_err(invalid)
}

fn instant(text: &str) -> io::Result<String> {
    events::instant(unix(text)?).map_err(invalid)
}

/// The state as the desk stores, shows and sends it. Key references and meter
/// identifications only: no key material, no URI, no reading.
fn state(read: &GatewayState) -> io::Result<Value> {
    let mut clock = json!({
        "synchronized": read.time_sync.valid,
        "current_time": instant(&read.time_sync.current_time)?,
    });
    if let Some(at) = &read.time_sync.last_sync {
        clock["last_sync"] = json!(instant(at)?);
    }
    let mut module = json!({
        "root_certificates": read.security_module.root_certificates,
        "administrator_keys": read.security_module.gwa_keys,
    });
    if let Some(active) = read.security_module.external_auth {
        module["external_authentication"] = json!(active);
    }
    // A meter whose address yields no FLAG identification cannot be named, so it is left out.
    let meters = read
        .meters
        .visible
        .iter()
        .filter_map(|m| m.meter.identity().map(|id| (id, &m.captured)))
        .map(|(id, seen)| Ok(json!({"identification": id, "last_seen": instant(seen)?})))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(json!({
        "manufacturer": read.device.manufacturer,
        "firmware": read.device.firmware,
        "clock": clock,
        "security_module": module,
        "firmware_update": read.firmware_update.status,
        "meters": meters,
    }))
}

fn entry(entry: LogEntry) -> io::Result<Entry> {
    Ok(Entry {
        sequence: entry.record.try_into().map_err(invalid)?,
        at: unix(&entry.timestamp)?,
        code: format!("{}.{}.{}", entry.vendor, entry.event, entry.sub_event),
        repetitions: entry.repetitions.map(Into::into),
        arguments: entry.arguments,
    })
}

/// Run `job` on the gateway's authenticated callback; a log starts at record `from`.
pub(crate) async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    job: &Job,
    from: u64,
) -> io::Result<Outcome> {
    let device = logical_device(&job.recipient);
    let (log, object) = match (job.kind, job.window) {
        (Kind::Historic, Some(window)) => {
            let order = Trigger::historic(lab_profile(), window);
            return send_order(stream, &order).await.map(Outcome::Delivery);
        }
        (Kind::OnDemand, Some(window)) => {
            let order = Trigger::on_demand(LAB_DEVICE, LAB_EMT, window.first())?;
            return send_order(stream, &order).await.map(Outcome::Delivery);
        }
        (Kind::State, _) => {
            return Ok(match read_state(stream, &device).await? {
                Ok(read) => Outcome::Read(Reading::State(state(&read)?)),
                Err(refusal) => Outcome::Refused(refusal),
            });
        }
        (Kind::SystemLog, _) => ("system", Object::SystemLog),
        (Kind::CalibrationLog, _) => ("calibration", Object::CalibrationLog),
        _ => return Err(io::Error::other("a delivery order has no window")),
    };
    let mut entries = Vec::new();
    let mut next = from;
    for _ in 0..MAX_PAGES {
        let page = match read_log(stream, object, &device, next).await? {
            Ok(page) => page.entries,
            Err(refusal) => return Ok(Outcome::Refused(refusal)),
        };
        let full = page.len() == MAX_LOG_ENTRIES;
        if let Some(last) = page.last() {
            next = last.record + 1;
        }
        for e in page {
            entries.push(entry(e)?);
        }
        if !full {
            break;
        }
    }
    Ok(Outcome::Read(Reading::Log { log, entries }))
}

/// The event codes the operator watches: `GWAD_ALARM_EVENTS`, comma-separated
/// `VENDOR.EVENT`. A log entry with any sub-event of one raises an alarm.
pub(crate) fn watched() -> Result<Vec<String>> {
    match std::env::var("GWAD_ALARM_EVENTS") {
        Ok(list) => parse_watched(&list),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(error) => Err(format!("GWAD_ALARM_EVENTS: {error}").into()),
    }
}

fn parse_watched(list: &str) -> Result<Vec<String>> {
    list.split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(|code| {
            code.split_once('.')
                .filter(|(vendor, event)| {
                    (1..=8).contains(&vendor.len())
                        && vendor.bytes().all(|b| b.is_ascii_alphanumeric())
                        && (1..=10).contains(&event.len())
                        && event.bytes().all(|b| b.is_ascii_digit())
                })
                .map(|_| code.to_owned())
                .ok_or_else(|| {
                    format!(
                        "GWAD_ALARM_EVENTS lists VENDOR.EVENT codes such as FNN.16004, not {code:?}"
                    )
                    .into()
                })
        })
        .collect()
}

impl Worker {
    /// The first log record the desk does not hold yet.
    pub(crate) async fn log_start(&mut self, kind: Kind) -> Result<u64> {
        let log = match kind {
            Kind::SystemLog => "system",
            Kind::CalibrationLog => "calibration",
            _ => return Ok(0),
        };
        let next: i64 = sqlx::query_scalar(
            "SELECT COALESCE(max(sequence)+1,0) FROM gwad.gateway_log WHERE gateway_id=$1 AND log=$2",
        )
        .bind(self.gateway_id)
        .bind(log)
        .fetch_one(&mut self.store.db)
        .await?;
        Ok(next.try_into()?)
    }
}

/// Store a read with its alarms and events, in the transaction that ends its order.
pub(super) async fn record(
    db: &mut PgConnection,
    order: i64,
    gateway: i64,
    reading: &Reading,
) -> Result<()> {
    record_watching(db, order, gateway, reading, &watched()?).await
}

async fn record_watching(
    db: &mut PgConnection,
    order: i64,
    gateway: i64,
    reading: &Reading,
    watched: &[String],
) -> Result<()> {
    let mut alarms = Vec::new();
    match reading {
        Reading::State(state) => {
            sqlx::query(
                "INSERT INTO gwad.gateway_state(gateway_id,job_id,state) VALUES ($1,$2,$3::text::jsonb)
                 ON CONFLICT (gateway_id) DO UPDATE SET job_id=EXCLUDED.job_id,read_at=EXCLUDED.read_at,state=EXCLUDED.state",
            )
            .bind(gateway)
            .bind(order)
            .bind(state.to_string())
            .execute(&mut *db)
            .await?;
            if state["clock"]["synchronized"] == false {
                let now = OffsetDateTime::now_utc().unix_timestamp();
                alarms.extend(raise(db, gateway, "clock", None, now).await?);
            }
        }
        Reading::Log { log, entries } => {
            sqlx::query(
                "INSERT INTO gwad.gateway_log(gateway_id,log,sequence,at,code,repetitions,arguments)
                 SELECT $1,$2,e.sequence,e.at,e.code,e.repetitions,e.arguments::jsonb
                 FROM unnest($3::bigint[],$4::bigint[],$5::text[],$6::bigint[],$7::text[])
                      AS e(sequence,at,code,repetitions,arguments)",
            )
            .bind(gateway)
            .bind(log)
            .bind(entries.iter().map(|e| e.sequence).collect::<Vec<_>>())
            .bind(entries.iter().map(|e| e.at).collect::<Vec<_>>())
            .bind(entries.iter().map(|e| e.code.clone()).collect::<Vec<_>>())
            .bind(entries.iter().map(|e| e.repetitions).collect::<Vec<_>>())
            .bind(
                entries
                    .iter()
                    .map(|e| json!(e.arguments).to_string())
                    .collect::<Vec<_>>(),
            )
            .execute(&mut *db)
            .await?;
            let source = format!("{log}_log");
            for e in entries {
                let event = e.code.rsplit_once('.').map_or("", |(event, _)| event);
                if watched.iter().any(|w| w == event) {
                    let cause = Some((e.code.as_str(), e.sequence));
                    alarms.extend(raise(db, gateway, &source, cause, e.at).await?);
                }
            }
        }
    }
    // Events last: writing one takes the outbox lock every writer needs.
    let actor: String = sqlx::query_scalar(
        "SELECT COALESCE((SELECT employee FROM gwad.dispatch_attempts WHERE job_id=$1
                          ORDER BY reserved_at DESC LIMIT 1),'local-cli')",
    )
    .bind(order)
    .fetch_one(&mut *db)
    .await?;
    let actor = events::Actor::user(actor);
    if matches!(reading, Reading::State(_)) {
        events::store::state_changed(db, gateway, &actor).await?;
    }
    for alarm in alarms {
        events::store::alarm_raised(db, alarm, &actor).await?;
    }
    Ok(())
}

/// Raise an alarm unless the same cause is already open on this gateway.
async fn raise(
    db: &mut PgConnection,
    gateway: i64,
    source: &str,
    cause: Option<(&str, i64)>,
    at: i64,
) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "INSERT INTO gwad.alarms(gateway_id,source,code,sequence,occurred_at) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(gateway)
    .bind(source)
    .bind(cause.map(|(code, _)| code))
    .bind(cause.map(|(_, sequence)| sequence))
    .bind(at)
    .fetch_optional(db)
    .await?)
}

#[derive(Debug, Serialize)]
pub struct Alarm {
    pub id: String,
    pub source: String,
    pub code: Option<String>,
    pub sequence: Option<i64>,
    pub occurred_at: String,
    pub raised_at: String,
    pub acknowledged_by: Option<String>,
    pub acknowledged_at: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StateView {
    pub recipient: String,
    pub identification: String,
    pub last_contact: Option<String>,
    pub read_at: Option<String>,
    /// The state order that read it.
    pub order: Option<String>,
    pub state: Option<Value>,
    /// Open alarms first, then the latest acknowledged, at most 50.
    pub alarms: Vec<Alarm>,
}

#[derive(Debug, Serialize)]
pub struct LogRow {
    pub sequence: i64,
    pub at: String,
    pub code: String,
    pub repetitions: Option<i64>,
    pub arguments: Value,
}

#[derive(Debug, Serialize)]
pub struct LogPage {
    pub entries: Vec<LogRow>,
    /// Pass as `before` for older entries.
    pub next: Option<i64>,
}

macro_rules! utc {
    ($column:literal) => {
        concat!(
            "to_char(",
            $column,
            " AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
        )
    };
}

impl Store {
    /// A gateway's row ID when the caller may see it.
    async fn visible_gateway(&mut self, recipient: [u8; 9]) -> Result<Option<i64>> {
        Ok(sqlx::query_scalar(
            "SELECT g.id FROM gwad.gateways g WHERE g.recipient=$1 AND g.current_revision IS NOT NULL
             AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$2 AND a.recipient=g.recipient))",
        )
        .bind(recipient.as_slice())
        .bind(self.credential.as_deref())
        .fetch_optional(&mut self.db)
        .await?)
    }

    pub async fn gateway_state(&mut self, recipient: [u8; 9]) -> Result<Option<StateView>> {
        let Some(gateway) = self.visible_gateway(recipient).await? else {
            return Ok(None);
        };
        let row = sqlx::query(concat!(
            "SELECT ",
            utc!("g.last_contact"),
            " AS last_contact,",
            utc!("s.read_at"),
            " AS read_at, s.job_id, s.state::text AS state
             FROM gwad.gateways g LEFT JOIN gwad.gateway_state s ON s.gateway_id=g.id WHERE g.id=$1"
        ))
        .bind(gateway)
        .fetch_one(&mut self.db)
        .await?;
        let alarms = sqlx::query(concat!(
            "SELECT id,source,code,sequence,occurred_at,acknowledged_label,note,",
            utc!("raised_at"),
            " AS raised_at,",
            utc!("acknowledged_at"),
            " AS acknowledged_at
             FROM gwad.alarms WHERE gateway_id=$1 ORDER BY acknowledged_at IS NOT NULL, id DESC LIMIT 50"
        ))
        .bind(gateway)
        .fetch_all(&mut self.db)
        .await?
        .into_iter()
        .map(|row| {
            Ok(Alarm {
                id: row.try_get::<i64, _>("id")?.to_string(),
                source: row.try_get("source")?,
                code: row.try_get("code")?,
                sequence: row.try_get("sequence")?,
                occurred_at: events::instant(row.try_get("occurred_at")?)?,
                raised_at: row.try_get("raised_at")?,
                acknowledged_by: row.try_get("acknowledged_label")?,
                acknowledged_at: row.try_get("acknowledged_at")?,
                note: row.try_get("note")?,
            })
        })
        .collect::<Result<_>>()?;
        Ok(Some(StateView {
            recipient: smgw_wan::format_recipient(&recipient),
            identification: smgw_wan::identification(&recipient),
            last_contact: row.try_get("last_contact")?,
            read_at: row.try_get("read_at")?,
            order: row
                .try_get::<Option<i64>, _>("job_id")?
                .map(|id| id.to_string()),
            state: row
                .try_get::<Option<&str>, _>("state")?
                .map(serde_json::from_str)
                .transpose()?,
            alarms,
        }))
    }

    /// Log entries, newest first, 100 per page. `search` matches the start of
    /// a code or any part of an argument.
    pub async fn gateway_log(
        &mut self,
        recipient: [u8; 9],
        log: &str,
        search: &str,
        before: Option<i64>,
    ) -> Result<Option<LogPage>> {
        let Some(gateway) = self.visible_gateway(recipient).await? else {
            return Ok(None);
        };
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT sequence,at,code,repetitions,arguments::text AS arguments
             FROM gwad.gateway_log WHERE gateway_id=",
        );
        q.push_bind(gateway).push(" AND log=").push_bind(log);
        if let Some(before) = before {
            q.push(" AND sequence<").push_bind(before);
        }
        if !search.is_empty() {
            q.push(" AND (starts_with(lower(code),lower(")
                .push_bind(search)
                .push(")) OR EXISTS(SELECT FROM jsonb_array_elements_text(arguments) a WHERE strpos(lower(a),lower(")
                .push_bind(search)
                .push("))>0))");
        }
        let mut entries = q
            .push(" ORDER BY sequence DESC LIMIT 101")
            .build()
            .fetch_all(&mut self.db)
            .await?
            .into_iter()
            .map(|row| {
                Ok(LogRow {
                    sequence: row.try_get("sequence")?,
                    at: events::instant(row.try_get("at")?)?,
                    code: row.try_get("code")?,
                    repetitions: row.try_get("repetitions")?,
                    arguments: serde_json::from_str(row.try_get("arguments")?)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let more = entries.len() > 100;
        entries.truncate(100);
        let next = entries.last().filter(|_| more).map(|e| e.sequence);
        Ok(Some(LogPage { entries, next }))
    }

    /// Close an alarm with who, when and a note. Repeating it changes nothing.
    pub async fn acknowledge_alarm(&mut self, alarm: i64, note: &str) -> Result<()> {
        let note = note.trim();
        if note.is_empty() || note.len() > 256 || note.chars().any(char::is_control) {
            return Err(
                "note must be nonblank, at most 256 UTF-8 bytes, without control characters".into(),
            );
        }
        let mut tx = self.db.begin().await?;
        let gateway: i64 = sqlx::query_scalar("SELECT gateway_id FROM gwad.alarms WHERE id=$1")
            .bind(alarm)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or("unknown gateway recipient")?;
        let label =
            access::authorize_write(&mut tx, self.credential.as_deref(), gateway, true).await?;
        sqlx::query(
            "UPDATE gwad.alarms SET acknowledged_by=$2,acknowledged_label=$3,acknowledged_at=statement_timestamp(),note=$4
             WHERE id=$1 AND acknowledged_at IS NULL",
        )
        .bind(alarm)
        .bind(&self.actor)
        .bind(label)
        .bind(note)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Structured events after the event `cursor`, oldest first, for the
    /// caller's gateways. `None`: the desk no longer holds that event.
    pub async fn event_feed(
        &mut self,
        source: &str,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<Option<Vec<Value>>> {
        let credential = self
            .credential
            .as_deref()
            .ok_or("employee grant required")?;
        let Some(rows) = events::store::feed(&mut self.db, credential, cursor, limit).await? else {
            return Ok(None);
        };
        rows.iter()
            .map(|row| events::envelope(source, row))
            .collect::<Result<_>>()
            .map(Some)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What a gateway's answer looks like once read.
    pub(crate) fn state_read(synchronized: bool, meter: &str) -> Outcome {
        Outcome::Read(Reading::State(json!({
            "manufacturer": "TST",
            "firmware": "1.4.2",
            "clock": {"synchronized": synchronized, "current_time": "2026-12-11T08:00:00Z"},
            "security_module": {"root_certificates": [1], "administrator_keys": [2]},
            "firmware_update": "idle",
            "meters": [{"identification": meter, "last_seen": "2026-12-11T07:59:00Z"}],
        })))
    }

    pub(crate) fn log_read(entries: &[(i64, &str, &str)]) -> Outcome {
        Outcome::Read(Reading::Log {
            log: "system",
            entries: entries
                .iter()
                .map(|(sequence, code, argument)| Entry {
                    sequence: *sequence,
                    at: 1_796_018_400 + sequence,
                    code: (*code).into(),
                    repetitions: None,
                    arguments: vec![(*argument).into()],
                })
                .collect(),
        })
    }

    /// `record` with watched codes, which the process takes from its environment.
    pub(crate) async fn record_log(
        store: &mut Store,
        order: i64,
        gateway: i64,
        outcome: Outcome,
        watched: &[&str],
    ) -> Result<()> {
        let Outcome::Read(reading) = outcome else {
            return Err("not a read".into());
        };
        let codes: Vec<String> = watched.iter().map(|w| (*w).to_owned()).collect();
        let mut tx = store.db.begin().await?;
        record_watching(&mut tx, order, gateway, &reading, &codes).await?;
        tx.commit().await?;
        Ok(())
    }

    #[test]
    fn gateway_times_become_utc() {
        for (text, utc) in [
            ("2026-12-11T09:00:00+01:00", "2026-12-11T08:00:00Z"),
            ("2026-12-11T08:00:00.5Z", "2026-12-11T08:00:00Z"),
            ("2026-12-11T08:00:00", "2026-12-11T08:00:00Z"),
        ] {
            assert_eq!(instant(text).unwrap(), utc);
        }
        let error = instant("2026-13-11T08:00:00Z").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn watched_codes_are_vendor_and_event() {
        assert_eq!(
            parse_watched("FNN.16004, TST.3,").unwrap(),
            ["FNN.16004", "TST.3"]
        );
        for bad in ["FNN", "FNN.16004.1", "FNN.x", ".1"] {
            assert!(parse_watched(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn no_order_kind_reads_values_or_the_consumer_log() {
        // SR-003
        for kind in ["user_log", "consumer_log", "readout"] {
            assert!(Kind::parse(kind).is_none());
        }
    }
}
