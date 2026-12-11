use super::{Kind, Result, Store};

use sqlx::{Postgres, QueryBuilder, Row};

/// Order states as the API filters by them and the sign-in return restores them.
pub const STATES: [&str; 5] = ["pending", "accepted", "completed", "failed", "superseded"];
pub const DISPATCH_STATES: [&str; 6] = [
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
    pub recipient: String,
    #[serde(rename = "window_start")]
    pub first: Option<i64>,
    pub revision: i64,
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
}

impl Store {
    pub async fn page(
        &mut self,
        filter: OrderFilter<'_>,
        before: Option<i64>,
        after: Option<i64>,
    ) -> Result<Page> {
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT j.id, j.state, j.kind, encode(g.recipient,'hex') AS recipient, j.first_utc,
                    j.revision, j.revision<>g.current_revision AS changed, r.name,
                    d.number, d.state AS dispatch_state
             FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id
             JOIN gwad.gateway_revisions r ON r.gateway_id=g.id AND r.revision=j.revision ",
        );
        if let Some(value) = filter.dispatch_state {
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
        }
        if let Some(digest) = self.credential.as_deref() {
            q.push(" AND EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.recipient=g.recipient AND a.digest=").push_bind(digest).push(")");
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
        if let Some(id) = before {
            q.push(" AND j.id<").push_bind(id);
        }
        if let Some(id) = after {
            q.push(" AND j.id>").push_bind(id);
        }
        let mut rows = q
            .push(if after.is_some() {
                " ORDER BY j.id ASC LIMIT 51"
            } else {
                " ORDER BY j.id DESC LIMIT 51"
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
                    recipient: row.try_get("recipient")?,
                    first: row.try_get("first_utc")?,
                    name: row.try_get("name")?,
                    revision: row.try_get("revision")?,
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
}
