//! Microsoft Graph (agendas d'Outlook.com et de Microsoft 365). Graph n'a pas d'iCalendar : l'événement est
//! reconstruit depuis ses champs par l'éditeur d'événements (`edit::create`, puis ses exceptions et occurrences
//! supprimées, lues dans `instances`), et renvoyé champ par champ. L'UID est l'`iCalUId` de Graph (le même que dans
//! les invitations reçues par courrier). Lecture : liste des étiquettes de chaque agenda comparée à celles connues,
//! seuls les événements changés sont relus. Écriture : POST / PATCH conditionnel (`If-Match`) / DELETE ; les
//! occurrences modifiées ou supprimées ici le sont sur leur instance Graph. Le serveur envoie lui-même invitations
//! et réponses (accept / decline).

use std::collections::HashMap;

use calcard::common::timezone::Tz;
use calcard::icalendar::{ICalendar, ICalendarParticipationStatus, ICalendarProperty as P};
use chrono::{DateTime, Datelike, NaiveDateTime, TimeDelta, TimeZone, Utc};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::Events;
use crate::calendar::edit::{self, Alarm, Fields, Form, Scope, Timing};
use crate::calendar::ics::{self, Freq, Repeat, RepeatDay, Weekday};
use crate::dav::Auth;
use crate::error::Result;
use crate::invite::{PartStat, Person};
use crate::sync_accounts::graph::{self, failed, segment, Api, Sent};
use crate::sync_accounts::store::{self, LocalCollection, RemoteCollection};
use crate::sync_accounts::SyncAccount;

/// Pages de réponses suivies au plus pour une liste.
const MAX_PAGES: usize = 500;
/// Au-delà de ce nombre d'événements changés, la relecture se fait par pages plutôt qu'un par un.
const ONE_BY_ONE: usize = 40;
/// Fenêtre où les exceptions d'une série sont cherchées (`instances`), autour d'aujourd'hui.
const PAST_DAYS: i64 = 366;
const FUTURE_DAYS: i64 = 2 * 366;
const FIELDS: &str = "id,iCalUId,subject,body,start,end,isAllDay,location,showAs,isReminderOn,\
    reminderMinutesBeforeStart,organizer,attendees,recurrence,type,originalStartTimeZone,onlineMeeting";
/// Heures rendues en UTC (ramenées ensuite au fuseau de l'événement), description en texte.
const PREFER: &str = "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";

fn events_path(calendar: &str) -> String {
    format!("/me/calendars/{}/events", segment(calendar))
}

pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: &Auth) -> Result<()> {
    let api = Api::new(a, auth)?.prefer(PREFER);
    // Notre adresse chez Microsoft (organisateur, participant) et le fuseau de la boîte (heures flottantes).
    let me = api.get("/me?$select=mail,userPrincipalName").await?;
    let mine: Vec<String> = ["mail", "userPrincipalName"]
        .iter()
        .filter_map(|k| me[*k].as_str().map(str::to_string))
        .collect();
    super::set_addresses(db, &a.id, &mine).await?;
    let mine: Vec<String> = mine.iter().map(|m| m.to_lowercase()).collect();
    let zone = api
        .get("/me/mailboxSettings/timeZone")
        .await
        .ok()
        .and_then(|v| v["value"].as_str().and_then(|z| z.parse::<Tz>().ok()))
        .and_then(|z| z.name().map(|n| n.to_string()))
        .unwrap_or_else(|| "UTC".to_string());

    let calendars = api
        .all(
            "/me/calendars?$select=id,name,hexColor,canEdit&$top=100",
            MAX_PAGES,
        )
        .await?;
    let remote: Vec<RemoteCollection> = calendars
        .iter()
        .filter_map(|c| {
            Some(RemoteCollection {
                read_only: c["canEdit"] == Value::Bool(false),
                color: c["hexColor"]
                    .as_str()
                    .filter(|h| !h.is_empty())
                    .map(str::to_string),
                server_schedules: true,
                ..RemoteCollection::new(c["id"].as_str()?, c["name"].as_str().map(str::to_string))
            })
        })
        .collect();
    let local = store::reconcile::<Events>(db, &a.id, &remote).await?;
    let mut errors = store::FirstError::default();
    for c in &local {
        let r = async {
            if !c.read_only {
                push(db, &api, c, &mine, &zone).await?;
            }
            pull(db, &api, c).await
        }
        .await;
        errors.note(c.id, r);
    }
    errors.finish()
}

// ---------------------------------------------------------------------------------------------------------------
// Lecture

async fn pull(db: &SqlitePool, api: &Api, c: &LocalCollection) -> Result<()> {
    let path = events_path(&c.remote);
    let listed = api
        .all(&format!("{path}?$select=id&$top=250"), MAX_PAGES)
        .await?;
    let known = store::known::<Events>(db, c.id).await?;
    let etag = |v: &Value| v["@odata.etag"].as_str().map(str::to_string);
    let changed: Vec<&Value> = listed
        .iter()
        .filter(|v| {
            v["id"]
                .as_str()
                .is_some_and(|id| known.get(id).is_none_or(|k| k.is_none() || *k != etag(v)))
        })
        .collect();
    let events: Vec<Value> = if changed.len() > ONE_BY_ONE {
        let wanted: std::collections::HashSet<&str> =
            changed.iter().filter_map(|v| v["id"].as_str()).collect();
        api.all(&format!("{path}?$select={FIELDS}&$top=100"), MAX_PAGES)
            .await?
            .into_iter()
            .filter(|v| v["id"].as_str().is_some_and(|id| wanted.contains(id)))
            .collect()
    } else {
        let mut out = Vec::new();
        for v in &changed {
            let Some(id) = v["id"].as_str() else { continue };
            match api
                .send(
                    Method::GET,
                    &format!("/me/events/{}?$select={FIELDS}", segment(id)),
                    None,
                    None,
                )
                .await?
            {
                (s, ev) if s.is_success() => out.push(ev),
                (StatusCode::NOT_FOUND, _) => {}
                (s, _) => return Err(failed(s)),
            }
        }
        out
    };
    for ev in &events {
        let Some(id) = ev["id"].as_str() else {
            continue;
        };
        let Some(cal) = to_ical(api, ev).await? else {
            tracing::warn!(event = %id, "unreadable Graph event skipped");
            continue;
        };
        store::store_remote::<Events>(db, c.id, id, etag(ev).as_deref(), &cal.to_string()).await?;
    }
    let present: Vec<&str> = listed.iter().filter_map(|v| v["id"].as_str()).collect();
    store::drop_missing::<Events>(db, c.id, &present).await
}

/// Heure d'un `dateTimeTimeZone` rendu en UTC.
fn utc_of(v: &Value) -> Option<DateTime<Utc>> {
    let text = v["dateTime"].as_str()?;
    let at = NaiveDateTime::parse_from_str(text.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()?;
    Some(at.and_utc())
}

/// Forme et fuseau des heures d'un événement Graph (`originalStartTimeZone` : nom Windows ou IANA).
fn form_of(ev: &Value) -> (Form, Tz) {
    if ev["isAllDay"] == Value::Bool(true) {
        return (Form::Date, Tz::Floating);
    }
    match ev["originalStartTimeZone"]
        .as_str()
        .and_then(|z| z.parse::<Tz>().ok())
        .filter(|z| !z.is_floating() && !z.is_utc())
    {
        Some(tz) => match tz.name() {
            Some(name) => (Form::Zoned(name.to_string()), tz),
            None => (Form::Utc, Tz::UTC),
        },
        None => (Form::Utc, Tz::UTC),
    }
}

fn timing(ev: &Value, form: &Form, tz: &Tz) -> Option<Timing> {
    let (start, end) = (utc_of(&ev["start"])?, utc_of(&ev["end"])?);
    let wall = |at: DateTime<Utc>| match form {
        // Journée entière : la date telle quelle (Graph ne la décale pas).
        Form::Date => at.naive_utc(),
        _ => tz.from_utc_datetime(&at.naive_utc()).naive_local(),
    };
    Some(Timing {
        form: form.clone(),
        start: wall(start),
        end: wall(end).max(wall(start)),
    })
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|t| !t.is_empty())
}

fn person(v: &Value) -> Option<Person> {
    let addr = text(&v["emailAddress"]["address"])?;
    Some(Person {
        email: addr.to_lowercase(),
        name: text(&v["emailAddress"]["name"]).map(str::to_string),
    })
}

/// Champs d'un événement (ou d'une exception) Graph pour l'éditeur d'événements.
struct GraphFields {
    summary: String,
    location: Option<String>,
    description: Option<String>,
    url: Option<String>,
    timing: Timing,
    alarms: Vec<Alarm>,
    busy: bool,
}

fn fields(ev: &Value, form: &Form, tz: &Tz) -> Option<GraphFields> {
    Some(GraphFields {
        summary: text(&ev["subject"]).unwrap_or_default().to_string(),
        location: text(&ev["location"]["displayName"]).map(str::to_string),
        description: text(&ev["body"]["content"]).map(str::to_string),
        url: text(&ev["onlineMeeting"]["joinUrl"]).map(str::to_string),
        timing: timing(ev, form, tz)?,
        alarms: if ev["isReminderOn"] == Value::Bool(true) {
            vec![Alarm {
                minutes: ev["reminderMinutesBeforeStart"].as_i64().unwrap_or(15) as i32,
            }]
        } else {
            vec![]
        },
        busy: !matches!(
            ev["showAs"].as_str(),
            Some("free") | Some("workingElsewhere")
        ),
    })
}

fn partstat(response: Option<&str>) -> ICalendarParticipationStatus {
    match response {
        Some("accepted" | "organizer") => ICalendarParticipationStatus::Accepted,
        Some("tentativelyAccepted") => ICalendarParticipationStatus::Tentative,
        Some("declined") => ICalendarParticipationStatus::Declined,
        _ => ICalendarParticipationStatus::NeedsAction,
    }
}

/// Objet iCalendar d'un événement Graph (série : avec ses exceptions et occurrences supprimées).
async fn to_ical(api: &Api, ev: &Value) -> Result<Option<ICalendar>> {
    let Some(uid) = text(&ev["iCalUId"]).or_else(|| text(&ev["id"])) else {
        return Ok(None);
    };
    let (form, tz) = form_of(ev);
    let Some(f) = fields(ev, &form, &tz) else {
        return Ok(None);
    };
    let repeat = repeat_of(&ev["recurrence"]);
    let organizer = person(&ev["organizer"]);
    let attendees: Vec<(Person, Option<&str>)> = ev["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((person(a)?, a["status"]["response"].as_str())))
        .collect();
    let people: Vec<Person> = attendees.iter().map(|(p, _)| p.clone()).collect();
    let now = Utc::now();
    let mut cal = edit::create(
        uid,
        &Fields {
            summary: &f.summary,
            location: f.location.as_deref(),
            description: f.description.as_deref(),
            url: f.url.as_deref(),
            timing: f.timing.clone(),
            repeat: repeat.as_ref(),
            alarms: &f.alarms,
            busy: f.busy,
            attendees: match (&organizer, people.is_empty()) {
                (Some(o), false) => Some((o, &people)),
                _ => None,
            },
        },
        now,
    );
    // Réponses des participants.
    if let Some(master) = ics::master_id(&cal) {
        for (p, response) in &attendees {
            crate::calendar::scheduling::set_partstat(
                &mut cal.components[master],
                &p.email,
                partstat(*response),
            );
        }
    }
    if repeat.is_some() && ev["type"] == "seriesMaster" {
        cal = with_instances(api, ev, cal, &form, &tz).await?;
    }
    Ok(Some(cal))
}

/// Exceptions (instances modifiées) et occurrences supprimées d'une série, dans la fenêtre autour d'aujourd'hui.
async fn with_instances(
    api: &Api,
    ev: &Value,
    mut cal: ICalendar,
    form: &Form,
    tz: &Tz,
) -> Result<ICalendar> {
    let Some(id) = ev["id"].as_str() else {
        return Ok(cal);
    };
    let now = Utc::now();
    let (from, to) = (
        now - TimeDelta::days(PAST_DAYS),
        now + TimeDelta::days(FUTURE_DAYS),
    );
    let instances = api
        .all(
            &format!(
                "/me/events/{}/instances?startDateTime={}&endDateTime={}&$select={FIELDS},originalStart&$top=200",
                segment(id),
                from.format("%Y-%m-%dT%H:%M:%SZ"),
                to.format("%Y-%m-%dT%H:%M:%SZ"),
            ),
            MAX_PAGES,
        )
        .await?;
    // Origine de chaque instance, dans la forme de la série.
    let rid_of = |v: &Value| Some(form.text(origin(v, form, tz)?));
    let mut present: HashMap<String, &Value> = HashMap::new();
    for v in &instances {
        if let Some(rid) = rid_of(v) {
            present.insert(rid, v);
        }
    }
    for (rid, v) in &present {
        if v["type"] != "exception" {
            continue;
        }
        let Some(f) = fields(v, form, tz) else {
            continue;
        };
        let edited = edit::update(
            &cal,
            Some(rid),
            Scope::This,
            &Fields {
                summary: &f.summary,
                location: f.location.as_deref(),
                description: f.description.as_deref(),
                url: f.url.as_deref(),
                timing: f.timing.clone(),
                repeat: None,
                alarms: &f.alarms,
                busy: f.busy,
                attendees: None,
            },
            "",
            now,
        );
        if let Ok(e) = edited {
            cal = e.object;
        }
    }
    // Occurrences attendues dans la fenêtre sans instance Graph : supprimées de la série.
    let display = match tz {
        Tz::Floating => Tz::UTC,
        z => *z,
    };
    let expected: Vec<String> = ics::occurrences(&cal, display, from, to)
        .into_iter()
        .filter_map(|o| o.rid)
        .collect();
    for rid in expected.iter().filter(|r| !present.contains_key(*r)) {
        if let Ok(Some(kept)) = edit::delete(&cal, Some(rid), Scope::This, now) {
            cal = kept;
        }
    }
    Ok(cal)
}

/// Origine d'une instance Graph (`originalStart`, en UTC) en heure murale de la série, comme ses `RECURRENCE-ID`
/// et `EXDATE`.
fn origin(v: &Value, form: &Form, tz: &Tz) -> Option<NaiveDateTime> {
    let at = DateTime::parse_from_rfc3339(v["originalStart"].as_str()?)
        .ok()?
        .with_timezone(&Utc);
    Some(match form {
        Form::Date | Form::Utc => at.naive_utc(),
        Form::Zoned(_) | Form::Floating => tz.from_utc_datetime(&at.naive_utc()).naive_local(),
    })
}

const DAYS: [(Weekday, &str); 7] = [
    (Weekday::Mo, "monday"),
    (Weekday::Tu, "tuesday"),
    (Weekday::We, "wednesday"),
    (Weekday::Th, "thursday"),
    (Weekday::Fr, "friday"),
    (Weekday::Sa, "saturday"),
    (Weekday::Su, "sunday"),
];
const INDEX: [(i16, &str); 5] = [
    (1, "first"),
    (2, "second"),
    (3, "third"),
    (4, "fourth"),
    (-1, "last"),
];

/// Règle d'une répétition Graph (`patternedRecurrence`).
fn repeat_of(r: &Value) -> Option<Repeat> {
    let p = &r["pattern"];
    let range = &r["range"];
    let kind = p["type"].as_str()?;
    let days: Vec<Weekday> = p["daysOfWeek"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            DAYS.iter()
                .find(|(_, n)| Some(*n) == d.as_str())
                .map(|(w, _)| *w)
        })
        .collect();
    let nth = p["index"]
        .as_str()
        .and_then(|i| INDEX.iter().find(|(_, n)| *n == i).map(|(k, _)| *k));
    let interval = p["interval"]
        .as_u64()
        .unwrap_or(1)
        .clamp(1, u16::MAX as u64) as u16;
    let month_day = p["dayOfMonth"]
        .as_i64()
        .filter(|d| (1..=31).contains(d))
        .map(|d| d as i8);
    let (freq, by_day, by_month_day) = match kind {
        "daily" => (Freq::Daily, vec![], vec![]),
        "weekly" => (
            Freq::Weekly,
            days.iter()
                .map(|d| RepeatDay { nth: None, day: *d })
                .collect(),
            vec![],
        ),
        "absoluteMonthly" => (Freq::Monthly, vec![], month_day.into_iter().collect()),
        "relativeMonthly" => (
            Freq::Monthly,
            days.iter()
                .map(|d| RepeatDay {
                    nth: nth.or(Some(1)),
                    day: *d,
                })
                .collect(),
            vec![],
        ),
        "absoluteYearly" | "relativeYearly" => (Freq::Yearly, vec![], vec![]),
        _ => return None,
    };
    Some(Repeat {
        freq,
        interval,
        count: (range["type"] == "numbered")
            .then(|| range["numberOfOccurrences"].as_u64().map(|n| n as u32))
            .flatten(),
        until: (range["type"] == "endDate")
            .then(|| range["endDate"].as_str().map(str::to_string))
            .flatten(),
        by_day,
        by_month_day,
    })
}

/// Répétition Graph d'une règle (ce que Graph ne sait pas dire, à l'heure près par exemple, n'est pas envoyé).
fn recurrence(r: &Repeat, start: NaiveDateTime) -> Option<Value> {
    let day_name = |w: Weekday| DAYS.iter().find(|(d, _)| *d == w).map(|(_, n)| *n);
    let start_day = DAYS[start.weekday().num_days_from_monday() as usize].1;
    let days: Vec<&str> = if r.by_day.is_empty() {
        vec![start_day]
    } else {
        r.by_day.iter().filter_map(|d| day_name(d.day)).collect()
    };
    let mut pattern = json!({ "interval": r.interval.max(1) });
    match r.freq {
        Freq::Daily => pattern["type"] = json!("daily"),
        Freq::Weekly => {
            pattern["type"] = json!("weekly");
            pattern["daysOfWeek"] = json!(days);
            pattern["firstDayOfWeek"] = json!("monday");
        }
        Freq::Monthly => match r.by_day.first() {
            Some(RepeatDay { nth, day }) => {
                pattern["type"] = json!("relativeMonthly");
                pattern["daysOfWeek"] = json!([day_name(*day)]);
                pattern["index"] = json!(INDEX
                    .iter()
                    .find(|(k, _)| Some(*k) == *nth)
                    .map_or("first", |(_, n)| *n));
            }
            None => {
                pattern["type"] = json!("absoluteMonthly");
                pattern["dayOfMonth"] = json!(r
                    .by_month_day
                    .first()
                    .map_or(start.day() as i64, |d| *d as i64));
            }
        },
        Freq::Yearly => {
            pattern["type"] = json!("absoluteYearly");
            pattern["dayOfMonth"] = json!(start.day());
            pattern["month"] = json!(start.month());
        }
        Freq::Hourly | Freq::Minutely | Freq::Secondly => return None,
    }
    let start_date = start.format("%Y-%m-%d").to_string();
    let range = match (&r.until, r.count) {
        (Some(until), _) => json!({ "type": "endDate", "startDate": start_date, "endDate": until }),
        (None, Some(n)) => {
            json!({ "type": "numbered", "startDate": start_date, "numberOfOccurrences": n })
        }
        (None, None) => json!({ "type": "noEnd", "startDate": start_date }),
    };
    Some(json!({ "pattern": pattern, "range": range }))
}

// ---------------------------------------------------------------------------------------------------------------
// Écriture

/// `dateTimeTimeZone` Graph d'une heure murale.
fn graph_time(at: NaiveDateTime, zone: &str) -> Value {
    json!({ "dateTime": at.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": zone })
}

/// Fuseau Graph d'une forme d'heures (`floating` : fuseau de la boîte, Graph n'a pas d'heure flottante).
fn zone_of(form: &Form, floating: &str) -> String {
    match form {
        Form::Zoned(name) => name.clone(),
        Form::Floating => floating.to_string(),
        Form::Date | Form::Utc => "UTC".to_string(),
    }
}

/// Champs Graph d'un composant (événement principal ou exception). `own` : on l'organise (participants compris).
fn to_graph(cal: &ICalendar, comp: usize, own: bool, floating: &str) -> Option<Value> {
    let c = &cal.components[comp];
    let t = edit::timing_of(cal, c)?;
    let zone = zone_of(&t.form, floating);
    let txt = |p: P| crate::invite::text(c, p);
    let alarm = edit::alarms(cal, comp as u32)
        .into_iter()
        .map(|a| a.minutes)
        .find(|m| *m >= 0);
    let mut out = json!({
        "showAs": if c.transparency() == Some(&calcard::icalendar::ICalendarTransparency::Transparent) { "free" } else { "busy" },
        "isReminderOn": alarm.is_some(),
    });
    if let Some(m) = alarm {
        out["reminderMinutesBeforeStart"] = json!(m);
    }
    if !own {
        // Invitation reçue : seuls nos réglages (rappel, disponibilité) se changent.
        return Some(out);
    }
    out["subject"] = json!(txt(P::Summary).unwrap_or_default());
    out["body"] =
        json!({ "contentType": "text", "content": txt(P::Description).unwrap_or_default() });
    out["location"] = json!({ "displayName": txt(P::Location).unwrap_or_default() });
    out["isAllDay"] = json!(t.form == Form::Date);
    out["start"] = graph_time(t.start, &zone);
    out["end"] = graph_time(t.end, &zone);
    out["attendees"] = json!(crate::invite::attendees(c)
        .into_iter()
        .map(|a| json!({
            "type": "required",
            "emailAddress": { "address": a.person.email, "name": a.person.name.unwrap_or_default() },
        }))
        .collect::<Vec<_>>());
    if !c.has_property(&P::RecurrenceId) {
        let tz = t.form.tz(cal);
        out["recurrence"] = ics::rrule(c)
            .map(|r| ics::repeat(r, &tz))
            .and_then(|r| recurrence(&r, t.start))
            .unwrap_or(Value::Null);
    }
    Some(out)
}

/// Notre réponse à une invitation (participant qui est l'une de nos adresses).
fn my_answer(cal: &ICalendar, comp: usize, mine: &[String]) -> Option<PartStat> {
    crate::invite::attendees(&cal.components[comp])
        .into_iter()
        .find(|a| crate::calendar::ours(mine, &a.person.email))
        .map(|a| a.status)
}

async fn push(
    db: &SqlitePool,
    api: &Api,
    c: &LocalCollection,
    mine: &[String],
    floating: &str,
) -> Result<()> {
    graph::push_tombstones::<Events>(db, api, c.id, "/me/events").await?;
    for d in store::dirty::<Events>(db, c.id).await? {
        let Ok(cal) = ICalendar::parse(&d.body) else {
            store::conflict::<Events>(db, d.id).await?;
            continue;
        };
        let Some(master) = ics::master_id(&cal) else {
            store::conflict::<Events>(db, d.id).await?;
            continue;
        };
        let own = cal.components[master]
            .property(&P::Organizer)
            .and_then(crate::invite::address)
            .is_none_or(|o| crate::calendar::ours(mine, &o));
        let Some(body) = to_graph(&cal, master, own, floating) else {
            store::conflict::<Events>(db, d.id).await?;
            continue;
        };
        let create = events_path(&c.remote);
        match graph::send_item::<Events>(db, api, c.id, &d, &create, "/me/events", &body).await? {
            Sent::Stored(id, etag) => {
                if !own {
                    answer(api, &id, &cal, master, mine).await?;
                }
                if ics::rrule(&cal.components[master]).is_some() {
                    push_occurrences(api, &id, &cal, own, floating).await?;
                }
                store::pushed::<Events>(db, &d, &id, etag.as_deref()).await?;
            }
            Sent::Skipped => {}
            Sent::ReadOnly => return Ok(()),
        }
    }
    Ok(())
}

/// Notre réponse à une invitation, si elle diffère de celle que Graph connaît : c'est Graph qui prévient
/// l'organisateur.
async fn answer(api: &Api, id: &str, cal: &ICalendar, comp: usize, mine: &[String]) -> Result<()> {
    let action = match my_answer(cal, comp, mine) {
        Some(PartStat::Accepted) => ("accept", "accepted"),
        Some(PartStat::Tentative) => ("tentativelyAccept", "tentativelyAccepted"),
        Some(PartStat::Declined) => ("decline", "declined"),
        _ => return Ok(()),
    };
    let current = api
        .get(&format!(
            "/me/events/{}?$select=responseStatus",
            segment(id)
        ))
        .await?;
    if current["responseStatus"]["response"] == action.1 {
        return Ok(());
    }
    let (s, _) = api
        .send(
            Method::POST,
            &format!("/me/events/{}/{}", segment(id), action.0),
            Some(&json!({ "sendResponse": true })),
            None,
        )
        .await?;
    if s.is_success() {
        Ok(())
    } else {
        Err(failed(s))
    }
}

/// Exceptions et occurrences supprimées d'une série, reportées sur ses instances Graph.
async fn push_occurrences(
    api: &Api,
    id: &str,
    cal: &ICalendar,
    own: bool,
    floating: &str,
) -> Result<()> {
    let Some(master) = ics::master_id(cal) else {
        return Ok(());
    };
    let form = Form::of(cal.components[master].property(&P::Dtstart));
    let tz = form.tz(cal);
    let overrides: Vec<usize> = cal
        .components
        .iter()
        .enumerate()
        .filter(|(_, c)| ics::is_event(c) && c.has_property(&P::RecurrenceId))
        .map(|(i, _)| i)
        .collect();
    let exdates: Vec<NaiveDateTime> = cal.components[master]
        .entries
        .iter()
        .filter(|e| e.name == P::Exdate)
        .flat_map(|e| e.values.iter())
        .filter_map(|v| v.as_partial_date_time().and_then(ics::wall))
        .collect();
    if overrides.is_empty() && exdates.is_empty() {
        return Ok(());
    }
    let now = Utc::now();
    let (from, to) = (
        now - TimeDelta::days(PAST_DAYS),
        now + TimeDelta::days(FUTURE_DAYS),
    );
    let instances = api
        .all(
            &format!(
                "/me/events/{}/instances?startDateTime={}&endDateTime={}&$select=id,originalStart&$top=200",
                segment(id),
                from.format("%Y-%m-%dT%H:%M:%SZ"),
                to.format("%Y-%m-%dT%H:%M:%SZ"),
            ),
            MAX_PAGES,
        )
        .await?;
    // Instance Graph de chaque origine d'occurrence.
    let by_key: HashMap<NaiveDateTime, &str> = instances
        .iter()
        .filter_map(|v| Some((origin(v, &form, &tz)?, v["id"].as_str()?)))
        .collect();
    for key in &exdates {
        if let Some(instance) = by_key.get(key) {
            let (s, _) = api
                .send(
                    Method::DELETE,
                    &format!("/me/events/{}", segment(instance)),
                    None,
                    None,
                )
                .await?;
            if !(s.is_success() || s == StatusCode::NOT_FOUND) {
                return Err(failed(s));
            }
        }
    }
    for comp in overrides {
        let Some(key) = cal.components[comp]
            .property(&P::RecurrenceId)
            .and_then(|e| e.values.first())
            .and_then(|v| v.as_partial_date_time())
            .and_then(ics::wall)
        else {
            continue;
        };
        let (Some(instance), Some(mut body)) =
            (by_key.get(&key), to_graph(cal, comp, own, floating))
        else {
            continue;
        };
        if let Some(o) = body.as_object_mut() {
            o.remove("attendees");
            o.remove("recurrence");
        }
        let (s, _) = api
            .send(
                Method::PATCH,
                &format!("/me/events/{}", segment(instance)),
                Some(&body),
                None,
            )
            .await?;
        if !(s.is_success() || s == StatusCode::NOT_FOUND) {
            return Err(failed(s));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repetitions_aller_retour() {
        let start =
            NaiveDateTime::parse_from_str("2026-01-05T09:00:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        for r in [
            Repeat {
                freq: Freq::Weekly,
                interval: 2,
                count: Some(10),
                until: None,
                by_day: vec![
                    RepeatDay {
                        nth: None,
                        day: Weekday::Mo,
                    },
                    RepeatDay {
                        nth: None,
                        day: Weekday::Th,
                    },
                ],
                by_month_day: vec![],
            },
            Repeat {
                freq: Freq::Monthly,
                interval: 1,
                count: None,
                until: Some("2026-12-31".into()),
                by_day: vec![RepeatDay {
                    nth: Some(-1),
                    day: Weekday::Fr,
                }],
                by_month_day: vec![],
            },
            Repeat {
                freq: Freq::Monthly,
                interval: 3,
                count: None,
                until: None,
                by_day: vec![],
                by_month_day: vec![15],
            },
        ] {
            let g = recurrence(&r, start).unwrap();
            assert_eq!(repeat_of(&g).as_ref(), Some(&r), "{g}");
        }
        assert!(recurrence(
            &Repeat {
                freq: Freq::Hourly,
                interval: 1,
                count: None,
                until: None,
                by_day: vec![],
                by_month_day: vec![]
            },
            start
        )
        .is_none());
    }

    #[test]
    fn fuseau_windows_d_un_evenement() {
        let ev = json!({
            "originalStartTimeZone": "Romance Standard Time",
            "start": { "dateTime": "2026-01-05T08:00:00.0000000", "timeZone": "UTC" },
            "end": { "dateTime": "2026-01-05T09:00:00.0000000", "timeZone": "UTC" },
        });
        let (form, tz) = form_of(&ev);
        assert_eq!(form, Form::Zoned("Europe/Paris".into()));
        let t = timing(&ev, &form, &tz).unwrap();
        assert_eq!(t.start.format("%H:%M").to_string(), "09:00");
    }
}
