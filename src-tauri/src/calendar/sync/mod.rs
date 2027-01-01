//! Synchronisation des agendas distants (#14, A3) : CalDAV (dont Google), JMAP Calendars, Microsoft Graph et agendas
//! publiés (webcal). Le moteur (collections, changements à envoyer, conflits) est celui des carnets
//! (`sync_accounts::store`) ; ici, ce qui est propre aux événements. Un événement reste un objet iCalendar par UID.

pub mod caldav;
pub mod graph;
pub mod jmap;
#[cfg(test)]
mod tests;
pub mod webcal;

use calcard::icalendar::ICalendar;
use sqlx::{SqliteConnection, SqlitePool};

use super::ics;
use crate::dav::Auth;
use crate::error::Result;
use crate::sync_accounts::store::{self, Domain, RemoteCollection, Tables};
use crate::sync_accounts::{required, Kind, SyncAccount};

/// Émis quand une synchro a pu changer des événements : l'interface relit la période affichée.
pub const CHANGED_EVENT: &str = "calendar:changed";

/// Les événements, pour le moteur de synchro.
pub struct Events;

impl Domain for Events {
    const TABLES: Tables = Tables {
        collections: "calendars",
        items: "events",
        tombstones: "event_tombstones",
        parent: "calendar_id",
        body: "ics",
    };
    type Item = ICalendar;

    /// Un objet par ressource (RFC 4791 §4.1) ; seuls ses événements sont gardés (pas les tâches).
    fn parse(text: &str, _href: &str) -> Option<(String, ICalendar, String)> {
        let (uid, cal) = ics::parse_file(text, 1).pop()?;
        let text = cal.to_string();
        Some((uid, cal, text))
    }

    /// Planification par le serveur (relue à chaque fois) et couleur (à la création seulement : l'utilisateur la
    /// change ensuite ici).
    async fn collection_extra(
        conn: &mut SqliteConnection,
        id: i64,
        remote: &RemoteCollection,
        created: bool,
    ) -> Result<()> {
        let color = created
            .then(|| remote.color.as_deref().and_then(store::color))
            .flatten();
        sqlx::query(
            "UPDATE calendars SET server_schedules = ?, color = COALESCE(?, color) WHERE id = ?",
        )
        .bind(remote.server_schedules)
        .bind(color)
        .bind(id)
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn write(
        conn: &mut SqliteConnection,
        calendar: i64,
        _existing: Option<i64>,
        uid: &str,
        cal: &ICalendar,
    ) -> Result<i64> {
        // Une invitation rangée sur cet appareil depuis le courrier fait place à la copie du serveur : un même
        // événement n'apparaît qu'une fois.
        sqlx::query(
            "DELETE FROM events WHERE uid = ? AND ics LIKE '%ORGANIZER%' \
             AND calendar_id IN (SELECT id FROM calendars WHERE sync_account_id IS NULL)",
        )
        .bind(uid)
        .execute(&mut *conn)
        .await?;
        super::store(conn, calendar, uid, cal).await
    }
}

/// Synchronise les agendas du compte.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: Option<&Auth>) -> Result<()> {
    match a.kind {
        Kind::Dav | Kind::Google => caldav::sync(db, a, required(auth)?).await,
        Kind::Jmap => jmap::sync(db, a).await,
        Kind::Graph => graph::sync(db, a, required(auth)?).await,
        Kind::Webcal => webcal::sync(db, a, auth).await,
    }
}

/// Adresses de l'utilisateur sur ce serveur d'agenda (`mailto:` retiré, minuscules) : gardées sur le compte.
pub async fn set_addresses(db: &SqlitePool, account_id: &str, uris: &[String]) -> Result<()> {
    let mut list: Vec<String> = uris
        .iter()
        .filter_map(|u| {
            let u = u.trim();
            let addr = u
                .get(..7)
                .filter(|p| p.eq_ignore_ascii_case("mailto:"))
                .map_or(u, |_| &u[7..]);
            addr.contains('@').then(|| addr.to_lowercase())
        })
        .collect();
    list.sort();
    list.dedup();
    sqlx::query("UPDATE sync_accounts SET addresses = ? WHERE id = ?")
        .bind((!list.is_empty()).then(|| crate::sync_accounts::store::json(&list)))
        .bind(account_id)
        .execute(db)
        .await?;
    Ok(())
}
