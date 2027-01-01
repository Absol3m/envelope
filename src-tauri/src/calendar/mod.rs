//! Agenda (#14, A1) : agendas et événements iCalendar sur cet appareil. L'objet iCalendar (`events.ics`) est la
//! source de vérité ; le reste en est un index. Les vues demandent les occurrences d'une période dans un fuseau
//! d'affichage : les répétitions sont calculées à la demande par calcard (`ics.rs`), en heure murale de ce fuseau,
//! si bien que l'interface n'a aucun calcul de fuseau à faire.

pub mod alarms;
pub mod commands;
#[cfg(test)]
mod contract;
pub mod edit;
pub mod ics;
pub mod scheduling;
pub mod sync;

pub use scheduling::Notice;

use std::str::FromStr;

use calcard::common::timezone::Tz;
use calcard::icalendar::{ICalendar, ICalendarProperty};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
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
    /// Origine de l'occurrence dans sa série (`RECURRENCE-ID`) : à rendre pour la modifier ou la supprimer seule.
    pub rid: Option<String>,
    /// Invitation reçue (organisée par quelqu'un d'autre) : ses heures ne se changent pas ici.
    pub invited: bool,
}

/// Une de nos adresses (`mine` : celles des comptes et de leurs alias, voir `account::addresses`) ?
pub(crate) fn ours(mine: &[String], email: &str) -> bool {
    mine.iter().any(|m| m.eq_ignore_ascii_case(email.trim()))
}

/// Organisé par quelqu'un d'autre : une invitation reçue.
fn invited(c: &calcard::icalendar::ICalendarComponent, mine: &[String]) -> bool {
    c.property(&ICalendarProperty::Organizer)
        .and_then(crate::invite::address)
        .is_some_and(|o| !ours(mine, o.as_str()))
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
    pub alarms: Vec<edit::Alarm>,
    /// Occupé (`TRANSP:OPAQUE`, par défaut) ou libre.
    pub busy: bool,
    pub read_only: bool,
    /// Événement qu'on organise (ou sans organisateur) : participants et heures se changent ici.
    pub own: bool,
    /// Notre adresse parmi les participants d'une invitation reçue : on peut y répondre.
    pub me: Option<String>,
}

/// Changements d'un agenda (`None` : inchangé).
#[derive(Debug, Clone, Default, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct CalendarChanges {
    /// Agenda sur cet appareil seulement.
    pub name: Option<String>,
    pub color: Option<String>,
    pub visible: Option<bool>,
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

pub async fn update_calendar(db: &SqlitePool, id: i64, changes: &CalendarChanges) -> Result<()> {
    let name = changes.name.as_deref().map(clean_name).transpose()?;
    let color = changes.color.as_deref().map(clean_color).transpose()?;
    let visible = changes.visible;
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
           dirty, has_alarms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
           (SELECT sync_account_id IS NOT NULL FROM calendars WHERE id = ?1), ?10) \
         ON CONFLICT (calendar_id, uid) DO UPDATE SET ics = excluded.ics, summary = excluded.summary, \
           location = excluded.location, first_start = excluded.first_start, last_end = excluded.last_end, \
           recurring = excluded.recurring, updated_at = excluded.updated_at, dirty = excluded.dirty, \
           has_alarms = excluded.has_alarms \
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
    .bind(idx.has_alarms)
    .fetch_one(&mut *conn)
    .await?)
}

/// Version des règles d'index (`ics::index`) : à augmenter quand elles changent. Une migration SQL ne sait pas
/// relire l'iCalendar ; les événements indexés avec une version antérieure sont donc recalculés au démarrage.
const INDEX_VERSION: i64 = 3;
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
            "UPDATE events SET summary = ?, location = ?, first_start = ?, last_end = ?, recurring = ?, has_alarms = ? \
             WHERE id = ?",
        )
        .bind(&idx.summary)
        .bind(&idx.location)
        .bind(idx.first_start)
        .bind(idx.last_end)
        .bind(idx.recurring)
        .bind(idx.has_alarms)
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
    mine: &[String],
) -> Result<Vec<EventOccurrence>> {
    Ok(with_busy(db, from, to, tz, mine)
        .await?
        .into_iter()
        .map(|(o, _)| o)
        .collect())
}

/// Occurrences, chacune avec sa disponibilité (occupé : `TRANSP:OPAQUE`, par défaut).
async fn with_busy(
    db: &SqlitePool,
    from: NaiveDate,
    to: NaiveDate,
    tz: &str,
    mine: &[String],
) -> Result<Vec<(EventOccurrence, bool)>> {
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
        let is_invited = ics::master(&cal).is_some_and(|m| invited(m, mine));
        for o in ics::occurrences(&cal, tz, from_utc, to_utc) {
            let comp = cal.component_by_id(o.comp);
            let busy = comp.is_none_or(|c| {
                c.transparency() != Some(&calcard::icalendar::ICalendarTransparency::Transparent)
            });
            let own = |p| comp.and_then(|c| crate::invite::text(c, p));
            let fmt = if o.all_day {
                "%Y-%m-%d"
            } else {
                "%Y-%m-%dT%H:%M"
            };
            out.push((
                EventOccurrence {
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
                    rid: o.rid,
                    invited: is_invited,
                },
                busy,
            ));
        }
    }
    out.sort_by(|(a, _), (b, _)| (&a.start, &a.end).cmp(&(&b.start, &b.end)));
    Ok(out)
}

/// Événements « occupé » (ni journées entières, ni annulés, ni `except`) qui chevauchent `[start, end)`, en heure
/// murale de `tz` : les conflits d'une invitation.
pub async fn busy_during(
    db: &SqlitePool,
    start: crate::invite::When,
    end: crate::invite::When,
    tz: &str,
    except: Option<i64>,
) -> Result<Vec<EventOccurrence>> {
    let zone = display_tz(tz);
    let wall = |w: crate::invite::When| {
        let at = DateTime::from_timestamp_millis(w.at)?;
        Some(if w.floating {
            at.naive_utc()
        } else {
            at.with_timezone(&zone).naive_local()
        })
    };
    let (Some(a), Some(b)) = (wall(start), wall(end)) else {
        return Ok(vec![]);
    };
    let list = with_busy(db, a.date(), b.date() + chrono::Days::new(1), tz, &[]).await?;
    let fmt = |d: NaiveDateTime| d.format("%Y-%m-%dT%H:%M").to_string();
    let (a, b) = (fmt(a), fmt(b));
    Ok(list
        .into_iter()
        .filter(|(o, busy)| *busy && !o.all_day && !o.cancelled && Some(o.event_id) != except)
        .map(|(o, _)| o)
        .filter(|o| o.start < b && o.end > a)
        .collect())
}

pub async fn detail(db: &SqlitePool, id: i64, comp: u32, mine: &[String]) -> Result<EventDetail> {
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
    let comp_id = match cal.component_by_id(comp).filter(|c| ics::is_event(c)) {
        Some(_) => comp,
        None => ics::master_id(&cal).ok_or_else(not_found)? as u32,
    };
    let c = cal.component_by_id(comp_id).ok_or_else(not_found)?;
    let t = |p| crate::invite::text(c, p);
    let attendees = crate::invite::attendees(c);
    let own = !invited(c, mine);
    // Notre adresse parmi les participants d'une invitation reçue.
    let me = if own {
        None
    } else {
        attendees
            .iter()
            .find(|a| ours(mine, &a.person.email))
            .map(|a| a.person.email.clone())
    };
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
        attendees,
        repeat: master.and_then(|m| {
            let zone = edit::Form::of(m.property(&ICalendarProperty::Dtstart)).tz(&cal);
            ics::rrule(m).map(|r| ics::repeat(r, &zone))
        }),
        timezone: c
            .property(&ICalendarProperty::Dtstart)
            .and_then(|e| e.tz_id())
            .map(str::to_string),
        alarms: edit::alarms(&cal, comp_id),
        busy: c.transparency() != Some(&calcard::icalendar::ICalendarTransparency::Transparent),
        read_only,
        own,
        me,
    })
}

/// Événement tel que l'éditeur le décrit.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct EventDraft {
    pub calendar_id: i64,
    pub summary: String,
    pub location: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub all_day: bool,
    /// `AAAA-MM-JJ` (journée entière) ou `AAAA-MM-JJTHH:MM`, en heure murale du fuseau d'affichage.
    pub start: String,
    /// Exclue, même format (journée entière : le lendemain du dernier jour).
    pub end: String,
    /// Fuseau de l'événement (nom IANA) ; `None` : heure flottante (la même où qu'on soit).
    pub timezone: Option<String>,
    pub repeat: Option<ics::Repeat>,
    pub alarms: Vec<edit::Alarm>,
    pub busy: bool,
    /// Événement qu'on organise : notre adresse (celle d'un compte), qui invite `attendees` ; `None` : participants
    /// inchangés (invitation reçue, ou événement sans participant).
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
}

const SUMMARY_MAX: usize = 1_000;
const TEXT_MAX: usize = 100_000;

impl EventDraft {
    fn fields(&self, display: &Tz) -> Result<edit::Fields<'_>> {
        let too_long = || AppError::Invalid(msg!("calendar.too_long", "this text is too long"));
        if self.summary.chars().count() > SUMMARY_MAX
            || self
                .location
                .as_ref()
                .is_some_and(|l| l.chars().count() > SUMMARY_MAX)
            || self
                .description
                .as_ref()
                .is_some_and(|d| d.len() > TEXT_MAX)
        {
            return Err(too_long());
        }
        // Lien : web seulement (il est ouvert d'un clic).
        let url = self.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
        if let Some(u) = url {
            let ok = url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"));
            if !ok {
                return Err(AppError::Invalid(msg!(
                    "calendar.url",
                    "invalid link: {url}",
                    url = u
                )));
            }
        }
        if self.attendees.len() > 500 {
            return Err(too_long());
        }
        if self.alarms.len() > 20 || self.alarms.iter().any(|a| a.minutes.abs() > 60 * 24 * 60) {
            return Err(AppError::Invalid(msg!(
                "calendar.alarm",
                "invalid reminder"
            )));
        }
        Ok(edit::Fields {
            summary: self.summary.trim(),
            location: self.location.as_deref(),
            description: self.description.as_deref(),
            url,
            timing: edit::Timing::from_display(
                self.all_day,
                &self.start,
                &self.end,
                display,
                self.timezone.as_deref(),
            )?,
            repeat: self.repeat.as_ref(),
            alarms: &self.alarms,
            busy: self.busy,
            attendees: self
                .organizer
                .as_ref()
                .map(|o| (o, self.attendees.as_slice())),
        })
    }
}

fn display_tz(tz: &str) -> Tz {
    Tz::from_str(tz).unwrap_or(Tz::UTC)
}

fn new_uid() -> String {
    format!("{}@envelope", uuid::Uuid::new_v4())
}

/// Le serveur de cet agenda envoie lui-même invitations et réponses (RFC 6638, Google, JMAP, Graph) : rien ne part
/// par courrier pour ses événements.
async fn server_schedules(conn: &mut SqliteConnection, calendar_id: i64) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT server_schedules FROM calendars WHERE id = ?")
            .bind(calendar_id)
            .fetch_optional(&mut *conn)
            .await?
            .unwrap_or(false),
    )
}

/// Crée un événement ; rend son identifiant.
pub async fn create_event(
    db: &SqlitePool,
    draft: &EventDraft,
    tz: &str,
    mine: &[String],
) -> Result<(i64, Vec<Notice>)> {
    let fields = draft.fields(&display_tz(tz))?;
    let uid = new_uid();
    let now = Utc::now();
    let cal = edit::create(&uid, &fields, now);
    let mut tx = db.begin().await?;
    writable(&mut tx, draft.calendar_id).await?;
    let id = store(&mut tx, draft.calendar_id, &uid, &cal).await?;
    let by_server = server_schedules(&mut tx, draft.calendar_id).await?;
    tx.commit().await?;
    let notices = if by_server {
        vec![]
    } else {
        scheduling::after_update(None, &[&cal], &|e| ours(mine, e), now)
    };
    Ok((id, notices))
}

async fn load(conn: &mut SqliteConnection, id: i64) -> Result<(i64, String, ICalendar)> {
    let (calendar_id, uid, text): (i64, String, String) =
        sqlx::query_as("SELECT calendar_id, uid, ics FROM events WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(not_found)?;
    writable(conn, calendar_id).await?;
    let cal = ICalendar::parse(&text).map_err(|_| not_found())?;
    Ok((calendar_id, uid, cal))
}

/// Retire un événement : gardé pour suppression sur le serveur s'il y est.
async fn drop_event(conn: &mut SqliteConnection, id: i64) -> Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO event_tombstones (calendar_id, href, etag) \
         SELECT calendar_id, href, etag FROM events WHERE href IS NOT NULL AND id = ?",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM events WHERE id = ?")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Modifie l'occurrence `rid` d'un événement (ou tout l'événement s'il n'est pas répété) selon `scope` ; rend
/// l'identifiant de l'événement qui la porte désormais (la nouvelle série pour « celle-ci et les suivantes », le
/// nouvel événement si l'agenda change).
pub async fn update_event(
    db: &SqlitePool,
    id: i64,
    rid: Option<&str>,
    scope: edit::Scope,
    draft: &EventDraft,
    tz: &str,
    mine: &[String],
) -> Result<(i64, Vec<Notice>)> {
    let fields = draft.fields(&display_tz(tz))?;
    let mut tx = db.begin().await?;
    let (calendar_id, uid, cal) = load(&mut tx, id).await?;
    let split_uid = new_uid();
    let now = Utc::now();
    let edited = edit::update(&cal, rid, scope, &fields, &split_uid, now)?;
    let moved = draft.calendar_id != calendar_id;
    if moved {
        writable(&mut tx, draft.calendar_id).await?;
    }
    let out = match &edited.split {
        Some(tail) => {
            store(&mut tx, calendar_id, &uid, &edited.object).await?;
            store(&mut tx, draft.calendar_id, &split_uid, tail).await?
        }
        // Changement d'agenda : toute la série y passe.
        None if moved => {
            drop_event(&mut tx, id).await?;
            store(&mut tx, draft.calendar_id, &uid, &edited.object).await?
        }
        None => store(&mut tx, calendar_id, &uid, &edited.object).await?,
    };
    let by_server = server_schedules(&mut tx, draft.calendar_id).await?;
    tx.commit().await?;
    if by_server {
        return Ok((out, vec![]));
    }
    let written: Vec<&ICalendar> = std::iter::once(&edited.object)
        .chain(edited.split.as_ref())
        .collect();
    Ok((
        out,
        scheduling::after_update(Some(&cal), &written, &|e| ours(mine, e), now),
    ))
}

/// Supprime l'occurrence `rid` selon `scope` (sans `rid` ou pour toute la série : l'événement).
pub async fn delete_event(
    db: &SqlitePool,
    id: i64,
    rid: Option<&str>,
    scope: edit::Scope,
    mine: &[String],
) -> Result<Vec<Notice>> {
    let mut tx = db.begin().await?;
    let (calendar_id, uid, cal) = load(&mut tx, id).await?;
    let now = Utc::now();
    let kept = edit::delete(&cal, rid, scope, now)?;
    match &kept {
        Some(kept) => {
            store(&mut tx, calendar_id, &uid, kept).await?;
        }
        None => drop_event(&mut tx, id).await?,
    }
    let by_server = server_schedules(&mut tx, calendar_id).await?;
    tx.commit().await?;
    if by_server {
        return Ok(vec![]);
    }
    Ok(scheduling::after_delete(
        &cal,
        rid,
        kept.as_ref(),
        &|e| ours(mine, e),
        now,
    ))
}

/// Réponse à une invitation enregistrée dans l'agenda, prête à envoyer.
pub struct Rsvp {
    /// Le serveur de l'agenda transmet lui-même la réponse (rien à envoyer par courrier).
    pub by_server: bool,
    /// Compte de courrier qui l'envoie (vide si `by_server`).
    pub account_id: String,
    pub me: String,
    pub organizer: String,
    pub uid: String,
    pub sequence: i64,
    pub ics: String,
}

/// Prépare la réponse `reply` à l'invitation `id` (toute la série) ; refusée si ce n'est pas une invitation qui
/// attend une réponse de l'un de nos comptes (de courrier ; ou de synchro, si le serveur de l'agenda transmet).
pub async fn rsvp(
    db: &SqlitePool,
    id: i64,
    reply: crate::invite::Reply,
    accounts: &[crate::mail::account::Account],
    mine: &[String],
) -> Result<Rsvp> {
    let not_invited = || {
        AppError::Invalid(msg!(
            "invite.cannot_reply",
            "this invitation doesn't expect an answer from this account"
        ))
    };
    let (uid, text, by_server): (String, String, bool) = sqlx::query_as(
        "SELECT e.uid, e.ics, c.server_schedules FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE e.id = ?",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let cal = ICalendar::parse(&text).map_err(|_| not_found())?;
    let master = ics::master_id(&cal).ok_or_else(not_found)?;
    let c = &cal.components[master];
    let organizer = c
        .property(&ICalendarProperty::Organizer)
        .and_then(crate::invite::address)
        .filter(|o| !ours(mine, o) && !accounts.iter().any(|a| a.owns_address(o)))
        .ok_or_else(not_invited)?;
    // Notre adresse parmi les participants, et le compte de courrier qui la porte.
    let (account_id, me) = crate::invite::attendees(c)
        .into_iter()
        .find_map(|a| {
            let email = a.person.email;
            match accounts.iter().find(|x| x.owns_address(&email)) {
                Some(acct) => Some((acct.id.clone(), email)),
                None if by_server && ours(mine, &email) => Some((String::new(), email)),
                None => None,
            }
        })
        .ok_or_else(not_invited)?;
    Ok(Rsvp {
        by_server,
        account_id,
        ics: crate::invite::reply_ics(&cal, master, &me, reply, Utc::now()),
        sequence: scheduling::version(&cal).0,
        me,
        organizer,
        uid,
    })
}

/// Événement de cet UID dans un agenda dont le serveur planifie lui-même, s'il y en a un : une réponse à
/// l'invitation passe par lui plutôt que par courrier.
pub(crate) async fn server_scheduled(db: &SqlitePool, uid: &str) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT e.id FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE e.uid = ? AND c.server_schedules = 1 AND c.read_only = 0 LIMIT 1",
    )
    .bind(uid)
    .fetch_optional(db)
    .await?)
}

/// Note notre réponse sur l'invitation `id` (toute la série), sans rien envoyer : le serveur de son agenda la
/// transmet à l'organisateur à la synchro.
pub(crate) async fn set_own_reply(
    db: &SqlitePool,
    id: i64,
    me: &str,
    reply: crate::invite::Reply,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let (calendar_id, uid, mut cal) = load(&mut tx, id).await?;
    scheduling::record_reply(&mut cal, me, reply);
    store(&mut tx, calendar_id, &uid, &cal).await?;
    tx.commit().await?;
    Ok(())
}

/// Ce qu'on fait d'un objet reçu d'ailleurs (invitation, annulation, réponse).
pub(crate) enum Filing {
    Keep,
    Put(ICalendar),
    Remove,
}

/// Un objet à enregistrer, ou rien à changer.
impl From<Option<ICalendar>> for Filing {
    fn from(c: Option<ICalendar>) -> Self {
        c.map_or(Filing::Keep, Filing::Put)
    }
}

/// Range un objet reçu d'ailleurs, identifié par son UID : `decide` voit l'objet enregistré (s'il y en a un, dans
/// un agenda dont cet appareil décide) et dit quoi en faire ; un nouvel objet va dans l'agenda par défaut. Rend l'événement qui le
/// porte désormais.
pub(crate) async fn file_by_uid(
    db: &SqlitePool,
    uid: &str,
    decide: impl FnOnce(Option<&ICalendar>) -> Filing,
) -> Result<Option<i64>> {
    let mut tx = db.begin().await?;
    // Agenda en lecture seule, ou dont le serveur planifie lui-même : c'est lui qui fait foi.
    let row: Option<(i64, i64, String, bool)> = sqlx::query_as(
        "SELECT e.id, e.calendar_id, e.ics, c.read_only OR c.server_schedules AS fixed FROM events e \
         JOIN calendars c ON c.id = e.calendar_id WHERE e.uid = ? ORDER BY fixed DESC, e.calendar_id LIMIT 1",
    )
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await?;
    let stored = row
        .as_ref()
        .and_then(|(.., text, _)| ICalendar::parse(text).ok());
    let out = match (&row, stored) {
        (Some((id, .., true)), _) => Some(*id),
        (Some((id, calendar_id, ..)), Some(cal)) => match decide(Some(&cal)) {
            Filing::Keep => Some(*id),
            Filing::Put(new) => Some(store(&mut tx, *calendar_id, uid, &new).await?),
            Filing::Remove => {
                drop_event(&mut tx, *id).await?;
                None
            }
        },
        _ => match decide(None) {
            Filing::Put(new) => Some(store(&mut tx, DEFAULT_CALENDAR, uid, &new).await?),
            Filing::Keep | Filing::Remove => row.map(|(id, ..)| id),
        },
    };
    tx.commit().await?;
    Ok(out)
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

        let occ = occurrences(
            &db,
            day("2026-03-01"),
            day("2026-03-08"),
            "Europe/Paris",
            &[],
        )
        .await
        .unwrap();
        let starts: Vec<&str> = occ.iter().map(|o| o.start.as_str()).collect();
        assert_eq!(
            starts,
            ["2026-03-01T09:00", "2026-03-02T09:00", "2026-03-03T09:00"]
        );
        assert_eq!(occ[0].end, "2026-03-01T09:30");
        assert!(occ[0].recurring);

        let d = detail(&db, occ[0].event_id, occ[0].comp, &[])
            .await
            .unwrap();
        assert_eq!(d.summary, "Café");
        assert_eq!(
            d.repeat.as_ref().map(|r| (r.freq, r.count)),
            Some((ics::Freq::Daily, Some(3)))
        );

        // Agenda masqué : rien ; réaffiché, l'export reprend les deux événements.
        update_calendar(
            &db,
            DEFAULT_CALENDAR,
            &CalendarChanges {
                color: Some("#FF0000".into()),
                visible: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC", &[])
                .await
                .unwrap()
                .is_empty()
        );
        update_calendar(
            &db,
            DEFAULT_CALENDAR,
            &CalendarChanges {
                visible: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let cals = calendars(&db).await.unwrap();
        assert_eq!((cals[0].color.as_str(), cals[0].count), ("#ff0000", 2));
        let (text, n) = export(&db, DEFAULT_CALENDAR).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(text.matches("BEGIN:VEVENT").count(), 2);

        delete_event(&db, occ[0].event_id, None, edit::Scope::All, &[])
            .await
            .unwrap();
        assert!(
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC", &[])
                .await
                .unwrap()
                .is_empty()
        );
        assert!(delete_calendar(&db, DEFAULT_CALENDAR).await.is_err());
        assert!(clean_color("red").is_err());
    }

    fn draft(summary: &str, start: &str, end: &str) -> EventDraft {
        EventDraft {
            calendar_id: DEFAULT_CALENDAR,
            summary: summary.into(),
            location: None,
            description: None,
            url: None,
            all_day: false,
            start: start.into(),
            end: end.into(),
            timezone: Some("Europe/Paris".into()),
            repeat: None,
            alarms: vec![],
            busy: true,
            organizer: None,
            attendees: vec![],
        }
    }

    #[tokio::test]
    async fn invitation_rangee_et_conflits() {
        let db = db().await;
        let paris = "Europe/Paris";
        create_event(
            &db,
            &draft("Dentiste", "2026-03-02T09:30", "2026-03-02T10:30"),
            paris,
            &[],
        )
        .await
        .unwrap();
        let mut free = draft("Lecture", "2026-03-02T09:00", "2026-03-02T10:00");
        free.busy = false;
        create_event(&db, &free, paris, &[]).await.unwrap();
        let invite = ICalendar::parse(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ext-1\r\nDTSTAMP:20260101T080000Z\r\n\
DTSTART;TZID=Europe/Paris:20260302T090000\r\nDTEND;TZID=Europe/Paris:20260302T100000\r\nSUMMARY:Comité\r\n\
ORGANIZER:mailto:alice@a.org\r\nATTENDEE:mailto:moi@x.fr\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .unwrap();
        let put = |s: Option<&ICalendar>| scheduling::merge_request(s, &invite).into();
        let id = file_by_uid(&db, "ext-1", put).await.unwrap().unwrap();
        // Une seconde lecture du même message ne change rien.
        assert_eq!(file_by_uid(&db, "ext-1", put).await.unwrap(), Some(id));
        let all = occurrences(&db, day("2026-03-02"), day("2026-03-03"), paris, &[])
            .await
            .unwrap();
        assert_eq!(all.len(), 3);
        // Conflits : le rendez-vous « occupé », ni l'invitation elle-même ni l'événement « libre ».
        let at = |h: u32| crate::invite::When {
            at: Utc
                .with_ymd_and_hms(2026, 3, 2, h, 0, 0)
                .unwrap()
                .timestamp_millis(),
            floating: false,
        };
        let busy = busy_during(&db, at(8), at(9), paris, Some(id))
            .await
            .unwrap();
        assert_eq!(
            busy.iter().map(|o| o.summary.as_str()).collect::<Vec<_>>(),
            ["Dentiste"]
        );
        // Sans compte qui y soit invité : pas de réponse possible.
        assert!(rsvp(&db, id, crate::invite::Reply::Accepted, &[], &[])
            .await
            .is_err());
        assert!(file_by_uid(&db, "ext-1", |_| Filing::Remove)
            .await
            .unwrap()
            .is_none());
        assert!(file_by_uid(&db, "ext-1", |_| Filing::Keep)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn creation_modification_suppression() {
        let db = db().await;
        let paris = "Europe/Paris";
        let mut d = draft("Sport", "2026-03-02T18:00", "2026-03-02T19:00");
        d.repeat = Some(ics::Repeat {
            freq: ics::Freq::Weekly,
            interval: 1,
            count: Some(4),
            until: None,
            by_day: vec![],
            by_month_day: vec![],
        });
        d.alarms = vec![edit::Alarm { minutes: 30 }];
        let (id, notices) = create_event(&db, &d, paris, &[]).await.unwrap();
        assert!(notices.is_empty());
        let week = |o: &[EventOccurrence]| o.iter().map(|o| o.start.clone()).collect::<Vec<_>>();
        let all = occurrences(&db, day("2026-03-01"), day("2026-04-01"), paris, &[])
            .await
            .unwrap();
        assert_eq!(all.len(), 4);
        let detail = detail(&db, id, all[0].comp, &[]).await.unwrap();
        assert_eq!(detail.alarms, vec![edit::Alarm { minutes: 30 }]);
        assert_eq!(detail.repeat.as_ref().and_then(|r| r.count), Some(4));
        // Une occurrence déplacée, puis la suite dans un autre agenda.
        let rid = all[1].rid.clone();
        let mut moved = d.clone();
        (moved.start, moved.end) = ("2026-03-10T07:00".into(), "2026-03-10T08:00".into());
        update_event(
            &db,
            id,
            rid.as_deref(),
            edit::Scope::This,
            &moved,
            paris,
            &[],
        )
        .await
        .unwrap();
        let other = create_calendar(&db, "Perso", "#22c55e").await.unwrap();
        let mut tail = d.clone();
        tail.calendar_id = other;
        (tail.start, tail.end) = ("2026-03-16T20:00".into(), "2026-03-16T21:00".into());
        let all = occurrences(&db, day("2026-03-01"), day("2026-04-01"), paris, &[])
            .await
            .unwrap();
        let (new_id, _) = update_event(
            &db,
            id,
            all[2].rid.as_deref(),
            edit::Scope::Following,
            &tail,
            paris,
            &[],
        )
        .await
        .unwrap();
        assert_ne!(new_id, id);
        let all = occurrences(&db, day("2026-03-01"), day("2026-04-01"), paris, &[])
            .await
            .unwrap();
        assert_eq!(
            week(&all),
            [
                "2026-03-02T18:00",
                "2026-03-10T07:00",
                "2026-03-16T20:00",
                "2026-03-23T20:00"
            ]
        );
        assert_eq!(all[3].calendar_id, other);
        delete_event(&db, new_id, all[3].rid.as_deref(), edit::Scope::This, &[])
            .await
            .unwrap();
        delete_event(&db, id, all[0].rid.as_deref(), edit::Scope::All, &[])
            .await
            .unwrap();
        let all = occurrences(&db, day("2026-03-01"), day("2026-04-01"), paris, &[])
            .await
            .unwrap();
        assert_eq!(week(&all), ["2026-03-16T20:00"]);
        // Fin avant début, lien non web : refusés.
        assert!(create_event(
            &db,
            &draft("x", "2026-03-02T18:00", "2026-03-02T17:00"),
            paris,
            &[]
        )
        .await
        .is_err());
        let mut bad = draft("x", "2026-03-02T18:00", "2026-03-02T19:00");
        bad.url = Some("javascript:alert(1)".into());
        assert!(create_event(&db, &bad, paris, &[]).await.is_err());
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
            occurrences(&db, day("2026-03-01"), day("2026-03-08"), "UTC", &[])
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
        let occ = occurrences(
            &db,
            day("2027-01-04"),
            day("2027-01-11"),
            "Europe/Paris",
            &[],
        )
        .await
        .unwrap();
        eprintln!("{} occurrences en {:?}", occ.len(), t.elapsed());
    }
}
