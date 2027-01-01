//! Rappels des événements (#14, A2) : à l'heure d'un `VALARM` affiché ou sonore, l'interface montre une notification
//! du système (plugin officiel). Comme les rappels de conversation, l'échéance n'est vérifiée qu'application ouverte,
//! toutes les 30 s ; au démarrage, seuls les rappels des 15 dernières minutes sont encore montrés (pas de rafale
//! après une longue absence). Agendas masqués : pas de rappel (comme Calendrier d'Apple).

use std::time::Duration;

use calcard::common::timezone::Tz;
use calcard::icalendar::{ICalendar, ICalendarProperty};
use chrono::{DateTime, Local, TimeDelta, TimeZone, Utc};
use serde::Serialize;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};
use ts_rs::TS;

use super::edit::{self, Form};
use super::ics;
use crate::error::Result;
use crate::AppState;

const TICK: Duration = Duration::from_secs(30);
const CATCH_UP: TimeDelta = TimeDelta::minutes(15);
/// Écart maximal entre un rappel et le début (celui qu'accepte `EventDraft`) : les occurrences lues l'encadrent.
const LEAD: TimeDelta = TimeDelta::days(61);
const LAST_KEY: &str = "calendar.alarms_fired";

/// Rappel à montrer (émis dans `calendar:alarm`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AlarmNotice {
    pub event_id: i64,
    /// Titre et lieu (texte de l'organisateur ou d'un fichier) ; absents quand l'application est verrouillée.
    pub summary: Option<String>,
    pub location: Option<String>,
    /// Début, en heure murale de cet ordinateur : `AAAA-MM-JJ` (journée entière) ou `AAAA-MM-JJTHH:MM`.
    pub start: String,
    pub all_day: bool,
}

/// Rappels dont l'heure tombe dans `(after, until]`.
pub async fn due(
    db: &SqlitePool,
    after: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<AlarmNotice>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT e.id, e.ics FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE c.visible = 1 AND e.has_alarms = 1 \
           AND e.first_start < ? AND (e.last_end IS NULL OR e.last_end > ?)",
    )
    .bind((until + LEAD).timestamp() + super::FLOATING_MARGIN)
    .bind((after - LEAD).timestamp() - super::FLOATING_MARGIN)
    .fetch_all(db)
    .await?;
    let mut out = Vec::new();
    for (id, text) in rows {
        let Ok(cal) = ICalendar::parse(&text) else {
            continue;
        };
        out.extend(due_in(id, &cal, after, until));
    }
    out.sort_by(|a, b| a.start.cmp(&b.start));
    Ok(out)
}

fn due_in(
    event_id: i64,
    cal: &ICalendar,
    after: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<AlarmNotice> {
    let mut out = Vec::new();
    // Lues en UTC : l'heure d'un événement à fuseau est alors l'instant ; une heure flottante ou une date est celle
    // de cet ordinateur.
    for o in ics::occurrences(cal, Tz::UTC, after - LEAD, until + LEAD) {
        let Some(comp) = cal.component_by_id(o.comp).filter(|_| !o.cancelled) else {
            continue;
        };
        let floating = matches!(
            Form::of(comp.property(&ICalendarProperty::Dtstart)),
            Form::Date | Form::Floating
        );
        let (start, local) = if floating {
            let at = Local
                .from_local_datetime(&o.start)
                .earliest()
                .map_or_else(|| o.start.and_utc(), |d| d.with_timezone(&Utc));
            (at, o.start)
        } else {
            let at = o.start.and_utc();
            (at, at.with_timezone(&Local).naive_local())
        };
        for a in edit::alarms(cal, o.comp) {
            let at = start - TimeDelta::minutes(i64::from(a.minutes));
            if at > after && at <= until {
                out.push(AlarmNotice {
                    event_id,
                    summary: crate::invite::text(comp, ICalendarProperty::Summary),
                    location: crate::invite::text(comp, ICalendarProperty::Location),
                    start: local
                        .format(if o.all_day {
                            "%Y-%m-%d"
                        } else {
                            "%Y-%m-%dT%H:%M"
                        })
                        .to_string(),
                    all_day: o.all_day,
                });
            }
        }
    }
    out
}

async fn last_fired(db: &SqlitePool) -> Option<DateTime<Utc>> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(LAST_KEY)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| DateTime::parse_from_rfc3339(&v).ok())
        .map(|d| d.with_timezone(&Utc))
}

async fn save_fired(db: &SqlitePool, at: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(LAST_KEY)
    .bind(at.to_rfc3339())
    .execute(db)
    .await?;
    Ok(())
}

/// Boucle des rappels : une vérification toutes les 30 s ; l'heure du dernier rappel montré est gardée (pas de
/// doublon après un redémarrage).
pub async fn run(app: AppHandle) {
    let state = app.state::<AppState>();
    let start = Utc::now();
    let mut last = last_fired(&state.db)
        .await
        .map_or(start - CATCH_UP, |d| d.max(start - CATCH_UP));
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let now = Utc::now();
        match due(&state.db, last, now).await {
            Ok(list) if list.is_empty() => {}
            Ok(list) => {
                let hidden = crate::lock::is_locked_or_missing(&app);
                for mut n in list {
                    if hidden {
                        (n.summary, n.location) = (None, None);
                    }
                    let _ = app.emit("calendar:alarm", n);
                }
                if let Err(e) = save_fired(&state.db, now).await {
                    tracing::warn!("calendar alarms: {e}");
                }
            }
            Err(e) => tracing::warn!("calendar alarms: {e}"),
        }
        last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn rappels_a_l_heure() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Paris:20260302T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=DAILY;COUNT=3\r\nSUMMARY:Point\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:x\r\nEND:VALARM\r\nBEGIN:VALARM\r\nACTION:EMAIL\r\nTRIGGER:-PT1H\r\nSUMMARY:x\r\nDESCRIPTION:x\r\nATTENDEE:mailto:a@x\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let cal = ICalendar::parse(text).unwrap();
        // 9 h à Paris en mars = 8 h UTC ; rappel 15 min avant.
        let hits = due_in(
            1,
            &cal,
            utc("2026-03-03T07:40:00Z"),
            utc("2026-03-03T07:45:00Z"),
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].summary.as_deref(), Some("Point"));
        assert!(hits[0].start.starts_with("2026-03-03T"));
        // Bornes : exclue au début, incluse à la fin ; le rappel par e-mail n'est pas montré.
        assert!(due_in(
            1,
            &cal,
            utc("2026-03-03T07:45:00Z"),
            utc("2026-03-03T07:50:00Z")
        )
        .is_empty());
        assert!(due_in(
            1,
            &cal,
            utc("2026-03-03T06:50:00Z"),
            utc("2026-03-03T07:10:00Z")
        )
        .is_empty());
        assert_eq!(
            due_in(
                1,
                &cal,
                utc("2026-03-01T00:00:00Z"),
                utc("2026-03-05T00:00:00Z")
            )
            .len(),
            3
        );
    }
}
