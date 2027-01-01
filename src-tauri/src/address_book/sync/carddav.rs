//! CardDAV (RFC 6352), dont Google : ce qui le distingue de CalDAV pour le moteur DAV commun
//! (`sync_accounts::dav`).

use http::Uri;
use libdav::carddav::{FindAddressBookHomeSet, FindAddressBooks, GetAddressBookResources};
use libdav::sd::DiscoverableService;
use libdav::FetchedResource;
use sqlx::SqlitePool;

use super::Cards;
use crate::dav::{self, Auth, DavError};
use crate::error::{AppError, Result};
use crate::sync_accounts::dav::{self as engine, DavDomain, Found};
use crate::sync_accounts::store::RemoteCollection;
use crate::sync_accounts::SyncAccount;

impl DavDomain for Cards {
    const SUPPORT: &'static str = "addressbook";
    const CONTENT_TYPE: &'static str = "text/vcard; charset=utf-8";
    const EXT: &'static str = "vcf";

    fn service(https: bool) -> DiscoverableService {
        if https {
            DiscoverableService::CardDavs
        } else {
            DiscoverableService::CardDav
        }
    }

    async fn home_sets(
        client: &dav::Client,
        principal: &str,
    ) -> std::result::Result<Vec<Uri>, DavError> {
        Ok(client
            .request(FindAddressBookHomeSet::new(principal))
            .await?
            .home_sets)
    }

    async fn collections(
        client: &dav::Client,
        home: &str,
    ) -> std::result::Result<Vec<RemoteCollection>, DavError> {
        Ok(client
            .request(FindAddressBooks::new(home))
            .await?
            .addressbooks
            .into_iter()
            .map(|b| {
                let name = engine::display_name(&b);
                RemoteCollection::new(b.href, name)
            })
            .collect())
    }

    async fn multiget(
        client: &dav::Client,
        collection: &str,
        hrefs: &[String],
    ) -> std::result::Result<Vec<FetchedResource>, DavError> {
        Ok(client
            .request(GetAddressBookResources::new(collection).with_hrefs(hrefs))
            .await?
            .resources)
    }

    fn none_found() -> AppError {
        AppError::Invalid(msg!(
            "dav.no_address_book",
            "no address book was found on this server"
        ))
    }
}

/// Découvre les carnets de l'utilisateur.
pub async fn discover(start: &str, auth: &Auth) -> Result<Found> {
    engine::discover::<Cards>(start, auth).await
}

/// Synchronise tous les carnets du compte.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: &Auth) -> Result<()> {
    let found = discover(crate::sync_accounts::url(a)?, auth).await?;
    engine::sync::<Cards>(db, &a.id, &found).await
}
