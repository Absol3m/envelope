//! Client JMAP (RFC 8620 pour le cœur, RFC 8621 pour le courrier et l'envoi) : Fastmail, Stalwart, Cyrus…
//!
//! Écrit ici plutôt que pris à `jmap-client` (Stalwart Labs) : cette bibliothèque construit son propre client HTTP
//! (reqwest 0.13, fournisseur aws-lc-rs) à chaque requête et ne peut pas prendre celui de `tls.rs`, dont les
//! certificats sont vérifiés par le système. JMAP n'est que du JSON sur HTTPS : les réponses sont lues par serde_json
//! dans des structures typées (aucun analyseur maison), toute adresse donnée par le serveur doit être en HTTPS
//! (`tls::secure_url`) et les tailles de lots suivent ce que le serveur annonce.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use envelope_core::role::FolderRole;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use url::Url;

use crate::error::{AppError, Result};
use crate::mail::account::{Account, Credential};
use crate::mail::remote::{remote_ids, Flag, Msg, Place};
use crate::mail::smtp::Sealed;

const CORE: &str = "urn:ietf:params:jmap:core";
const MAIL: &str = "urn:ietf:params:jmap:mail";
const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
/// JMAP Contacts (RFC 9610).
const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
/// JMAP Calendars (draft-ietf-jmap-calendars).
const CALENDARS: &str = "urn:ietf:params:jmap:calendars";

/// Délai d'une requête : un téléchargement de message volumineux reste sous ce plafond.
const TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// La ressource de session change rarement (ajout d'un compte partagé, nouvelle capacité) : relue au plus toutes les
/// 5 minutes, et à chaque nouvelle synchro.
const SESSION_TTL: Duration = Duration::from_secs(300);
/// Bornes de ce qu'on demande par appel, quoi que le serveur annonce.
const MAX_BATCH: usize = 500;

/// Ce que la ressource de session apprend (RFC 8620 §2), adresses vérifiées.
#[derive(Debug, Clone)]
struct Session {
    api: Url,
    download: String,
    upload: String,
    account: String,
    max_get: usize,
    max_set: usize,
    submission: bool,
    /// Compte des contacts (RFC 9610), si le serveur en a un.
    contacts: Option<String>,
    /// Compte des agendas, si le serveur en a un.
    calendars: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionResource {
    api_url: String,
    download_url: String,
    upload_url: String,
    primary_accounts: HashMap<String, String>,
    capabilities: HashMap<String, Value>,
}

/// Session lue récemment : pour quelle adresse de ressource (un compte modifié ne réutilise rien), et quand.
struct Cached {
    url: String,
    session: Arc<Session>,
    at: Instant,
}

/// Sessions lues récemment, par compte.
static SESSIONS: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Mutex::default);

/// Boîte aux lettres (RFC 8621 §2).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub role: Option<String>,
    #[serde(default)]
    pub total_emails: i64,
}

impl Mailbox {
    /// Rôle connu de l'application (les noms de rôle JMAP sont ceux du registre IANA, comme `FolderRole`).
    pub fn folder_role(&self) -> Option<FolderRole> {
        self.role
            .as_deref()
            .and_then(|r| serde_json::from_value(Value::String(r.to_ascii_lowercase())).ok())
    }
}

/// Ce que la synchro lit d'un message (RFC 8621 §4.1).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailMeta {
    pub id: String,
    pub blob_id: String,
    #[serde(default)]
    pub mailbox_ids: HashMap<String, bool>,
    #[serde(default)]
    pub keywords: HashMap<String, bool>,
    #[serde(default)]
    pub size: i64,
    pub received_at: Option<String>,
}

impl EmailMeta {
    /// Les mots-clés JMAP ne tiennent pas compte de la casse (RFC 8621 §4.1.1).
    pub fn has_keyword(&self, keyword: &str) -> bool {
        self.keywords
            .iter()
            .any(|(k, on)| *on && k.eq_ignore_ascii_case(keyword))
    }

    pub fn seen(&self) -> bool {
        self.has_keyword("$seen")
    }

    pub fn flagged(&self) -> bool {
        self.has_keyword("$flagged")
    }

    /// Boîtes où le message se trouve.
    pub fn mailboxes(&self) -> impl Iterator<Item = &str> {
        self.mailbox_ids
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| id.as_str())
    }
}

/// Propriétés de `EmailMeta`, demandées à `Email/get`.
pub const META: &[&str] = &[
    "id",
    "blobId",
    "mailboxIds",
    "keywords",
    "size",
    "receivedAt",
];

/// Réponse de `Email/changes` (RFC 8620 §5.2).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub new_state: String,
    pub has_more_changes: bool,
    #[serde(default)]
    pub created: Vec<String>,
    #[serde(default)]
    pub updated: Vec<String>,
    #[serde(default)]
    pub destroyed: Vec<String>,
}

/// Page de `Email/query`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub ids: Vec<String>,
    pub total: Option<i64>,
}

#[derive(Deserialize)]
struct List<T> {
    state: String,
    list: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    id: String,
    email: String,
}

/// Code d'erreur d'une méthode qui dit que l'état connu est trop ancien : tout relire (RFC 8620 §5.2).
pub const CANNOT_CALCULATE_CHANGES: &str = "jmap.cannot_calculate_changes";

pub struct Client {
    http: reqwest::Client,
    auth: HeaderValue,
    session: Arc<Session>,
}

/// Valeur de l'en-tête `Authorization` : jeton (`Bearer`) ou identifiant et mot de passe (`Basic`). Marquée sensible :
/// jamais écrite dans un journal de reqwest.
fn authorization(account: &Account, cred: &Credential) -> Result<HeaderValue> {
    crate::dav::Auth::from_mail(account, cred.clone(), None)
        .header()
        .map_err(|_| {
            AppError::Invalid(msg!(
                "jmap.bad_credentials",
                "these credentials can't be sent to a JMAP server"
            ))
        })
}

/// Adresse sûre ou erreur (le serveur désigne lui-même ses adresses d'API, de téléchargement et de dépôt).
fn secure(url: &str) -> Result<Url> {
    crate::tls::secure_url(url).ok_or_else(|| {
        AppError::Invalid(msg!(
            "jmap.insecure_url",
            "the JMAP server gave an address that isn't HTTPS: {url}",
            url = url
        ))
    })
}

/// Erreur réseau : coupure, nom introuvable ou délai dépassé → « injoignable » (l'action attendra la reconnexion).
fn net(e: reqwest::Error) -> AppError {
    if e.is_connect() || e.is_timeout() {
        AppError::Unreachable(msg!(
            "jmap.unreachable",
            "the JMAP server can't be reached: {detail}",
            detail = e
        ))
    } else {
        AppError::Http(e)
    }
}

/// Réponse HTTP réussie, ou l'erreur qui la décrit.
fn checked(resp: Response) -> Result<Response> {
    match resp.status() {
        s if s.is_success() => Ok(resp),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(AppError::Auth(msg!(
            "jmap.refused",
            "the JMAP server refused the credentials"
        ))),
        s => Err(AppError::Invalid(msg!(
            "jmap.http",
            "the JMAP server answered {status}",
            status = s
        ))),
    }
}

/// Chemin JSON Pointer d'une clé dans un patch (`mailboxIds/<id>`) : `~` et `/` y sont échappés (RFC 6901).
fn pointer(prefix: &str, key: &str) -> String {
    format!("{prefix}/{}", key.replace('~', "~0").replace('/', "~1"))
}

/// Remplit un gabarit d'adresse de niveau 1 (RFC 6570) : `{accountId}`, `{blobId}`, `{type}`, `{name}`.
fn expand(template: &str, vars: &[(&str, &str)]) -> String {
    vars.iter().fold(template.to_string(), |acc, (k, v)| {
        acc.replace(
            &format!("{{{k}}}"),
            &utf8_percent_encode(v, NON_ALPHANUMERIC).to_string(),
        )
    })
}

/// Refus d'une création, d'une modification ou d'une suppression (`notCreated`, `notUpdated`, `notDestroyed`).
fn check_set(resp: &Value) -> Result<()> {
    for key in ["notCreated", "notUpdated", "notDestroyed"] {
        if let Some((_, err)) = resp
            .get(key)
            .and_then(Value::as_object)
            .and_then(|m| m.iter().next())
        {
            return Err(set_error(err));
        }
    }
    Ok(())
}

fn set_error(err: &Value) -> AppError {
    let kind = err.get("type").and_then(Value::as_str).unwrap_or("?");
    if kind == "mailboxHasEmail" {
        return AppError::Invalid(msg!(
            "jmap.mailbox_not_empty",
            "this folder contains messages: empty it first"
        ));
    }
    AppError::Invalid(msg!(
        "jmap.refused_change",
        "the JMAP server refused the change: {kind}",
        kind = kind
    ))
}

/// Identifiant de boîte d'un dossier JMAP.
pub(crate) fn mailbox_id(place: &Place) -> Result<&str> {
    place.remote_id.as_deref().ok_or_else(|| {
        AppError::Invalid(msg!(
            "jmap.unknown_mailbox",
            "this folder isn't known to the JMAP server"
        ))
    })
}

impl Client {
    /// Lit (ou reprend du cache) la ressource de session du compte, avec ses identifiants.
    pub async fn open(account: &Account, cred: &Credential) -> Result<Self> {
        Self::connect(account, cred, false).await
    }

    /// `open`, en relisant toujours la ressource de session (début d'une synchro).
    pub async fn open_fresh(account: &Account, cred: &Credential) -> Result<Self> {
        Self::connect(account, cred, true).await
    }

    /// `open_fresh` pour ce compte de courrier enregistré (identifiants relus du trousseau).
    pub async fn open_account(db: &sqlx::SqlitePool, account_id: &str) -> Result<(Account, Self)> {
        let account = super::account::get(db, account_id).await?;
        let cred = super::account::resolve_credential(&account).await?;
        let client = Self::open_fresh(&account, &cred).await?;
        Ok((account, client))
    }

    async fn connect(account: &Account, cred: &Credential, fresh: bool) -> Result<Self> {
        let url = account.jmap_url.as_deref().ok_or_else(|| {
            AppError::Invalid(msg!(
                "jmap.no_session_url",
                "this account has no JMAP address"
            ))
        })?;
        let http = http_client()?.clone(); // partagé : connexions gardées d'une action à l'autre
        let auth = authorization(account, cred)?;
        let cached = (!fresh)
            .then(|| {
                let cache = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
                cache
                    .get(&account.id)
                    .filter(|c| c.url == url && c.at.elapsed() < SESSION_TTL)
                    .map(|c| c.session.clone())
            })
            .flatten();
        let session = match cached {
            Some(s) => s,
            None => {
                let s = Arc::new(Self::session(&http, &auth, url).await?);
                SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    account.id.clone(),
                    Cached {
                        url: url.to_string(),
                        session: s.clone(),
                        at: Instant::now(),
                    },
                );
                s
            }
        };
        Ok(Self {
            http,
            auth,
            session,
        })
    }

    /// Ressource de session (RFC 8620 §2) : le compte de courrier principal, les adresses et les limites.
    async fn session(http: &reqwest::Client, auth: &HeaderValue, url: &str) -> Result<Session> {
        let resp = http
            .get(secure(url)?)
            .header(AUTHORIZATION, auth.clone())
            .send()
            .await
            .map_err(net)?;
        let res: SessionResource = checked(resp)?.json().await?;
        let account = res.primary_accounts.get(MAIL).cloned().ok_or_else(|| {
            AppError::Invalid(msg!(
                "jmap.no_mail",
                "this JMAP server offers no mail account"
            ))
        })?;
        let limit = |key: &str| {
            res.capabilities
                .get(CORE)
                .and_then(|c| c.get(key))
                .and_then(Value::as_u64)
                .map_or(MAX_BATCH, |n| (n as usize).clamp(1, MAX_BATCH))
        };
        // Les gabarits ne sont vérifiés qu'une fois remplis : `{accountId}` n'est pas une adresse valable.
        let api = secure(&res.api_url)?;
        let probe = expand(
            &res.download_url,
            &[
                ("accountId", "a"),
                ("blobId", "b"),
                ("type", "t"),
                ("name", "n"),
            ],
        );
        secure(&probe)?;
        secure(&expand(&res.upload_url, &[("accountId", "a")]))?;
        Ok(Session {
            api,
            download: res.download_url,
            upload: res.upload_url,
            account,
            max_get: limit("maxObjectsInGet"),
            max_set: limit("maxObjectsInSet"),
            submission: res.capabilities.contains_key(SUBMISSION),
            contacts: res.primary_accounts.get(CONTACTS).cloned(),
            calendars: res.primary_accounts.get(CALENDARS).cloned(),
        })
    }

    /// Oublie la session gardée du compte (secrets ou adresse modifiés).
    pub fn forget(account_id: &str) {
        SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account_id);
    }

    /// Envoie des appels de méthode en une requête ; rend les réponses (nom, arguments, identifiant d'appel). Une
    /// méthode en erreur fait échouer le tout.
    async fn request(&self, calls: Vec<(&str, Value)>) -> Result<Vec<(String, Value, String)>> {
        let mut using = vec![CORE, MAIL];
        if calls
            .iter()
            .any(|(m, _)| m.starts_with("EmailSubmission/") || m.starts_with("Identity/"))
        {
            using.push(SUBMISSION);
        }
        if calls
            .iter()
            .any(|(m, _)| m.starts_with("AddressBook/") || m.starts_with("ContactCard/"))
        {
            using.push(CONTACTS);
        }
        if calls.iter().any(|(m, _)| {
            m.starts_with("Calendar/")
                || m.starts_with("CalendarEvent/")
                || m.starts_with("ParticipantIdentity/")
        }) {
            using.push(CALENDARS);
        }
        let method_calls: Vec<Value> = calls
            .into_iter()
            .enumerate()
            .map(|(i, (method, args))| json!([method, args, format!("c{i}")]))
            .collect();
        let resp = self
            .http
            .post(self.session.api.clone())
            .header(AUTHORIZATION, self.auth.clone())
            .json(&json!({ "using": using, "methodCalls": method_calls }))
            .send()
            .await
            .map_err(net)?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            method_responses: Vec<(String, Value, String)>,
        }
        let out: Envelope = checked(resp)?.json().await?;
        for (name, args, _) in &out.method_responses {
            if name == "error" {
                let kind = args.get("type").and_then(Value::as_str).unwrap_or("?");
                if kind == "cannotCalculateChanges" {
                    return Err(AppError::Invalid(msg!(
                        "jmap.cannot_calculate_changes",
                        "the JMAP server can't list the changes since the last sync"
                    )));
                }
                return Err(AppError::Invalid(msg!(
                    "jmap.method",
                    "the JMAP server refused the request: {kind}",
                    kind = kind
                )));
            }
        }
        Ok(out.method_responses)
    }

    /// Le serveur a-t-il des contacts (RFC 9610) pour ce compte ?
    pub fn has_contacts(&self) -> bool {
        self.session.contacts.is_some()
    }

    /// Lots au plus par `*/get` et `*/set`, selon le serveur.
    pub fn limits(&self) -> (usize, usize) {
        (self.session.max_get, self.session.max_set)
    }

    /// Le serveur a-t-il des agendas (JMAP Calendars) pour ce compte ?
    pub fn has_calendars(&self) -> bool {
        self.session.calendars.is_some()
    }

    /// Un appel JMAP Calendars, dans le compte des agendas ; rend ses arguments de réponse.
    pub async fn calendars(&self, method: &str, mut args: Value) -> Result<Value> {
        let account = self.session.calendars.as_deref().ok_or_else(|| {
            AppError::Invalid(msg!(
                "jmap.no_calendars",
                "this JMAP server offers no calendars"
            ))
        })?;
        args["accountId"] = json!(account);
        self.one(method, args).await
    }

    /// Un appel JMAP Contacts, dans le compte des contacts ; rend ses arguments de réponse.
    pub async fn contacts(&self, method: &str, mut args: Value) -> Result<Value> {
        let account = self.session.contacts.as_deref().ok_or_else(|| {
            AppError::Invalid(msg!(
                "jmap.no_contacts",
                "this JMAP server offers no contacts"
            ))
        })?;
        args["accountId"] = json!(account);
        self.one(method, args).await
    }

    /// Un seul appel ; rend ses arguments de réponse.
    async fn call(&self, method: &str, mut args: Value) -> Result<Value> {
        args["accountId"] = json!(self.session.account);
        self.one(method, args).await
    }

    async fn one(&self, method: &str, args: Value) -> Result<Value> {
        self.request(vec![(method, args)])
            .await?
            .into_iter()
            .next()
            .map(|(_, v, _)| v)
            .ok_or_else(unexpected)
    }

    // ---------- Boîtes ----------

    /// Toutes les boîtes du compte.
    pub async fn mailboxes(&self) -> Result<Vec<Mailbox>> {
        let props = ["id", "name", "parentId", "role", "totalEmails"];
        let res: List<Mailbox> = read(
            self.call("Mailbox/get", json!({ "ids": null, "properties": props }))
                .await?,
        )?;
        Ok(res.list)
    }

    /// Crée une boîte ; rend son identifiant.
    pub async fn create_mailbox(
        &self,
        parent: Option<&str>,
        name: &str,
        role: Option<FolderRole>,
    ) -> Result<String> {
        let res = self
            .call(
                "Mailbox/set",
                json!({ "create": { "new": { "name": name, "parentId": parent, "role": role } } }),
            )
            .await?;
        created_id(&res)
    }

    pub async fn rename_mailbox(&self, id: &str, name: &str) -> Result<()> {
        let res = self
            .call("Mailbox/set", json!({ "update": { id: { "name": name } } }))
            .await?;
        check_set(&res)
    }

    /// Supprime une boîte vide (le serveur refuse une boîte qui contient des messages : `mailboxHasEmail`).
    pub async fn destroy_mailbox(&self, id: &str) -> Result<()> {
        let res = self
            .call(
                "Mailbox/set",
                json!({ "destroy": [id], "onDestroyRemoveEmails": false }),
            )
            .await?;
        check_set(&res)
    }

    /// Boîte de ce rôle, créée sous `default_name` à la racine s'il n'y en a pas.
    pub async fn role_mailbox(&self, role: FolderRole, default_name: &str) -> Result<Place> {
        let boxes = self.mailboxes().await?;
        let (id, name) = match boxes.iter().find(|b| b.folder_role() == Some(role)) {
            Some(b) => (b.id.clone(), b.name.clone()),
            None => (
                self.create_mailbox(None, default_name, Some(role)).await?,
                default_name.to_string(),
            ),
        };
        // Boîte créée à l'instant : à la racine, son chemin est son nom.
        let path = paths(&boxes).remove(&id).unwrap_or_else(|| escape(&name));
        Ok(Place {
            path,
            remote_id: Some(id),
        })
    }

    // ---------- Messages ----------

    /// État courant des messages (point de départ de `Email/changes`).
    pub async fn email_state(&self) -> Result<String> {
        let res: List<Value> = read(self.call("Email/get", json!({ "ids": [] })).await?)?;
        Ok(res.state)
    }

    /// Messages d'une boîte, du plus récent au plus ancien, à partir de `position`.
    pub async fn query(&self, mailbox: &str, position: i64, limit: usize) -> Result<Page> {
        read(
            self.call(
                "Email/query",
                json!({
                    "filter": { "inMailbox": mailbox },
                    "sort": [{ "property": "receivedAt", "isAscending": false }],
                    "position": position,
                    "limit": limit.min(self.session.max_get),
                    "calculateTotal": true,
                }),
            )
            .await?,
        )
    }

    /// Tous les identifiants d'une boîte.
    async fn all_ids(&self, mailbox: &str) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        loop {
            let page = self.query(mailbox, ids.len() as i64, MAX_BATCH).await?;
            let done = page.ids.is_empty();
            ids.extend(page.ids);
            if done || page.total.is_some_and(|t| ids.len() as i64 >= t) {
                return Ok(ids);
            }
        }
    }

    /// Lit ces propriétés des messages, par lots.
    pub async fn get<T: DeserializeOwned>(&self, ids: &[String], props: &[&str]) -> Result<Vec<T>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(self.session.max_get) {
            let res: List<T> = read(
                self.call("Email/get", json!({ "ids": chunk, "properties": props }))
                    .await?,
            )?;
            out.extend(res.list);
        }
        Ok(out)
    }

    /// Changements depuis `since`.
    pub async fn changes(&self, since: &str) -> Result<Changes> {
        read(
            self.call(
                "Email/changes",
                json!({ "sinceState": since, "maxChanges": self.session.max_get }),
            )
            .await?,
        )
    }

    /// Modifie (patch) et détruit des messages, par lots ; le moindre refus est une erreur.
    async fn set(&self, updates: Vec<(String, Value)>, destroy: Vec<String>) -> Result<()> {
        let max = self.session.max_set;
        for chunk in updates.chunks(max) {
            let map: Map<String, Value> = chunk.iter().cloned().collect();
            check_set(&self.call("Email/set", json!({ "update": map })).await?)?;
        }
        for chunk in destroy.chunks(max) {
            check_set(&self.call("Email/set", json!({ "destroy": chunk })).await?)?;
        }
        Ok(())
    }

    /// Le même patch pour chaque message.
    async fn patch_all(&self, ids: &[String], patch: Value) -> Result<()> {
        let update = ids.iter().map(|id| (id.clone(), patch.clone())).collect();
        self.set(update, Vec::new()).await
    }

    pub async fn set_keyword(&self, msgs: &[Msg], flag: Flag, on: bool) -> Result<()> {
        let keyword = match flag {
            Flag::Seen => "$seen",
            Flag::Flagged => "$flagged",
        };
        let value = if on { json!(true) } else { Value::Null };
        self.patch_all(
            &remote_ids(msgs),
            patch([(pointer("keywords", keyword), value)]),
        )
        .await
    }

    /// Retire de `from` et met dans `to` ; sans `to`, retire seulement de `from` (suppression définitive) : un message
    /// qui n'est dans aucune autre boîte est alors détruit.
    pub async fn move_to(&self, msgs: &[Msg], from: &Place, to: Option<&Place>) -> Result<()> {
        let from = mailbox_id(from)?;
        let ids = remote_ids(msgs);
        match to {
            Some(to) => {
                let p = patch([
                    (pointer("mailboxIds", from), Value::Null),
                    (pointer("mailboxIds", mailbox_id(to)?), json!(true)),
                ]);
                self.patch_all(&ids, p).await
            }
            None => self.remove_from(&ids, from).await,
        }
    }

    async fn remove_from(&self, ids: &[String], mailbox: &str) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Boxes {
            id: String,
            mailbox_ids: HashMap<String, bool>,
        }
        let mut update = Vec::new();
        let mut destroy = Vec::new();
        for m in self.get::<Boxes>(ids, &["id", "mailboxIds"]).await? {
            let elsewhere = m.mailbox_ids.iter().any(|(id, on)| *on && id != mailbox);
            if elsewhere {
                update.push((m.id, patch([(pointer("mailboxIds", mailbox), Value::Null)])));
            } else {
                destroy.push(m.id);
            }
        }
        self.set(update, destroy).await
    }

    pub async fn add_to(&self, msgs: &[Msg], to: &Place) -> Result<()> {
        let p = patch([(pointer("mailboxIds", mailbox_id(to)?), json!(true))]);
        self.patch_all(&remote_ids(msgs), p).await
    }

    pub async fn empty(&self, at: &Place) -> Result<()> {
        let mailbox = mailbox_id(at)?;
        let ids = self.all_ids(mailbox).await?;
        self.remove_from(&ids, mailbox).await
    }

    /// Détruit ces messages (toutes boîtes confondues) : versions remplacées d'un brouillon.
    pub async fn destroy(&self, ids: Vec<String>) -> Result<()> {
        self.set(Vec::new(), ids).await
    }

    /// Message brut d'un blob.
    pub async fn download(&self, blob_id: &str) -> Result<Vec<u8>> {
        let url = expand(
            &self.session.download,
            &[
                ("accountId", &self.session.account),
                ("blobId", blob_id),
                ("type", "message/rfc822"),
                ("name", "message.eml"),
            ],
        );
        let resp = self
            .http
            .get(secure(&url)?)
            .header(AUTHORIZATION, self.auth.clone())
            .send()
            .await
            .map_err(net)?;
        Ok(checked(resp)?.bytes().await.map_err(net)?.to_vec())
    }

    /// Messages bruts, par `uid` local.
    pub async fn fetch_raw(&self, msgs: &[Msg]) -> Result<HashMap<i64, Vec<u8>>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Blob {
            id: String,
            blob_id: String,
        }
        let blobs: HashMap<String, String> = self
            .get::<Blob>(&remote_ids(msgs), &["id", "blobId"])
            .await?
            .into_iter()
            .map(|b| (b.id, b.blob_id))
            .collect();
        let mut out = HashMap::new();
        for m in msgs {
            if let Some(blob) = m.remote_id.as_ref().and_then(|id| blobs.get(id)) {
                out.insert(m.uid, self.download(blob).await?);
            }
        }
        Ok(out)
    }

    /// Dépose un message brut ; rend son blob.
    async fn upload(&self, raw: &[u8]) -> Result<String> {
        let url = expand(
            &self.session.upload,
            &[("accountId", &self.session.account)],
        );
        let resp = self
            .http
            .post(secure(&url)?)
            .header(AUTHORIZATION, self.auth.clone())
            .header(CONTENT_TYPE, "message/rfc822")
            .body(raw.to_vec())
            .send()
            .await
            .map_err(net)?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Uploaded {
            blob_id: String,
        }
        let up: Uploaded = checked(resp)?.json().await?;
        Ok(up.blob_id)
    }

    /// Range un message brut dans une boîte avec ces mots-clés (`$draft`, `$seen`) ; rend son identifiant.
    pub async fn import(&self, raw: &[u8], mailbox: &str, keywords: &[&str]) -> Result<String> {
        let blob = self.upload(raw).await?;
        let keywords: Map<String, Value> = keywords
            .iter()
            .map(|k| (k.to_string(), json!(true)))
            .collect();
        let mut mailboxes = Map::new();
        mailboxes.insert(mailbox.to_string(), json!(true));
        let res = self
            .call(
                "Email/import",
                json!({ "emails": { "new": { "blobId": blob, "mailboxIds": mailboxes, "keywords": keywords } } }),
            )
            .await?;
        created_id(&res)
    }

    // ---------- Envoi ----------

    /// Envoie un message déjà construit (RFC 8621 §7) : rangé dans « Brouillons », soumis avec l'enveloppe du message
    /// (qui garde le Bcc), puis déplacé dans « Envoyés » par le serveur une fois parti. Refusé : le brouillon déposé
    /// pour l'occasion est retiré.
    pub async fn submit(&self, account: &Account, sealed: &Sealed) -> Result<()> {
        if !self.session.submission {
            return Err(AppError::Invalid(msg!(
                "jmap.no_submission",
                "this JMAP server doesn't send messages"
            )));
        }
        let from = sealed.from.clone().unwrap_or_else(|| account.email.clone());
        let identity = self.identity_for(&from).await?;
        let drafts = self.role_mailbox(FolderRole::Drafts, "Drafts").await?;
        let sent = self.role_mailbox(FolderRole::Sent, "Sent").await?;
        let (drafts, sent) = (mailbox_id(&drafts)?, mailbox_id(&sent)?);
        let email = self
            .import(&sealed.raw, drafts, &["$draft", "$seen"])
            .await?;
        let rcpt: Vec<Value> = sealed.to.iter().map(|a| json!({ "email": a })).collect();
        let moved = patch([
            (pointer("mailboxIds", drafts), Value::Null),
            (pointer("mailboxIds", sent), json!(true)),
            (pointer("keywords", "$draft"), Value::Null),
        ]);
        let sent_ok = self
            .call(
                "EmailSubmission/set",
                json!({
                    "create": { "sub": {
                        "identityId": identity,
                        "emailId": email,
                        "envelope": { "mailFrom": { "email": from }, "rcptTo": rcpt },
                    } },
                    "onSuccessUpdateEmail": { "#sub": moved },
                }),
            )
            .await
            .and_then(|res| check_set(&res));
        if let Err(e) = sent_ok {
            let _ = self.destroy(vec![email]).await; // pas de faux brouillon laissé derrière
            return Err(match e {
                e @ AppError::Unreachable(_) => e,
                e => AppError::Smtp(msg!(
                    "jmap.submission_refused",
                    "the JMAP server refused to send the message: {detail}",
                    detail = e
                )),
            });
        }
        Ok(())
    }

    /// Identité d'envoi de cette adresse (ou d'un joker `*@domaine`).
    async fn identity_for(&self, from: &str) -> Result<String> {
        let res: List<Identity> = read(self.call("Identity/get", json!({ "ids": null })).await?)?;
        let domain = from.rsplit_once('@').map(|(_, d)| d).unwrap_or("");
        let found = res
            .list
            .iter()
            .find(|i| i.email.eq_ignore_ascii_case(from))
            .or_else(|| {
                res.list
                    .iter()
                    .find(|i| i.email.eq_ignore_ascii_case(&format!("*@{domain}")))
            });
        found.map(|i| i.id.clone()).ok_or_else(|| {
            AppError::Invalid(msg!(
                "jmap.no_identity",
                "the JMAP server has no sending identity for {address}",
                address = from
            ))
        })
    }
}

/// Ressource de session d'un compte : l'adresse donnée (un simple nom d'hôte vaut `https://<hôte>/.well-known/jmap`,
/// RFC 8620 § 2.2), sinon celle de Fastmail pour ses domaines, sinon `https://<domaine de l'adresse>/.well-known/jmap`.
pub fn session_url(email: &str, given: Option<&str>) -> Result<Url> {
    let given = given.map(str::trim).filter(|g| !g.is_empty());
    let text = match given {
        Some(g) if g.contains("://") => g.to_string(),
        Some(g) => format!("https://{g}"),
        None => {
            let domain = crate::mail::autoconfig::email_domain(email.trim())?;
            if matches!(domain.as_str(), "fastmail.com" | "fastmail.fm") {
                "https://api.fastmail.com/jmap/session".to_string()
            } else {
                format!("https://{domain}")
            }
        }
    };
    let mut url = secure(&text)?;
    if url.path() == "/" {
        url.set_path("/.well-known/jmap");
    }
    Ok(url)
}

/// Client HTTP de JMAP, un pour tout le processus (comme `share` et `oauth`) ; certificats vérifiés par le système.
pub(crate) fn http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let client = crate::tls::http_builder()?
        .timeout(TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

fn unexpected() -> AppError {
    AppError::Invalid(msg!(
        "jmap.unexpected",
        "unexpected answer from the JMAP server"
    ))
}

fn read<T: DeserializeOwned>(v: Value) -> Result<T> {
    Ok(serde_json::from_value(v)?)
}

/// Identifiant de l'objet créé sous la clé `new` d'un `*/set` ou `Email/import` (refus vérifié).
fn created_id(res: &Value) -> Result<String> {
    check_set(res)?;
    res.pointer("/created/new/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(unexpected)
}

/// Patch JSON (RFC 8620 § 5.3) de quelques chemins.
fn patch<const N: usize>(pairs: [(String, Value); N]) -> Value {
    Value::Object(pairs.into_iter().collect())
}

/// Nom de boîte dans un chemin : `%` et `/` échappés, pour que le délimiteur `/` sépare toujours des niveaux.
pub fn escape(name: &str) -> String {
    name.replace('%', "%25").replace('/', "%2F")
}

/// Délimiteur des chemins de dossiers JMAP (voir `escape`).
pub const DELIMITER: &str = "/";

/// Chemin de chaque boîte (noms de ses ancêtres échappés, joints par `/`), par identifiant.
pub fn paths(boxes: &[Mailbox]) -> HashMap<String, String> {
    tree_paths(boxes, |b| (&b.id, &b.name, b.parent_id.as_deref()))
}

/// Chemin de chaque élément d'un arbre de dossiers (JMAP, Graph) donné à plat : noms de ses ancêtres échappés, joints
/// par `DELIMITER`, par identifiant. `node` : identifiant, nom, parent. Un parent absent de la liste est la racine ; une
/// boucle de parents (serveur incohérent) s'arrête au premier retour.
pub fn tree_paths<T>(
    items: &[T],
    node: impl Fn(&T) -> (&str, &str, Option<&str>),
) -> HashMap<String, String> {
    let by_id: HashMap<&str, &T> = items.iter().map(|i| (node(i).0, i)).collect();
    items
        .iter()
        .map(|item| {
            let (id, name, mut parent) = node(item);
            let mut parts = vec![escape(name)];
            let mut seen = HashSet::from([id]);
            while let Some(p) = parent.and_then(|id| by_id.get(id)) {
                let (pid, pname, pparent) = node(p);
                if !seen.insert(pid) {
                    break;
                }
                parts.push(escape(pname));
                parent = pparent;
            }
            parts.reverse();
            (id.to_string(), parts.join(DELIMITER))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresse_de_session() {
        let url = |e, g| session_url(e, g).unwrap().to_string();
        assert_eq!(
            url("a@example.org", None),
            "https://example.org/.well-known/jmap"
        );
        assert_eq!(
            url("a@Fastmail.com", None),
            "https://api.fastmail.com/jmap/session"
        );
        assert_eq!(
            url("a@x.fr", Some(" mail.x.fr ")),
            "https://mail.x.fr/.well-known/jmap"
        );
        assert_eq!(
            url("a@x.fr", Some("http://localhost:8080")),
            "http://localhost:8080/.well-known/jmap"
        );
        assert_eq!(
            url("a@x.fr", Some("https://jmap.x.fr/session")),
            "https://jmap.x.fr/session"
        );
        assert!(session_url("a@x.fr", Some("http://mail.x.fr")).is_err());
        assert!(session_url("pas-une-adresse", None).is_err());
    }

    fn mailbox(id: &str, name: &str, parent: Option<&str>) -> Mailbox {
        Mailbox {
            id: id.into(),
            name: name.into(),
            parent_id: parent.map(Into::into),
            role: None,
            total_emails: 0,
        }
    }

    #[test]
    fn chemins_des_boites_echappes_et_sans_boucle() {
        let boxes = [
            mailbox("a", "Projets", None),
            mailbox("b", "2026/27", Some("a")),
            mailbox("c", "100%", Some("b")),
            // Parents en boucle : le chemin s'arrête au lieu de tourner sans fin.
            mailbox("x", "X", Some("y")),
            mailbox("y", "Y", Some("x")),
        ];
        let p = paths(&boxes);
        assert_eq!(p["a"], "Projets");
        assert_eq!(p["b"], "Projets/2026%2F27");
        assert_eq!(p["c"], "Projets/2026%2F27/100%25");
        assert_eq!(p["x"], "Y/X");
    }

    #[test]
    fn gabarits_et_pointeurs_encodes() {
        assert_eq!(
            expand(
                "https://h/dl/{accountId}/{blobId}/{name}?type={type}",
                &[
                    ("accountId", "u 1"),
                    ("blobId", "B/2"),
                    ("name", "m.eml"),
                    ("type", "message/rfc822")
                ]
            ),
            "https://h/dl/u%201/B%2F2/m%2Eeml?type=message%2Frfc822"
        );
        assert_eq!(pointer("mailboxIds", "a/b~c"), "mailboxIds/a~1b~0c");
    }

    #[test]
    fn roles_et_mots_cles() {
        let mut b = mailbox("i", "Inbox", None);
        b.role = Some("Inbox".into());
        assert_eq!(b.folder_role(), Some(FolderRole::Inbox));
        b.role = Some("important".into());
        assert_eq!(b.folder_role(), None);
        let m: EmailMeta = serde_json::from_value(json!({
            "id": "M1", "blobId": "B1", "mailboxIds": { "i": true, "z": false },
            "keywords": { "$Seen": true, "$flagged": false }, "size": 10
        }))
        .unwrap();
        assert!(m.seen() && !m.flagged());
        assert_eq!(m.mailboxes().collect::<Vec<_>>(), ["i"]);
    }

    #[test]
    fn refus_d_une_modification() {
        assert!(check_set(&json!({ "updated": { "M1": null } })).is_ok());
        let err = check_set(&json!({ "notDestroyed": { "M1": { "type": "mailboxHasEmail" } } }))
            .unwrap_err();
        assert!(matches!(err, AppError::Invalid(m) if m.code == "jmap.mailbox_not_empty"));
    }
}
