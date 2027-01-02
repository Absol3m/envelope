//! Microsoft Graph pour le courrier (<https://learn.microsoft.com/graph/api/resources/mail-api-overview>) : dossiers,
//! messages (contenu MIME par `$value`), changements par dossier (`messages/delta`), envoi (`sendMail`, rangé dans
//! « Éléments envoyés » par le serveur).
//!
//! Identifiants immuables (`Prefer: IdType="ImmutableId"`) : un message garde son identifiant quand il change de
//! dossier, comme un message JMAP ; la synchro reconnaît ainsi un déplacement sans retélécharger le message. Un message
//! n'est que dans un dossier. Suppression définitive : `permanentDelete` (un simple `DELETE` le mettrait dans
//! « Éléments supprimés »).

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use envelope_core::role::FolderRole;
use futures::future::join_all;
use reqwest::header::CONTENT_TYPE;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::error::{AppError, Result};
use crate::mail::account::{Account, Credential};
use crate::mail::jmap;
use crate::mail::remote::{remote_ids, Flag, Msg, Place};
use crate::mail::rest::{folder_id, found, read_capped, segment, too_large, Rest, Service};
use crate::mail::sync::state::{self, Fetch, HeaderField, Meta, RemoteBox};
use crate::mail::sync::OVERSIZE_BYTES;

/// Propriétés lues d'un message par la synchro.
const SELECT: &str = "id,parentFolderId,isRead,flag,receivedDateTime";
/// Requêtes simultanées (Graph limite à 4 requêtes en cours par boîte aux lettres et par application).
const PARALLEL: usize = 4;
/// Taille maximale d'un message chez Exchange Online (150 Mo), avec la marge du codage.
const MAX_MESSAGE: usize = 200 * 1024 * 1024;
/// Dossiers lus au plus (pages de dossiers, tous niveaux).
const MAX_FOLDER_PAGES: usize = 50;

/// Dossiers connus de Graph par un nom (`wellKnownName`), pour les rôles de l'application.
const WELL_KNOWN: [(&str, FolderRole); 6] = [
    ("inbox", FolderRole::Inbox),
    ("sentitems", FolderRole::Sent),
    ("drafts", FolderRole::Drafts),
    ("deleteditems", FolderRole::Trash),
    ("junkemail", FolderRole::Junk),
    ("archive", FolderRole::Archive),
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: String,
    pub display_name: String,
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub child_folder_count: i64,
    #[serde(default)]
    pub total_item_count: i64,
}

/// Message tel que la synchro le lit (`SELECT`), ou sa suppression (`@removed`, changements).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub is_read: bool,
    pub flag: Option<FollowUp>,
    pub received_date_time: Option<String>,
    #[serde(rename = "@removed")]
    pub removed: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUp {
    pub flag_status: Option<String>,
}

impl Item {
    /// Métadonnées pour la synchro (taille inconnue : mesurée au téléchargement).
    pub fn meta(&self) -> Meta {
        Meta {
            id: self.id.clone(),
            mailboxes: self.parent_folder_id.iter().cloned().collect(),
            seen: self.is_read,
            flagged: self.flag.as_ref().and_then(|f| f.flag_status.as_deref()) == Some("flagged"),
            size: 0,
            received: self
                .received_date_time
                .as_deref()
                .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
                .map(|d| d.timestamp()),
            blob: None,
        }
    }
}

/// Page d'une liste Graph.
#[derive(Debug, Deserialize)]
pub struct Paged<T> {
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    pub next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    pub delta: Option<String>,
}

#[derive(Deserialize)]
struct Ref {
    id: String,
}

pub struct Client {
    rest: Rest,
    /// Rôles des dossiers connus par un nom, par identifiant : lus une fois (ils ne changent pas).
    roles: tokio::sync::OnceCell<HashMap<String, FolderRole>>,
}

impl Client {
    pub fn new(account: &Account, cred: &Credential) -> Result<Self> {
        Ok(Self::of(Rest::new(Service::Graph, account, cred)?))
    }

    /// Client de cette adresse (serveur d'essai).
    #[cfg(test)]
    pub fn with(base: &str, token: &str) -> Result<Self> {
        Ok(Self::of(Rest::with(Service::Graph, base, token)?))
    }

    fn of(rest: Rest) -> Self {
        Self {
            rest,
            roles: tokio::sync::OnceCell::new(),
        }
    }

    pub async fn get<T: serde::de::DeserializeOwned>(&self, path_or_link: &str) -> Result<T> {
        self.rest.get(path_or_link).await
    }

    // ---------- Dossiers ----------

    /// Tous les dossiers de courrier, à tous les niveaux, avec leur chemin et leur rôle.
    pub async fn boxes(&self) -> Result<Vec<RemoteBox>> {
        let mut folders: Vec<Folder> = Vec::new();
        let mut pending = vec!["/mailFolders?$top=100".to_string()];
        let mut pages = 0;
        while let Some(link) = pending.pop() {
            pages += 1;
            if pages > MAX_FOLDER_PAGES {
                return Err(AppError::Invalid(msg!(
                    "graph.too_many_folders",
                    "too many folders to read at once"
                )));
            }
            let page: Paged<Folder> = self.get(&link).await?;
            pending.extend(page.next);
            for f in &page.value {
                if f.child_folder_count > 0 {
                    pending.push(format!(
                        "/mailFolders/{}/childFolders?$top=100",
                        segment(&f.id)
                    ));
                }
            }
            folders.extend(page.value);
        }
        let roles = self.roles.get_or_try_init(|| self.well_known()).await?;
        let paths = jmap::tree_paths(&folders, |f| {
            (&f.id, &f.display_name, f.parent_folder_id.as_deref())
        });
        Ok(folders
            .into_iter()
            .map(|f| RemoteBox {
                path: paths
                    .get(&f.id)
                    .cloned()
                    .unwrap_or_else(|| jmap::escape(&f.display_name)),
                role: roles.get(&f.id).copied(),
                total: f.total_item_count,
                name: f.display_name,
                id: f.id,
            })
            .collect())
    }

    /// Identifiants des dossiers connus par un nom (un compte peut ne pas avoir d'archive).
    async fn well_known(&self) -> Result<HashMap<String, FolderRole>> {
        let mut out = HashMap::new();
        for chunk in WELL_KNOWN.chunks(PARALLEL) {
            let paths: Vec<String> = chunk
                .iter()
                .map(|(name, _)| format!("/mailFolders/{name}?$select=id"))
                .collect();
            let read = join_all(paths.iter().map(|p| self.get::<Ref>(p))).await;
            for (r, (_, role)) in read.into_iter().zip(chunk) {
                if let Some(r) = found(r)? {
                    out.insert(r.id, *role);
                }
            }
        }
        Ok(out)
    }

    /// Crée un dossier (sous `parent`, sinon à la racine) ; rend son identifiant.
    pub async fn create_folder(&self, parent: Option<&str>, name: &str) -> Result<String> {
        let path = match parent {
            Some(p) => format!("/mailFolders/{}/childFolders", segment(p)),
            None => "/mailFolders".to_string(),
        };
        let created: Ref = self
            .rest
            .post(&path, &json!({ "displayName": name }))
            .await?;
        Ok(created.id)
    }

    pub async fn rename_folder(&self, id: &str, name: &str) -> Result<()> {
        let path = format!("/mailFolders/{}", segment(id));
        self.rest
            .call(Method::PATCH, &path, Some(&json!({ "displayName": name })))
            .await
    }

    /// Messages du dossier.
    pub async fn folder_total(&self, id: &str) -> Result<i64> {
        let path = format!(
            "/mailFolders/{}?$select=id,displayName,totalItemCount",
            segment(id)
        );
        Ok(self.get::<Folder>(&path).await?.total_item_count)
    }

    pub async fn delete_folder(&self, id: &str) -> Result<()> {
        let path = format!("/mailFolders/{}", segment(id));
        self.rest.call(Method::DELETE, &path, None).await
    }

    /// Dossier de ce rôle, créé sous `default_name` à la racine s'il n'y en a pas.
    pub async fn role_folder(&self, role: FolderRole, default_name: &str) -> Result<Place> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Named {
            id: String,
            display_name: String,
        }
        if let Some((name, _)) = WELL_KNOWN.iter().find(|(_, r)| *r == role) {
            let path = format!("/mailFolders/{name}?$select=id,displayName");
            // Dossiers connus par un nom : à la racine, leur chemin est leur nom.
            if let Some(f) = found(self.get::<Named>(&path).await)? {
                return Ok(Place {
                    path: jmap::escape(&f.display_name),
                    remote_id: Some(f.id),
                });
            }
        }
        let id = self.create_folder(None, default_name).await?;
        Ok(Place {
            path: jmap::escape(default_name),
            remote_id: Some(id),
        })
    }

    // ---------- Messages ----------

    /// Messages récents d'un dossier (plus récent d'abord).
    pub async fn recent(&self, folder: &str, limit: usize) -> Result<Vec<Item>> {
        let path = format!(
            "/mailFolders/{}/messages?$top={limit}&$orderby=receivedDateTime%20desc&$select={SELECT}",
            segment(folder)
        );
        Ok(self.get::<Paged<Item>>(&path).await?.value)
    }

    /// Premier lien du parcours des changements d'un dossier.
    pub fn delta_start(folder: &str) -> String {
        format!(
            "/mailFolders/{}/messages/delta?$select={SELECT}",
            segment(folder)
        )
    }

    /// La même requête pour chaque message (`/messages/{id}{suffix}`), quelques-unes à la fois ; un message disparu
    /// est ignoré.
    async fn each(
        &self,
        ids: &[String],
        method: Method,
        suffix: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<()> {
        for chunk in ids.chunks(PARALLEL) {
            let paths: Vec<String> = chunk
                .iter()
                .map(|id| format!("/messages/{}{suffix}", segment(id)))
                .collect();
            let done = join_all(
                paths
                    .iter()
                    .map(|p| self.rest.call(method.clone(), p, body)),
            )
            .await;
            for r in done {
                found(r)?;
            }
        }
        Ok(())
    }

    pub async fn set_flag(&self, msgs: &[Msg], flag: Flag, on: bool) -> Result<()> {
        let body = match flag {
            Flag::Seen => json!({ "isRead": on }),
            Flag::Flagged => {
                json!({ "flag": { "flagStatus": if on { "flagged" } else { "notFlagged" } } })
            }
        };
        self.each(&remote_ids(msgs), Method::PATCH, "", Some(&body))
            .await
    }

    /// Déplace (l'identifiant immuable ne change pas).
    pub async fn move_to(&self, msgs: &[Msg], to: &Place) -> Result<()> {
        let body = json!({ "destinationId": folder_id(to)? });
        self.each(&remote_ids(msgs), Method::POST, "/move", Some(&body))
            .await
    }

    /// Copie (un message Graph n'est que dans un dossier : la copie est un second message).
    pub async fn copy_to(&self, msgs: &[Msg], to: &Place) -> Result<()> {
        let body = json!({ "destinationId": folder_id(to)? });
        self.each(&remote_ids(msgs), Method::POST, "/copy", Some(&body))
            .await
    }

    /// Supprime définitivement.
    pub async fn destroy(&self, ids: &[String]) -> Result<()> {
        self.each(ids, Method::POST, "/permanentDelete", None).await
    }

    /// Vide le dossier (corbeille, spam).
    pub async fn empty(&self, at: &Place) -> Result<()> {
        let mut ids = Vec::new();
        let mut link = Some(format!(
            "/mailFolders/{}/messages?$select=id&$top=100",
            segment(folder_id(at)?)
        ));
        while let Some(l) = link {
            let page: Paged<Ref> = self.get(&l).await?;
            ids.extend(page.value.into_iter().map(|r| r.id));
            link = page.next;
        }
        self.destroy(&ids).await
    }

    /// Dépose un brouillon (MIME en base64 : Graph le range dans « Brouillons ») ; rend son identifiant.
    pub async fn create_draft(&self, raw: &[u8]) -> Result<String> {
        let created: Ref = self.rest.json(self.mime_post("/messages", raw)?).await?;
        Ok(created.id)
    }

    /// Envoie un message déjà construit (MIME en base64) ; Graph le range dans « Éléments envoyés ». Les destinataires
    /// sont ceux des en-têtes : la copie cachée y est (voir `Sealed::with_bcc_header`).
    pub async fn send(&self, raw: &[u8]) -> Result<()> {
        let req = self.mime_post("/sendMail", raw)?;
        self.rest.send(req).await.map(drop)
    }

    /// Requête qui dépose un message MIME (Graph le veut en base64, en `text/plain`).
    fn mime_post(&self, path: &str, raw: &[u8]) -> Result<reqwest::RequestBuilder> {
        Ok(self
            .rest
            .request(Method::POST, path)?
            .header(CONTENT_TYPE, "text/plain")
            .body(STANDARD.encode(raw)))
    }

    /// Message brut, au plus `limit` octets (`None` au-delà) ; erreur `NotFound` s'il n'existe plus.
    async fn mime(&self, id: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let req = self
            .rest
            .request(Method::GET, &format!("/messages/{}/$value", segment(id)))?;
        read_capped(&mut self.rest.send(req).await?, limit).await
    }

    /// Messages bruts, par `uid` local (à la demande : un message volumineux aussi, jusqu'à la limite d'Exchange).
    pub async fn fetch_raw(&self, msgs: &[Msg]) -> Result<HashMap<i64, Vec<u8>>> {
        let mut out = HashMap::new();
        for m in msgs {
            if let Some(id) = &m.remote_id {
                if let Some(raw) = found(self.mime(id, MAX_MESSAGE).await)? {
                    out.insert(m.uid, raw.ok_or_else(too_large)?);
                }
            }
        }
        Ok(out)
    }

    /// Vérifie le jeton et l'accès au courrier (création d'un compte).
    pub async fn check(&self) -> Result<()> {
        self.get::<Ref>("/mailFolders/inbox?$select=id")
            .await
            .map(drop)
    }
}

impl Fetch for Client {
    async fn raw(&self, meta: &Meta) -> Result<Option<Vec<u8>>> {
        // La synchro ne garde pas en mémoire un message plus gros (voir `OVERSIZE_BYTES`).
        self.mime(&meta.id, OVERSIZE_BYTES as usize).await
    }

    async fn header(&self, id: &str) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Headers {
            #[serde(default)]
            internet_message_headers: Vec<HeaderField>,
        }
        let path = format!("/messages/{}?$select=internetMessageHeaders", segment(id));
        let fields = self.get::<Headers>(&path).await?.internet_message_headers;
        // Graph donne la valeur sans l'espace qui suit les deux-points.
        Ok(state::header_block(&fields, " "))
    }
}
