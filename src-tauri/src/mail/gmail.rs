//! API Gmail (REST v1, <https://developers.google.com/workspace/gmail/api/reference/rest>) : les vrais libellés (un
//! message à plusieurs libellés a une ligne par libellé, comme une boîte JMAP), les changements depuis un état
//! (`users.history.list`), l'envoi (`users.messages.send`, rangé dans « Envoyés » par Gmail).
//!
//! Dossiers : les libellés de l'utilisateur et ceux du système qui en tiennent lieu (boîte de réception, envoyés,
//! brouillons, spam, corbeille) ; « Tous les messages » n'est pas un libellé : un dossier fictif (`ALL_MAIL`, jamais
//! synchronisé) sert de destination à « Archiver », qui retire simplement le libellé d'origine. Lu, suivi : libellés
//! `UNREAD` et `STARRED`.

use std::collections::{HashMap, HashSet};

use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use envelope_core::role::FolderRole;
use futures::future::try_join_all;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::error::Result;
use crate::mail::account::{Account, Credential};
use crate::mail::remote::{remote_ids, Flag, Msg, Place};
use crate::mail::rest::{folder_id, found, segment, Rest, Service};
use crate::mail::sync::state::{self, Changes, Fetch, HeaderField, Meta, Page, RemoteBox, Source};

/// Dossier fictif « Tous les messages » : destination de l'archivage, jamais synchronisé (il dupliquerait tout).
pub const ALL_MAIL: &str = "ALL_MAIL";

/// Libellés du système qui tiennent lieu de dossiers, avec leur nom affiché.
const SYSTEM_FOLDERS: [(&str, FolderRole, &str); 5] = [
    ("INBOX", FolderRole::Inbox, "Inbox"),
    ("SENT", FolderRole::Sent, "Sent"),
    ("DRAFT", FolderRole::Drafts, "Drafts"),
    ("SPAM", FolderRole::Junk, "Spam"),
    ("TRASH", FolderRole::Trash, "Trash"),
];
const UNREAD: &str = "UNREAD";
const STARRED: &str = "STARRED";
/// Requêtes simultanées (quota de Gmail : 250 unités par seconde et par utilisateur ; une lecture en coûte 5).
const PARALLEL: usize = 8;
/// Identifiants par modification ou suppression groupée (limite de Gmail : 1000).
const MAX_IDS: usize = 1000;
/// Pages d'historique lues d'un coup ; au-delà, relire les boîtes coûte moins cher.
const MAX_HISTORY_PAGES: usize = 40;

fn role_of(label: &str) -> Option<FolderRole> {
    SYSTEM_FOLDERS
        .iter()
        .find(|(id, ..)| *id == label)
        .map(|(_, role, _)| *role)
}

/// Libellés qu'on ne retire jamais d'un message (Gmail le refuse) : un message envoyé ou un brouillon le reste.
fn fixed(label: &str) -> bool {
    matches!(label, "SENT" | "DRAFT")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Label {
    id: String,
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    messages_total: i64,
}

impl Label {
    /// Le libellé est un dossier : libellé de l'utilisateur, ou du système qui en tient lieu.
    fn is_folder(&self) -> bool {
        self.kind == "user" || role_of(&self.id).is_some()
    }

    fn remote_box(&self) -> RemoteBox {
        let (name, role) = match SYSTEM_FOLDERS.iter().find(|(id, ..)| *id == self.id) {
            Some((_, role, name)) => (name.to_string(), Some(*role)),
            // Libellé imbriqué « Projets/2026 » : le chemin est le nom complet, le nom affiché son dernier niveau.
            None => (
                self.name
                    .rsplit(state::DELIMITER)
                    .next()
                    .unwrap_or(&self.name)
                    .to_string(),
                None,
            ),
        };
        RemoteBox {
            id: self.id.clone(),
            path: self.name.clone(),
            name,
            role,
            total: self.messages_total,
        }
    }
}

/// Ce que `format=minimal` donne d'un message.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Minimal {
    id: String,
    #[serde(default)]
    label_ids: Vec<String>,
    #[serde(default)]
    size_estimate: i64,
    /// Millisecondes Unix, en texte.
    internal_date: Option<String>,
}

impl Minimal {
    fn has(&self, label: &str) -> bool {
        self.label_ids.iter().any(|l| l == label)
    }

    fn meta(self) -> Meta {
        Meta {
            seen: !self.has(UNREAD),
            flagged: self.has(STARRED),
            size: self.size_estimate,
            received: self
                .internal_date
                .as_deref()
                .and_then(|d| d.parse::<i64>().ok())
                .map(|ms| ms / 1000),
            blob: None,
            mailboxes: self.label_ids,
            id: self.id,
        }
    }
}

#[derive(Deserialize)]
struct Ref {
    id: String,
}

pub struct Client {
    rest: Rest,
}

impl Client {
    pub fn new(account: &Account, cred: &Credential) -> Result<Self> {
        Ok(Self {
            rest: Rest::new(Service::Gmail, account, cred)?,
        })
    }

    /// Client de cette adresse (serveur d'essai).
    #[cfg(test)]
    pub fn with(base: &str, token: &str) -> Result<Self> {
        Ok(Self {
            rest: Rest::with(Service::Gmail, base, token)?,
        })
    }

    // ---------- Libellés ----------

    /// Libellés qui tiennent lieu de dossiers (la liste ne donne pas leur nombre de messages).
    async fn folder_labels(&self) -> Result<Vec<Label>> {
        #[derive(Deserialize)]
        struct Labels {
            #[serde(default)]
            labels: Vec<Label>,
        }
        let all: Labels = self.rest.get("/labels").await?;
        Ok(all.labels.into_iter().filter(Label::is_folder).collect())
    }

    /// Libellés qui tiennent lieu de dossiers, avec leur nombre de messages.
    async fn labels(&self) -> Result<Vec<Label>> {
        // Un `labels.get` par dossier pour les nombres, quelques-uns à la fois.
        let folders = self.folder_labels().await?;
        let mut out = Vec::with_capacity(folders.len());
        for chunk in folders.chunks(PARALLEL) {
            let paths: Vec<String> = chunk
                .iter()
                .map(|l| format!("/labels/{}", segment(&l.id)))
                .collect();
            out.extend(try_join_all(paths.iter().map(|p| self.rest.get::<Label>(p))).await?);
        }
        Ok(out)
    }

    /// Crée un libellé (chemin complet : « Projets/2026 ») ; rend son identifiant.
    pub async fn create_label(&self, name: &str) -> Result<String> {
        let created: Ref = self
            .rest
            .post(
                "/labels",
                &json!({ "name": name, "labelListVisibility": "labelShow", "messageListVisibility": "show" }),
            )
            .await?;
        Ok(created.id)
    }

    async fn rename_label(&self, id: &str, name: &str) -> Result<()> {
        let path = format!("/labels/{}", segment(id));
        self.rest
            .call(Method::PATCH, &path, Some(&json!({ "name": name })))
            .await
    }

    /// Renomme un libellé (`from` → `to`, noms complets) et ses sous-libellés : un libellé imbriqué n'est qu'un nom
    /// complet, « Projets/2026 » suit « Projets » un à un.
    pub async fn rename_label_tree(&self, id: &str, from: &str, to: &str) -> Result<()> {
        self.rename_label(id, to).await?;
        let prefix = format!("{from}{}", state::DELIMITER);
        for l in self.folder_labels().await? {
            if let Some(rest) = l.name.strip_prefix(&prefix) {
                let renamed = format!("{to}{}{rest}", state::DELIMITER);
                self.rename_label(&l.id, &renamed).await?;
            }
        }
        Ok(())
    }

    /// Messages portant ce libellé.
    pub async fn label_total(&self, id: &str) -> Result<i64> {
        let label: Label = self.rest.get(&format!("/labels/{}", segment(id))).await?;
        Ok(label.messages_total)
    }

    /// Supprime un libellé (les messages restent, sans ce libellé).
    pub async fn delete_label(&self, id: &str) -> Result<()> {
        let path = format!("/labels/{}", segment(id));
        self.rest.call(Method::DELETE, &path, None).await
    }

    // ---------- Messages ----------

    /// Une page des messages d'un libellé, du plus récent au plus ancien.
    async fn list(&self, label: &str, token: Option<&str>, limit: usize) -> Result<Page> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct List {
            #[serde(default)]
            messages: Vec<Ref>,
            next_page_token: Option<String>,
        }
        let limit = limit.clamp(1, 500).to_string();
        let mut query = vec![
            ("labelIds", label),
            ("maxResults", limit.as_str()),
            ("includeSpamTrash", "true"),
        ];
        query.extend(token.map(|t| ("pageToken", t)));
        let list: List = self
            .rest
            .json(self.rest.request(Method::GET, "/messages")?.query(&query))
            .await?;
        Ok(Page {
            done: list.next_page_token.is_none(),
            ids: list.messages.into_iter().map(|m| m.id).collect(),
            token: list.next_page_token,
        })
    }

    /// Tous les identifiants d'un libellé.
    async fn all_ids(&self, label: &str) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        let mut token = None;
        loop {
            let page = self.list(label, token.as_deref(), 500).await?;
            ids.extend(page.ids);
            match page.token {
                Some(t) => token = Some(t),
                None => return Ok(ids),
            }
        }
    }

    /// Un message sous une forme (`minimal`, `raw`, `metadata`) ; `None` s'il n'existe plus.
    async fn message<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
        format: &str,
    ) -> Result<Option<T>> {
        let req = self
            .rest
            .request(Method::GET, &format!("/messages/{}", segment(id)))?
            .query(&[("format", format)]);
        found(self.rest.json(req).await)
    }

    async fn minimal(&self, ids: &[String]) -> Result<Vec<Minimal>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(PARALLEL) {
            let found = try_join_all(
                chunk
                    .iter()
                    .map(|id| self.message::<Minimal>(id, "minimal")),
            )
            .await?;
            out.extend(found.into_iter().flatten());
        }
        Ok(out)
    }

    /// Message brut (Gmail le donne en base64url) ; `None` s'il n'existe plus.
    async fn raw_message(&self, id: &str) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Raw {
            raw: String,
        }
        let Some(r) = self.message::<Raw>(id, "raw").await? else {
            return Ok(None);
        };
        decode(&r.raw)
            .map(Some)
            .ok_or_else(|| self.rest.unexpected())
    }

    /// Ajoute et retire des libellés, par lots.
    async fn modify(&self, ids: &[String], add: &[&str], remove: &[&str]) -> Result<()> {
        for chunk in ids.chunks(MAX_IDS) {
            let body = json!({ "ids": chunk, "addLabelIds": add, "removeLabelIds": remove });
            self.rest
                .call(Method::POST, "/messages/batchModify", Some(&body))
                .await?;
        }
        Ok(())
    }

    /// Supprime définitivement (pas de passage par la corbeille) : messages vidés, versions remplacées d'un brouillon.
    pub async fn destroy(&self, ids: &[String]) -> Result<()> {
        for chunk in ids.chunks(MAX_IDS) {
            self.rest
                .call(
                    Method::POST,
                    "/messages/batchDelete",
                    Some(&json!({ "ids": chunk })),
                )
                .await?;
        }
        Ok(())
    }

    pub async fn set_flag(&self, msgs: &[Msg], flag: Flag, on: bool) -> Result<()> {
        let ids = remote_ids(msgs);
        match (flag, on) {
            (Flag::Seen, true) => self.modify(&ids, &[], &[UNREAD]).await,
            (Flag::Seen, false) => self.modify(&ids, &[UNREAD], &[]).await,
            (Flag::Flagged, true) => self.modify(&ids, &[STARRED], &[]).await,
            (Flag::Flagged, false) => self.modify(&ids, &[], &[STARRED]).await,
        }
    }

    /// Retire de `from` et met dans `to` (« Tous les messages » : retirer seulement) ; sans `to`, supprime
    /// définitivement de `from` (voir `remove_from`).
    pub async fn move_to(&self, msgs: &[Msg], from: &Place, to: Option<&Place>) -> Result<()> {
        let from = folder_id(from)?;
        let ids = remote_ids(msgs);
        let Some(to) = to else {
            return self.remove_from(&ids, from).await;
        };
        let remove: &[&str] = if fixed(from) { &[] } else { &[from] };
        let add = label_of(to)?;
        self.modify(&ids, add.as_slice(), remove).await
    }

    /// Suppression définitive depuis un dossier : depuis la corbeille, le spam ou les brouillons, le message disparaît
    /// (comme dans Gmail) ; ailleurs, il perd ce libellé et ne disparaît que s'il n'est dans aucun autre dossier.
    async fn remove_from(&self, ids: &[String], label: &str) -> Result<()> {
        if matches!(label, "TRASH" | "SPAM" | "DRAFT") {
            return self.destroy(ids).await;
        }
        let folders: HashSet<String> = self
            .folder_labels()
            .await?
            .into_iter()
            .map(|l| l.id)
            .collect();
        let (mut keep, mut gone) = (Vec::new(), Vec::new());
        for m in self.minimal(ids).await? {
            let elsewhere = m
                .label_ids
                .iter()
                .any(|l| l != label && folders.contains(l));
            if elsewhere {
                keep.push(m.id);
            } else {
                gone.push(m.id);
            }
        }
        self.modify(&keep, &[], &[label]).await?;
        self.destroy(&gone).await
    }

    pub async fn add_to(&self, msgs: &[Msg], to: &Place) -> Result<()> {
        match label_of(to)? {
            Some(to) => self.modify(&remote_ids(msgs), &[to], &[]).await,
            None => Ok(()), // « Tous les messages » : tout message y est déjà
        }
    }

    pub async fn empty(&self, at: &Place) -> Result<()> {
        let label = folder_id(at)?;
        let ids = self.all_ids(label).await?;
        self.remove_from(&ids, label).await
    }

    /// Dossier de ce rôle : libellé du système, « Tous les messages » pour l'archive, ou libellé créé sous
    /// `default_name`.
    pub async fn role_label(&self, role: FolderRole, default_name: &str) -> Result<Place> {
        if let Some((id, ..)) = SYSTEM_FOLDERS.iter().find(|(_, r, _)| *r == role) {
            return Ok(Place {
                path: id.to_string(),
                remote_id: Some(id.to_string()),
            });
        }
        if matches!(role, FolderRole::Archive | FolderRole::All) {
            return Ok(Place {
                path: ALL_MAIL.into(),
                remote_id: Some(ALL_MAIL.into()),
            });
        }
        let id = self.create_label(default_name).await?;
        Ok(Place {
            path: default_name.to_string(),
            remote_id: Some(id),
        })
    }

    /// Dépose un brouillon ; rend l'identifiant de son message.
    pub async fn create_draft(&self, raw: &[u8]) -> Result<String> {
        #[derive(Deserialize)]
        struct Draft {
            message: Ref,
        }
        let draft: Draft = self
            .rest
            .post(
                "/drafts",
                &json!({ "message": { "raw": URL_SAFE_NO_PAD.encode(raw) } }),
            )
            .await?;
        Ok(draft.message.id)
    }

    /// Messages bruts, par `uid` local.
    pub async fn fetch_raw(&self, msgs: &[Msg]) -> Result<HashMap<i64, Vec<u8>>> {
        let mut out = HashMap::new();
        for m in msgs {
            if let Some(id) = &m.remote_id {
                if let Some(raw) = self.raw_message(id).await? {
                    out.insert(m.uid, raw);
                }
            }
        }
        Ok(out)
    }

    /// Envoie un message déjà construit ; Gmail le range dans « Envoyés ». Les destinataires sont ceux des en-têtes : la
    /// copie cachée est donc ajoutée en en-tête `Bcc` (Gmail le retire avant la remise).
    pub async fn send(&self, raw: &[u8]) -> Result<()> {
        self.rest
            .call(
                Method::POST,
                "/messages/send",
                Some(&json!({ "raw": URL_SAFE_NO_PAD.encode(raw) })),
            )
            .await
    }

    /// Vérifie le jeton et l'accès à l'API (création d'un compte).
    pub async fn check(&self) -> Result<()> {
        Source::state(self).await.map(drop)
    }
}

/// « Tous les messages » (dossier fictif, rôle `All`).
fn all_mail() -> RemoteBox {
    RemoteBox {
        id: ALL_MAIL.into(),
        path: ALL_MAIL.into(),
        name: "All Mail".into(),
        role: Some(FolderRole::All),
        total: 0,
    }
}

/// Libellé à ajouter pour mettre un message dans ce dossier ; `None` pour « Tous les messages » (rien à ajouter).
fn label_of(place: &Place) -> Result<Option<&str>> {
    Ok(Some(folder_id(place)?).filter(|id| *id != ALL_MAIL))
}

/// base64url, avec ou sans remplissage.
fn decode(data: &str) -> Option<Vec<u8>> {
    URL_SAFE
        .decode(data)
        .or_else(|_| URL_SAFE_NO_PAD.decode(data))
        .ok()
}

impl Source for Client {
    async fn boxes(&self) -> Result<Vec<RemoteBox>> {
        let mut boxes: Vec<RemoteBox> =
            self.labels().await?.iter().map(Label::remote_box).collect();
        boxes.push(all_mail());
        Ok(boxes)
    }

    async fn state(&self) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Profile {
            history_id: String,
        }
        Ok(self.rest.get::<Profile>("/profile").await?.history_id)
    }

    async fn page(
        &self,
        mailbox: &str,
        _: i64, // pages désignées par Gmail (`token`) plutôt que par position
        token: Option<&str>,
        limit: usize,
    ) -> Result<Page> {
        self.list(mailbox, token, limit).await
    }

    async fn changes(&self, since: &str) -> Result<Option<Changes>> {
        #[derive(Deserialize)]
        struct Touched {
            message: Ref,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Record {
            #[serde(default)]
            messages_added: Vec<Touched>,
            #[serde(default)]
            messages_deleted: Vec<Touched>,
            #[serde(default)]
            labels_added: Vec<Touched>,
            #[serde(default)]
            labels_removed: Vec<Touched>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct History {
            #[serde(default)]
            history: Vec<Record>,
            next_page_token: Option<String>,
            history_id: String,
        }
        let mut out = Changes::default();
        let mut token: Option<String> = None;
        for _ in 0..MAX_HISTORY_PAGES {
            let mut query = vec![("startHistoryId", since), ("maxResults", "500")];
            query.extend(token.as_deref().map(|t| ("pageToken", t)));
            let req = self.rest.request(Method::GET, "/history")?.query(&query);
            // Historique plus connu de Gmail (il ne le garde qu'un temps) : tout relire.
            let Some(page) = found(self.rest.json::<History>(req).await)? else {
                return Ok(None);
            };
            for r in page.history {
                let ids = |list: Vec<Touched>| list.into_iter().map(|t| t.message.id);
                out.created.extend(ids(r.messages_added));
                out.destroyed.extend(ids(r.messages_deleted));
                out.updated
                    .extend(ids(r.labels_added).chain(ids(r.labels_removed)));
            }
            out.new_state = page.history_id;
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => {
                    // Créé puis supprimé dans la même période : rien à lire.
                    let gone: HashSet<String> = out.destroyed.iter().cloned().collect();
                    out.created.retain(|id| !gone.contains(id));
                    out.updated.retain(|id| !gone.contains(id));
                    return Ok(Some(out));
                }
            }
        }
        Ok(None) // trop de changements : relire les boîtes coûte moins cher
    }

    async fn metas(&self, ids: &[String]) -> Result<Vec<Meta>> {
        Ok(self
            .minimal(ids)
            .await?
            .into_iter()
            .map(Minimal::meta)
            .collect())
    }
}

impl Fetch for Client {
    async fn raw(&self, meta: &Meta) -> Result<Option<Vec<u8>>> {
        match self.raw_message(&meta.id).await? {
            Some(raw) => Ok(Some(raw)),
            None => Err(self.rest.not_found()),
        }
    }

    async fn header(&self, id: &str) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        struct Payload {
            #[serde(default)]
            headers: Vec<HeaderField>,
        }
        #[derive(Deserialize)]
        struct Metadata {
            payload: Option<Payload>,
        }
        let fields = self
            .message::<Metadata>(id, "metadata")
            .await?
            .and_then(|m| m.payload)
            .map(|p| p.headers)
            .unwrap_or_default();
        // Gmail donne la valeur sans l'espace qui suit les deux-points.
        Ok(state::header_block(&fields, " "))
    }
}
