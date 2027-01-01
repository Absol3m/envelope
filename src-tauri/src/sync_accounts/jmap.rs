//! Synchro JMAP, commune à JMAP Contacts (RFC 9610) et JMAP Calendars : collections (`AddressBook`, `Calendar`) et
//! éléments (`ContactCard`, `CalendarEvent`), avec les identifiants du compte de courrier JMAP. L'élément reste une
//! vCard ou un iCalendar sur cet appareil : calcard convertit dans les deux sens (JSContact RFC 9555, JSCalendar
//! RFC 8984). L'identifiant JMAP de l'élément tient lieu d'adresse (`href`) ; l'état des éléments (un pour le compte)
//! est gardé comme jeton de synchro de chaque collection.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use super::store::{self, Domain, LocalCollection, RemoteCollection};
use super::SyncAccount;
use crate::error::{AppError, Result};
use crate::mail::jmap::{Client, CANNOT_CALCULATE_CHANGES};

/// Ce qui distingue JMAP Contacts et JMAP Calendars.
pub trait JmapDomain: Domain {
    /// Type des collections (`AddressBook`, `Calendar`).
    const COLLECTION: &'static str;
    /// Type des éléments (`ContactCard`, `CalendarEvent`).
    const ITEM: &'static str;
    /// Propriété qui range un élément dans ses collections.
    const IDS: &'static str;
    /// Propriétés qu'un élément modifié sur cet appareil remplace entièrement : absentes de la nouvelle version,
    /// elles sont effacées sur le serveur (une mise à jour JMAP ne touche que les propriétés nommées).
    const REPLACED: &'static [&'static str];
    /// Propriétés demandées pour les collections.
    const COLLECTION_PROPERTIES: &'static [&'static str];
    /// Un appel dans le compte de ce service.
    async fn call(client: &Client, method: &str, args: Value) -> Result<Value>;
    /// Arguments ajoutés à chaque `*/set` (ex. envoi des invitations par le serveur).
    fn set_args() -> Map<String, Value> {
        Map::new()
    }
    fn collection(v: &Value) -> Option<RemoteCollection>;
    /// Objet JMAP (sans identifiant ni collections) d'un élément enregistré.
    fn to_json(body: &str) -> Option<Map<String, Value>>;
    /// Texte enregistré d'un objet JMAP (ses propriétés propres à JMAP déjà retirées).
    fn from_json(obj: Map<String, Value>) -> Option<String>;
    /// Propriétés propres à JMAP, retirées avant conversion.
    const JMAP_ONLY: &'static [&'static str];
}

fn unexpected() -> AppError {
    AppError::Invalid(msg!(
        "jmap.unexpected",
        "unexpected answer from the JMAP server"
    ))
}

/// Ouvre le client JMAP du compte de courrier qui prête ses identifiants.
pub async fn open(db: &SqlitePool, a: &SyncAccount) -> Result<Client> {
    let mail_id = a
        .mail_account_id
        .as_deref()
        .ok_or_else(|| AppError::NotFound(msg!("sync.not_found", "sync account not found")))?;
    Ok(Client::open_account(db, mail_id).await?.1)
}

pub async fn sync<D: JmapDomain>(db: &SqlitePool, account_id: &str, client: &Client) -> Result<()> {
    let r = D::call(
        client,
        &format!("{}/get", D::COLLECTION),
        json!({ "ids": null, "properties": D::COLLECTION_PROPERTIES }),
    )
    .await?;
    let remote: Vec<RemoteCollection> = r["list"]
        .as_array()
        .ok_or_else(unexpected)?
        .iter()
        .filter_map(D::collection)
        .collect();
    let local = store::reconcile::<D>(db, account_id, &remote).await?;
    for c in local.iter().filter(|c| !c.read_only) {
        push::<D>(db, client, c).await?;
    }
    pull::<D>(db, account_id, client, &local).await
}

/// Objet JMAP d'un élément, sans ses propriétés propres à JMAP.
pub fn strip<D: JmapDomain>(mut obj: Map<String, Value>) -> Map<String, Value> {
    for key in D::JMAP_ONLY {
        obj.remove(*key);
    }
    obj
}

async fn push<D: JmapDomain>(db: &SqlitePool, client: &Client, c: &LocalCollection) -> Result<()> {
    let (_, max_set) = client.limits();
    let set = format!("{}/set", D::ITEM);
    let with = |mut args: Value| {
        for (k, v) in D::set_args() {
            args[k] = v;
        }
        args
    };
    let gone: Vec<String> = store::tombstones::<D>(db, c.id)
        .await?
        .into_iter()
        .map(|(href, _)| href)
        .collect();
    for chunk in gone.chunks(max_set) {
        let r = D::call(client, &set, with(json!({ "destroy": chunk }))).await?;
        // Détruit, ou déjà absent : la trace est oubliée ; un autre refus la garde pour la prochaine fois.
        let refused = r["notDestroyed"].as_object();
        for href in chunk {
            let kept = refused
                .and_then(|m| m.get(href))
                .is_some_and(|e| e["type"] != "notFound");
            if !kept {
                store::forget_tombstone::<D>(db, c.id, href).await?;
            }
        }
    }
    let dirty = store::dirty::<D>(db, c.id).await?;
    for chunk in dirty.chunks(max_set) {
        let mut create = Map::new();
        let mut update = Map::new();
        for d in chunk {
            let Some(mut obj) = D::to_json(&d.body) else {
                tracing::warn!(item = d.id, "item not convertible to JMAP");
                continue;
            };
            match &d.href {
                None => {
                    obj.insert(D::IDS.into(), json!({ c.remote.clone(): true }));
                    create.insert(format!("c{}", d.id), Value::Object(obj));
                }
                Some(id) => {
                    for key in ["uid", "@type", "version"] {
                        obj.remove(key);
                    }
                    let mut patch = Map::new();
                    for key in D::REPLACED {
                        patch.insert((*key).to_string(), obj.remove(*key).unwrap_or(Value::Null));
                    }
                    patch.extend(obj);
                    update.insert(id.clone(), Value::Object(patch));
                }
            }
        }
        if create.is_empty() && update.is_empty() {
            continue;
        }
        let res = D::call(
            client,
            &set,
            with(json!({ "create": create, "update": update })),
        )
        .await?;
        for d in chunk {
            match &d.href {
                None => {
                    if let Some(id) = res["created"][format!("c{}", d.id)]["id"].as_str() {
                        store::pushed::<D>(db, d, id, None).await?;
                    } else if let Some(e) = res["notCreated"].get(format!("c{}", d.id)) {
                        tracing::warn!(item = d.id, error = %e, "item refused by the JMAP server");
                    }
                }
                Some(id) => {
                    if res["updated"].get(id).is_some() {
                        store::pushed::<D>(db, d, id, None).await?;
                    } else if let Some(e) = res["notUpdated"].get(id) {
                        match e["type"].as_str() {
                            // Supprimé là-bas entre-temps : il y sera recréé.
                            Some("notFound") => {
                                store::drop_remote::<D>(db, c.id, std::slice::from_ref(id)).await?
                            }
                            Some("forbidden") => return store::mark_read_only::<D>(db, c.id).await,
                            _ => tracing::warn!(item = d.id, error = %e, "item update refused"),
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn pull<D: JmapDomain>(
    db: &SqlitePool,
    account_id: &str,
    client: &Client,
    local: &[LocalCollection],
) -> Result<()> {
    let by_remote: HashMap<&str, i64> = local.iter().map(|c| (c.remote.as_str(), c.id)).collect();
    // Changements depuis l'état gardé ; sans état, ou s'il est trop ancien : relecture complète (l'état est pris
    // avant, un changement survenu pendant sera relu la fois suivante).
    let delta = match local.iter().find_map(|c| c.sync_token.as_deref()) {
        Some(since) => match changes::<D>(client, since).await {
            Ok(d) => Some(d),
            Err(AppError::Invalid(m)) if m.code == CANNOT_CALCULATE_CHANGES => None,
            Err(e) => return Err(e),
        },
        None => None,
    };
    let (changed, destroyed, full, new_state) = match delta {
        Some((changed, destroyed, state)) => (changed, destroyed, false, state),
        None => {
            let state = current_state::<D>(client).await?;
            (all_ids::<D>(client).await?, vec![], true, state)
        }
    };
    let (max_get, _) = client.limits();
    // Collection de chaque élément lu : un élément déplacé est retiré des autres collections.
    let mut placed: Vec<(i64, String)> = Vec::new();
    for chunk in changed.chunks(max_get) {
        let mut res = D::call(client, &format!("{}/get", D::ITEM), json!({ "ids": chunk })).await?;
        let Value::Array(list) = res["list"].take() else {
            return Err(unexpected());
        };
        let mut tx = db.begin().await?;
        for item in list {
            let Value::Object(obj) = item else { continue };
            let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            // La première collection connue de l'élément (un élément JMAP peut être dans plusieurs).
            let Some(collection) = obj
                .get(D::IDS)
                .and_then(Value::as_object)
                .and_then(|m| m.keys().find_map(|k| by_remote.get(k.as_str()).copied()))
            else {
                continue;
            };
            match D::from_json(strip::<D>(obj)) {
                Some(text) => {
                    store::store_remote::<D>(&mut *tx, collection, &id, None, &text).await?;
                }
                None => tracing::warn!(item = %id, "unreadable JMAP item skipped"),
            }
            placed.push((collection, id));
        }
        tx.commit().await?;
    }
    for c in local {
        let elsewhere: Vec<String> = placed
            .iter()
            .filter(|(collection, _)| *collection != c.id)
            .map(|(_, id)| id.clone())
            .chain(destroyed.iter().cloned())
            .collect();
        store::drop_remote::<D>(db, c.id, &elsewhere).await?;
        if full {
            // Relecture complète : ce que le serveur n'a plus disparaît d'ici.
            let present: Vec<&str> = changed.iter().map(String::as_str).collect();
            store::drop_missing::<D>(db, c.id, &present).await?;
        }
    }
    store::set_account_token::<D>(db, account_id, &new_state).await
}

/// Éléments créés ou modifiés, et supprimés, depuis cet état ; et le nouvel état.
async fn changes<D: JmapDomain>(
    client: &Client,
    since: &str,
) -> Result<(Vec<String>, Vec<String>, String)> {
    let (mut changed, mut destroyed) = (Vec::new(), Vec::new());
    let mut since = since.to_string();
    loop {
        let res = D::call(
            client,
            &format!("{}/changes", D::ITEM),
            json!({ "sinceState": since }),
        )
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

/// Tous les éléments du compte (`*/query`, page par page).
async fn all_ids<D: JmapDomain>(client: &Client) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    loop {
        let res = D::call(
            client,
            &format!("{}/query", D::ITEM),
            json!({ "position": ids.len() }),
        )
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

/// État courant des éléments.
async fn current_state<D: JmapDomain>(client: &Client) -> Result<String> {
    D::call(client, &format!("{}/get", D::ITEM), json!({ "ids": [] })).await?["state"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(unexpected)
}
