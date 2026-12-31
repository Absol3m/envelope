//! CardDAV (RFC 6352), dont Google : découverte du carnet de l'utilisateur, puis par carnet envoi des changements
//! (PUT conditionnels `If-Match` / `If-None-Match`, DELETE) et lecture de ceux du serveur (`sync-collection`,
//! RFC 6578 ; à défaut, liste des étiquettes comparée à celles connues), fiches lues par lots (`addressbook-multiget`).

use std::collections::HashSet;

use http::{StatusCode, Uri};
use libdav::carddav::{FindAddressBookHomeSet, FindAddressBooks, GetAddressBookResources};
use libdav::dav::{CheckSupport, Delete, ListResources, PutResource, SyncCollection, WebDavError};
use libdav::names;
use libdav::sd::DiscoverableService;
use sqlx::SqlitePool;

use super::{LocalBook, RemoteBook};
use crate::dav::{self, Auth, DavError};
use crate::error::{AppError, Result};
use crate::sync_accounts::SyncAccount;

const CONTENT_TYPE: &str = "text/vcard; charset=utf-8";
/// Fiches demandées par requête `addressbook-multiget`.
const MULTIGET: usize = 100;

fn service(uri: &Uri) -> DiscoverableService {
    if uri.scheme_str() == Some("http") {
        DiscoverableService::CardDav
    } else {
        DiscoverableService::CardDavs
    }
}

/// Adresse de contexte CardDAV à partir de celle donnée : elle-même si elle se déclare CardDAV, sinon
/// `/.well-known/carddav` sur le même hôte (RFC 6764 §5), sinon les enregistrements DNS SRV/TXT (§3-4), sinon
/// elle-même (certains serveurs ne se déclarent pas).
async fn context(client: &dav::Client) -> Uri {
    let base = client.base_url.clone();
    if client
        .request(CheckSupport::new(&base, "addressbook"))
        .await
        .is_ok()
    {
        return base;
    }
    let svc = service(&base);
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

/// Découvre les carnets de l'utilisateur : principal, ensemble des carnets (`addressbook-home-set`), carnets.
/// Rend le client placé sur l'adresse de contexte trouvée (gardée sur le compte) et les carnets.
pub async fn discover(start: &str, auth: &Auth) -> Result<(dav::Client, Vec<RemoteBook>)> {
    let mut client = dav::client(start, auth)?;
    let ctx = context(&client).await;
    client.base_url = ctx.clone();
    let principal = client
        .find_current_user_principal()
        .await
        .map_err(|e| match e {
            libdav::dav::FindCurrentUserPrincipalError::RequestError(e) => dav::error(e),
            other => dav::failed(other),
        })?
        .unwrap_or_else(|| ctx.clone());
    let homes = client
        .request(FindAddressBookHomeSet::new(principal.path()))
        .await
        .map_err(dav::error)?
        .home_sets;
    let homes = if homes.is_empty() {
        vec![principal]
    } else {
        homes
    };
    let mut books = Vec::new();
    let mut seen = HashSet::new();
    for home in homes {
        let found = client
            .request(FindAddressBooks::new(home.path()))
            .await
            .map_err(dav::error)?;
        for b in found.addressbooks {
            if !seen.insert(b.href.clone()) {
                continue;
            }
            let name = b
                .properties
                .iter()
                .find(|(p, _)| **p == names::DISPLAY_NAME)
                .and_then(|(_, v)| v.clone());
            books.push(RemoteBook {
                remote: b.href,
                name,
                read_only: false,
            });
        }
    }
    if books.is_empty() {
        return Err(AppError::Invalid(msg!(
            "dav.no_address_book",
            "no address book was found on this server"
        )));
    }
    Ok((client, books))
}

/// Synchronise tous les carnets du compte.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: &Auth) -> Result<()> {
    let start = a.url.as_deref().ok_or_else(|| {
        AppError::Invalid(msg!("sync.no_url", "this account has no server address"))
    })?;
    let (client, remote) = discover(start, auth).await?;
    let books = super::reconcile_books(db, &a.id, &remote).await?;
    // Un carnet en échec n'empêche pas les autres ; la première erreur est rendue.
    let mut first_error = None;
    for book in &books {
        if let Err(e) = sync_book(db, &client, book).await {
            tracing::warn!(book = book.id, error = %e, "address book sync failed");
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

async fn sync_book(db: &SqlitePool, client: &dav::Client, book: &LocalBook) -> Result<()> {
    if !book.read_only {
        push(db, client, book).await?;
    }
    pull(db, client, book).await
}

/// Adresse d'une nouvelle fiche dans la collection : son UID, réduit aux caractères sûrs dans un chemin.
fn new_href(collection: &str, uid: &str) -> String {
    let safe: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    let sep = if collection.ends_with('/') { "" } else { "/" };
    format!("{collection}{sep}{safe}.vcf")
}

fn precondition_failed(e: &DavError) -> bool {
    matches!(e, WebDavError::PreconditionFailed(_))
        || dav::status(e) == Some(StatusCode::PRECONDITION_FAILED)
}

/// Envoie les suppressions puis les fiches modifiées sur cet appareil.
async fn push(db: &SqlitePool, client: &dav::Client, book: &LocalBook) -> Result<()> {
    for (href, etag) in super::tombstones(db, book.id).await? {
        let r = match &etag {
            Some(etag) => {
                client
                    .request(Delete::new(&href).with_etag(etag.clone()))
                    .await
            }
            None => client.request(Delete::new(&href).force()).await,
        };
        match r {
            // Déjà supprimée, ou changée là-bas depuis (le serveur l'emporte : elle reviendra à la lecture).
            Ok(_) => {}
            Err(e) if dav::status(&e) == Some(StatusCode::NOT_FOUND) || precondition_failed(&e) => {
            }
            Err(e) if dav::status(&e) == Some(StatusCode::FORBIDDEN) => {
                return super::mark_read_only(db, book.id).await;
            }
            Err(e) => return Err(dav::error(e)),
        }
        super::forget_tombstone(db, book.id, &href).await?;
    }
    for d in super::dirty(db, book.id).await? {
        let href = d
            .href
            .clone()
            .unwrap_or_else(|| new_href(&book.remote, &d.uid));
        let r = match (&d.href, &d.etag) {
            (Some(_), Some(etag)) => {
                client
                    .request(PutResource::new(&href).update(
                        d.vcard.clone(),
                        CONTENT_TYPE,
                        etag.clone(),
                    ))
                    .await
            }
            _ => {
                client
                    .request(PutResource::new(&href).create(d.vcard.clone(), CONTENT_TYPE))
                    .await
            }
        };
        match r {
            Ok(resp) => super::pushed(db, &d, &href, resp.etag.as_deref()).await?,
            Err(e) if precondition_failed(&e) => super::conflict(db, d.id).await?,
            Err(e) if dav::status(&e) == Some(StatusCode::FORBIDDEN) => {
                return super::mark_read_only(db, book.id).await;
            }
            Err(e) => return Err(dav::error(e)),
        }
    }
    Ok(())
}

/// Lit les changements du serveur.
async fn pull(db: &SqlitePool, client: &dav::Client, book: &LocalBook) -> Result<()> {
    // Changements depuis le dernier jeton (ou tout, sans jeton) ; jeton refusé ou rapport absent : liste complète.
    let mut req = SyncCollection::new(&book.remote);
    if let Some(token) = &book.sync_token {
        req = req.with_sync_token(token);
    }
    match client.request(req).await {
        Ok(resp) => {
            let changed: Vec<String> = resp.changed.into_iter().map(|r| r.href).collect();
            fetch(db, client, book, &changed).await?;
            super::drop_remote(db, book.id, &resp.deleted).await?;
            super::set_token(db, book.id, Some(&resp.new_sync_token)).await
        }
        Err(e) if book.sync_token.is_some() && precondition_failed_or_token(&e) => {
            super::set_token(db, book.id, None).await?;
            full(db, client, book).await
        }
        // Rapport refusé ou inconnu du serveur (400, 403, 405, 501…) : liste complète.
        Err(e)
            if dav::status(&e).is_some_and(|s| {
                s != StatusCode::UNAUTHORIZED
                    && (s.is_client_error() || s == StatusCode::NOT_IMPLEMENTED)
            }) =>
        {
            full(db, client, book).await
        }
        Err(e) => Err(dav::error(e)),
    }
}

/// Jeton de synchro périmé (`DAV:valid-sync-token`, RFC 6578 §3.2), quelle que soit la façon dont le serveur le dit.
fn precondition_failed_or_token(e: &DavError) -> bool {
    precondition_failed(e)
        || matches!(
            dav::status(e),
            Some(StatusCode::FORBIDDEN | StatusCode::CONFLICT)
        )
}

/// Sans `sync-collection` : étiquettes de toutes les fiches comparées à celles connues.
async fn full(db: &SqlitePool, client: &dav::Client, book: &LocalBook) -> Result<()> {
    let listed = client
        .request(ListResources::new(&book.remote))
        .await
        .map_err(dav::error)?
        .resources;
    let known = super::known(db, book.id).await?;
    // Nouvelle, ou étiquette différente (ou inconnue) de celle gardée.
    let changed: Vec<String> = listed
        .iter()
        .filter(|r| {
            known
                .get(&r.href)
                .is_none_or(|etag| etag.is_none() || *etag != r.etag)
        })
        .map(|r| r.href.clone())
        .collect();
    fetch(db, client, book, &changed).await?;
    let present: Vec<&str> = listed.iter().map(|r| r.href.as_str()).collect();
    super::drop_missing(db, book.id, &present).await
}

/// Lit ces fiches par lots et les enregistre.
async fn fetch(
    db: &SqlitePool,
    client: &dav::Client,
    book: &LocalBook,
    hrefs: &[String],
) -> Result<()> {
    for chunk in hrefs.chunks(MULTIGET) {
        let resp = client
            .request(GetAddressBookResources::new(&book.remote).with_hrefs(chunk))
            .await
            .map_err(dav::error)?;
        let mut tx = db.begin().await?;
        for r in resp.resources {
            match r.content {
                Ok(c) => {
                    if !super::store_remote(&mut *tx, book.id, &r.href, Some(&c.etag), &c.data)
                        .await?
                    {
                        tracing::warn!(href = %r.href, "unreadable vCard skipped");
                    }
                }
                Err(StatusCode::NOT_FOUND) => {
                    super::drop_remote(&mut *tx, book.id, &[r.href]).await?
                }
                Err(status) => tracing::warn!(href = %r.href, %status, "contact card not returned"),
            }
        }
        tx.commit().await?;
    }
    Ok(())
}
