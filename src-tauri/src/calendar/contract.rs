//! Contrat des occurrences de l'agenda : le scénario `tests/contract/calendar_occurrences.json` est rejoué ici
//! contre le vrai moteur (création, exceptions, dépliage des règles), et par la démo (`calendarContract.test.ts`).
//! Toute évolution des règles de répétition, des exceptions ou de la recherche y ajoute un cas.

use super::{edit::Scope, CalendarChanges, EventDraft};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Deserialize)]
struct Scenario {
    tz: String,
    calendars: Vec<Cal>,
    events: Vec<Event>,
    changes: Vec<Change>,
    queries: Vec<Query>,
    searches: Vec<Search>,
}

#[derive(Deserialize)]
struct Cal {
    key: String,
    visible: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    key: String,
    calendar: String,
    summary: Option<String>,
    location: Option<String>,
    description: Option<String>,
    #[serde(default)]
    all_day: bool,
    start: String,
    end: String,
    repeat: Value,
}

#[derive(Deserialize)]
struct Change {
    event: String,
    occurrence: String,
    #[serde(rename = "move")]
    moved: Option<(String, String)>,
    #[serde(default)]
    delete: bool,
}

#[derive(Deserialize)]
struct Query {
    name: String,
    from: String,
    to: String,
    expect: Vec<(String, String, String)>,
}

#[derive(Deserialize)]
struct Search {
    name: String,
    query: String,
    today: String,
    expect: Vec<(String, String)>,
}

fn draft(e: &Event, calendar_id: i64, tz: &str, start: &str, end: &str) -> EventDraft {
    serde_json::from_value(json!({
        "calendarId": calendar_id, "summary": e.summary.as_deref().unwrap_or(&e.key), "location": e.location,
        "description": e.description, "url": null,
        "allDay": e.all_day, "start": start, "end": end, "timezone": if e.all_day { None } else { Some(tz) },
        "repeat": e.repeat, "alarms": [], "busy": true, "organizer": null, "attendees": [],
    }))
    .unwrap()
}

fn day(s: &str) -> chrono::NaiveDate {
    s.parse().unwrap()
}

#[tokio::test]
async fn le_moteur_respecte_le_contrat_des_occurrences() {
    let s: Scenario = serde_json::from_str(include_str!(
        "../../tests/contract/calendar_occurrences.json"
    ))
    .unwrap();
    let db = crate::db::init_memory().await.unwrap();
    let mut calendars = HashMap::new();
    for c in &s.calendars {
        let id = super::create_calendar(&db, &c.key, "#3b82f6")
            .await
            .unwrap();
        let changes = CalendarChanges {
            name: None,
            color: None,
            visible: Some(c.visible),
        };
        super::update_calendar(&db, id, &changes).await.unwrap();
        calendars.insert(c.key.as_str(), id);
    }
    let mut ids = HashMap::new();
    for e in &s.events {
        let d = draft(e, calendars[e.calendar.as_str()], &s.tz, &e.start, &e.end);
        let (id, _) = super::create_event(&db, &d, &s.tz, &[]).await.unwrap();
        ids.insert(e.key.as_str(), (id, e));
    }
    for c in &s.changes {
        let (id, e) = ids[c.event.as_str()];
        let d = day(&c.occurrence[..10]);
        let all = super::occurrences(&db, d, d.succ_opt().unwrap(), super::display_tz(&s.tz), &[])
            .await
            .unwrap();
        let occ = all
            .iter()
            .find(|o| o.event_id == id && o.start == c.occurrence)
            .unwrap_or_else(|| panic!("occurrence {} of {}", c.occurrence, c.event));
        let rid = occ.rid.as_deref();
        if let Some((start, end)) = &c.moved {
            let d = draft(e, occ.calendar_id, &s.tz, start, end);
            super::update_event(&db, id, rid, Scope::This, &d, &s.tz, &[])
                .await
                .unwrap();
        } else if c.delete {
            super::delete_event(&db, id, rid, Scope::This, &[])
                .await
                .unwrap();
        }
    }
    let names: HashMap<i64, &str> = ids.iter().map(|(k, (id, _))| (*id, *k)).collect();
    for q in &s.queries {
        let mut got: Vec<(String, String, String)> =
            super::occurrences(&db, day(&q.from), day(&q.to), super::display_tz(&s.tz), &[])
                .await
                .unwrap()
                .into_iter()
                .map(|o| (names[&o.event_id].to_string(), o.start, o.end))
                .collect();
        got.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        assert_eq!(got, q.expect, "{}", q.name);
    }
    for q in &s.searches {
        let got: Vec<(String, String)> = super::search(
            &db,
            &q.query,
            day(&q.today),
            super::display_tz(&s.tz),
            &[],
            50,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|o| (names[&o.event_id].to_string(), o.start))
        .collect();
        assert_eq!(got, q.expect, "{}", q.name);
    }
}
