//! Essais de la synchro des agendas contre de faux serveurs (CalDAV, agenda publié, JMAP Calendars, Graph).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::json;
use sqlx::SqlitePool;

use super::super::{edit, EventDraft};
use crate::dav::Auth;
use crate::share::testing::{self, empty, Reply, Request};
use crate::sync_accounts::{self, Kind, SyncAccount};

const CAL: &str = "/cal/u/perso/";
const TASKS: &str = "/cal/u/taches/";

fn event(uid: &str, summary: &str, start: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n\
         DTSTART;TZID=Europe/Paris:{start}\r\nDURATION:PT1H\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn draft(calendar_id: i64, summary: &str, start: &str, end: &str) -> EventDraft {
    EventDraft {
        calendar_id,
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

/// (titre, adresse) des événements des agendas distants, triés.
async fn local(db: &SqlitePool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT e.summary, COALESCE(e.href, '') FROM events e JOIN calendars c ON c.id = e.calendar_id \
         WHERE c.sync_account_id IS NOT NULL ORDER BY e.summary",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

fn titles(v: Vec<(String, String)>) -> Vec<String> {
    v.into_iter().map(|(t, _)| t).collect()
}

async fn remote_calendar(db: &SqlitePool) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM calendars WHERE sync_account_id IS NOT NULL ORDER BY id LIMIT 1",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

async fn event_id(db: &SqlitePool, summary: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM events WHERE summary = ?")
        .bind(summary)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn account(db: &SqlitePool, kind: Kind, url: String) -> SyncAccount {
    let mut a = sync_accounts::new(kind, "essai".into());
    a.url = Some(url);
    a.username = Some("u".into());
    sync_accounts::insert(db, &a, None).await.unwrap();
    a
}

fn basic() -> Auth {
    Auth::Basic {
        user: "u".into(),
        password: "p".into(),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CalDAV

#[derive(Default)]
struct Fake {
    /// Adresse → (étiquette, iCalendar).
    items: BTreeMap<String, (String, String)>,
    log: Vec<(u64, String, bool)>,
    version: u64,
    /// L'en-tête `DAV` annonce la planification par le serveur.
    auto_schedule: bool,
}

impl Fake {
    fn put(&mut self, href: &str, ics: &str) -> String {
        self.version += 1;
        let etag = format!("\"e{}\"", self.version);
        self.items.insert(href.into(), (etag.clone(), ics.into()));
        self.log.push((self.version, href.into(), false));
        etag
    }
    fn delete(&mut self, href: &str) {
        self.version += 1;
        self.items.remove(href);
        self.log.push((self.version, href.into(), true));
    }
}

fn multistatus(inner: &str) -> Reply {
    Reply {
        status: 207,
        headers: vec![(
            "Content-Type".into(),
            "application/xml; charset=utf-8".into(),
        )],
        body: format!(
            r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/">{inner}</d:multistatus>"#
        ),
    }
}

fn prop(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop>\
         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

fn hrefs(body: &str) -> Vec<String> {
    body.split("href>")
        .filter_map(|s| s.split('<').next())
        .map(str::trim)
        .filter(|s| s.starts_with('/'))
        .map(str::to_string)
        .collect()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;")
}

fn handle(fake: &Mutex<Fake>, req: &Request) -> Reply {
    let mut f = fake.lock().unwrap();
    let body = String::from_utf8_lossy(&req.body).to_string();
    match req.method.as_str() {
        "OPTIONS" => Reply {
            status: 200,
            headers: vec![(
                "DAV".into(),
                if f.auto_schedule {
                    "1, 3, calendar-access, calendar-auto-schedule".into()
                } else {
                    "1, 3, calendar-access".into()
                },
            )],
            body: String::new(),
        },
        "PROPFIND" if body.contains("current-user-principal") => multistatus(&prop(
            &req.path,
            "<d:current-user-principal><d:href>/principals/u/</d:href></d:current-user-principal>",
        )),
        "PROPFIND" if body.contains("calendar-home-set") => multistatus(&prop(
            &req.path,
            "<c:calendar-home-set><d:href>/cal/u/</d:href></c:calendar-home-set>",
        )),
        "PROPFIND" if body.contains("calendar-user-address-set") => multistatus(&prop(
            &req.path,
            "<c:calendar-user-address-set><d:href>mailto:Moi@Exemple.fr</d:href><d:href>/principals/u/</d:href></c:calendar-user-address-set>",
        )),
        "PROPFIND" if req.path == "/cal/u/" => multistatus(&format!(
            "{}{}",
            prop(
                CAL,
                "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Perso</d:displayname>\
                 <a:calendar-color>#FF8800FF</a:calendar-color>"
            ),
            prop(
                TASKS,
                "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Tâches</d:displayname>\
                 <c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set>"
            )
        )),
        "REPORT" if body.contains("sync-collection") => {
            let since: u64 = body
                .split("sync-token>")
                .nth(1)
                .and_then(|s| s.split('<').next())
                .and_then(|s| s.trim().trim_start_matches('t').parse().ok())
                .unwrap_or(0);
            let mut latest: BTreeMap<&str, bool> = BTreeMap::new();
            for (v, h, deleted) in &f.log {
                if *v > since {
                    latest.insert(h, *deleted);
                }
            }
            let mut items = String::new();
            for (h, deleted) in latest {
                match (deleted, f.items.get(h)) {
                    (false, Some((e, _))) => items.push_str(&prop(h, &format!("<d:getetag>{e}</d:getetag>"))),
                    _ => items.push_str(&format!(
                        "<d:response><d:href>{h}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>"
                    )),
                }
            }
            items.push_str(&format!("<d:sync-token>t{}</d:sync-token>", f.version));
            multistatus(&items)
        }
        "REPORT" if body.contains("calendar-multiget") => {
            let items: String = hrefs(&body)
                .iter()
                .filter_map(|h| f.items.get(h).map(|(e, v)| (h, e, v)))
                .map(|(h, e, v)| {
                    prop(h, &format!("<d:getetag>{e}</d:getetag><c:calendar-data>{}</c:calendar-data>", xml_escape(v)))
                })
                .collect();
            multistatus(&items)
        }
        "PUT" => {
            let current = f.items.get(&req.path).map(|(e, _)| e.clone());
            let stale = match (req.header("If-None-Match"), req.header("If-Match")) {
                (Some("*"), _) => current.is_some(),
                (_, Some(want)) => current.as_deref() != Some(want),
                _ => false,
            };
            if stale {
                return empty(412);
            }
            let etag = f.put(&req.path, &body);
            Reply {
                status: 201,
                headers: vec![("ETag".into(), etag)],
                body: String::new(),
            }
        }
        "DELETE" => match f.items.get(&req.path).map(|(e, _)| e.clone()) {
            None => empty(404),
            Some(e) if req.header("If-Match").is_some_and(|w| w != e) => empty(412),
            Some(_) => {
                f.delete(&req.path);
                empty(204)
            }
        },
        _ => empty(405),
    }
}

async fn setup(fake: Fake) -> (SqlitePool, SyncAccount, Arc<Mutex<Fake>>) {
    let fake = Arc::new(Mutex::new(fake));
    let shared = fake.clone();
    let server = testing::serve(move |req, _| handle(&shared, req)).await;
    let db = crate::db::init_memory().await.expect("base");
    let a = account(&db, Kind::Dav, format!("{}/", server.base)).await;
    (db, a, fake)
}

async fn caldav(db: &SqlitePool, a: &SyncAccount) {
    super::caldav::sync(db, a, &basic()).await.expect("synchro");
}

#[tokio::test]
async fn caldav_dans_les_deux_sens() {
    let mut f = Fake::default();
    f.put(
        &format!("{CAL}a.ics"),
        &event("a", "Atelier", "20260302T090000"),
    );
    let (db, a, fake) = setup(f).await;

    // Première synchro : l'agenda d'événements apparaît (couleur du serveur), pas la liste de tâches.
    caldav(&db, &a).await;
    let cal = remote_calendar(&db).await;
    let cals = super::super::calendars(&db).await.unwrap();
    let c = cals.iter().find(|c| c.id == cal).unwrap();
    assert_eq!(
        (c.name.as_deref(), c.color.as_str()),
        (Some("Perso"), "#ff8800")
    );
    assert_eq!(
        cals.iter().filter(|c| c.sync_account_id.is_some()).count(),
        1
    );
    assert_eq!(
        local(&db).await,
        vec![("Atelier".into(), format!("{CAL}a.ics"))]
    );
    // Nos adresses sur ce serveur : reconnues comme les nôtres (organisateur d'un événement créé ici).
    let mine = crate::mail::account::addresses(&db).await.unwrap();
    assert!(mine.contains(&"moi@exemple.fr".to_string()), "{mine:?}");

    // Ici : un événement créé, un modifié ; là-bas : un ajouté.
    let (bilan, _) = super::super::create_event(
        &db,
        &draft(cal, "Bilan", "2026-03-03T14:00", "2026-03-03T15:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    let atelier = event_id(&db, "Atelier").await;
    super::super::update_event(
        &db,
        atelier,
        None,
        edit::Scope::All,
        &draft(cal, "Atelier bis", "2026-03-02T09:00", "2026-03-02T10:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    fake.lock().unwrap().put(
        &format!("{CAL}c.ics"),
        &event("c", "Comité", "20260304T100000"),
    );
    caldav(&db, &a).await;
    let bilan_href: String = sqlx::query_scalar("SELECT href FROM events WHERE id = ?")
        .bind(bilan)
        .fetch_one(&db)
        .await
        .unwrap();
    {
        let f = fake.lock().unwrap();
        assert!(
            f.items[&bilan_href].1.contains("SUMMARY:Bilan"),
            "créé sur le serveur"
        );
        assert!(f.items[&format!("{CAL}a.ics")].1.contains("Atelier bis"));
    }
    assert_eq!(titles(local(&db).await), ["Atelier bis", "Bilan", "Comité"]);
    let dirty: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE dirty = 1")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(dirty, 0);

    // Conflit : le serveur l'emporte.
    fake.lock().unwrap().put(
        &format!("{CAL}a.ics"),
        &event("a", "Atelier serveur", "20260302T090000"),
    );
    super::super::update_event(
        &db,
        atelier,
        None,
        edit::Scope::All,
        &draft(cal, "Atelier ici", "2026-03-02T09:00", "2026-03-02T10:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    caldav(&db, &a).await;
    assert_eq!(
        titles(local(&db).await),
        ["Atelier serveur", "Bilan", "Comité"]
    );

    // Suppressions : Comité ici, Bilan là-bas.
    let comite = event_id(&db, "Comité").await;
    super::super::delete_event(&db, comite, None, edit::Scope::All, &[])
        .await
        .unwrap();
    fake.lock().unwrap().delete(&bilan_href);
    caldav(&db, &a).await;
    assert!(!fake
        .lock()
        .unwrap()
        .items
        .contains_key(&format!("{CAL}c.ics")));
    assert_eq!(titles(local(&db).await), ["Atelier serveur"]);
}

#[tokio::test]
async fn serveur_qui_planifie_lui_meme() {
    let f = Fake {
        auto_schedule: true,
        ..Default::default()
    };
    let (db, a, _) = setup(f).await;
    caldav(&db, &a).await;
    let cal = remote_calendar(&db).await;
    let by_server: bool = sqlx::query_scalar("SELECT server_schedules FROM calendars WHERE id = ?")
        .bind(cal)
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(by_server);
    // Réunion organisée ici, dans l'agenda du serveur : aucune invitation ne part par courrier.
    let mine = vec!["moi@exemple.fr".to_string()];
    let mut d = draft(cal, "Réunion", "2026-03-05T10:00", "2026-03-05T11:00");
    d.organizer = Some(crate::invite::Person {
        email: "moi@exemple.fr".into(),
        name: None,
    });
    d.attendees = vec![crate::invite::Person {
        email: "bob@exemple.fr".into(),
        name: None,
    }];
    let (_, notices) = super::super::create_event(&db, &d, "Europe/Paris", &mine)
        .await
        .unwrap();
    assert!(notices.is_empty(), "le serveur envoie l'invitation");
}

#[tokio::test]
async fn invitation_du_courrier_remplacee_par_la_copie_du_serveur() {
    let (db, a, fake) = setup(Fake::default()).await;
    // Invitation rangée depuis le courrier, dans l'agenda de cet appareil.
    let invite = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\nUID:inv-1\r\nDTSTAMP:20260101T000000Z\r\n\
        DTSTART:20260310T090000Z\r\nDURATION:PT1H\r\nSUMMARY:Revue\r\nORGANIZER:mailto:camille@ailleurs.fr\r\n\
        ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:moi@exemple.fr\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    super::super::import(&db, super::super::DEFAULT_CALENDAR, invite)
        .await
        .unwrap();
    fake.lock().unwrap().put(&format!("{CAL}inv.ics"), invite);
    caldav(&db, &a).await;
    let copies: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE uid = 'inv-1'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(copies, 1, "un même événement n'apparaît qu'une fois");
    assert_eq!(titles(local(&db).await), ["Revue"]);
}

// ---------------------------------------------------------------------------------------------------------------
// Agenda publié

#[tokio::test]
async fn abonnement_webcal() {
    let feed = Arc::new(Mutex::new((
        "\"v1\"".to_string(),
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nX-WR-CALNAME:Fériés\r\n{}{}END:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\nUID:f1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART;VALUE=DATE:20260501\r\nSUMMARY:Fête du travail\r\nEND:VEVENT\r\n",
            "BEGIN:VEVENT\r\nUID:f2\r\nDTSTAMP:20260101T000000Z\r\nDTSTART;VALUE=DATE:20260508\r\nSUMMARY:Victoire 1945\r\nEND:VEVENT\r\n",
        ),
    )));
    let shared = feed.clone();
    let server = testing::serve(move |req, _| {
        let (etag, body) = shared.lock().unwrap().clone();
        if req.header("If-None-Match") == Some(etag.as_str()) {
            return empty(304);
        }
        Reply {
            status: 200,
            headers: vec![
                ("ETag".into(), etag),
                ("Content-Type".into(), "text/calendar".into()),
            ],
            body,
        }
    })
    .await;
    let db = crate::db::init_memory().await.unwrap();
    let a = account(&db, Kind::Webcal, format!("{}/feries.ics", server.base)).await;
    super::webcal::sync(&db, &a, None).await.unwrap();
    let cals = super::super::calendars(&db).await.unwrap();
    let c = cals.iter().find(|c| c.sync_account_id.is_some()).unwrap();
    assert_eq!((c.name.as_deref(), c.read_only), (Some("Fériés"), true));
    assert_eq!(
        titles(local(&db).await),
        ["Fête du travail", "Victoire 1945"]
    );

    // Inchangé (304), puis un événement retiré du fichier.
    super::webcal::sync(&db, &a, None).await.unwrap();
    {
        let mut f = feed.lock().unwrap();
        f.0 = "\"v2\"".into();
        f.1 =
            f.1.replace("BEGIN:VEVENT\r\nUID:f2", "BEGIN:VEVENT\r\nUID:zz")
                .replace("Victoire 1945", "Ascension");
    }
    super::webcal::sync(&db, &a, None).await.unwrap();
    assert_eq!(titles(local(&db).await), ["Ascension", "Fête du travail"]);
    // En lecture seule : rien ne se modifie ici.
    let id = event_id(&db, "Ascension").await;
    assert!(
        super::super::delete_event(&db, id, None, edit::Scope::All, &[])
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------------------------------------------------------
// JMAP Calendars

#[derive(Default)]
struct FakeJmap {
    /// Identifiant → événement JSCalendar (avec `id` et `calendarIds`).
    events: BTreeMap<String, serde_json::Value>,
    log: Vec<(u64, String, bool)>,
    version: u64,
    next: u64,
    /// Arguments `sendSchedulingMessages` reçus.
    scheduling: Vec<bool>,
}

impl FakeJmap {
    fn put(&mut self, id: &str, mut ev: serde_json::Value) {
        self.version += 1;
        ev["id"] = json!(id);
        self.events.insert(id.into(), ev);
        self.log.push((self.version, id.into(), false));
    }

    fn call(&mut self, method: &str, args: &serde_json::Value) -> serde_json::Value {
        match method {
            "Calendar/get" => json!({ "list": [{ "id": "C1", "name": "Travail", "color": "#00aa00",
                "myRights": { "mayWriteAll": true, "mayWriteOwn": true } }] }),
            "ParticipantIdentity/get" => {
                json!({ "list": [{ "id": "p1", "sendTo": { "imip": "mailto:moi@jmap.fr" } }] })
            }
            "CalendarEvent/get" => {
                let ids: Vec<String> =
                    serde_json::from_value(args["ids"].clone()).unwrap_or_default();
                let list: Vec<_> = ids
                    .iter()
                    .filter_map(|i| self.events.get(i).cloned())
                    .collect();
                json!({ "list": list, "state": format!("s{}", self.version) })
            }
            "CalendarEvent/query" => {
                json!({ "ids": self.events.keys().collect::<Vec<_>>(), "total": self.events.len() })
            }
            "CalendarEvent/changes" => {
                let since: u64 = args["sinceState"].as_str().unwrap_or("s0")[1..]
                    .parse()
                    .unwrap_or(0);
                let mut latest: BTreeMap<&str, bool> = BTreeMap::new();
                for (v, id, gone) in &self.log {
                    if *v > since {
                        latest.insert(id, *gone);
                    }
                }
                let updated: Vec<&str> = latest
                    .iter()
                    .filter(|(_, g)| !**g)
                    .map(|(i, _)| *i)
                    .collect();
                let destroyed: Vec<&str> = latest
                    .iter()
                    .filter(|(_, g)| **g)
                    .map(|(i, _)| *i)
                    .collect();
                json!({ "created": [], "updated": updated, "destroyed": destroyed,
                        "newState": format!("s{}", self.version), "hasMoreChanges": false })
            }
            "CalendarEvent/set" => {
                self.scheduling
                    .push(args["sendSchedulingMessages"] == json!(true));
                let mut created = serde_json::Map::new();
                for (k, ev) in args["create"].as_object().cloned().unwrap_or_default() {
                    self.next += 1;
                    let id = format!("E{}", self.next);
                    self.put(&id, ev);
                    created.insert(k, json!({ "id": id }));
                }
                let mut updated = serde_json::Map::new();
                for (id, patch) in args["update"].as_object().cloned().unwrap_or_default() {
                    let mut ev = self.events[&id].clone();
                    for (k, v) in patch.as_object().unwrap() {
                        if v.is_null() {
                            ev.as_object_mut().unwrap().remove(k);
                        } else {
                            ev[k] = v.clone();
                        }
                    }
                    self.put(&id, ev);
                    updated.insert(id, json!(null));
                }
                for id in args["destroy"].as_array().cloned().unwrap_or_default() {
                    let id = id.as_str().unwrap().to_string();
                    self.version += 1;
                    self.events.remove(&id);
                    self.log.push((self.version, id, true));
                }
                json!({ "created": created, "updated": updated })
            }
            _ => json!({}),
        }
    }
}

#[tokio::test]
async fn synchro_jmap_calendars() {
    let fake = Arc::new(Mutex::new(FakeJmap::default()));
    fake.lock().unwrap().put(
        "E0",
        json!({ "@type": "Event", "uid": "j0", "title": "Stand-up", "start": "2026-03-02T09:30:00",
                "timeZone": "Europe/Paris", "duration": "PT15M", "calendarIds": { "C1": true },
                "recurrenceRule": { "frequency": "daily" } }),
    );
    let shared = fake.clone();
    let server = testing::serve(move |req, base| {
        if req.method == "GET" {
            return testing::json(200, json!({
                "apiUrl": format!("{base}/api"), "downloadUrl": format!("{base}/d/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
                "uploadUrl": format!("{base}/u/{{accountId}}"), "eventSourceUrl": format!("{base}/e"),
                "capabilities": { "urn:ietf:params:jmap:core": { "maxObjectsInGet": 100, "maxObjectsInSet": 100 },
                    "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:calendars": {} },
                "accounts": {},
                "primaryAccounts": { "urn:ietf:params:jmap:mail": "A", "urn:ietf:params:jmap:calendars": "A" },
                "username": "moi", "state": "1"
            }));
        }
        let body = req.json();
        let using = body["using"].to_string();
        assert!(using.contains("jmap:calendars"), "capacité agendas annoncée : {using}");
        let mut f = shared.lock().unwrap();
        let responses: Vec<_> = body["methodCalls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| json!([c[0], f.call(c[0].as_str().unwrap(), &c[1]), c[2]]))
            .collect();
        testing::json(200, json!({ "methodResponses": responses, "sessionState": "1" }))
    })
    .await;
    let db = crate::db::init_memory().await.unwrap();
    let mail = crate::mail::account::Account {
        protocol: envelope_core::kinds::Protocol::Jmap,
        jmap_url: Some(format!("{}/session", server.base)),
        id: format!("jmap-{}", uuid::Uuid::new_v4()),
        ..crate::mail::account::Account::fixture()
    };
    let cred = crate::mail::account::Credential::Password {
        user: "moi".into(),
        password: "p".into(),
    };
    let client = crate::mail::jmap::Client::open_fresh(&mail, &cred)
        .await
        .unwrap();
    let a = account(&db, Kind::Jmap, String::new()).await;
    let sync = || super::jmap::sync_with(&db, &a, &client);

    sync().await.unwrap();
    assert_eq!(titles(local(&db).await), ["Stand-up"]);
    let cal = remote_calendar(&db).await;
    let rrule: String = sqlx::query_scalar("SELECT ics FROM events WHERE summary = 'Stand-up'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(rrule.contains("RRULE:FREQ=DAILY"), "{rrule}");
    let mine = crate::mail::account::addresses(&db).await.unwrap();
    assert!(mine.contains(&"moi@jmap.fr".to_string()));

    // Créé ici, renommé là-bas.
    super::super::create_event(
        &db,
        &draft(cal, "Déjeuner", "2026-03-03T12:00", "2026-03-03T13:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    {
        let mut f = fake.lock().unwrap();
        let mut ev = f.events["E0"].clone();
        ev["title"] = json!("Stand-up équipe");
        f.put("E0", ev);
    }
    sync().await.unwrap();
    assert_eq!(titles(local(&db).await), ["Déjeuner", "Stand-up équipe"]);
    {
        let f = fake.lock().unwrap();
        let created = f
            .events
            .values()
            .find(|e| e["title"] == "Déjeuner")
            .expect("créé sur le serveur");
        assert_eq!(created["calendarIds"], json!({ "C1": true }));
        assert!(
            f.scheduling.iter().all(|s| *s),
            "le serveur envoie les invitations"
        );
    }
    // Supprimé ici.
    let id = event_id(&db, "Déjeuner").await;
    super::super::delete_event(&db, id, None, edit::Scope::All, &[])
        .await
        .unwrap();
    sync().await.unwrap();
    assert!(fake
        .lock()
        .unwrap()
        .events
        .values()
        .all(|e| e["title"] != "Déjeuner"));
    assert_eq!(titles(local(&db).await), ["Stand-up équipe"]);
}

// ---------------------------------------------------------------------------------------------------------------
// Microsoft Graph

#[derive(Default)]
struct FakeGraph {
    events: BTreeMap<String, serde_json::Value>,
    next: u64,
    /// Réponses envoyées (accept, decline…).
    answers: Vec<String>,
}

impl FakeGraph {
    fn put(&mut self, id: &str, mut ev: serde_json::Value) {
        self.next += 1;
        ev["id"] = json!(id);
        ev["@odata.etag"] = json!(format!("W/\"{}\"", self.next));
        self.events.insert(id.into(), ev);
    }
}

fn graph_handle(f: &Mutex<FakeGraph>, req: &Request) -> Reply {
    let mut f = f.lock().unwrap();
    let path = req.path.split('?').next().unwrap_or_default().to_string();
    let parts: Vec<&str> = path
        .trim_start_matches("/v1.0")
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["me"]) => testing::json(200, json!({ "mail": "Moi@Outlook.fr" })),
        ("GET", ["me", "mailboxSettings", "timeZone"]) => {
            testing::json(200, json!({ "value": "Romance Standard Time" }))
        }
        ("GET", ["me", "calendars"]) => testing::json(
            200,
            json!({ "value": [{ "id": "K1", "name": "Calendrier", "hexColor": "#1155cc", "canEdit": true }] }),
        ),
        ("GET", ["me", "calendars", "K1", "events"]) => {
            let list: Vec<_> = f.events.values().cloned().collect();
            testing::json(200, json!({ "value": list }))
        }
        ("POST", ["me", "calendars", "K1", "events"]) => {
            let id = format!("G{}", f.next + 100);
            let mut ev = req.json();
            ev["iCalUId"] = json!(format!("ical-{id}"));
            ev["type"] = json!("singleInstance");
            ev["originalStartTimeZone"] = ev["start"]["timeZone"].clone();
            f.put(&id, ev);
            testing::json(201, f.events[&id].clone())
        }
        ("GET", ["me", "events", id]) => match f.events.get(*id) {
            Some(ev) => testing::json(200, ev.clone()),
            None => empty(404),
        },
        ("PATCH", ["me", "events", id]) => {
            let id = id.to_string();
            let Some(mut ev) = f.events.get(&id).cloned() else {
                return empty(404);
            };
            if req
                .header("If-Match")
                .is_some_and(|m| Some(m) != ev["@odata.etag"].as_str())
            {
                return empty(412);
            }
            for (k, v) in req.json().as_object().unwrap() {
                ev[k] = v.clone();
            }
            f.put(&id, ev);
            testing::json(200, f.events[&id].clone())
        }
        ("DELETE", ["me", "events", id]) => {
            let id = id.to_string();
            match f.events.remove(&id) {
                Some(_) => empty(204),
                None => empty(404),
            }
        }
        ("POST", ["me", "events", _, action]) => {
            f.answers.push(action.to_string());
            empty(202)
        }
        _ => empty(404),
    }
}

#[tokio::test]
async fn synchro_graph_calendars() {
    let fake = Arc::new(Mutex::new(FakeGraph::default()));
    fake.lock().unwrap().put(
        "G1",
        json!({ "iCalUId": "ical-g1", "subject": "Point hebdo", "type": "seriesMaster",
                "originalStartTimeZone": "Romance Standard Time", "isAllDay": false,
                "start": { "dateTime": "2026-03-02T08:00:00.0000000", "timeZone": "UTC" },
                "end": { "dateTime": "2026-03-02T09:00:00.0000000", "timeZone": "UTC" },
                "showAs": "busy", "isReminderOn": true, "reminderMinutesBeforeStart": 10,
                "organizer": { "emailAddress": { "address": "camille@ailleurs.fr", "name": "Camille" } },
                "attendees": [{ "emailAddress": { "address": "moi@outlook.fr" }, "status": { "response": "none" } }],
                "recurrence": { "pattern": { "type": "weekly", "interval": 1, "daysOfWeek": ["monday"] },
                                "range": { "type": "noEnd", "startDate": "2026-03-02" } } }),
    );
    let shared = fake.clone();
    let server = testing::serve(move |req, _| {
        // Pas d'exception dans la série : chaque occurrence attendue a son instance.
        if req.path.contains("/instances") {
            return graph_instances(req, &|_| None);
        }
        graph_handle(&shared, req)
    })
    .await;
    let db = crate::db::init_memory().await.unwrap();
    let a = account(&db, Kind::Graph, format!("{}/v1.0", server.base)).await;
    let auth = Auth::Bearer("jeton".into());
    super::graph::sync(&db, &a, &auth).await.unwrap();

    let (summary, ics): (String, String) =
        sqlx::query_as("SELECT summary, ics FROM events WHERE uid = 'ical-g1'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(summary, "Point hebdo");
    assert!(
        ics.contains("DTSTART;TZID=Europe/Paris:20260302T090000"),
        "{ics}"
    );
    assert!(ics.contains("RRULE:FREQ=WEEKLY;BYDAY=MO"), "{ics}");
    assert!(ics.contains("TRIGGER:-PT10M"), "{ics}");
    assert!(
        !ics.contains("EXDATE"),
        "aucune occurrence supprimée : {ics}"
    );

    // Créé ici ; notre réponse à l'invitation passe par Graph.
    let cal = remote_calendar(&db).await;
    super::super::create_event(
        &db,
        &draft(cal, "Dentiste", "2026-03-04T17:00", "2026-03-04T18:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    let hebdo = event_id(&db, "Point hebdo").await;
    super::super::set_own_reply(&db, hebdo, "moi@outlook.fr", crate::invite::Reply::Accepted)
        .await
        .unwrap();
    super::graph::sync(&db, &a, &auth).await.unwrap();
    {
        let f = fake.lock().unwrap();
        let created = f
            .events
            .values()
            .find(|e| e["subject"] == "Dentiste")
            .expect("créé sur Graph");
        assert_eq!(
            created["start"],
            json!({ "dateTime": "2026-03-04T17:00:00", "timeZone": "Europe/Paris" })
        );
        assert_eq!(f.answers, ["accept"]);
        // Invitation reçue : ses champs ne sont pas réécrits.
        assert_eq!(f.events["G1"]["subject"], "Point hebdo");
    }
    let titles_now = titles(local(&db).await);
    assert!(
        titles_now.contains(&"Dentiste".to_string()),
        "{titles_now:?}"
    );

    // Supprimé là-bas.
    fake.lock().unwrap().events.remove("G1");
    super::graph::sync(&db, &a, &auth).await.unwrap();
    assert_eq!(titles(local(&db).await), ["Dentiste"]);
}

/// Instances d'une série hebdomadaire (lundi 9 h, Paris) dans la fenêtre demandée ; `change` rend, pour un jour,
/// `Some(None)` (occurrence supprimée) ou `Some(Some(instance))` (exception).
type Change = dyn Fn(chrono::NaiveDate) -> Option<Option<serde_json::Value>>;

fn graph_instances(req: &Request, change: &Change) -> Reply {
    let q = req.path.split('?').nth(1).unwrap_or_default();
    let param = |k: &str| {
        q.split('&')
            .find_map(|p| p.strip_prefix(&format!("{k}=")))
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
            .map(|d| d.with_timezone(&chrono::Utc))
    };
    let (Some(from), Some(to)) = (param("startDateTime"), param("endDateTime")) else {
        return empty(400);
    };
    let paris: calcard::common::timezone::Tz = "Europe/Paris".parse().unwrap();
    let mut out = Vec::new();
    let mut day = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    while let Some(at) =
        chrono::TimeZone::from_local_datetime(&paris, &day.and_hms_opt(9, 0, 0).unwrap()).single()
    {
        let utc = at.with_timezone(&chrono::Utc);
        if utc >= to {
            break;
        }
        let original = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        if utc >= from {
            match change(day) {
                None => out.push(json!({ "id": format!("i{}", day), "type": "occurrence", "originalStart": original })),
                Some(Some(mut ev)) => {
                    ev["id"] = json!(format!("i{}", day));
                    ev["type"] = json!("exception");
                    ev["originalStart"] = json!(original);
                    out.push(ev);
                }
                Some(None) => {}
            }
        }
        day += chrono::TimeDelta::days(7);
    }
    testing::json(200, json!({ "value": out }))
}

#[tokio::test]
async fn graph_exception_et_occurrence_supprimee() {
    let fake = Arc::new(Mutex::new(FakeGraph::default()));
    fake.lock().unwrap().put(
        "G1",
        json!({ "iCalUId": "ical-g1", "subject": "Point hebdo", "type": "seriesMaster",
                "originalStartTimeZone": "Romance Standard Time", "isAllDay": false,
                "start": { "dateTime": "2026-03-02T08:00:00.0000000", "timeZone": "UTC" },
                "end": { "dateTime": "2026-03-02T09:00:00.0000000", "timeZone": "UTC" },
                "recurrence": { "pattern": { "type": "weekly", "interval": 1, "daysOfWeek": ["monday"] },
                                "range": { "type": "numbered", "startDate": "2026-03-02", "numberOfOccurrences": 4 } } }),
    );
    let shared = fake.clone();
    let server = testing::serve(move |req, _| {
        if req.path.contains("/instances") {
            let d = |m: u32, d: u32| chrono::NaiveDate::from_ymd_opt(2026, m, d).unwrap();
            let (cancelled, moved) = (d(3, 9), d(3, 16));
            return graph_instances(req, &move |day| {
                if day == cancelled {
                    Some(None)
                } else if day == moved {
                    Some(Some(json!({ "subject": "Point décalé", "isAllDay": false,
                        "start": { "dateTime": "2026-03-16T13:00:00.0000000", "timeZone": "UTC" },
                        "end": { "dateTime": "2026-03-16T14:00:00.0000000", "timeZone": "UTC" } })))
                } else {
                    None
                }
            });
        }
        graph_handle(&shared, req)
    })
    .await;
    let db = crate::db::init_memory().await.unwrap();
    let a = account(&db, Kind::Graph, format!("{}/v1.0", server.base)).await;
    super::graph::sync(&db, &a, &Auth::Bearer("jeton".into()))
        .await
        .unwrap();
    let ics: String = sqlx::query_scalar("SELECT ics FROM events WHERE uid = 'ical-g1'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(
        ics.contains("EXDATE;TZID=Europe/Paris:20260309T090000"),
        "{ics}"
    );
    assert!(!ics.contains("20260302T090000\r\nEXDATE"), "{ics}");
    assert!(
        ics.contains("RECURRENCE-ID;TZID=Europe/Paris:20260316T090000"),
        "{ics}"
    );
    assert!(
        ics.contains("DTSTART;TZID=Europe/Paris:20260316T140000"),
        "{ics}"
    );
    assert!(ics.contains("SUMMARY:Point décalé"), "{ics}");
    assert_eq!(ics.matches("EXDATE").count(), 1, "{ics}");
}

/// Essai réel : `scripts/nextcloud-test-server.sh start` puis
/// `ENVELOPE_TEST_CARDDAV=http://127.0.0.1:8089 cargo test -p envelope -- --ignored caldav_reel` (même serveur que
/// l'essai CardDAV ; identifiants du script par défaut, sinon `ENVELOPE_TEST_CARDDAV_USER` / `_PASS`).
#[tokio::test]
#[ignore]
async fn caldav_reel() {
    let url = std::env::var("ENVELOPE_TEST_CARDDAV").expect("ENVELOPE_TEST_CARDDAV");
    let user = std::env::var("ENVELOPE_TEST_CARDDAV_USER").unwrap_or_else(|_| "alice".into());
    let password =
        std::env::var("ENVELOPE_TEST_CARDDAV_PASS").unwrap_or_else(|_| "envelope-test-pw".into());
    let auth = Auth::Basic { user, password };
    let found = crate::sync_accounts::dav::discover::<super::Events>(&url, &auth)
        .await
        .expect("découverte");
    let ctx = found.client.base_url.to_string();
    assert!(
        !found.collections.is_empty(),
        "agendas trouvés depuis {ctx}"
    );

    let setup = |db: &SqlitePool| {
        let (db, ctx) = (db.clone(), ctx.clone());
        async move {
            let mut a = sync_accounts::new(Kind::Dav, format!("réel {}", uuid::Uuid::new_v4()));
            a.url = Some(ctx);
            sync_accounts::insert(&db, &a, None).await.unwrap();
            a
        }
    };
    // Un appareil crée un événement ; un second le lit, le modifie ; le premier voit la modification, puis le
    // supprime.
    let (db1, db2) = (
        crate::db::init_memory().await.unwrap(),
        crate::db::init_memory().await.unwrap(),
    );
    let (a1, a2) = (setup(&db1).await, setup(&db2).await);
    let sync = |db: &SqlitePool, a: &SyncAccount| {
        let (db, a, auth) = (db.clone(), a.clone(), auth.clone());
        async move { super::caldav::sync(&db, &a, &auth).await.expect("synchro") }
    };
    sync(&db1, &a1).await;
    let cal1 = remote_calendar(&db1).await;
    let by_server: bool = sqlx::query_scalar("SELECT server_schedules FROM calendars WHERE id = ?")
        .bind(cal1)
        .fetch_one(&db1)
        .await
        .unwrap();
    assert!(by_server, "Nextcloud planifie lui-même (RFC 6638)");
    let marker = format!("essai-{}", uuid::Uuid::new_v4().simple());
    let (created, _) = super::super::create_event(
        &db1,
        &draft(cal1, &marker, "2026-03-02T09:00", "2026-03-02T10:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    sync(&db1, &a1).await;

    sync(&db2, &a2).await;
    let on2 = event_id(&db2, &marker).await;
    let cal2: i64 = sqlx::query_scalar("SELECT calendar_id FROM events WHERE id = ?")
        .bind(on2)
        .fetch_one(&db2)
        .await
        .unwrap();
    let renamed = format!("{marker}-bis");
    super::super::update_event(
        &db2,
        on2,
        None,
        edit::Scope::All,
        &draft(cal2, &renamed, "2026-03-02T11:00", "2026-03-02T12:00"),
        "Europe/Paris",
        &[],
    )
    .await
    .unwrap();
    sync(&db2, &a2).await;

    sync(&db1, &a1).await;
    let (summary, ics): (String, String) =
        sqlx::query_as("SELECT summary, ics FROM events WHERE id = ?")
            .bind(created)
            .fetch_one(&db1)
            .await
            .unwrap();
    assert_eq!(summary, renamed);
    assert!(ics.contains("T110000"), "{ics}");
    super::super::delete_event(&db1, created, None, edit::Scope::All, &[])
        .await
        .unwrap();
    sync(&db1, &a1).await;
    sync(&db2, &a2).await;
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE summary = ?")
        .bind(&renamed)
        .fetch_one(&db2)
        .await
        .unwrap();
    assert_eq!(left, 0, "supprimé partout");
}
