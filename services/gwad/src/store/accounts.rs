//! Platform accounts: an administrator binds an OAuth client of the operator's
//! identity provider to a role and a scope (D-019). The desk issues and stores
//! no secret; a validated token's digest stands in for a credential until the
//! token expires, so the scope view and the write locks treat it like any other.
use super::{Result, Store, access::Operator, identity};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, Row};

/// What an account may do. Neither role supersedes or approves, and a submitter
/// causes a dispatch only by placing a power limit, which cannot wait for a
/// person. Every other dispatch stays a person's decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Viewer,
    Submitter,
}

impl Role {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "viewer" => Some(Self::Viewer),
            "submitter" => Some(Self::Submitter),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Submitter => "submitter",
        }
    }
}

/// One binding, as `gwad account list` prints it.
#[derive(Debug, Serialize)]
pub struct Account {
    pub name: String,
    pub label: String,
    pub role: String,
    pub issuer: String,
    pub client_id: String,
    /// `None` for the whole fleet.
    pub gateways: Option<i64>,
    pub revoked: bool,
}

/// The client a validated access token names.
pub struct Client<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    /// The token's `exp`, in Unix seconds.
    pub expires: i64,
}

fn valid_name(name: &str) -> bool {
    name != "local-cli"
        && (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b))
}

fn valid_client(client_id: &str) -> bool {
    (1..=256).contains(&client_id.len()) && client_id.bytes().all(|b| b.is_ascii_graphic())
}

impl Store {
    pub async fn create_account(
        &mut self,
        name: &str,
        label: &str,
        role: Role,
        client: (&str, &str),
        recipients: Option<Vec<Vec<u8>>>,
    ) -> Result<()> {
        let (issuer, client_id) = client;
        if !valid_name(name) {
            return Err("invalid account name".into());
        }
        if !identity::valid_label(label) {
            return Err("account label needs 1–128 bytes without control characters".into());
        }
        if !identity::valid_binding(issuer, "-") || !valid_client(client_id) {
            return Err("expected an HTTPS issuer and a printable client ID".into());
        }
        let mut tx = self.db.begin().await?;
        let created = sqlx::query(
            "INSERT INTO gwad.principals(employee,label,kind) VALUES($1,$2,'service_account')
             ON CONFLICT DO NOTHING",
        )
        .bind(name)
        .bind(label)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() == 0 {
            return Err("this name belongs to an employee or another account".into());
        }
        let bound = sqlx::query(
            "INSERT INTO gwad.accounts(name,role,issuer,client_id) VALUES($1,$2,$3,$4)",
        )
        .bind(name)
        .bind(role.as_str())
        .bind(issuer)
        .bind(client_id)
        .execute(&mut *tx)
        .await;
        match bound {
            Err(e)
                if e.as_database_error()
                    .is_some_and(|e| e.is_unique_violation()) =>
            {
                return Err("this client is already bound to an account".into());
            }
            other => {
                other?;
            }
        }
        sqlx::query(
            "INSERT INTO gwad.operators(employee,writable,all_gateways,expires_at)
             VALUES($1,$2,$3,'infinity')",
        )
        .bind(name)
        .bind(role == Role::Submitter)
        .bind(recipients.is_none())
        .execute(&mut *tx)
        .await?;
        if let Some(ids) = recipients {
            sqlx::query(
                "INSERT INTO gwad.assignments(employee,recipient) SELECT $1,unnest($2::bytea[])
                 ON CONFLICT DO NOTHING",
            )
            .bind(name)
            .bind(ids)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Revoke at once: the grant and every token credential go; the next
    /// request is refused whatever its token's lifetime. The binding stays, so
    /// the account's orders keep its name, and its client cannot be rebound.
    pub async fn revoke_account(&mut self, name: &str) -> Result<()> {
        let mut tx = self.db.begin().await?;
        let revoked = sqlx::query(
            "UPDATE gwad.accounts SET revoked_at=statement_timestamp()
             WHERE name=$1 AND revoked_at IS NULL",
        )
        .bind(name)
        .execute(&mut *tx)
        .await?;
        if revoked.rows_affected() == 0 {
            return Err("no active account has this name".into());
        }
        sqlx::query("DELETE FROM gwad.operators WHERE employee=$1")
            .bind(name)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn accounts(&mut self) -> Result<Vec<Account>> {
        let rows = sqlx::query(
            "SELECT a.name,p.label,a.role,a.issuer,a.client_id,a.revoked_at IS NOT NULL AS revoked,
                CASE WHEN o.all_gateways THEN NULL
                     ELSE (SELECT count(*) FROM gwad.assignments s WHERE s.employee=a.name) END AS gateways
             FROM gwad.accounts a JOIN gwad.principals p ON p.employee=a.name
             LEFT JOIN gwad.operators o ON o.employee=a.name ORDER BY a.name",
        )
        .fetch_all(&mut self.db)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(Account {
                    name: row.try_get("name")?,
                    label: row.try_get("label")?,
                    role: row.try_get("role")?,
                    issuer: row.try_get("issuer")?,
                    client_id: row.try_get("client_id")?,
                    gateways: row.try_get("gateways")?,
                    revoked: row.try_get("revoked")?,
                })
            })
            .collect()
    }

    /// The account bound to a validated token's client, or `None` when the client
    /// is unbound or revoked. Only the token's SHA-256 is stored, and only until
    /// the token expires (eight hours at most).
    pub async fn authenticate_account(
        db: &mut PgConnection,
        token: &str,
        client: Client<'_>,
    ) -> Result<Option<Operator>> {
        let bound: Option<String> = sqlx::query_scalar(
            "WITH account AS (
                SELECT a.name FROM gwad.accounts a JOIN gwad.operators o ON o.employee=a.name
                WHERE a.issuer=$1 AND a.client_id=$2 AND a.revoked_at IS NULL
             ), issued AS (
                INSERT INTO gwad.credentials(digest,employee,workforce,expires_at)
                SELECT $3,name,false,LEAST(to_timestamp($4),statement_timestamp()+interval '8 hours')
                FROM account ON CONFLICT (digest) DO NOTHING
             ) SELECT name FROM account",
        )
        .bind(client.issuer)
        .bind(client.client_id)
        .bind(Sha256::digest(token.as_bytes()).as_slice())
        .bind(client.expires as f64)
        .fetch_optional(&mut *db)
        .await?;
        if bound.is_none() {
            return Ok(None);
        }
        Self::authenticate(db, token).await
    }
}
