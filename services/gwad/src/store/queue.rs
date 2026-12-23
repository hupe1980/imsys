use super::{Kind, Result, Store};

use sqlx::{AssertSqlSafe, Postgres, QueryBuilder, Row};

/// Order states as the API filters by them and the sign-in return restores them.
pub const STATES: [&str; 5] = ["pending", "accepted", "completed", "failed", "superseded"];
/// The latest receipt's state; `none` finds orders nobody has dispatched.
pub const DISPATCH_STATES: [&str; 7] = [
    "none",
    "queued",
    "running",
    "retry_wait",
    "completed",
    "stopped",
    "closed",
];

#[derive(serde::Serialize)]
pub struct ReceiptSummary {
    pub number: i32,
    pub state: String,
}

#[derive(serde::Serialize)]
pub struct QueueEntry {
    pub receipt: Option<ReceiptSummary>,
    pub id: String,
    pub state: String,
    pub kind: String,
    /// What a limit order asks for.
    pub limit: Option<serde_json::Value>,
    pub recipient: String,
    #[serde(rename = "window_start")]
    pub first: Option<i64>,
    pub revision: i64,
    pub created_at: i64,
    pub changed: bool,
    pub name: String,
}

pub struct Page {
    pub jobs: Vec<QueueEntry>,
    pub next: Option<String>,
    pub previous: Option<String>,
}

pub struct OrderFilter<'a> {
    pub kind: Option<Kind>,
    pub state: Option<&'a str>,
    pub dispatch_state: Option<&'a str>,
    pub recipient: Option<[u8; 9]>,
    pub pin: Option<&'a str>,
    /// A client reference or a metering point, exactly.
    pub search: Option<&'a str>,
    /// Orders that stopped being pending at or after this, in UTC seconds.
    pub settled_after: Option<i64>,
    /// Confirmed limits that still hold.
    pub in_force: bool,
}

/// How many entries of each kind wait for a person, up to [`Queues::MOST`].
/// Each count is the length of the list its filters give.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct Queues {
    pub to_dispatch: i64,
    pub stopped: i64,
    pub failed: i64,
    pub in_force: i64,
    pub alarm: i64,
    pub clock: i64,
    pub silent: i64,
    pub certificate: i64,
}

impl Queues {
    /// Beyond this the exact number tells nobody more, and counting on costs time.
    const MOST: usize = 1000;
}

/// How much of the fleet the caller sees. It decides how a list asks PostgreSQL for
/// what is visible, never what is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// At most 1000 gateways: collecting their orders beats walking the newest ones.
    Few,
    Many,
    Fleet,
}

/// The start of the condition that gateway `g` is visible to the caller; the
/// credential and a parenthesis follow. Asked row by row, a list stops at a full
/// page; otherwise PostgreSQL starts from the caller's gateways.
pub(super) fn visible(row_by_row: bool) -> &'static str {
    if row_by_row {
        " AND (SELECT count(*)>0 FROM gwad.visible_recipients a WHERE a.recipient=g.recipient AND a.digest="
    } else {
        " AND EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.recipient=g.recipient AND a.digest="
    }
}

impl Store {
    pub(super) async fn reach(&mut self) -> Result<Reach> {
        let grant: Option<(bool, bool)> = sqlx::query_as(
            "SELECT o.all_gateways, (SELECT count(*) FROM (SELECT FROM gwad.assignments a
                WHERE a.employee=o.employee LIMIT 1001) n)<=1000
             FROM gwad.operators o JOIN gwad.credentials c USING (employee) WHERE c.digest=$1",
        )
        .bind(self.credential.as_deref())
        .fetch_optional(&mut self.db)
        .await?;
        Ok(match grant {
            Some((true, _)) => Reach::Fleet,
            Some((false, true)) => Reach::Few,
            _ => Reach::Many,
        })
    }

    pub async fn page(
        &mut self,
        filter: OrderFilter<'_>,
        before: Option<i64>,
        after: Option<i64>,
    ) -> Result<Page> {
        let few = self.reach().await? == Reach::Few;
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT j.id, j.state, j.kind, encode(g.recipient,'hex') AS recipient, j.first_utc,
                    j.revision, j.revision<>g.current_revision AS changed, r.name,
                    extract(epoch FROM j.created_at)::bigint AS created_at, d.number, d.state AS dispatch_state,
                    l.direction, l.max_watts, l.test
             FROM gwad.jobs j LEFT JOIN gwad.limits l ON l.job_id=j.id JOIN gwad.gateways g ON g.id=j.gateway_id
             JOIN gwad.gateway_revisions r ON r.gateway_id=g.id AND r.revision=j.revision ",
        );
        if let Some(value) = filter.dispatch_state.filter(|state| *state != "none") {
            // A rare exception can use the state index even when newer jobs have no receipts.
            q.push("JOIN gwad.dispatch_receipts d ON d.job_id=j.id WHERE d.state=")
                .push_bind(value)
                .push(
                    " AND NOT EXISTS(SELECT FROM gwad.dispatch_receipts newer
                        WHERE newer.job_id=j.id AND newer.number>d.number)",
                );
        } else {
            q.push(
                "LEFT JOIN LATERAL (SELECT number, state FROM gwad.dispatch_receipts
                    WHERE job_id=j.id ORDER BY number DESC LIMIT 1) d ON true WHERE TRUE",
            );
            if filter.dispatch_state.is_some() {
                q.push(" AND d.number IS NULL");
            }
        }
        if let Some(digest) = self.credential.as_deref() {
            q.push(visible(!few)).push_bind(digest).push(")");
        }
        if let Some(value) = filter.kind {
            q.push(" AND j.kind=").push_bind(value.as_str());
        }
        if let Some(value) = filter.state {
            q.push(" AND j.state=").push_bind(value);
        }
        if let Some(value) = filter.recipient {
            q.push(" AND g.recipient=").push_bind(value.to_vec());
        }
        if let Some(value) = filter.pin {
            q.push(" AND j.peer_pin=decode(")
                .push_bind(value)
                .push(",'hex')");
        }
        if let Some(value) = filter.search {
            q.push(" AND (j.client_reference=")
                .push_bind(value)
                .push(" OR j.metering_point=")
                .push_bind(value)
                .push(")");
        }
        if let Some(at) = filter.settled_after {
            q.push(" AND j.settled_at>=to_timestamp(")
                .push_bind(at)
                .push(")");
        }
        if filter.in_force {
            q.push(" AND l.ends_at IS NOT NULL AND l.ended_at IS NULL");
        }
        if let Some(id) = before {
            q.push(" AND j.id<").push_bind(id);
        }
        if let Some(id) = after {
            q.push(" AND j.id>").push_bind(id);
        }
        let mut rows = q
            // `+0` keeps PostgreSQL from walking every order in the index's order.
            .push(match (few, after.is_some()) {
                (true, true) => " ORDER BY j.id+0 ASC LIMIT 51",
                (true, false) => " ORDER BY j.id+0 DESC LIMIT 51",
                (false, true) => " ORDER BY j.id ASC LIMIT 51",
                (false, false) => " ORDER BY j.id DESC LIMIT 51",
            })
            .build()
            .fetch_all(&mut self.db)
            .await?;
        let more = rows.len() > 50;
        rows.truncate(50);
        if after.is_some() {
            rows.reverse();
        }
        let jobs = rows
            .into_iter()
            .map(|row| {
                let receipt = match row.try_get::<Option<i32>, _>("number")? {
                    Some(number) => Some(ReceiptSummary {
                        number,
                        state: row.try_get("dispatch_state")?,
                    }),
                    None => None,
                };
                Ok(QueueEntry {
                    receipt,
                    id: row.try_get::<i64, _>("id")?.to_string(),
                    state: row.try_get("state")?,
                    kind: row.try_get("kind")?,
                    limit: row
                        .try_get::<Option<&str>, _>("direction")?
                        .map(|direction| {
                            Ok::<_, sqlx::Error>(serde_json::json!({
                                "direction": direction,
                                "max_power_watts": row.try_get::<Option<i64>, _>("max_watts")?,
                                "test": row.try_get::<bool, _>("test")?,
                            }))
                        })
                        .transpose()?,
                    recipient: row.try_get("recipient")?,
                    first: row.try_get("first_utc")?,
                    name: row.try_get("name")?,
                    revision: row.try_get("revision")?,
                    created_at: row.try_get("created_at")?,
                    changed: row.try_get("changed")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let next = jobs
            .last()
            .filter(|_| after.is_some() || more)
            .map(|j| j.id.clone());
        let previous = jobs
            .first()
            .filter(|_| before.is_some() || (after.is_some() && more))
            .map(|j| j.id.clone());
        Ok(Page {
            jobs,
            next,
            previous,
        })
    }

    /// Count what waits for a person in the caller's assignments.
    pub async fn queues(&mut self) -> Result<Queues> {
        let scope = match self.credential {
            Some(_) => format!("{}$1)", visible(self.reach().await? == Reach::Fleet)),
            None => " AND $1::bytea IS NULL".into(),
        };
        let count = |from: &str| {
            let most = Queues::MOST;
            format!("(SELECT count(*) FROM (SELECT FROM {from} {scope} LIMIT {most}) n)")
        };
        let order = |filter: &str| {
            count(&format!(
                "gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id WHERE {filter}"
            ))
        };
        let gateway = |filter: &str| {
            count(&format!(
                "gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
                 LEFT JOIN gwad.gateway_state s ON s.gateway_id=g.id WHERE {filter}"
            ))
        };
        let sql = format!(
            "SELECT {} AS to_dispatch,{} AS stopped,{} AS failed,{} AS in_force,{} AS alarm,{} AS clock,{} AS silent,{} AS certificate",
            order(
                "j.state='pending' AND NOT EXISTS(SELECT FROM gwad.dispatch_receipts d WHERE d.job_id=j.id)"
            ),
            order(
                "j.state='pending' AND (SELECT d.state FROM gwad.dispatch_receipts d WHERE d.job_id=j.id ORDER BY d.number DESC LIMIT 1)='stopped'"
            ),
            order("j.state='failed' AND j.settled_at>=statement_timestamp()-interval '24 hours'"),
            count(
                "gwad.limits l JOIN gwad.gateways g ON g.id=l.gateway_id WHERE l.ends_at IS NOT NULL AND l.ended_at IS NULL"
            ),
            gateway(
                "EXISTS(SELECT FROM gwad.alarms a WHERE a.gateway_id=g.id AND a.acknowledged_at IS NULL)"
            ),
            gateway("(s.state->'clock'->>'synchronized')='false'"),
            gateway(
                "r.active AND (g.last_contact IS NULL OR g.last_contact<statement_timestamp()-interval '24 hours')"
            ),
            gateway("r.active AND r.certificate_expires<statement_timestamp()+interval '90 days'"),
        );
        // Only the fragments above; the credential is bound.
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(self.credential.as_deref())
            .fetch_one(&mut self.db)
            .await?;
        Ok(Queues {
            to_dispatch: row.try_get("to_dispatch")?,
            stopped: row.try_get("stopped")?,
            failed: row.try_get("failed")?,
            in_force: row.try_get("in_force")?,
            alarm: row.try_get("alarm")?,
            clock: row.try_get("clock")?,
            silent: row.try_get("silent")?,
            certificate: row.try_get("certificate")?,
        })
    }
}
