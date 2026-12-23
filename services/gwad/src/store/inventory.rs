//! Commissioned revisions, immutable import receipts and assigned inventory views.
use super::queue::{Reach, visible};
use super::{Result, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smgw_wan::parse_recipient;
use sqlx::{Connection, PgConnection, Postgres, QueryBuilder, Row, postgres::PgRow};
use std::{collections::BTreeMap, net::SocketAddr};

/// The TR-03109-1 edition a gateway is certified for. It decides what the
/// gateway understands, and nothing it answers over the WAN reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edition {
    #[serde(rename = "1.1")]
    V1_1,
    /// The first edition with the WAN-API, which every order uses.
    #[serde(rename = "2.0")]
    V2_0,
}

impl Edition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V1_1 => "1.1",
            Self::V2_0 => "2.0",
        }
    }

    fn parse(text: &str) -> Result<Self> {
        match text {
            "1.1" => Ok(Self::V1_1),
            "2.0" => Ok(Self::V2_0),
            _ => Err("invalid persisted TR edition".into()),
        }
    }
}

/// Why a gateway below edition 2.0 takes no order.
const NO_WAN_API: &str = "this gateway runs TR-03109-1 v1.1, which has no WAN-API; commission it as 2.0 after its update, then order";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub name: String,
    pub bundle: String,
    pub callback: SocketAddr,
    pub wakeup: SocketAddr,
    pub tr_edition: Edition,
    /// The gateway's TR-03109-1 certificate at the BSI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tr_certificate: Option<String>,
    pub pin: String,
    /// When the pinned certificate expires, RFC 3339 in UTC.
    pub certificate_expires: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub recipient: String,
    pub route: Option<Route>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub recipient: String,
    pub revision: i64,
    pub active: bool,
    pub route: Route,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub recipient: String,
    pub before: Option<Revision>,
    pub after: Revision,
    pub pending: i64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    pub digest: String,
    pub changes: Vec<Change>,
}

impl Preview {
    fn digest(changes: &[Change]) -> Result<String> {
        Ok(crate::workforce::hex(&Sha256::digest(serde_json::to_vec(
            changes,
        )?)))
    }

    pub fn verify(&self) -> Result<()> {
        if self.digest != Self::digest(&self.changes)? {
            return Err("reviewed document changed; preview the manifest again".into());
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub request_id: String,
    pub digest: String,
    pub actor: String,
    pub reason: String,
    pub at: String,
    pub changes: Vec<Change>,
}

#[derive(Serialize)]
pub struct GatewaySummary {
    pub recipient: String,
    pub name: String,
    pub revision: i64,
    pub active: bool,
    pub tr_edition: String,
    pub tr_certificate: Option<String>,
    pub certificate_expires: String,
    pub last_contact: Option<String>,
    /// What the gateway last said; `None` before its first state read.
    pub clock_synchronized: Option<bool>,
    pub firmware: Option<String>,
    pub open_alarms: i64,
}

/// What an operations view of the directory narrows to.
#[derive(Default)]
pub struct HealthFilter {
    /// Last answered before this Unix time, or never.
    pub contact_before: Option<i64>,
    pub unsynchronized: bool,
    pub firmware: Option<String>,
    pub open_alarm: bool,
    /// Certificate expires before this Unix time.
    pub certificate_before: Option<i64>,
}

#[derive(Serialize)]
pub struct InventoryPage {
    pub gateways: Vec<GatewaySummary>,
    pub next: Option<String>,
}

#[derive(Serialize)]
pub struct HistoryEntry {
    pub revision: i64,
    pub active: bool,
    pub name: String,
    pub pin: String,
    pub tr_edition: String,
    pub tr_certificate: Option<String>,
    pub certificate_expires: String,
    pub actor: String,
    pub reason: String,
    pub receipt: String,
    pub at: String,
}

#[derive(Serialize)]
pub struct HistoryPage {
    pub revisions: Vec<HistoryEntry>,
    pub next: Option<i64>,
}

fn revision(row: &PgRow) -> Result<Revision> {
    Ok(Revision {
        recipient: row.try_get("recipient_hex")?,
        revision: row.try_get("revision")?,
        active: row.try_get("active")?,
        route: Route {
            name: row.try_get("name")?,
            bundle: row.try_get("bundle")?,
            callback: row.try_get::<&str, _>("callback")?.parse()?,
            wakeup: row.try_get::<&str, _>("wakeup")?.parse()?,
            tr_edition: Edition::parse(row.try_get("tr_edition")?)?,
            tr_certificate: row.try_get("tr_certificate")?,
            pin: row.try_get("pin")?,
            certificate_expires: row.try_get("certificate_expires")?,
        },
    })
}

/// Refuse a gateway whose current active revision has no WAN-API.
pub(super) async fn require_wan_api(db: &mut PgConnection, gateway: i64) -> Result<()> {
    let without: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM gwad.gateways g JOIN gwad.gateway_revisions r
             ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
         WHERE g.id=$1 AND r.active AND r.tr_edition<>'2.0')",
    )
    .bind(gateway)
    .fetch_one(db)
    .await?;
    if without {
        return Err(NO_WAN_API.into());
    }
    Ok(())
}

async fn receipt(db: &mut PgConnection, key: &str) -> Result<Option<Receipt>> {
    let row = sqlx::query(
        "SELECT request_id, digest, actor, reason, changes::text,
        to_char(applied_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at
        FROM gwad.inventory_receipts WHERE request_id=$1",
    )
    .bind(key)
    .fetch_optional(db)
    .await?;
    row.map(|r| {
        Ok(Receipt {
            request_id: r.try_get("request_id")?,
            digest: r.try_get("digest")?,
            actor: r.try_get("actor")?,
            reason: r.try_get("reason")?,
            at: r.try_get("at")?,
            changes: serde_json::from_str(r.try_get("changes")?)?,
        })
    })
    .transpose()
}

fn ordered(intents: &[Intent]) -> Result<BTreeMap<[u8; 9], &Intent>> {
    if !(1..=500).contains(&intents.len()) {
        return Err("a manifest needs between 1 and 500 recipients".into());
    }
    let mut entries = BTreeMap::new();
    for intent in intents {
        let id = parse_recipient(&intent.recipient)?;
        if intent.recipient.bytes().any(|b| b.is_ascii_uppercase())
            || entries.insert(id, intent).is_some()
        {
            return Err("manifest recipients must be unique and canonical".into());
        }
    }
    Ok(entries)
}

/// The last day a gateway certified to TR-03109-1 v1.1 may be installed. BSI,
/// "Übergangsregelungen und -fristen": "noch bis zum 31.12.27 zulässig".
const LAST_V1_1_INSTALLATION: &str = "2027-12-31";

/// Refuse to commission a gateway once its edition may no longer be installed.
/// The rule covers installations, so updating an installed one is fine.
fn check_installation(route: &Route, installed: bool, today: &str) -> Result<()> {
    if !installed && route.tr_edition == Edition::V1_1 && today > LAST_V1_1_INSTALLATION {
        return Err("gateways certified to TR-03109-1 v1.1 could be installed until 2027-12-31 (BSI); install one certified to v2.0".into());
    }
    Ok(())
}

async fn preview(db: &mut PgConnection, entries: &BTreeMap<[u8; 9], &Intent>) -> Result<Preview> {
    let today = super::limit::berlin_day(db, None).await?;
    let ids: Vec<_> = entries.keys().map(|b| b.to_vec()).collect();
    let rows = sqlx::query("SELECT encode(g.recipient,'hex') AS recipient_hex, r.revision,r.active,r.name,r.bundle,r.callback,r.wakeup,encode(r.peer_pin,'hex') AS pin,r.tr_edition,r.tr_certificate,
        to_char(r.certificate_expires AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS certificate_expires,
        (SELECT COUNT(*) FROM gwad.jobs j WHERE j.gateway_id=g.id AND j.revision=g.current_revision AND j.state='pending') AS pending
        FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
        WHERE g.recipient=ANY($1)").bind(&ids).fetch_all(db).await?;
    let mut current = BTreeMap::new();
    for row in rows {
        let before = revision(&row)?;
        current.insert(
            before.recipient.clone(),
            (before, row.try_get::<i64, _>("pending")?),
        );
    }
    let mut changes = Vec::with_capacity(entries.len());
    for intent in entries.values() {
        let (before, pending) = match current.remove(&intent.recipient) {
            Some((rev, pending)) => (Some(rev), pending),
            None => (None, 0),
        };
        let route = intent
            .route
            .as_ref()
            .or_else(|| before.as_ref().map(|r| &r.route))
            .ok_or("cannot retire an unknown recipient")?;
        if intent.route.is_some() {
            let installed = before.as_ref().is_some_and(|r| r.active);
            check_installation(route, installed, &today)
                .map_err(|e| format!("{}: {e}", intent.recipient))?;
        }
        let active = intent.route.is_some();
        let number = match &before {
            Some(r) if r.active == active && &r.route == route => r.revision,
            Some(r) => r.revision.checked_add(1).ok_or("revision limit reached")?,
            None => 1,
        };
        let after = Revision {
            recipient: intent.recipient.clone(),
            revision: number,
            active,
            route: route.clone(),
        };
        changes.push(Change {
            recipient: intent.recipient.clone(),
            before,
            after,
            pending,
        });
    }
    Ok(Preview {
        digest: Preview::digest(&changes)?,
        changes,
    })
}

impl Store {
    pub async fn preview_inventory(&mut self, intents: &[Intent]) -> Result<Preview> {
        preview(&mut self.db, &ordered(intents)?).await
    }

    pub async fn inventory_receipt(&mut self, key: &str) -> Result<Option<Receipt>> {
        receipt(&mut self.db, key).await
    }

    pub async fn apply_inventory(
        &mut self,
        intents: &[Intent],
        review: &Preview,
        key: &str,
        reason: &str,
    ) -> Result<Receipt> {
        if !(1..=128).contains(&key.len())
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(
                "request ID needs 1–128 ASCII letters, digits, dots, underscores or hyphens".into(),
            );
        }
        if reason.trim().is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
            return Err(
                "reason must be nonblank, at most 256 bytes and free of control characters".into(),
            );
        }
        review.verify()?;
        let mut tx = self.db.begin().await?;
        // A failed apply rolls back now: a dropped transaction would keep its
        // gateway locks until this connection is next used.
        match apply(&mut tx, &self.actor, intents, review, key, reason).await {
            Ok(receipt) => {
                tx.commit().await?;
                Ok(receipt)
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    pub async fn current_route(&mut self, recipient: [u8; 9]) -> Result<Option<Revision>> {
        sqlx::query("SELECT encode(g.recipient,'hex') AS recipient_hex,r.revision,r.active,r.name,r.bundle,r.callback,r.wakeup,encode(r.peer_pin,'hex') AS pin,r.tr_edition,r.tr_certificate,
            to_char(r.certificate_expires AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS certificate_expires
            FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
            WHERE g.recipient=$1 AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$2 AND a.recipient=g.recipient))")
            .bind(recipient.as_slice()).bind(self.credential.as_deref()).fetch_optional(&mut self.db).await?
            .as_ref().map(revision).transpose()
    }

    pub async fn gateways(
        &mut self,
        search: &str,
        active: Option<bool>,
        health: &HealthFilter,
        after: Option<&str>,
    ) -> Result<InventoryPage> {
        if search.len() > 256 || search.chars().any(char::is_control) {
            return Err("invalid inventory search".into());
        }
        let fleet = self.reach().await? == Reach::Fleet;
        let prefix = search.trim().to_lowercase();
        // A recipient, a metering point or a unit names one gateway.
        let exact = match parse_recipient(&prefix).ok() {
            Some(recipient) => Some(recipient),
            None => sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT g.recipient FROM gwad.installations i JOIN gwad.gateways g ON g.id=i.gateway_id
                 WHERE i.metering_point=$1 OR i.units && ARRAY[$1] LIMIT 1",
            )
            .bind(search.trim())
            .fetch_optional(&mut self.db)
            .await?
            .map(TryInto::try_into)
            .transpose()
            .map_err(|_| "invalid persisted recipient")?,
        };
        let mut q=QueryBuilder::<Postgres>::new("SELECT encode(g.recipient,'hex') AS recipient_hex,r.name,r.revision,r.active,r.tr_edition,r.tr_certificate,
            to_char(r.certificate_expires AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS certificate_expires,
            to_char(g.last_contact AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS last_contact,
            (s.state->'clock'->>'synchronized')::boolean AS clock_synchronized,s.state->>'firmware' AS firmware,
            (SELECT count(*) FROM gwad.alarms a WHERE a.gateway_id=g.id AND a.acknowledged_at IS NULL) AS open_alarms
            FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
            LEFT JOIN gwad.gateway_state s ON s.gateway_id=g.id WHERE TRUE");
        if let Some(id) = exact {
            q.push(" AND g.recipient=").push_bind(id.to_vec());
        } else if !prefix.is_empty() {
            let pattern = prefix
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
                + "%";
            q.push(" AND g.name_key LIKE ").push_bind(pattern);
        }
        if let Some(active) = active {
            q.push(" AND r.active=").push_bind(active);
        }
        if let Some(before) = health.contact_before {
            q.push(" AND (g.last_contact IS NULL OR g.last_contact<to_timestamp(")
                .push_bind(before)
                .push("))");
        }
        if health.unsynchronized {
            q.push(" AND (s.state->'clock'->>'synchronized')='false'");
        }
        if let Some(firmware) = &health.firmware {
            q.push(" AND s.state->>'firmware'=").push_bind(firmware);
        }
        if let Some(before) = health.certificate_before {
            q.push(" AND r.certificate_expires<to_timestamp(")
                .push_bind(before)
                .push(")");
        }
        if health.open_alarm {
            q.push(" AND EXISTS(SELECT FROM gwad.alarms a WHERE a.gateway_id=g.id AND a.acknowledged_at IS NULL)");
        }
        if let Some(digest) = &self.credential {
            q.push(visible(fleet)).push_bind(digest.clone()).push(")");
        }
        if let Some(cursor) = after {
            let (id, rev) = cursor.split_once('.').ok_or("invalid inventory cursor")?;
            let recipient = parse_recipient(id)?;
            let previous = self
                .current_route(recipient)
                .await?
                .ok_or("invalid inventory cursor")?;
            if rev.parse::<i64>()? != previous.revision
                || active.is_some_and(|a| a != previous.active)
                || exact.map_or_else(
                    || {
                        !previous
                            .route
                            .name
                            .trim()
                            .to_lowercase()
                            .starts_with(&prefix)
                    },
                    |r| r != recipient,
                )
            {
                return Err("inventory cursor changed; restart the search".into());
            }
            q.push(" AND (g.name_key,g.recipient)>(")
                .push_bind(previous.route.name.trim().to_lowercase())
                .push(",")
                .push_bind(recipient.to_vec())
                .push(")");
        }
        let rows = q
            .push(" ORDER BY g.name_key,g.recipient LIMIT 51")
            .build()
            .fetch_all(&mut self.db)
            .await?;
        let more = rows.len() > 50;
        let routes: Vec<_> = rows
            .into_iter()
            .take(50)
            .map(|r| {
                Ok(GatewaySummary {
                    recipient: r.try_get("recipient_hex")?,
                    name: r.try_get("name")?,
                    revision: r.try_get("revision")?,
                    active: r.try_get("active")?,
                    tr_edition: r.try_get("tr_edition")?,
                    tr_certificate: r.try_get("tr_certificate")?,
                    certificate_expires: r.try_get("certificate_expires")?,
                    last_contact: r.try_get("last_contact")?,
                    clock_synchronized: r.try_get("clock_synchronized")?,
                    firmware: r.try_get("firmware")?,
                    open_alarms: r.try_get("open_alarms")?,
                })
            })
            .collect::<Result<_>>()?;
        let next = routes
            .last()
            .filter(|_| more)
            .map(|r| format!("{}.{}", r.recipient, r.revision));
        Ok(InventoryPage {
            gateways: routes,
            next,
        })
    }

    pub async fn inventory_history(
        &mut self,
        recipient: [u8; 9],
        before: Option<i64>,
    ) -> Result<HistoryPage> {
        let rows=sqlx::query("SELECT r.revision,r.active,r.name,encode(r.peer_pin,'hex') AS pin,r.tr_edition,r.tr_certificate,
            to_char(r.certificate_expires AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS certificate_expires,c.actor,c.reason,c.request_id,
            to_char(c.applied_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at
            FROM gwad.gateways g JOIN gwad.gateway_revisions r ON r.gateway_id=g.id
            JOIN gwad.inventory_receipts c ON c.request_id=r.request_id WHERE g.recipient=$1
            AND ($2::bigint IS NULL OR r.revision<$2)
            AND ($3::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$3 AND a.recipient=g.recipient))
            ORDER BY r.revision DESC LIMIT 51").bind(recipient.as_slice()).bind(before).bind(self.credential.as_deref())
            .fetch_all(&mut self.db).await?;
        let more = rows.len() > 50;
        let revisions: Vec<_> = rows
            .into_iter()
            .take(50)
            .map(|r| {
                Ok(HistoryEntry {
                    revision: r.try_get("revision")?,
                    active: r.try_get("active")?,
                    name: r.try_get("name")?,
                    pin: r.try_get("pin")?,
                    tr_edition: r.try_get("tr_edition")?,
                    tr_certificate: r.try_get("tr_certificate")?,
                    certificate_expires: r.try_get("certificate_expires")?,
                    actor: r.try_get("actor")?,
                    reason: r.try_get("reason")?,
                    receipt: r.try_get("request_id")?,
                    at: r.try_get("at")?,
                })
            })
            .collect::<Result<_>>()?;
        let next = revisions.last().filter(|_| more).map(|r| r.revision);
        Ok(HistoryPage { revisions, next })
    }
}

async fn apply(
    tx: &mut sqlx::PgConnection,
    actor: &str,
    intents: &[Intent],
    review: &Preview,
    key: &str,
    reason: &str,
) -> Result<Receipt> {
    // Request retries serialize separately from the single-bigint recipient locks.
    sqlx::query("SELECT pg_advisory_xact_lock(1196904773, hashtext($1))")
        .bind(key)
        .execute(&mut *tx)
        .await?;
    if let Some(previous) = receipt(tx, key).await? {
        if previous.digest != review.digest || previous.reason != reason {
            return Err("request ID already belongs to a different review or reason".into());
        }
        return Ok(previous);
    }
    let entries = ordered(intents)?;
    // Insert new identities in recipient order, then use the exact key used by dispatch.
    // Stub identities and the entire batch roll back together on a conflict.
    let ids: Vec<_> = entries.keys().map(|id| id.to_vec()).collect();
    sqlx::query("INSERT INTO gwad.gateways(recipient) SELECT id FROM unnest($1::bytea[]) AS incoming(id) ORDER BY id ON CONFLICT DO NOTHING")
        .bind(&ids).execute(&mut *tx).await?;
    let locks:Vec<bool>=sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(g.id) FROM gwad.gateways g WHERE recipient=ANY($1) ORDER BY recipient")
        .bind(&ids).fetch_all(&mut *tx).await?;
    if locks.len() != entries.len() || locks.contains(&false) {
        return Err("gateway busy; review again when its dispatch finishes".into());
    }
    // Submissions and admissions hold KEY SHARE so wake-up clock updates can proceed.
    // Inventory needs UPDATE to fence both until its review and revisions commit.
    sqlx::query(
        "SELECT id FROM gwad.gateways WHERE recipient=ANY($1) ORDER BY recipient FOR UPDATE",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    let fresh = preview(tx, &entries).await?;
    if fresh != *review {
        return Err(
            "inventory, pending reads or provisioned identity changed; preview again".into(),
        );
    }
    sqlx::query(
        "INSERT INTO gwad.inventory_receipts(request_id,digest,actor,reason,changes)
        VALUES ($1,$2,$3,$4,$5::text::jsonb)",
    )
    .bind(key)
    .bind(&review.digest)
    .bind(actor)
    .bind(reason)
    .bind(serde_json::to_string(&review.changes)?)
    .execute(&mut *tx)
    .await?;
    let mut changed = Vec::new();
    for change in &fresh.changes {
        if change.before.as_ref() == Some(&change.after) {
            continue;
        }
        let r = &change.after;
        let id = parse_recipient(&r.recipient)?;
        sqlx::query("WITH added AS (
            INSERT INTO gwad.gateway_revisions(gateway_id,revision,active,name,bundle,callback,wakeup,peer_pin,tr_edition,certificate_expires,request_id,tr_certificate)
            SELECT g.id,$2,$3,$4,$5,$6,$7,decode($8,'hex'),$11,$12::text::timestamptz,$9,$13 FROM gwad.gateways g WHERE g.recipient=$1
            RETURNING gateway_id,revision)
            UPDATE gwad.gateways g SET current_revision=added.revision,name_key=$10 FROM added WHERE g.id=added.gateway_id")
            .bind(id.as_slice()).bind(r.revision).bind(r.active).bind(&r.route.name).bind(&r.route.bundle)
            .bind(r.route.callback.to_string()).bind(r.route.wakeup.to_string()).bind(&r.route.pin).bind(key)
            .bind(r.route.name.trim().to_lowercase()).bind(r.route.tr_edition.as_str())
            .bind(&r.route.certificate_expires).bind(&r.route.tr_certificate).execute(&mut *tx).await?;
        changed.push(id.to_vec());
    }
    let changed: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM gwad.gateways WHERE recipient=ANY($1) ORDER BY recipient",
    )
    .bind(&changed)
    .fetch_all(&mut *tx)
    .await?;
    let actor = crate::events::Actor::user(actor);
    for gateway in changed {
        crate::events::store::state_changed(tx, gateway, &actor).await?;
    }
    Ok(receipt(tx, key).await?.ok_or("missing inventory receipt")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{
        collections::BTreeSet,
        path::Path,
        process::Command,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    fn intent(serial: u32, label: &str) -> Intent {
        Intent {
            recipient: format!("0e494e5600{serial:08x}"),
            route: Some(Route {
                name: label.into(),
                bundle: "fixture".into(),
                wakeup: "127.0.0.1:41001".parse().unwrap(),
                callback: "127.0.0.1:41002".parse().unwrap(),
                tr_edition: Edition::V2_0,
                tr_certificate: None,
                pin: "ab".repeat(32),
                certificate_expires: "2028-12-11T00:00:00Z".into(),
            }),
        }
    }

    #[tokio::test]
    async fn inventory_contract() -> Result<()> {
        let Ok(url) = std::env::var("GWAD_TEST_DATABASE_URL") else {
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/gwad-postgres.py");
            let result = Command::new("python3")
                .arg(script)
                .arg("--")
                .arg(std::env::current_exe()?)
                .args([
                    "--exact",
                    "store::inventory::tests::inventory_contract",
                    "--nocapture",
                ])
                .status()?;
            assert!(result.success());
            return Ok(());
        };
        let url = crate::store::isolated_database(&url).await?;
        let mut a = Store::connect(&url).await?;
        let mut b = Store::connect(&url).await?;
        a.init().await?;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let start = ((nonce % 9000) * 10000) as u32;
        let prefix = format!("Inventory-{nonce}");
        let request = format!("review-{nonce}");
        let one = intent(start, &format!("{prefix} West"));
        let two = intent(start + 1, &format!("{prefix} East"));
        let id = parse_recipient(&one.recipient)?;
        let initial = vec![two.clone(), one.clone()];
        let review = a.preview_inventory(&initial).await?;
        assert!(a.current_route(id).await?.is_none());
        assert!(
            a.preview_inventory(&[one.clone(), one.clone()])
                .await
                .is_err()
        );
        let (x, y) = tokio::join!(
            a.apply_inventory(&initial, &review, &request, "admit both gateways"),
            b.apply_inventory(&initial, &review, &request, "admit both gateways")
        );
        let applied = x?;
        assert_eq!(y?, applied);
        assert_eq!(applied.changes.len(), 2);
        assert_eq!(a.inventory_history(id, None).await?.revisions.len(), 1);
        assert_eq!(a.current_route(id).await?.unwrap().revision, 1);
        assert!(
            a.apply_inventory(&initial, &review, &request, "different reason")
                .await
                .is_err()
        );
        let mut retire = one.clone();
        retire.route = None;
        let pending = a.preview_inventory(std::slice::from_ref(&retire)).await?;
        // Insert a pending job after review to invalidate the count.
        let gw_id: i64 = sqlx::query_scalar("SELECT id FROM gwad.gateways WHERE recipient=$1")
            .bind(id.as_slice())
            .fetch_one(&mut a.db)
            .await?;
        sqlx::query(
            "INSERT INTO gwad.jobs(gateway_id,revision,peer_pin,kind,first_utc) VALUES ($1,1,$2,'historic',0)",
        )
        .bind(gw_id)
        .bind([0xabu8; 32].as_slice())
        .execute(&mut a.db)
        .await?;
        let change_key = format!("{request}-changed");
        assert!(
            a.apply_inventory(
                std::slice::from_ref(&retire),
                &pending,
                &change_key,
                "retire"
            )
            .await
            .is_err()
        );
        assert!(a.inventory_receipt(&change_key).await?.is_none());
        let pending = a.preview_inventory(std::slice::from_ref(&retire)).await?;
        assert_eq!(pending.changes[0].pending, 1);
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(gw_id)
            .execute(&mut b.db)
            .await?;
        assert!(
            a.apply_inventory(
                std::slice::from_ref(&retire),
                &pending,
                &change_key,
                "retire"
            )
            .await
            .is_err()
        );
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(gw_id)
            .execute(&mut b.db)
            .await?;
        let other_key = format!("{request}-competing");
        let batch = vec![retire.clone()];
        let (x, y) = tokio::join!(
            a.apply_inventory(&batch, &pending, &change_key, "retire"),
            b.apply_inventory(&batch, &pending, &other_key, "retire")
        );
        assert_ne!(
            x.is_ok(),
            y.is_ok(),
            "exactly one transaction may change this base revision"
        );
        let retired = a.current_route(id).await?.unwrap();
        assert!(!retired.active);
        assert_eq!(retired.revision, 2);
        assert_eq!(
            a.apply_inventory(&initial, &review, &request, "admit both gateways")
                .await?,
            applied
        );
        assert_eq!(a.inventory_history(id, None).await?.revisions.len(), 2);

        // SR-002: an edition the reviewer did not see voids the review.
        let seen = a.preview_inventory(std::slice::from_ref(&one)).await?;
        let mut other = one.clone();
        other.route.as_mut().unwrap().tr_edition = Edition::V1_1;
        let key = format!("{request}-edition");
        assert!(
            a.apply_inventory(std::slice::from_ref(&other), &seen, &key, "edition")
                .await
                .is_err()
        );
        assert!(a.inventory_receipt(&key).await?.is_none());

        // The end date is exclusive, as `certificate_before` says.
        let end = 1_860_105_600;
        for (before, found) in [(end, 0), (end + 1, 1)] {
            let health = HealthFilter {
                certificate_before: Some(before),
                ..HealthFilter::default()
            };
            let page = a.gateways(&two.recipient, None, &health, None).await?;
            assert_eq!(page.gateways.len(), found);
        }

        // A stale row invalidates a multi-recipient batch, including a previously unknown ID.
        let new = intent(start + 2, &format!("{prefix} New"));
        let mixed = vec![one.clone(), new.clone()];
        let stale = a.preview_inventory(&mixed).await?;
        let reactivate = a.preview_inventory(std::slice::from_ref(&one)).await?;
        a.apply_inventory(
            std::slice::from_ref(&one),
            &reactivate,
            &format!("{request}-reactivate"),
            "replacement",
        )
        .await?;
        assert!(
            b.apply_inventory(&mixed, &stale, &format!("{request}-mixed"), "stale batch")
                .await
                .is_err()
        );
        assert!(
            b.current_route(parse_recipient(&new.recipient)?)
                .await?
                .is_none()
        );
        let noop = a.preview_inventory(std::slice::from_ref(&one)).await?;
        a.apply_inventory(
            std::slice::from_ref(&one),
            &noop,
            &format!("{request}-noop"),
            "checked",
        )
        .await?;
        assert_eq!(a.inventory_history(id, None).await?.revisions.len(), 3);
        assert_eq!(a.inventory_history(id, Some(3)).await?.revisions.len(), 2);

        // Measure a real catalog with collisions in display names and a literal wildcard in the prefix.
        let scale_name = format!("{prefix}-%_scale");
        let fleet: Vec<_> = (0..10_000)
            .map(|i| intent(start + i, &format!("{scale_name}-{:04}", i / 2)))
            .collect();
        let mut assigned = Vec::new();
        for (index, chunk) in fleet.chunks(500).enumerate() {
            let preview = a.preview_inventory(chunk).await?;
            a.apply_inventory(
                chunk,
                &preview,
                &format!("{request}-scale-{index}"),
                "scale fixture",
            )
            .await?;
            assigned.extend(
                chunk
                    .iter()
                    .filter(|i| i.recipient != two.recipient)
                    .map(|i| parse_recipient(&i.recipient).unwrap().to_vec()),
            );
        }
        sqlx::query("ANALYZE gwad.gateways")
            .execute(&mut a.db)
            .await?;
        sqlx::query("ANALYZE gwad.gateway_revisions")
            .execute(&mut a.db)
            .await?;
        let key = a.grant(&request, false, Some(assigned)).await?;
        let principal = Store::authenticate(&mut a.db, &key).await?.unwrap();
        let mut assigned = b.acting_as(&principal);
        let forbidden = parse_recipient(&two.recipient)?;
        assert!(assigned.current_route(forbidden).await?.is_none());
        assert!(
            assigned
                .inventory_history(forbidden, None)
                .await?
                .revisions
                .is_empty()
        );
        assert!(
            assigned
                .gateways(&two.recipient, None, &HealthFilter::default(), None)
                .await?
                .gateways
                .is_empty()
        );
        assert!(
            assigned
                .gateways(
                    &scale_name,
                    None,
                    &HealthFilter::default(),
                    Some(&format!("{}.2", two.recipient))
                )
                .await
                .is_err()
        );

        let started = Instant::now();
        let mut after = None;
        let mut actual = BTreeSet::new();
        let mut pages = 0;
        loop {
            let page = assigned
                .gateways(
                    &scale_name,
                    Some(true),
                    &HealthFilter::default(),
                    after.as_deref(),
                )
                .await?;
            pages += 1;
            assert!(page.gateways.len() <= 50);
            for route in page.gateways {
                assert!(actual.insert(route.recipient));
            }
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(pages, 200);
        let expected = fleet
            .iter()
            .filter(|i| i.recipient != two.recipient)
            .map(|i| i.recipient.clone())
            .collect();
        assert_eq!(actual, expected);
        // An already authenticated all-fleet request still uses its current grant.
        let all_employee = format!("{request}-all");
        let key = a.grant(&all_employee, false, None).await?;
        let principal = Store::authenticate(&mut a.db, &key).await?.unwrap();
        let mut all = Store::connect(&url).await?.acting_as(&principal);
        assert!(all.current_route(forbidden).await?.is_some());
        // A new issuance for the same employee cannot revive the old credential.
        a.grant(&all_employee, true, None).await?;
        assert!(all.current_route(forbidden).await?.is_none());
        assert!(
            all.gateways(&scale_name, None, &HealthFilter::default(), None)
                .await?
                .gateways
                .is_empty()
        );
        assert!(
            all.inventory_history(forbidden, None)
                .await?
                .revisions
                .is_empty()
        );
        let plan: Vec<String> = sqlx::query_scalar(
            "EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF)
            SELECT g.recipient,r.name,r.revision FROM gwad.gateways g
            JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
            WHERE g.name_key LIKE $1 ORDER BY g.name_key,g.recipient LIMIT 51",
        )
        .bind(format!(
            "{}-012%",
            scale_name
                .to_lowercase()
                .replace('%', "\\%")
                .replace('_', "\\_")
        ))
        .fetch_all(&mut a.db)
        .await?;
        assert!(
            plan.iter().any(|l| l.contains("gateways_by_name")),
            "{}",
            plan.join("\n")
        );
        eprintln!(
            "Scoped 10,000-recipient fixture: {pages} pages and {} assigned recipients in {:?}.\n{}",
            actual.len(),
            started.elapsed(),
            plan.join("\n")
        );
        Ok(())
    }

    /// BSI transition rule: the last day counts, and an installed gateway stays editable.
    #[test]
    fn the_old_edition_is_installed_until_the_end_of_2027() {
        let route = |edition| Route {
            tr_edition: edition,
            ..intent(1, "Gateway").route.unwrap()
        };
        let (old, new) = (route(Edition::V1_1), route(Edition::V2_0));
        assert!(check_installation(&old, false, "2027-12-31").is_ok());
        assert!(check_installation(&old, false, "2028-01-01").is_err());
        assert!(check_installation(&old, true, "2028-01-01").is_ok());
        assert!(check_installation(&new, false, "2028-01-01").is_ok());
    }
}
