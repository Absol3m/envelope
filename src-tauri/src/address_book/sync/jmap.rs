//! JMAP Contacts (RFC 9610) : carnets (`AddressBook`) et fiches (`ContactCard`, au format JSContact, RFC 9553) ;
//! ce qui le distingue de JMAP Calendars pour le moteur JMAP commun (`sync_accounts::jmap`). La fiche reste une
//! vCard sur cet appareil : calcard convertit dans les deux sens (sa conversion suit le RFC 9555).

use calcard::jscontact::JSContact;
use serde_json::{Map, Value};
use sqlx::SqlitePool;

use super::Cards;
use crate::error::Result;
use crate::mail::jmap::Client;
use crate::sync_accounts::jmap::{self as engine, JmapDomain};
use crate::sync_accounts::store::RemoteCollection;
use crate::sync_accounts::SyncAccount;

impl JmapDomain for Cards {
    const COLLECTION: &'static str = "AddressBook";
    const ITEM: &'static str = "ContactCard";
    const IDS: &'static str = "addressBookIds";
    const COLLECTION_PROPERTIES: &'static [&'static str] = &["id", "name", "myRights"];
    const JMAP_ONLY: &'static [&'static str] = &["id", "addressBookIds", "blobId"];
    const REPLACED: &'static [&'static str] = &[
        "kind",
        "name",
        "nicknames",
        "organizations",
        "titles",
        "emails",
        "phones",
        "onlineServices",
        "addresses",
        "links",
        "media",
        "notes",
        "anniversaries",
        "members",
        "keywords",
        "relatedTo",
        "speakToAs",
        "preferredLanguages",
        "calendars",
        "schedulingAddresses",
        "cryptoKeys",
        "directories",
        "personalInfo",
        "localizations",
        "vCardProps",
    ];

    async fn call(client: &Client, method: &str, args: Value) -> Result<Value> {
        client.contacts(method, args).await
    }

    fn collection(b: &Value) -> Option<RemoteCollection> {
        Some(RemoteCollection {
            read_only: b["myRights"]["mayWrite"] == Value::Bool(false),
            ..RemoteCollection::new(b["id"].as_str()?, b["name"].as_str().map(str::to_string))
        })
    }

    /// JSContact d'une vCard enregistrée.
    fn to_json(vcard_text: &str) -> Option<Map<String, Value>> {
        let card = super::super::vcard::parse_all(vcard_text, 1).pop()?;
        let json = card.into_jscontact::<String, String>().to_string_pretty();
        match serde_json::from_str(&json).ok()? {
            Value::Object(mut m) => {
                m.remove("id");
                Some(m)
            }
            _ => None,
        }
    }

    /// vCard d'une fiche JMAP.
    fn from_json(card: Map<String, Value>) -> Option<String> {
        let json = Value::Object(card).to_string();
        let vcard = JSContact::<String, String>::parse(&json)
            .ok()?
            .into_vcard()?;
        Some(vcard.to_string())
    }
}

pub async fn sync(db: &SqlitePool, a: &SyncAccount) -> Result<()> {
    let client = engine::open(db, a).await?;
    sync_with(db, a, &client).await
}

pub async fn sync_with(db: &SqlitePool, a: &SyncAccount, client: &Client) -> Result<()> {
    engine::sync::<Cards>(db, &a.id, client).await
}
