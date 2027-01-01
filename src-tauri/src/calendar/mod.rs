//! Agenda (#14, A1) : agendas et événements iCalendar sur cet appareil. L'objet iCalendar (`events.ics`) est la
//! source de vérité ; le reste en est un index. Les vues demandent les occurrences d'une période dans un fuseau
//! d'affichage : les répétitions sont calculées à la demande par calcard (`ics.rs`), en heure murale de ce fuseau,
//! si bien que l'interface n'a aucun calcul de fuseau à faire.

pub mod commands;
pub mod ics;

use std::str::FromStr;

use calcard::common::timezone::Tz;
use calcard::icalendar::{ICalendar, ICalendarProperty};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Serialize;
use sqlx::{SqliteConnection, SqlitePool};
use ts_rs::TS;

use crate::error::{AppError, Result};
use crate::invite::{Attendee, Person};

/// Agenda local créé par la migration 0046 : jamais supprimé.
pub const DEFAULT_CALENDAR: i64 = 1;
/// Fichier `.ics` importé au plus.
pub const IMPORT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const IMPORT_MAX_EVENTS: usize = 100_000;
/// Marge des bornes d'index : une heure flottante y est lue comme UTC, elle peut tomber jusqu'à 14 h de part et
/// d'autre dans le fuseau d'affichage.
const FLOATING_MARGIN: i64 = 15 * 3600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS, sqlx::FromRow)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Calendar {
    pub id: i64,
    /// Compte qui le synchronise ; `None` : agenda sur cet appareil.
    pub sync_account_id: Option<String>,
    /// `None` : nom par défaut (traduit par l'interface).
    pub name: Option<String>,
    /// `#rrggbb`.
    pub color: String,
    pub visible: bool,
    pub read_only: bool,
    /// Faux pour l'agenda par défaut et ceux d'un compte (retirés avec le compte).
    pub deletable: bool,
    pub count: i64,
}

/// Occurrence d'un événement dans une période, en heure murale du fuseau demandé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct EventOccurrence {
    pub event_id: i64,
    pub calendar_id: i64,
    /// Composant de l'objet (événement principal ou exception) : à rendre à `event_detail`.
    pub comp: u32,
    pub summary: String,
    pub location: Option<String>,
    /// `AAAA-MM-JJ` (journée entière) ou `AAAA-MM-JJTHH:MM`.
    pub start: String,
    /// Exclue, même format que `start`.
    pub end: String,
    pub all_day: bool,
    pub recurring: bool,
    pub cancelled: bool,
}

/// Détail d'un événement (le texte vient de l'organisateur ou d'un fichier : affiché comme texte, jamais en HTML).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct EventDetail {
    pub id: i64,
    pub calendar_id: i64,
    pub summary: String,
    pub location: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub organizer: Option<Person>,
    pub attendees: Vec<Attendee>,
    pub repeat: Option<ics::Repeat>,
    /// Fuseau de l'événement (`TZID` de son début), s'il en a un.
    pub timezone: Option<String>,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct IcsImport {
    pub imported: usize,
    /// Événements déjà présents (même UID), remplacés par la version du fichier.
    pub updated: usize,
}

fn not_found() -> AppError {
    AppError::NotFound(msg!("calendar.event_not_found", "event not found"))
}

fn read_only() -> AppError {
    AppError::Invalid(msg!("calendar.read_only", "this calendar is read-only"))
}

/// Instant d'une heure murale dans ce fuseau (dans un saut d'heure d'été : l'instant qui suit).
fn instant(tz: &Tz, at: NaiveDateTime) -> DateTime<Utc> {
    tz.from_local_datetime(&at)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(at + chrono::TimeDelta::hours(1)))
                .earliest()
        })
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| at.and_utc())
}

// ---------------------------------------------------------------------------------------------------------------
// Agendas

pub async fn calendars(db: &SqlitePool) -> Result<Vec<Calendar>> {
    Ok(sqlx::query_as(
        "SELECT c.id, c.sync_account_id, c.name, c.color, c.visible, c.read_only, \
                (c.id <> ? AND c.sync_account_id IS NULL) AS deletable, \
                (SELECT COUNT(*) FROM events e WHERE e.calendar_id = c.id) AS count \
         FROM calendars c ORDER BY c.sync_account_id IS NOT NULL, c.sync_account_id, c.name, c.id",
    )
    .bind(DEFAULT_CALENDAR)
    .fetch_all(db)
    .await?)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::Invalid(msg!(
            "calendar.name",
            "a calendar name is required (200 characters at most)"
        )));
    }
    Ok(name.to_string())
}

fn clean_color(color: &str) -> Result<String> {
    let c = color.trim().to_ascii_lowercase();
    if c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit()) {
        Ok(c)
    } else {
        Err(AppError::Invalid(msg!(
            "calendar.color",
            "invalid color: {color}",
            color = color
        )))
    }
}

pub async fn create_calendar(db: &SqlitePool, name: &str, color: &str) -> Result<i64> {
    let (name, color) = (clean_name(name)?, clean_color(color)?);
    Ok(
        sqlx::query("INSERT INTO calendars (name, color) VALUES (?, ?)")
            .bind(name)
            .bind(color)
            .execute(db)
            .await?
            .last_insert_rowid(),
    )
}

/// Nom (agenda local seulement), couleur, visibilité.
pub async fn update_calendar(
    db: &SqlitePool,
    id: i64,
    name: Option<&str>,
    color: Option<&str>,
    visible: Option<bool>,
) -> Result<()> {
    let name = name.map(clean_name).transpose()?;
    let color = color.map(clean_color).transpose()?;
    sqlx::query(
        "UPDATE calendars SET \
           name = CASE WHEN ?1 IS NOT NULL AND sync_account_id IS NULL THEN ?1 ELSE name END, \
           color = COALESCE(?2, color), visible = COALESCE(?3, visible) \
         WHERE id = ?4",
    )
    .bind(name)
    .bind(color)
    .bind(visible)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn delete_calendar(db: &SqlitePool, id: i64) -> Result<()> {
    if id == DEFAULT_CALENDAR {
        return Err(AppError::Invalid(msg!(
            "calendar.default",
            "the default calendar cannot be deleted"
        )));
    }
    sqlx::query("DELETE FROM calendars WHERE id = ? AND sync_account_id IS NULL")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

async fn writable(conn: &mut SqliteConnection, id: i64) -> Result<()> {
    let row: Option<bool> = sqlx::query_scalar("SELECT read_only FROM calendars WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    match row {
        None => Err(AppError::NotFound(msg!(
            "calendar.not_found",
            "calendar not found"
        ))),
        Some(true) => Err(read_only()),
        Some(false) => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Événements

/// Enregistre un objet (remplace celui de même UID dans l'agenda) et recalcule son index.
pub(crate) async fn store(
    conn: &mut SqliteConnection,
    calendar_id: i64,
    uid: &str,
    cal: &ICalendar,
) -> Result<i64> {
    let idx = ics::index(cal);
    Ok(sqlx::query_scalar(
        "INSERT INTO events (calendar_id, uid, ics, summary, location, first_start, last_end, recurring, updated_at, \
           dirty) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
           (SELECT sync_account_id IS NOT NULL FROM calendars WHERE id = ?1)) \
         ON CONFLICT (calendar_id, uid) DO UPDATE SET ics = excluded.ics, summary = excluded.summary, \
           location = excluded.location, first_start = excluded.first_start, last_end = excluded.last_end, \
           recurring = excluded.recurring, updated_at = excluded.updated_at, dirty = excluded.dirty \
         RETURNING id",
    )
    .bind(calendar_id)
    .bind(uid)
    .bind(cal.to_string())
    .bind(&idx.summary)
    .bind(&idx.location)
    .bind(idx.first_start)
    .bind(idx.last_end)
    .bind(idx.recurring)
    .bind(crate::address_book::now_rfc3339())
    .fetch_one(&mut *conn)
    .await?)
}

/// Version des règles d'index (`ics::index`) : à augmenter quand elles changent. Une migration SQL ne sait pas
/// relire l'iCalendar ; les événements indexés avec une version antérieure sont donc recalculés au démarrage.
const INDEX_VERSION: i64 = 1;
const INDEX_VERSION_KEY: &str = "calendar.index_version";

/// Recalcule l'index des événements si les règles ont changé depuis leur enregistrement ; rend le nombre recalculé.
pub async fn reindex_if_needed(db: &SqlitePool) -> Result<usize> {
    let stored: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(INDEX_VERSION_KEY)
        .fetch_optional(db)
        .await?;
    if stored.and_then(|v| v.parse::<i64>().ok()) == Some(INDEX_VERSION) {
        return Ok(0);
    }
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, ics FROM events")
        .fetch_all(db)
        .await?;
    let mut tx = db.begin().await?;
    for (id, text) in &rows {
        let Ok(cal) = ICalendar::parse(text) else {
            continue;
        };
        let idx = ics::index(&cal);
        sqlx::query(
            "UPDATE events SET summary = ?, location = ?, first_start = ?, last_end = ?, recurring = ? WHERE id = ?",
        )
        .bind(&idx.summary)
        .bind(&idx.location)
        .bind(idx.first_start)
        .bind(idx.last_end)
        .bind(idx.recurring)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(INDEX_VERSION_KEY)
        .bind(INDEX_VERSION.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(rows.len())
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    calendar_id: i64,
    ics: String,
    summary: String,
    location: Option<String>,
    recurring: bool,
}

/// Occurrences des agendas visibles entre deux dates (la seconde exclue), en heure murale de `tz`.
pub async fn occurrences(
    db: &SqlitePool,
    from: NaiveDate,
    to: NaiveDate,
    tz: &str,
) -> Result<Vec<EventOccurrence>> {
    let tz = Tz::from_str(tz).unwrap_or(Tz::UTC);
    let from_utc = instant(&tz, from.and_time(chrono::NaiveTime::MIN));
    let to_utc = instant(&tz, to.and_time(chrono::NaiveTime::MIN));
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT e.id, e.calendar_id, e.ics, e.summary, e.location, e.recurring FROM events e \
         JOIN calendars c ON c.id = e.calendar_id \
         WHERE c.visible = 1 AND e.first_start < ? AND (e.last_end IS NULL OR e.last_end > ?)",
    )
    .bind(to_utc.timestamp() + FLOATING_MARGIN)
    .bind(from_utc.timestamp() - FLOATING_MARGIN)
    .fetch_all(db)
    .await?;
    let mut out = Vec::new();
    for row in rows {
        let Ok(cal) = ICalendar::parse(&row.ics) else {
            continue;
        };
        for o in ics::occurrences(&cal, tz, from_utc, to_utc) {
            let comp = cal.component_by_id(o.comp);
            let own = |p| comp.and_then(|c| crate::invite::text(c, p));
            let fmt = if o.all_day {
                "%Y-%m-%d"
            } else {
                "%Y-%m-%dT%H:%M"
            };
            out.push(EventOccurrence {
                event_id: row.id,
                calendar_id: row.calendar_id,
                comp: o.comp,
                summary: own(ICalendarProperty::Summary).unwrap_or_else(|| row.summary.clone()),
                location: own(ICalendarProperty::Location).or_else(|| row.location.clone()),
                start: o.start.format(fmt).to_string(),
                end: o.end.format(fmt).to_string(),
                all_day: o.all_day,
                recurring: row.recurring,
                cancelled: o.cancelled,
            });
        }
    }
    out.sort_by(|a, b| (&a.start, &a.end).cmp(&(&b.start, &b.end)));
    Ok(out)
}

pub async fn detail(db: &SqlitePool, id: i64, comp: u32) -> Result<EventDetail> {
    let (calendar_id, text, read_only): (i64, String, bool) = sqlx::query_as(
        "SELECT e.calendar_id, e.ics, c.read_only FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE e.id = ?",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let cal = ICalendar::parse(&text).map_err(|_| not_found())?;
    let master = ics::master(&cal);
    let c = cal
        .component_by_id(comp)
        .filter(|c| ics::is_event(c))
        .or(master)
        .ok_or_else(not_found)?;
    let t = |p| crate::invite::text(c, p);
    Ok(EventDetail {
        id,
        calendar_id,
        summary: t(ICalendarProperty::Summary).unwrap_or_default(),
        location: t(ICalendarProperty::Location),
        description: t(ICalendarProperty::Description),
        url: t(ICalendarProperty::Url),
        organizer: c
            .property(&ICalendarProperty::Organizer)
            .and_then(crate::invite::person),
        attendees: crate::invite::attendees(c),
        repeat: master.and_then(ics::rrule).map(ics::repeat),
        timezone: c
            .property(&ICalendarProperty::Dtstart)
            .and_then(|e| e.tz_id())
            .map(str::to_string),
        read_only,
    })
}

/// Supprime ces événements (toute la série) ; ceux d'un agenda synchronisé le seront aussi sur le serveur.
pub async fn delete_events(db: &SqlitePool, ids: &[i64]) -> Result<()> {
    let ids = crate::address_book::json(ids);
    let mut tx = db.begin().await?;
    let locked: Option<i64> = sqlx::query_scalar(
        "SELECT e.id FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE c.read_only = 1 AND e.id IN (SELECT value FROM json_each(?)) LIMIT 1",
    )
    .bind(&ids)
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_some() {
        return Err(read_only());
    }
    sqlx::query(
        "INSERT OR REPLACE INTO event_tombstones (calendar_id, href, etag) \
         SELECT calendar_id, href, etag FROM events WHERE href IS NOT NULL AND id IN (SELECT value FROM json_each(?))",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM events WHERE id IN (SELECT value FROM json_each(?))")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Importe les événements d'un fichier `.ics` ; un UID déjà présent dans l'agenda est remplacé.
pub async fn import(db: &SqlitePool, calendar_id: i64, text: &str) -> Result<IcsImport> {
    let objects = ics::parse_file(text, IMPORT_MAX_EVENTS);
    if objects.is_empty() {
        return Err(AppError::Invalid(msg!(
            "calendar.no_events",
            "this file contains no event"
        )));
    }
    let mut tx = db.begin().await?;
    writable(&mut tx, calendar_id).await?;
    let mut result = IcsImport {
        imported: 0,
        updated: 0,
    };
    let known: std::collections::HashSet<String> =
        sqlx::query_scalar("SELECT uid FROM events WHERE calendar_id = ?")
            .bind(calendar_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    for (uid, cal) in &objects {
        store(&mut tx, calendar_id, uid, cal).await?;
        if known.contains(uid) {
            result.updated += 1;
        } else {
            result.imported += 1;
        }
    }
    tx.commit().await?;
    Ok(result)
}

/// Tous les événements de l'agenda, en un seul `VCALENDAR`, et leur nombre.
pub async fn export(db: &SqlitePool, calendar_id: i64) -> Result<(String, usize)> {
    let texts: Vec<String> =
        sqlx::query_scalar("SELECT ics FROM events WHERE calendar_id = ? ORDER BY first_start, id")
            .bind(calendar_id)
            .fetch_all(db)
            .await?;
    let objects: Vec<ICalendar> = texts
        .iter()
        .filter_map(|t| ICalendar::parse(t).ok())
        .collect();
    Ok((ics::merge(&objects).to_string(), objects.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> SqlitePool {
        crate::db::init_memory().await.expect("base")
    }

    const DAILY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART:20260301T080000Z\r\nDURATION:PT30M\r\nRRULE:FREQ=DAILY;COUNT=3\r\nSUMMARY:Café\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:y\r\nDTSTART:20260401T080000Z\r\nSUMMARY:Plus tard\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[tokio::test]
    async fn import_vues_et_suppression() {
        let db = db().await;
        let r = import(&db, DEFAULT_CALENDAR, DAILY).await.unwrap();
        assert_eq!((r.imported, r.updated), (2, 0));
        let r = import(&db, DEFAULT_CALENDAR, DAILY).await.unwrap();
        assert_eq!((r.imported, r.updated), (0, 2));

        let occ = occurrences(&db, day("2026-03-01"), day("2026-03-08"), "Europe/Paris")
            .await
            .unwrap();
        let starts: Vec<&str> = occ.iter().map(|o| o.start.as_str()).collect();
        assert_eq!(
            starts,
            ["2026-03-01T09:00", "2026-03-02T09:00", "2026-03-03T09:00"]
        );
        assert_eq!(occ[0].end, "2026-03-01T09:30");
        assert!(occ[0].recurring);

        let d = detail(&db, occ[0].event_id, occ[0].comp).await.unwrap();
        assert_eq!(d.summary, "Café");
        assert_eq!(
            d.repeat.as_ref().map(|r| (r.freq, r.count)),
            Some((ics::Freq::Daily, Some(3)))
        );

        // Agenda masqué : rien ; réaffiché, l'export reprend les deux événements.
        update_calendar(&db, DEFAULT_CALENDAR, None, Some("#FF0000"), Some(false))
            .await
            .unwrap();
        assert!(
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC")
                .await
                .unwrap()
                .is_empty()
        );
        update_calendar(&db, DEFAULT_CALENDAR, None, None, Some(true))
            .await
            .unwrap();
        let cals = calendars(&db).await.unwrap();
        assert_eq!((cals[0].color.as_str(), cals[0].count), ("#ff0000", 2));
        let (text, n) = export(&db, DEFAULT_CALENDAR).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(text.matches("BEGIN:VEVENT").count(), 2);

        delete_events(&db, &[occ[0].event_id]).await.unwrap();
        assert!(
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(delete_calendar(&db, DEFAULT_CALENDAR).await.is_err());
        assert!(clean_color("red").is_err());
    }

    #[tokio::test]
    async fn reindexation_selon_la_version() {
        let db = db().await;
        // Base neuve : la version est posée au premier démarrage.
        reindex_if_needed(&db).await.unwrap();
        import(&db, DEFAULT_CALENDAR, DAILY).await.unwrap();
        assert_eq!(reindex_if_needed(&db).await.unwrap(), 0);
        // Index périmé (règles d'une version antérieure) : recalculé depuis le .ics.
        sqlx::query("UPDATE events SET summary = 'périmé', first_start = 0")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE settings SET value = '0' WHERE key = ?")
            .bind(INDEX_VERSION_KEY)
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(reindex_if_needed(&db).await.unwrap(), 2);
        let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM events ORDER BY uid")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(summaries, ["Café", "Plus tard"]);
        assert_eq!(
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC")
                .await
                .unwrap()
                .len(),
            3
        );
    }

    /// Mesure (à lancer à la main) : 300 répétitions quotidiennes sans fin commencées en 2010, lues sur une semaine.
    #[tokio::test]
    #[ignore = "mesure"]
    async fn mesure_expansion() {
        let db = db().await;
        let mut text = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
        for i in 0..300 {
            text.push_str(&format!(
                "BEGIN:VEVENT\r\nUID:e{i}\r\nDTSTART;TZID=Europe/Paris:20100104T0900{:02}\r\nDURATION:PT30M\r\nRRULE:FREQ=DAILY\r\nEND:VEVENT\r\n",
                i % 60
            ));
        }
        text.push_str("END:VCALENDAR\r\n");
        import(&db, DEFAULT_CALENDAR, &text).await.unwrap();
        let t = std::time::Instant::now();
        let occ = occurrences(&db, day("2027-01-04"), day("2027-01-11"), "Europe/Paris")
            .await
            .unwrap();
        eprintln!("{} occurrences en {:?}", occ.len(), t.elapsed());
    }
}
