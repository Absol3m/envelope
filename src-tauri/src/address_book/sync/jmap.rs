//! JMAP Contacts (RFC 9610) : carnets (`AddressBook`) et fiches (`ContactCard`, au format JSContact, RFC 9553), avec
//! les identifiants du compte de courrier JMAP. La fiche reste une vCard sur cet appareil : calcard convertit dans les
//! deux sens (sa conversion suit le RFC 9555). L'identifiant JMAP de la fiche tient lieu d'adresse (`href`) ; l'état
//! de `ContactCard` (un pour le compte) est gardé comme jeton de synchro de chaque carnet.

use std::collections::{HashMap, HashSet};

use calcard::jscontact::JSContact;
use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use super::{LocalBook, RemoteBook};
use crate::error::{AppError, Result};
use crate::mail::jmap::{Client, CANNOT_CALCULATE_CHANGES};
use crate::sync_accounts::SyncAccount;

/// Propriétés JSContact qu'une fiche modifiée sur cet appareil remplace entièrement : absentes de la nouvelle
/// version, elles sont effacées sur le serveur (une mise à jour JMAP ne touche que les propriétés nommées).
const REPLACED: &[&str] = &[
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

fn unexpected() -> AppError {
    AppError::Invalid(msg!(
        "jmap.unexpected",
        "unexpected answer from the JMAP server"
    ))
}

pub async fn sync(db: &SqlitePool, a: &SyncAccount) -> Result<()> {
    let mail_id = a
        .mail_account_id
        .as_deref()
        .ok_or_else(|| AppError::NotFound(msg!("sync.not_found", "sync account not found")))?;
    let (_, client) = Client::open_account(db, mail_id).await?;
    sync_with(db, a, &client).await
}

pub async fn sync_with(db: &SqlitePool, a: &SyncAccount, client: &Client) -> Result<()> {
    let r = client
        .contacts(
            "AddressBook/get",
            json!({ "ids": null, "properties": ["id", "name", "myRights"] }),
        )
        .await?;
    let remote: Vec<RemoteBook> = r["list"]
        .as_array()
        .ok_or_else(unexpected)?
        .iter()
        .filter_map(|b| {
            Some(RemoteBook {
                remote: b["id"].as_str()?.to_string(),
                name: b["name"].as_str().map(str::to_string),
                read_only: b["myRights"]["mayWrite"] == Value::Bool(false),
            })
        })
        .collect();
    let books = super::reconcile_books(db, &a.id, &remote).await?;
    for book in books.iter().filter(|b| !b.read_only) {
        push(db, client, book).await?;
    }
    pull(db, &a.id, client, &books).await
}

/// JSContact d'une vCard enregistrée.
fn to_jscontact(vcard_text: &str) -> Option<Map<String, Value>> {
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

/// vCard d'une fiche JMAP (sans ses propriétés propres à JMAP).
fn to_vcard(mut card: Map<String, Value>) -> Option<String> {
    for key in ["id", "addressBookIds", "blobId"] {
        card.remove(key);
    }
    let json = Value::Object(card).to_string();
    let vcard = JSContact::<String, String>::parse(&json)
        .ok()?
        .into_vcard()?;
    Some(vcard.to_string())
}

async fn push(db: &SqlitePool, client: &Client, book: &LocalBook) -> Result<()> {
    let (_, max_set) = client.limits();
    let gone: Vec<String> = super::tombstones(db, book.id)
        .await?
        .into_iter()
        .map(|(href, _)| href)
        .collect();
    for chunk in gone.chunks(max_set) {
        let r = client
            .contacts("ContactCard/set", json!({ "destroy": chunk }))
            .await?;
        // Détruite, ou déjà absente : la trace est oubliée ; un autre refus la garde pour la prochaine fois.
        let refused = r["notDestroyed"].as_object();
        for href in chunk {
            let kept = refused
                .and_then(|m| m.get(href))
                .is_some_and(|e| e["type"] != "notFound");
            if !kept {
                super::forget_tombstone(db, book.id, href).await?;
            }
        }
    }
    let dirty = super::dirty(db, book.id).await?;
    for chunk in dirty.chunks(max_set) {
        let mut create = Map::new();
        let mut update = Map::new();
        for d in chunk {
            let Some(mut card) = to_jscontact(&d.vcard) else {
                tracing::warn!(card = d.id, "contact not convertible to JSContact");
                continue;
            };
            match &d.href {
                None => {
                    card.insert(
                        "addressBookIds".into(),
                        json!({ book.remote.clone(): true }),
                    );
                    create.insert(format!("c{}", d.id), Value::Object(card));
                }
                Some(id) => {
                    card.remove("uid");
                    card.remove("@type");
                    card.remove("version");
                    let mut patch = Map::new();
                    for key in REPLACED {
                        patch.insert((*key).to_string(), card.remove(*key).unwrap_or(Value::Null));
                    }
                    patch.extend(card);
                    update.insert(id.clone(), Value::Object(patch));
                }
            }
        }
        if create.is_empty() && update.is_empty() {
            continue;
        }
        let res = client
            .contacts(
                "ContactCard/set",
                json!({ "create": create, "update": update }),
            )
            .await?;
        for d in chunk {
            match &d.href {
                None => {
                    if let Some(id) = res["created"][format!("c{}", d.id)]["id"].as_str() {
                        super::pushed(db, d, id, None).await?;
                    } else if let Some(e) = res["notCreated"].get(format!("c{}", d.id)) {
                        tracing::warn!(card = d.id, error = %e, "contact refused by the JMAP server");
                    }
                }
                Some(id) => {
                    if res["updated"].get(id).is_some() {
                        super::pushed(db, d, id, None).await?;
                    } else if let Some(e) = res["notUpdated"].get(id) {
                        match e["type"].as_str() {
                            // Supprimée là-bas entre-temps : elle y sera recréée.
                            Some("notFound") => {
                                super::drop_remote(db, book.id, std::slice::from_ref(id)).await?
                            }
                            Some("forbidden") => return super::mark_read_only(db, book.id).await,
                            _ => tracing::warn!(card = d.id, error = %e, "contact update refused"),
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn pull(
    db: &SqlitePool,
    account_id: &str,
    client: &Client,
    books: &[LocalBook],
) -> Result<()> {
    let by_remote: HashMap<&str, i64> = books.iter().map(|b| (b.remote.as_str(), b.id)).collect();
    // Changements depuis l'état gardé ; sans état, ou s'il est trop ancien : relecture complète (l'état est pris
    // avant, un changement survenu pendant sera relu la fois suivante).
    let delta = match books.iter().find_map(|b| b.sync_token.as_deref()) {
        Some(since) => match changes(client, since).await {
            Ok(d) => Some(d),
            Err(AppError::Invalid(m)) if m.code == CANNOT_CALCULATE_CHANGES => None,
            Err(e) => return Err(e),
        },
        None => None,
    };
    let (changed, destroyed, full, new_state) = match delta {
        Some((changed, destroyed, state)) => (changed, destroyed, false, state),
        None => {
            let state = current_state(client).await?;
            (all_ids(client).await?, vec![], true, state)
        }
    };
    let (max_get, _) = client.limits();
    // Carnet de chaque fiche lue : une fiche déplacée est retirée des autres carnets.
    let mut placed: Vec<(i64, String)> = Vec::new();
    for chunk in changed.chunks(max_get) {
        let mut res = client
            .contacts("ContactCard/get", json!({ "ids": chunk }))
            .await?;
        let Value::Array(list) = res["list"].take() else {
            return Err(unexpected());
        };
        let mut tx = db.begin().await?;
        for card in list {
            let Value::Object(obj) = card else { continue };
            let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            // Le premier carnet connu de la fiche (une fiche JMAP peut être dans plusieurs).
            let Some(book) = obj
                .get("addressBookIds")
                .and_then(Value::as_object)
                .and_then(|m| m.keys().find_map(|k| by_remote.get(k.as_str()).copied()))
            else {
                continue;
            };
            match to_vcard(obj) {
                Some(text) => {
                    super::store_remote(&mut *tx, book, &id, None, &text).await?;
                }
                None => tracing::warn!(card = %id, "unreadable JSContact card skipped"),
            }
            placed.push((book, id));
        }
        tx.commit().await?;
    }
    for b in books {
        let elsewhere: Vec<String> = placed
            .iter()
            .filter(|(book, _)| *book != b.id)
            .map(|(_, id)| id.clone())
            .chain(destroyed.iter().cloned())
            .collect();
        super::drop_remote(db, b.id, &elsewhere).await?;
        if full {
            // Relecture complète : ce que le serveur n'a plus disparaît d'ici.
            let present: Vec<&str> = changed.iter().map(String::as_str).collect();
            super::drop_missing(db, b.id, &present).await?;
        }
    }
    super::set_account_token(db, account_id, &new_state).await
}

/// Fiches créées ou modifiées, et supprimées, depuis cet état ; et le nouvel état.
async fn changes(client: &Client, since: &str) -> Result<(Vec<String>, Vec<String>, String)> {
    let (mut changed, mut destroyed) = (Vec::new(), Vec::new());
    let mut since = since.to_string();
    loop {
        let res = client
            .contacts("ContactCard/changes", json!({ "sinceState": since }))
            .await?;
        let ids = |key: &str| -> Vec<String> {
            res[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        };
        changed.extend(ids("created"));
        changed.extend(ids("updated"));
        destroyed.extend(ids("destroyed"));
        since = res["newState"].as_str().ok_or_else(unexpected)?.to_string();
        if res["hasMoreChanges"] != Value::Bool(true) {
            break;
        }
    }
    let gone: HashSet<&String> = destroyed.iter().collect();
    changed.retain(|id| !gone.contains(id));
    let mut seen = HashSet::new();
    changed.retain(|id| seen.insert(id.clone()));
    Ok((changed, destroyed, since))
}

/// Toutes les fiches du compte (`ContactCard/query`, page par page).
async fn all_ids(client: &Client) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    loop {
        let res = client
            .contacts("ContactCard/query", json!({ "position": ids.len() }))
            .await?;
        let page: Vec<String> = res["ids"]
            .as_array()
            .ok_or_else(unexpected)?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let total = res["total"].as_u64().map(|t| t as usize);
        let done = page.is_empty() || total.is_none_or(|t| ids.len() + page.len() >= t);
        ids.extend(page);
        if done {
            return Ok(ids);
        }
    }
}

/// État courant des fiches.
async fn current_state(client: &Client) -> Result<String> {
    client
        .contacts("ContactCard/get", json!({ "ids": [] }))
        .await?["state"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(unexpected)
}
