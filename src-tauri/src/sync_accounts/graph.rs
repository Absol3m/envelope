//! Appels à Microsoft Graph, communs aux contacts et aux agendas : adresse de base (celle de Microsoft, ou d'un
//! serveur d'essai), jeton OAuth, adresses vérifiées, réponses bornées.

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::header::IF_MATCH;
use reqwest::{Method, StatusCode};
use serde_json::Value;

use super::store::{self, Dirty, Domain};
use super::SyncAccount;
use crate::dav::Auth;
use crate::error::{AppError, Result};

const GRAPH: &str = "https://graph.microsoft.com/v1.0";

pub fn failed(status: StatusCode) -> AppError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => AppError::Auth(msg!(
            "graph.refused",
            "Microsoft refused access to this account's contacts and calendars"
        )),
        s => AppError::Invalid(msg!(
            "graph.http",
            "Microsoft Graph answered {status}",
            status = s
        )),
    }
}

/// Identifiant Graph (venu du serveur) dans un chemin.
pub fn segment(id: &str) -> String {
    utf8_percent_encode(id, NON_ALPHANUMERIC).to_string()
}

pub struct Api {
    base: String,
    token: String,
    /// En-tête `Prefer` ajouté à chaque requête (ex. fuseau des heures rendues).
    prefer: Option<String>,
}

impl Api {
    pub fn new(a: &SyncAccount, auth: &Auth) -> Result<Api> {
        let Auth::Bearer(token) = auth else {
            return Err(AppError::Invalid(msg!(
                "sync.kind",
                "unsupported account kind"
            )));
        };
        Ok(Api {
            base: a.url.clone().unwrap_or_else(|| GRAPH.to_string()),
            token: token.clone(),
            prefer: None,
        })
    }

    pub fn prefer(mut self, value: &str) -> Api {
        self.prefer = Some(value.to_string());
        self
    }

    /// Adresse vérifiée : sous la base de l'API (les liens `nextLink` / `deltaLink` viennent du serveur).
    fn url(&self, path_or_link: &str) -> Result<String> {
        let url = if path_or_link.starts_with("http") {
            path_or_link.to_string()
        } else {
            format!("{}{path_or_link}", self.base)
        };
        if !url.starts_with(&self.base) || crate::tls::secure_url(&url).is_none() {
            return Err(crate::dav::insecure(&url));
        }
        Ok(url)
    }

    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        etag: Option<&str>,
    ) -> Result<(StatusCode, Value)> {
        // Même client que JMAP (certificats vérifiés par le système, délais) ; jeton marqué sensible.
        let mut req = crate::mail::jmap::http_client()?
            .request(method, self.url(path)?)
            .bearer_auth(&self.token);
        if let Some(e) = etag {
            req = req.header(IF_MATCH, e);
        }
        if let Some(p) = &self.prefer {
            req = req.header("Prefer", p);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let mut resp = req.send().await.map_err(crate::dav::net_error)?;
        let status = resp.status();
        let body = crate::dav::read_body(&mut resp)
            .await
            .map_err(crate::dav::failed)?;
        Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        match self.send(Method::GET, path, None, None).await? {
            (s, v) if s.is_success() => Ok(v),
            (s, _) => Err(failed(s)),
        }
    }

    /// Toutes les pages d'une liste (`@odata.nextLink`), au plus `max_pages`.
    pub async fn all(&self, path: &str, max_pages: usize) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut link = path.to_string();
        for _ in 0..max_pages {
            let mut page = self.get(&link).await?;
            if let Value::Array(items) = page["value"].take() {
                out.extend(items);
            }
            match page["@odata.nextLink"].as_str() {
                Some(next) => link = next.to_string(),
                None => return Ok(out),
            }
        }
        Err(AppError::Invalid(msg!(
            "graph.too_many_pages",
            "too many items to read at once"
        )))
    }
}

/// Suppressions gardées de la collection envoyées (`items` : chemin des éléments, `/me/contacts`, `/me/events`).
pub async fn push_tombstones<D: Domain>(
    db: &sqlx::SqlitePool,
    api: &Api,
    collection: i64,
    items: &str,
) -> Result<()> {
    for (id, _) in store::tombstones::<D>(db, collection).await? {
        let (s, _) = api
            .send(
                Method::DELETE,
                &format!("{items}/{}", segment(&id)),
                None,
                None,
            )
            .await?;
        if !(s.is_success() || s == StatusCode::NOT_FOUND) {
            return Err(failed(s));
        }
        store::forget_tombstone::<D>(db, collection, &id).await?;
    }
    Ok(())
}

/// Issue de l'envoi d'un élément.
pub enum Sent {
    /// Pris par le serveur : son identifiant et son étiquette (à noter par `store::pushed` une fois fini).
    Stored(String, Option<String>),
    /// Conflit ou élément disparu du serveur : déjà noté.
    Skipped,
    /// Écriture refusée : la collection est passée en lecture seule.
    ReadOnly,
}

/// Envoie un élément modifié : POST dans `create` s'il est nouveau, sinon PATCH conditionnel (`If-Match`) dans
/// `items`. Le serveur l'emporte en cas de conflit.
pub async fn send_item<D: Domain>(
    db: &sqlx::SqlitePool,
    api: &Api,
    collection: i64,
    d: &Dirty,
    create: &str,
    items: &str,
    body: &Value,
) -> Result<Sent> {
    let (status, resp) = match &d.href {
        None => api.send(Method::POST, create, Some(body), None).await?,
        Some(id) => {
            let path = format!("{items}/{}", segment(id));
            api.send(Method::PATCH, &path, Some(body), d.etag.as_deref())
                .await?
        }
    };
    Ok(match status {
        s if s.is_success() => match resp["id"].as_str().map(str::to_string).or(d.href.clone()) {
            Some(id) => Sent::Stored(id, resp["@odata.etag"].as_str().map(str::to_string)),
            None => Sent::Skipped,
        },
        StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
            store::conflict::<D>(db, d.id).await?;
            Sent::Skipped
        }
        StatusCode::NOT_FOUND => {
            if let Some(id) = &d.href {
                store::drop_remote::<D>(db, collection, std::slice::from_ref(id)).await?;
            }
            Sent::Skipped
        }
        StatusCode::FORBIDDEN => {
            store::mark_read_only::<D>(db, collection).await?;
            Sent::ReadOnly
        }
        s => return Err(failed(s)),
    })
}
