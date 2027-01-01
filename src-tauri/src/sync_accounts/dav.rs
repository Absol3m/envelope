//! Synchro d'un serveur DAV, commune à CardDAV (RFC 6352) et CalDAV (RFC 4791), dont Google : découverte des
//! collections de l'utilisateur, puis par collection envoi des changements (PUT conditionnels `If-Match` /
//! `If-None-Match`, DELETE) et lecture de ceux du serveur (`sync-collection`, RFC 6578 ; à défaut, liste des
//! étiquettes comparée à celles connues), éléments lus par lots (`*-multiget`). Chaque protocole dit ce qui diffère
//! (`DavDomain`).

use std::collections::HashSet;

use http::{StatusCode, Uri};
use libdav::dav::FoundCollection;
use libdav::dav::{
    CheckSupport, Delete, ListResources, ListedResource, PutResource, SyncCollection, WebDavError,
};
use libdav::names;
use libdav::sd::DiscoverableService;
use libdav::FetchedResource;
use libdav::PropertyName;
use sqlx::SqlitePool;

use super::store::{self, Domain, LocalCollection, RemoteCollection};
use crate::dav::{self, Auth, DavError};
use crate::error::{AppError, Result};

/// Éléments demandés par requête `*-multiget`.
const MULTIGET: usize = 100;

/// Ce qui distingue CardDAV et CalDAV.
pub trait DavDomain: Domain {
    /// Jeton de l'en-tête `DAV` qui annonce le protocole (`addressbook`, `calendar-access`).
    const SUPPORT: &'static str;
    const CONTENT_TYPE: &'static str;
    /// Extension d'un nouvel élément (`vcf`, `ics`).
    const EXT: &'static str;
    fn service(https: bool) -> DiscoverableService;
    /// Ensembles de collections du principal.
    async fn home_sets(
        client: &dav::Client,
        principal: &str,
    ) -> std::result::Result<Vec<Uri>, DavError>;
    /// Collections d'un ensemble, celles que ce domaine garde.
    async fn collections(
        client: &dav::Client,
        home: &str,
    ) -> std::result::Result<Vec<RemoteCollection>, DavError>;
    /// Étiquettes de tous les éléments (synchro sans `sync-collection`).
    async fn list(
        client: &dav::Client,
        collection: &str,
    ) -> std::result::Result<Vec<ListedResource>, DavError> {
        Ok(client
            .request(ListResources::new(collection))
            .await?
            .resources)
    }
    async fn multiget(
        client: &dav::Client,
        collection: &str,
        hrefs: &[String],
    ) -> std::result::Result<Vec<FetchedResource>, DavError>;
    /// Aucune collection sur ce serveur : le service n'y est pas offert.
    fn none_found() -> AppError;
}

/// Nom montré d'une collection (`DAV:displayname`).
pub fn display_name(c: &FoundCollection) -> Option<String> {
    property(c, &names::DISPLAY_NAME)
}

/// Valeur d'une propriété demandée lors de la découverte.
pub fn property(c: &FoundCollection, name: &PropertyName) -> Option<String> {
    c.properties
        .iter()
        .find(|(p, _)| *p == name)
        .and_then(|(_, v)| v.clone())
}

/// Serveur découvert : client placé sur l'adresse de contexte, principal de l'utilisateur, collections.
pub struct Found {
    pub client: dav::Client,
    pub principal: Uri,
    pub collections: Vec<RemoteCollection>,
}

/// Adresse de contexte à partir de celle donnée : elle-même si elle se déclare du protocole, sinon
/// `/.well-known/…` sur le même hôte (RFC 6764 §5), sinon les enregistrements DNS SRV/TXT (§3-4), sinon elle-même
/// (certains serveurs ne se déclarent pas).
async fn context<D: DavDomain>(client: &dav::Client) -> Uri {
    let base = client.base_url.clone();
    if client
        .request(CheckSupport::new(&base, D::SUPPORT))
        .await
        .is_ok()
    {
        return base;
    }
    let svc = D::service(base.scheme_str() != Some("http"));
    if let Some(host) = base.host() {
        let port = base.port_u16().unwrap_or(svc.default_port());
        if let Ok(Some(found)) = client.find_context_path(svc, host, port).await {
            return found;
        }
    }
    if let Ok(libdav::sd::ContextUrl::Found(found)) =
        libdav::sd::find_context_url(client, svc).await
    {
        return found;
    }
    base
}

/// Découvre les collections de l'utilisateur : principal, ensembles de collections, collections.
pub async fn discover<D: DavDomain>(start: &str, auth: &Auth) -> Result<Found> {
    let mut client = dav::client(start, auth)?;
    let ctx = context::<D>(&client).await;
    client.base_url = ctx.clone();
    let principal = client
        .find_current_user_principal()
        .await
        .map_err(|e| match e {
            libdav::dav::FindCurrentUserPrincipalError::RequestError(e) => dav::error(e),
            other => dav::failed(other),
        })?
        .unwrap_or_else(|| ctx.clone());
    let homes = D::home_sets(&client, principal.path())
        .await
        .map_err(dav::error)?;
    let homes = if homes.is_empty() {
        vec![principal.clone()]
    } else {
        homes
    };
    let mut collections = Vec::new();
    let mut seen = HashSet::new();
    for home in homes {
        for c in D::collections(&client, home.path())
            .await
            .map_err(dav::error)?
        {
            if seen.insert(c.remote.clone()) {
                collections.push(c);
            }
        }
    }
    if collections.is_empty() {
        return Err(D::none_found());
    }
    Ok(Found {
        client,
        principal,
        collections,
    })
}

/// Synchronise les collections découvertes.
pub async fn sync<D: DavDomain>(db: &SqlitePool, account_id: &str, found: &Found) -> Result<()> {
    let local = store::reconcile::<D>(db, account_id, &found.collections).await?;
    let mut errors = store::FirstError::default();
    for c in &local {
        let r = async {
            if !c.read_only {
                push::<D>(db, &found.client, c).await?;
            }
            pull::<D>(db, &found.client, c).await
        }
        .await;
        errors.note(c.id, r);
    }
    errors.finish()
}

fn precondition_failed(e: &DavError) -> bool {
    matches!(e, WebDavError::PreconditionFailed(_))
        || dav::status(e) == Some(StatusCode::PRECONDITION_FAILED)
}

/// Envoie les suppressions puis les éléments modifiés sur cet appareil.
async fn push<D: DavDomain>(
    db: &SqlitePool,
    client: &dav::Client,
    c: &LocalCollection,
) -> Result<()> {
    for (href, etag) in store::tombstones::<D>(db, c.id).await? {
        let r = match &etag {
            Some(etag) => {
                client
                    .request(Delete::new(&href).with_etag(etag.clone()))
                    .await
            }
            None => client.request(Delete::new(&href).force()).await,
        };
        match r {
            // Déjà supprimé, ou changé là-bas depuis (le serveur l'emporte : il reviendra à la lecture).
            Ok(_) => {}
            Err(e) if dav::status(&e) == Some(StatusCode::NOT_FOUND) || precondition_failed(&e) => {
            }
            Err(e) if dav::status(&e) == Some(StatusCode::FORBIDDEN) => {
                return store::mark_read_only::<D>(db, c.id).await;
            }
            Err(e) => return Err(dav::error(e)),
        }
        store::forget_tombstone::<D>(db, c.id, &href).await?;
    }
    for d in store::dirty::<D>(db, c.id).await? {
        let href = d
            .href
            .clone()
            .unwrap_or_else(|| store::new_href(&c.remote, &d.uid, D::EXT));
        let r = match (&d.href, &d.etag) {
            (Some(_), Some(etag)) => {
                client
                    .request(PutResource::new(&href).update(
                        d.body.clone(),
                        D::CONTENT_TYPE,
                        etag.clone(),
                    ))
                    .await
            }
            _ => {
                client
                    .request(PutResource::new(&href).create(d.body.clone(), D::CONTENT_TYPE))
                    .await
            }
        };
        match r {
            Ok(resp) => store::pushed::<D>(db, &d, &href, resp.etag.as_deref()).await?,
            Err(e) if precondition_failed(&e) => store::conflict::<D>(db, d.id).await?,
            Err(e) if dav::status(&e) == Some(StatusCode::FORBIDDEN) => {
                return store::mark_read_only::<D>(db, c.id).await;
            }
            Err(e) => return Err(dav::error(e)),
        }
    }
    Ok(())
}

/// Lit les changements du serveur.
async fn pull<D: DavDomain>(
    db: &SqlitePool,
    client: &dav::Client,
    c: &LocalCollection,
) -> Result<()> {
    // Changements depuis le dernier jeton (ou tout, sans jeton) ; jeton refusé ou rapport absent : liste complète.
    let mut req = SyncCollection::new(&c.remote);
    if let Some(token) = &c.sync_token {
        req = req.with_sync_token(token);
    }
    match client.request(req).await {
        Ok(resp) => {
            let changed: Vec<String> = resp.changed.into_iter().map(|r| r.href).collect();
            fetch::<D>(db, client, c, &changed).await?;
            store::drop_remote::<D>(db, c.id, &resp.deleted).await?;
            store::set_token::<D>(db, c.id, Some(&resp.new_sync_token)).await
        }
        Err(e) if c.sync_token.is_some() && stale_token(&e) => {
            store::set_token::<D>(db, c.id, None).await?;
            full::<D>(db, client, c).await
        }
        // Rapport refusé ou inconnu du serveur (400, 403, 405, 501…) : liste complète.
        Err(e)
            if dav::status(&e).is_some_and(|s| {
                s != StatusCode::UNAUTHORIZED
                    && (s.is_client_error() || s == StatusCode::NOT_IMPLEMENTED)
            }) =>
        {
            full::<D>(db, client, c).await
        }
        Err(e) => Err(dav::error(e)),
    }
}

/// Jeton de synchro périmé (`DAV:valid-sync-token`, RFC 6578 §3.2), quelle que soit la façon dont le serveur le dit.
fn stale_token(e: &DavError) -> bool {
    precondition_failed(e)
        || matches!(
            dav::status(e),
            Some(StatusCode::FORBIDDEN | StatusCode::CONFLICT)
        )
}

/// Sans `sync-collection` : étiquettes de tous les éléments comparées à celles connues.
async fn full<D: DavDomain>(
    db: &SqlitePool,
    client: &dav::Client,
    c: &LocalCollection,
) -> Result<()> {
    let listed = D::list(client, &c.remote).await.map_err(dav::error)?;
    let known = store::known::<D>(db, c.id).await?;
    // Nouveau, ou étiquette différente (ou inconnue) de celle gardée.
    let changed: Vec<String> = listed
        .iter()
        .filter(|r| {
            known
                .get(&r.href)
                .is_none_or(|etag| etag.is_none() || *etag != r.etag)
        })
        .map(|r| r.href.clone())
        .collect();
    fetch::<D>(db, client, c, &changed).await?;
    let present: Vec<&str> = listed.iter().map(|r| r.href.as_str()).collect();
    store::drop_missing::<D>(db, c.id, &present).await
}

/// Lit ces éléments par lots et les enregistre.
async fn fetch<D: DavDomain>(
    db: &SqlitePool,
    client: &dav::Client,
    c: &LocalCollection,
    hrefs: &[String],
) -> Result<()> {
    for chunk in hrefs.chunks(MULTIGET) {
        let resources = D::multiget(client, &c.remote, chunk)
            .await
            .map_err(dav::error)?;
        let mut tx = db.begin().await?;
        for r in resources {
            match r.content {
                Ok(content) => {
                    if !store::store_remote::<D>(
                        &mut *tx,
                        c.id,
                        &r.href,
                        Some(&content.etag),
                        &content.data,
                    )
                    .await?
                    {
                        tracing::debug!(href = %r.href, "DAV resource skipped (unreadable or not kept)");
                    }
                }
                Err(StatusCode::NOT_FOUND) => {
                    store::drop_remote::<D>(&mut *tx, c.id, &[r.href]).await?
                }
                Err(status) => tracing::warn!(href = %r.href, %status, "DAV resource not returned"),
            }
        }
        tx.commit().await?;
    }
    Ok(())
}
