//! The site behind a gateway: its metering point, controllable units and how
//! they are controlled (033, 043).
use super::{Store, limit::ControlPath};
use crate::{
    Result,
    events::{
        self,
        store::{Erased, Reference, Request, check_reference},
    },
};
use sqlx::{Connection, Row};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Installation {
    pub metering_point: String,
    pub units: Vec<String>,
    /// How a limit reaches the units. Without one the site takes no limit.
    pub control_path: Option<ControlPath>,
    /// A device switches by relay contact, which only a control box has.
    pub relay_contacts: bool,
    /// The first day, `YYYY-MM-DD`, of a zero-feed-in declaration in force.
    pub zero_feed_in_since: Option<String>,
}

#[cfg(test)]
impl Installation {
    pub(crate) fn at(metering_point: &str, units: &[String]) -> Self {
        Self {
            metering_point: metering_point.to_owned(),
            units: units.to_vec(),
            ..Self::default()
        }
    }
}

impl Store {
    /// Bind a gateway to its site, replacing an earlier record.
    pub async fn bind_installation(
        &mut self,
        recipient: [u8; 9],
        mut site: Installation,
    ) -> Result<Installation> {
        check_reference(&site.metering_point)?;
        if site.relay_contacts && site.control_path == Some(ControlPath::Direct) {
            return Err(
                "a gateway switches no relay contacts; this site needs a control box".into(),
            );
        }
        let units = &mut site.units;
        if units.len() > 16 {
            return Err("an installation lists at most 16 units".into());
        }
        for unit in units.iter() {
            check_reference(unit)?;
        }
        units.sort();
        units.dedup();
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
        .bind(&site.metering_point)
        .bind(&site.units)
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
            "INSERT INTO gwad.installations(gateway_id,metering_point,units,bound_by,control_path,relay_contacts,zero_feed_in_since)
             VALUES ($1,$2,$3,$4,$5,$6,$7::text::date)
             ON CONFLICT (gateway_id) DO UPDATE SET metering_point=EXCLUDED.metering_point,
                 units=EXCLUDED.units,bound_by=EXCLUDED.bound_by,bound_at=statement_timestamp(),
                 control_path=EXCLUDED.control_path,relay_contacts=EXCLUDED.relay_contacts,
                 zero_feed_in_since=EXCLUDED.zero_feed_in_since",
        )
        .bind(gateway)
        .bind(&site.metering_point)
        .bind(&site.units)
        .bind(&self.actor)
        .bind(site.control_path.map(ControlPath::as_str))
        .bind(site.relay_contacts)
        .bind(&site.zero_feed_in_since)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(site)
    }

    pub async fn installation(&mut self, recipient: [u8; 9]) -> Result<Option<Installation>> {
        let row = sqlx::query(
            "SELECT i.metering_point,i.units,i.control_path,i.relay_contacts,
                    to_char(i.zero_feed_in_since,'YYYY-MM-DD') AS zero_feed_in_since FROM gwad.installations i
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
                control_path: r
                    .try_get::<Option<&str>, _>("control_path")?
                    .and_then(ControlPath::parse),
                relay_contacts: r.try_get("relay_contacts")?,
                zero_feed_in_since: r.try_get("zero_feed_in_since")?,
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
