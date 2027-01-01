//! JMAP Calendars (draft-ietf-jmap-calendars) : agendas (`Calendar`) et événements (`CalendarEvent`, au format
//! JSCalendar, RFC 8984) ; ce qui le distingue de JMAP Contacts pour le moteur JMAP commun (`sync_accounts::jmap`).
//! L'événement reste un iCalendar sur cet appareil : calcard convertit dans les deux sens. Le serveur envoie
//! lui-même invitations et réponses (`sendSchedulingMessages`).

use calcard::icalendar::ICalendar;
use calcard::jscalendar::JSCalendar;
use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use super::Events;
use crate::error::Result;
use crate::mail::jmap::Client;
use crate::sync_accounts::jmap::{self as engine, JmapDomain};
use crate::sync_accounts::store::RemoteCollection;
use crate::sync_accounts::SyncAccount;

impl JmapDomain for Events {
    const COLLECTION: &'static str = "Calendar";
    const ITEM: &'static str = "CalendarEvent";
    const IDS: &'static str = "calendarIds";
    const COLLECTION_PROPERTIES: &'static [&'static str] = &["id", "name", "color", "myRights"];
    const JMAP_ONLY: &'static [&'static str] = &[
        "id",
        "calendarIds",
        "isDraft",
        "isOrigin",
        "utcStart",
        "utcEnd",
        "baseEventId",
        "blobId",
        "mayInviteSelf",
        "mayInviteOthers",
        "hideAttendees",
    ];
    const REPLACED: &'static [&'static str] = &[
        "title",
        "description",
        "descriptionContentType",
        "locations",
        "virtualLocations",
        "links",
        "keywords",
        "categories",
        "color",
        "recurrenceId",
        "recurrenceIdTimeZone",
        "recurrenceRules",
        "excludedRecurrenceRules",
        "recurrenceOverrides",
        "excluded",
        "priority",
        "freeBusyStatus",
        "privacy",
        "replyTo",
        "sentBy",
        "participants",
        "requestStatus",
        "useDefaultAlerts",
        "alerts",
        "localizations",
        "timeZone",
        "timeZones",
        "showWithoutTime",
        "start",
        "duration",
        "status",
        "relatedTo",
        "locale",
        "iCalendar",
    ];

    async fn call(client: &Client, method: &str, args: Value) -> Result<Value> {
        client.calendars(method, args).await
    }

    fn set_args() -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("sendSchedulingMessages".into(), Value::Bool(true));
        m
    }

    fn collection(c: &Value) -> Option<RemoteCollection> {
        let rights = &c["myRights"];
        let writes = |k: &str| rights[k] != Value::Bool(false);
        Some(RemoteCollection {
            read_only: !writes("mayWriteAll") && !writes("mayWriteOwn"),
            color: c["color"].as_str().map(str::to_string),
            server_schedules: true,
            ..RemoteCollection::new(c["id"].as_str()?, c["name"].as_str().map(str::to_string))
        })
    }

    /// Événement JSCalendar (exceptions comprises) d'un objet enregistré.
    fn to_json(ics: &str) -> Option<Map<String, Value>> {
        let cal = ICalendar::parse(ics).ok()?;
        let js = cal.into_jscalendar::<String, String>().to_string_pretty();
        let mut group: Value = serde_json::from_str(&js).ok()?;
        let Value::Object(mut event) = group["entries"].get_mut(0)?.take() else {
            return None;
        };
        event.remove("id");
        Some(event)
    }

    /// iCalendar d'un événement JMAP (calcard ne convertit qu'un groupe d'éléments).
    fn from_json(event: Map<String, Value>) -> Option<String> {
        let group = json!({ "@type": "Group", "entries": [Value::Object(event)] }).to_string();
        let cal = JSCalendar::<String, String>::parse(&group)
            .ok()?
            .into_icalendar()?;
        Some(cal.to_string())
    }
}

pub async fn sync(db: &SqlitePool, a: &SyncAccount) -> Result<()> {
    let client = engine::open(db, a).await?;
    sync_with(db, a, &client).await
}

pub async fn sync_with(db: &SqlitePool, a: &SyncAccount, client: &Client) -> Result<()> {
    // Adresses sous lesquelles le serveur nous connaît (organisateur, participant).
    if let Ok(r) = client
        .calendars("ParticipantIdentity/get", json!({ "ids": null }))
        .await
    {
        let uris: Vec<String> = r["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["sendTo"]["imip"].as_str().map(str::to_string))
            .collect();
        super::set_addresses(db, &a.id, &uris).await?;
    }
    engine::sync::<Events>(db, &a.id, client).await
}
