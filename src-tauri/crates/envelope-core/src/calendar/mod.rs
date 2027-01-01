//! Lecture de l'agenda : agendas, occurrences d'une période, recherche. Partagé par l'application et le serveur MCP
//! (qui n'écrit jamais : les objets, leur index et `events_fts` sont tenus par l'application).

pub mod ics;

use std::str::FromStr;

use calcard::common::timezone::Tz;
use calcard::icalendar::{ICalendar, ICalendarComponent, ICalendarProperty, ICalendarTransparency};
use chrono::{DateTime, Days, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::Result;

/// Agenda créé par la première migration, jamais supprimé.
pub const DEFAULT_CALENDAR: i64 = 1;

/// Marge des heures flottantes (lues comme UTC dans l'index) autour d'une période : tout fuseau tient dans ±15 h.
pub const FLOATING_MARGIN: i64 = 15 * 3600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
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
    /// Occupé (`TRANSP:OPAQUE`, par défaut) ou libre.
    pub busy: bool,
}

/// Une de nos adresses (`mine` : celles des comptes et de leurs alias) ?
pub fn ours(mine: &[String], email: &str) -> bool {
    mine.iter().any(|m| m.eq_ignore_ascii_case(email.trim()))
}

/// Organisé par quelqu'un d'autre : une invitation reçue.
pub fn invited(c: &ICalendarComponent, mine: &[String]) -> bool {
    c.property(&ICalendarProperty::Organizer)
        .and_then(ics::address)
        .is_some_and(|o| !ours(mine, o.as_str()))
}

/// Fuseau nommé (IANA, ou nom Windows / Outlook que calcard sait résoudre).
pub fn parse_tz(name: &str) -> Option<Tz> {
    Tz::from_str(name.trim()).ok()
}

/// Fuseau d'affichage (UTC s'il est inconnu).
pub fn display_tz(tz: &str) -> Tz {
    parse_tz(tz).unwrap_or(Tz::UTC)
}

/// Aujourd'hui dans ce fuseau (horloge du système).
pub fn today_in(tz: Tz) -> NaiveDate {
    Utc::now().with_timezone(&tz).date_naive()
}

/// Instant d'une heure murale dans ce fuseau (dans un saut d'heure d'été : l'instant qui suit).
fn instant(tz: Tz, at: NaiveDateTime) -> DateTime<Utc> {
    tz.from_local_datetime(&at)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(at + TimeDelta::hours(1)))
                .earliest()
        })
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| at.and_utc())
}

fn midnight(tz: Tz, day: NaiveDate) -> DateTime<Utc> {
    instant(tz, day.and_time(NaiveTime::MIN))
}

pub async fn calendars(db: &SqlitePool) -> Result<Vec<Calendar>> {
    sqlx::query_as(
        "SELECT c.id, c.sync_account_id, c.name, c.color, c.visible, c.read_only, \
                (c.id <> ? AND c.sync_account_id IS NULL) AS deletable, \
                (SELECT COUNT(*) FROM events e WHERE e.calendar_id = c.id) AS count \
         FROM calendars c ORDER BY c.sync_account_id IS NOT NULL, c.sync_account_id, c.name, c.id",
    )
    .bind(DEFAULT_CALENDAR)
    .fetch_all(db)
    .await
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    calendar_id: i64,
    ics: String,
    summary: String,
    location: Option<String>,
    recurring: bool,
    last_end: Option<i64>,
}

const ROW_COLS: &str = "e.id, e.calendar_id, e.ics, e.summary, e.location, e.recurring, e.last_end";

/// Occurrence rendue (`o` : une occurrence de l'objet `cal`, lu dans la ligne `row`).
fn occurrence(row: &Row, cal: &ICalendar, o: ics::Occurrence, mine: &[String]) -> EventOccurrence {
    let comp = cal.component_by_id(o.comp);
    let own = |p| comp.and_then(|c| ics::text(c, p));
    let fmt = if o.all_day {
        "%Y-%m-%d"
    } else {
        "%Y-%m-%dT%H:%M"
    };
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
        invited: ics::master(cal).is_some_and(|m| invited(m, mine)),
        busy: comp.is_none_or(|c| c.transparency() != Some(&ICalendarTransparency::Transparent)),
    }
}

/// Occurrences des agendas visibles entre deux dates (la seconde exclue), en heure murale de `tz`.
pub async fn occurrences(
    db: &SqlitePool,
    from: NaiveDate,
    to: NaiveDate,
    tz: Tz,
    mine: &[String],
) -> Result<Vec<EventOccurrence>> {
    let (start, end) = (midnight(tz, from), midnight(tz, to));
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW_COLS} FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE c.visible = 1 AND e.first_start < ? AND (e.last_end IS NULL OR e.last_end > ?)"
    )))
    .bind(end.timestamp() + FLOATING_MARGIN)
    .bind(start.timestamp() - FLOATING_MARGIN)
    .fetch_all(db)
    .await?;
    let mut out = Vec::new();
    for row in &rows {
        let Ok(cal) = ICalendar::parse(&row.ics) else {
            continue;
        };
        out.extend(
            ics::occurrences(&cal, tz, start, end)
                .into_iter()
                .map(|o| occurrence(row, &cal, o, mine)),
        );
    }
    out.sort_by(|a, b| (&a.start, &a.end).cmp(&(&b.start, &b.end)));
    Ok(out)
}

/// Événements lus par une recherche au plus (avant de chercher leur occurrence).
const SEARCH_CANDIDATES: i64 = 200;
/// Horizon de la prochaine (ou de la dernière) occurrence d'un événement trouvé.
const SEARCH_HORIZON: Days = Days::new(2 * 366);

/// Événements des agendas visibles dont le titre, le lieu, les notes ou les participants contiennent tous les mots de
/// `query` (préfixes, accents ignorés), chacun par une occurrence : la prochaine à partir de `today`, sinon la plus
/// récente. À venir d'abord (dans l'ordre), puis passés (du plus récent au plus ancien) ; au plus `limit`.
pub async fn search(
    db: &SqlitePool,
    query: &str,
    today: NaiveDate,
    tz: Tz,
    mine: &[String],
    limit: usize,
) -> Result<Vec<EventOccurrence>> {
    let Some(fts) = crate::search::build_fts_query(query) else {
        return Ok(vec![]);
    };
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW_COLS} FROM events_fts f JOIN events e ON e.id = f.rowid \
         JOIN calendars c ON c.id = e.calendar_id \
         WHERE events_fts MATCH ? AND c.visible = 1 ORDER BY f.rank LIMIT ?"
    )))
    .bind(fts)
    .bind(SEARCH_CANDIDATES)
    .fetch_all(db)
    .await?;
    let now = midnight(tz, today);
    let (mut upcoming, mut past) = (Vec::new(), Vec::new());
    for row in &rows {
        let Ok(cal) = ICalendar::parse(&row.ics) else {
            continue;
        };
        // Seule l'occurrence retenue est rendue ; les exceptions viennent après la série, d'où min / max.
        let live = |from, to| {
            ics::occurrences(&cal, tz, from, to)
                .into_iter()
                .filter(|o| !o.cancelled)
        };
        // Fin connue et passée (marge des heures flottantes) : rien à venir, inutile de chercher.
        let over = row
            .last_end
            .is_some_and(|t| t + FLOATING_MARGIN <= now.timestamp());
        let next = (!over)
            .then(|| live(now, midnight(tz, today + SEARCH_HORIZON)).min_by_key(|o| o.start))
            .flatten();
        if let Some(o) = next {
            upcoming.push(occurrence(row, &cal, o, mine));
            continue;
        }
        // Passé : dans les deux ans qui précèdent sa fin (ou aujourd'hui).
        let end = row
            .last_end
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .map_or(today, |d| d.date_naive() + Days::new(1))
            .min(today);
        if let Some(o) =
            live(midnight(tz, end - SEARCH_HORIZON), midnight(tz, end)).max_by_key(|o| o.start)
        {
            past.push(occurrence(row, &cal, o, mine));
        }
    }
    upcoming.sort_by(|a, b| a.start.cmp(&b.start));
    past.sort_by(|a, b| b.start.cmp(&a.start));
    upcoming.extend(past);
    upcoming.truncate(limit);
    Ok(upcoming)
}

/// Nos adresses (comptes, alias, adresses connues d'un serveur d'agenda), en minuscules : un événement qu'une autre
/// adresse organise est une invitation reçue.
pub async fn own_addresses(db: &SqlitePool) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT lower(email) FROM accounts UNION SELECT lower(email) FROM identities \
         UNION SELECT lower(j.value) FROM sync_accounts s, json_each(s.addresses) j WHERE s.addresses IS NOT NULL",
    )
    .fetch_all(db)
    .await
}

/// Ce qu'un événement dit de lui-même (événement principal de l'objet, ou l'exception `comp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventInfo {
    pub id: i64,
    pub calendar_id: i64,
    /// Composant lu (l'exception demandée, sinon l'événement principal).
    pub comp: u32,
    pub summary: String,
    pub location: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    /// Règle de répétition (`RRULE`, RFC 5545), telle quelle.
    pub rule: Option<String>,
    pub organizer: Option<ics::Person>,
    pub attendees: Vec<ics::Attendee>,
}

/// Fiche d'un événement lu : le composant `comp` s'il en est un, sinon l'événement principal.
pub fn info(id: i64, calendar_id: i64, cal: &ICalendar, comp: Option<u32>) -> Option<EventInfo> {
    let comp = comp
        .filter(|&i| cal.component_by_id(i).is_some_and(ics::is_event))
        .or_else(|| ics::master_id(cal).and_then(|i| u32::try_from(i).ok()))?;
    let c = cal.component_by_id(comp)?;
    let t = |p| ics::text(c, p);
    Some(EventInfo {
        id,
        calendar_id,
        comp,
        summary: t(ICalendarProperty::Summary).unwrap_or_default(),
        location: t(ICalendarProperty::Location),
        description: t(ICalendarProperty::Description),
        url: t(ICalendarProperty::Url),
        rule: ics::master(cal).and_then(ics::rrule).map(|r| r.to_string()),
        organizer: c
            .property(&ICalendarProperty::Organizer)
            .and_then(ics::person),
        attendees: ics::attendees(c),
    })
}

/// Un événement, lu dans son iCalendar (voir [`info`]).
pub async fn event(db: &SqlitePool, id: i64, comp: Option<u32>) -> Result<Option<EventInfo>> {
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT calendar_id, ics FROM events WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await?;
    Ok(row.and_then(|(calendar_id, text)| {
        info(id, calendar_id, &ICalendar::parse(&text).ok()?, comp)
    }))
}
