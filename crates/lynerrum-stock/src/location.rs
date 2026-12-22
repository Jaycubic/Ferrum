// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_kernel::{LocationId, PlaceError, check_place};
use uuid::Uuid;

use crate::StockError;

/// A place that holds stock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub id: LocationId,
    pub name: String,
    /// Six digits. Delivery estimates start here.
    pub pincode: String,
    /// The two digits that begin a GSTIN. They decide between CGST with SGST, and IGST.
    pub state_code: String,
    /// Stock in a place that is not active is not offered to shoppers.
    pub active: bool,
}

impl Location {
    fn check(&self) -> Result<(), StockError> {
        let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let name = self.name.chars().count();
        if !(1..=100).contains(&name)
            || self.name.trim() != self.name
            || self.name.chars().any(char::is_control)
        {
            return Err(StockError::BadLocation(
                "`name` must have 1 to 100 characters, without spaces around it",
            ));
        }
        if !digits(&self.pincode, 6) || self.pincode.starts_with('0') {
            return Err(StockError::BadLocation("`pincode` must be six digits"));
        }
        check_place(&self.state_code, &self.pincode).map_err(|e| {
            StockError::BadLocation(match e {
                PlaceError::UnknownState => {
                    "`state_code` must be a GST state code, such as 27 for Maharashtra"
                }
                PlaceError::OtherState => "`state_code` does not fit `pincode`",
            })
        })
    }
}

/// All places, by name.
pub async fn locations(tx: &mut TenantTx) -> Result<Vec<Location>, StockError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, String, String, String, bool)> = sqlx::query_as(
        "SELECT id, name, pincode, state_code, active FROM stock.location
         WHERE tenant_id = $1 ORDER BY lower(name)",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, pincode, state_code, active)| Location {
            id: LocationId(id),
            name,
            pincode,
            state_code,
            active,
        })
        .collect())
}

pub async fn create_location(tx: &mut TenantTx, location: &Location) -> Result<(), StockError> {
    location.check()?;
    let tenant = tx.tenant().0;
    let made = sqlx::query(
        "INSERT INTO stock.location (tenant_id, id, name, pincode, state_code, active)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (tenant_id, lower(name)) DO NOTHING",
    )
    .bind(tenant)
    .bind(location.id.0)
    .bind(&location.name)
    .bind(&location.pincode)
    .bind(&location.state_code)
    .bind(location.active)
    .execute(tx.conn())
    .await?;
    if made.rows_affected() == 0 {
        return Err(StockError::NameTaken);
    }
    Ok(())
}

pub async fn update_location(tx: &mut TenantTx, location: &Location) -> Result<(), StockError> {
    location.check()?;
    let tenant = tx.tenant().0;
    let changed = sqlx::query(
        "UPDATE stock.location SET name = $3, pincode = $4, state_code = $5, active = $6
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(location.id.0)
    .bind(&location.name)
    .bind(&location.pincode)
    .bind(&location.state_code)
    .bind(location.active)
    .execute(tx.conn())
    .await;
    match changed {
        Ok(done) if done.rows_affected() == 1 => Ok(()),
        Ok(_) => Err(StockError::UnknownLocation),
        Err(error) if is_duplicate(&error) => Err(StockError::NameTaken),
        Err(error) => Err(error.into()),
    }
}

fn is_duplicate(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
}
