//! The household behind a gateway: its metering point and controllable units (033).
use super::Store;
use crate::{
    Result,
    events::{
        self,
        store::{Erased, Reference, Request, check_reference},
    },
};
use sqlx::{Connection, Row};

#[derive(Debug, PartialEq, Eq)]
pub struct Installation {
    pub metering_point: String,
    pub units: Vec<String>,
}

impl Store {
    /// Bind a gateway to its metering point and units, replacing an earlier binding.
    pub async fn bind_installation(
        &mut self,
        recipient: [u8; 9],
        metering_point: &str,
        units: &[String],
    ) -> Result<Installation> {
        check_reference(metering_point)?;
        if units.len() > 16 {
            return Err("an installation lists at most 16 units".into());
        }
        for unit in units {
            check_reference(unit)?;
        }
        let mut sorted = units.to_vec();
        sorted.sort();
        sorted.dedup();
        let mut tx = self.db.begin().await?;
        let gateway: i64 =
            sqlx::query_scalar("SELECT id FROM gwad.gateways WHERE recipient=$1 FOR UPDATE")
                .bind(recipient.as_slice())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or("unknown gateway recipient")?;
        let taken: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT g.recipient FROM gwad.installations i JOIN gwad.gateways g ON g.id=i.gateway_id
             WHERE i.gateway_id<>$1 AND (i.metering_point=$2 OR i.units && $3::text[]) LIMIT 1",
        )
        .bind(gateway)
        .bind(metering_point)
        .bind(&sorted)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(other) = taken {
            return Err(format!(
                "metering point or unit is already bound to gateway {}",
                events::recipient_hex(&other)
            )
            .into());
        }
        sqlx::query(
            "INSERT INTO gwad.installations(gateway_id,metering_point,units,bound_by) VALUES ($1,$2,$3,$4)
             ON CONFLICT (gateway_id) DO UPDATE SET metering_point=EXCLUDED.metering_point,
                 units=EXCLUDED.units,bound_by=EXCLUDED.bound_by,bound_at=statement_timestamp()",
        )
        .bind(gateway)
        .bind(metering_point)
        .bind(&sorted)
        .bind(&self.actor)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Installation {
            metering_point: metering_point.to_owned(),
            units: sorted,
        })
    }

    pub async fn installation(&mut self, recipient: [u8; 9]) -> Result<Option<Installation>> {
        let row = sqlx::query(
            "SELECT i.metering_point,i.units FROM gwad.installations i
             JOIN gwad.gateways g ON g.id=i.gateway_id WHERE g.recipient=$1
             AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$2 AND a.recipient=g.recipient))",
        )
        .bind(recipient.as_slice())
        .bind(self.credential.as_deref())
        .fetch_optional(&mut self.db)
        .await?;
        row.map(|r| {
            Ok(Installation {
                metering_point: r.try_get("metering_point")?,
                units: r.try_get("units")?,
            })
        })
        .transpose()
    }

    /// Erase a household named by its metering point or one of its units.
    pub async fn erase(
        &mut self,
        reference: Reference,
        basis: &str,
        client_reference: Option<&str>,
    ) -> Result<Vec<Erased>> {
        check_reference(&reference.id)?;
        let mut tx = self.db.begin().await?;
        let erased = events::store::erase(
            &mut tx,
            &[reference],
            &Request {
                basis,
                client_reference,
                cause: None,
                actor: events::Actor::user(self.actor.clone()),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(erased)
    }
}
