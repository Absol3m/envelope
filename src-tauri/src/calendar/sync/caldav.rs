//! CalDAV (RFC 4791), dont Google : ce qui le distingue de CardDAV pour le moteur DAV commun
//! (`sync_accounts::dav`). Les agendas sont lus en une requête (nom, couleur, types d'éléments acceptés, droits) ;
//! ceux qui ne prennent pas d'événements (listes de tâches) sont laissés de côté. Le serveur qui planifie lui-même
//! (RFC 6638, `calendar-auto-schedule`) envoie invitations et réponses : l'application n'en envoie pas.

use http::Uri;
use libdav::caldav::{
    CalendarComponent, FindCalendarHomeSet, GetCalendarResources, GetUserAddressSet,
    ListCalendarResources,
};
use libdav::dav::{CheckSupport, ListedResource, Propfind, WebDavError};
use libdav::names;
use libdav::sd::DiscoverableService;
use libdav::{Depth, FetchedResource, PropertyName};
use sqlx::SqlitePool;

use super::Events;
use crate::dav::{self, Auth, DavError};
use crate::error::{AppError, Result};
use crate::sync_accounts::dav::{self as engine, DavDomain, Found};
use crate::sync_accounts::store::RemoteCollection;
use crate::sync_accounts::{Kind, SyncAccount};

const DAV_NS: &str = "DAV:";
const CALDAV_NS: &str = "urn:ietf:params:xml:ns:caldav";
static PRIVILEGES: PropertyName = PropertyName::from_static(DAV_NS, "current-user-privilege-set");

impl DavDomain for Events {
    const SUPPORT: &'static str = "calendar-access";
    const CONTENT_TYPE: &'static str = "text/calendar; charset=utf-8";
    const EXT: &'static str = "ics";

    fn service(https: bool) -> DiscoverableService {
        if https {
            DiscoverableService::CalDavs
        } else {
            DiscoverableService::CalDav
        }
    }

    async fn home_sets(
        client: &dav::Client,
        principal: &str,
    ) -> std::result::Result<Vec<Uri>, DavError> {
        Ok(client
            .request(FindCalendarHomeSet::new(principal))
            .await?
            .home_sets)
    }

    async fn collections(
        client: &dav::Client,
        home: &str,
    ) -> std::result::Result<Vec<RemoteCollection>, DavError> {
        let resp = client
            .request(
                Propfind::new(home)
                    .with_depth(Depth::One)
                    .with_properties(&[
                        &names::RESOURCETYPE,
                        &names::DISPLAY_NAME,
                        &names::CALENDAR_COLOUR,
                        &names::SUPPORTED_CALENDAR_COMPONENT_SET,
                        &PRIVILEGES,
                    ]),
            )
            .await?;
        let text = std::str::from_utf8(&resp.body)
            .map_err(|e| WebDavError::InvalidResponse(Box::new(e)))?;
        calendars(text).map_err(WebDavError::Xml)
    }

    /// Événements seulement (la relecture complète ne ramène pas les tâches d'un agenda mixte).
    async fn list(
        client: &dav::Client,
        collection: &str,
    ) -> std::result::Result<Vec<ListedResource>, DavError> {
        Ok(client
            .request(
                ListCalendarResources::new(collection).with_component(CalendarComponent::VEvent),
            )
            .await?
            .resources)
    }

    async fn multiget(
        client: &dav::Client,
        collection: &str,
        hrefs: &[String],
    ) -> std::result::Result<Vec<FetchedResource>, DavError> {
        Ok(client
            .request(GetCalendarResources::new(collection).with_hrefs(hrefs))
            .await?
            .resources)
    }

    fn none_found() -> AppError {
        AppError::Invalid(msg!(
            "dav.no_calendar",
            "no calendar was found on this server"
        ))
    }
}

/// Agendas d'une réponse PROPFIND (profondeur 1) sur un ensemble d'agendas.
fn calendars(xml: &str) -> std::result::Result<Vec<RemoteCollection>, roxmltree::Error> {
    let doc = roxmltree::Document::parse(xml)?;
    let is = |n: &roxmltree::Node, ns: &str, name: &str| {
        n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(ns)
    };
    let mut out = Vec::new();
    for resp in doc.descendants().filter(|n| is(n, DAV_NS, "response")) {
        let Some(href) = resp
            .children()
            .find(|n| is(n, DAV_NS, "href"))
            .and_then(|n| n.text())
            .map(str::trim)
        else {
            continue;
        };
        // Propriétés trouvées (statut 200) de la réponse.
        let props: Vec<roxmltree::Node> = resp
            .children()
            .filter(|n| is(n, DAV_NS, "propstat"))
            .filter(|ps| {
                ps.children()
                    .find(|n| is(n, DAV_NS, "status"))
                    .and_then(|n| n.text())
                    .is_some_and(|s| s.contains(" 200"))
            })
            .flat_map(|ps| ps.children().filter(|n| is(n, DAV_NS, "prop")))
            .flat_map(|p| p.children().filter(|n| n.is_element()))
            .collect();
        let prop = |ns: &str, name: &str| props.iter().find(|n| is(n, ns, name)).copied();
        let calendar = prop(DAV_NS, "resourcetype")
            .is_some_and(|t| t.children().any(|n| is(&n, CALDAV_NS, "calendar")));
        // Sans liste des types acceptés, un agenda les accepte tous (RFC 4791 §5.2.3).
        let events = prop(CALDAV_NS, "supported-calendar-component-set").is_none_or(|set| {
            let comps: Vec<_> = set
                .children()
                .filter(|n| is(n, CALDAV_NS, "comp"))
                .filter_map(|n| n.attribute("name"))
                .collect();
            comps.is_empty() || comps.iter().any(|c| c.eq_ignore_ascii_case("VEVENT"))
        });
        if !calendar || !events {
            continue;
        }
        // Sans droits annoncés, l'agenda est supposé modifiable (un refus le passera en lecture seule).
        let read_only = prop(DAV_NS, "current-user-privilege-set").is_some_and(|set| {
            !set.descendants().any(|n| {
                n.is_element()
                    && n.tag_name().namespace() == Some(DAV_NS)
                    && matches!(n.tag_name().name(), "write" | "write-content" | "all")
            })
        });
        let text = |ns: &str, name: &str| {
            prop(ns, name)
                .and_then(|n| n.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        };
        out.push(RemoteCollection {
            read_only,
            color: text("http://apple.com/ns/ical/", "calendar-color"),
            ..RemoteCollection::new(href, text(DAV_NS, "displayname"))
        });
    }
    Ok(out)
}

/// Synchronise tous les agendas du compte ; note au passage les adresses de l'utilisateur sur le serveur et s'il
/// planifie lui-même.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: &Auth) -> Result<()> {
    let mut found =
        engine::discover::<Events>(crate::sync_accounts::calendar_url(a)?, auth).await?;
    let schedules = a.kind == Kind::Google || server_schedules(&found).await;
    for c in &mut found.collections {
        c.server_schedules = schedules;
    }
    if let Ok(r) = found
        .client
        .request(GetUserAddressSet::new(&found.principal))
        .await
    {
        super::set_addresses(db, &a.id, &r.addresses).await?;
    }
    engine::sync::<Events>(db, &a.id, &found).await
}

/// Le serveur annonce-t-il la planification automatique (RFC 6638 §2) sur ses agendas ?
async fn server_schedules(found: &Found) -> bool {
    let Some(first) = found.collections.first() else {
        return false;
    };
    let Ok(uri) = found.client.relative_uri(&first.remote) else {
        return false;
    };
    found
        .client
        .request(CheckSupport::new(&uri, "calendar-auto-schedule"))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn agendas_d_un_propfind() {
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/">
 <d:response><d:href>/cal/u/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/cal/u/perso/</d:href><d:propstat><d:prop>
   <d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Perso</d:displayname>
   <a:calendar-color>#FF8800FF</a:calendar-color>
   <c:supported-calendar-component-set><c:comp name="VEVENT"/><c:comp name="VTODO"/></c:supported-calendar-component-set>
   <d:current-user-privilege-set><d:privilege><d:read/></d:privilege><d:privilege><d:write/></d:privilege></d:current-user-privilege-set>
 </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/cal/u/taches/</d:href><d:propstat><d:prop>
   <d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Tâches</d:displayname>
   <c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set>
 </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/cal/u/partage/</d:href><d:propstat><d:prop>
   <d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Partagé</d:displayname>
   <d:current-user-privilege-set><d:privilege><d:read/></d:privilege></d:current-user-privilege-set>
 </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
 <d:propstat><d:prop><a:calendar-color/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
</d:multistatus>"#;
        let found = super::calendars(xml).unwrap();
        let summary: Vec<_> = found
            .iter()
            .map(|c| {
                (
                    c.remote.as_str(),
                    c.name.as_deref(),
                    c.read_only,
                    c.color.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("/cal/u/perso/", Some("Perso"), false, Some("#FF8800FF")),
                ("/cal/u/partage/", Some("Partagé"), true, None),
            ]
        );
    }
}
