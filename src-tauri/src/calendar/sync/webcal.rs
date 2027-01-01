//! Agendas publiés (`webcal://` ou `https://…/*.ics` : jours fériés, équipes sportives, agenda partagé en lecture) :
//! le fichier est relu à chaque synchro (requête conditionnelle par étiquette, gardée comme jeton), chaque UID y est
//! un événement d'un agenda en lecture seule.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::StatusCode;
use sqlx::SqlitePool;

use super::{ics, Events};
use crate::dav::{self, Auth};
use crate::error::{AppError, Result};
use crate::sync_accounts::store::{self, RemoteCollection};
use crate::sync_accounts::SyncAccount;

/// Événements lus au plus dans un agenda publié.
const MAX_EVENTS: usize = 50_000;
/// Redirections suivies au plus (chacune vers une adresse sûre).
const MAX_REDIRECTS: usize = 5;

/// Adresse d'un agenda publié : `webcal://` devient `https://` ; HTTPS exigé (HTTP vers la machine locale seulement).
pub fn normalize(input: &str) -> Result<String> {
    let t = input.trim();
    match t.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("webcal") || scheme.eq_ignore_ascii_case("webcals") =>
        {
            crate::sync_accounts::normalize_url(&format!("https://{rest}"))
        }
        _ => crate::sync_accounts::normalize_url(t),
    }
}

/// Client des agendas publiés : redirections suivies seulement vers des adresses sûres.
fn client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let policy = reqwest::redirect::Policy::custom(|a| {
        if a.previous().len() < MAX_REDIRECTS && crate::tls::secure_url(a.url().as_str()).is_some()
        {
            a.follow()
        } else {
            a.stop()
        }
    });
    let client = crate::tls::http_builder()?
        .redirect(policy)
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(20))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Relit l'agenda publié du compte.
pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: Option<&Auth>) -> Result<()> {
    let url = normalize(crate::sync_accounts::url(a)?)?;
    let token: Option<String> =
        sqlx::query_scalar("SELECT sync_token FROM calendars WHERE sync_account_id = ?")
            .bind(&a.id)
            .fetch_optional(db)
            .await?
            .flatten();
    let mut req = client()?.get(&url);
    if let Some(etag) = &token {
        req = req.header(IF_NONE_MATCH, etag);
    }
    if let Some(auth) = auth {
        req = req.header(reqwest::header::AUTHORIZATION, auth.header()?);
    }
    let mut resp = req.send().await.map_err(dav::net_error)?;
    match resp.status() {
        // Inchangé depuis la dernière lecture.
        StatusCode::NOT_MODIFIED => return Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(AppError::Auth(msg!(
                "dav.refused",
                "the server refused the credentials"
            )))
        }
        s if !s.is_success() => return Err(dav::failed(s)),
        _ => {}
    }
    let etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = dav::read_body(&mut resp).await.map_err(dav::failed)?;
    let text = String::from_utf8_lossy(&body);
    let ics::Feed {
        objects,
        name,
        color,
    } = ics::parse_feed(&text, MAX_EVENTS);
    if objects.is_empty() && !text.contains("BEGIN:VCALENDAR") {
        return Err(AppError::Invalid(msg!(
            "calendar.not_ics",
            "this address doesn't serve a calendar"
        )));
    }
    let remote = RemoteCollection {
        read_only: true,
        color,
        ..RemoteCollection::new(&url, name.or_else(|| Some(a.label.clone())))
    };
    let local = store::reconcile::<Events>(db, &a.id, std::slice::from_ref(&remote)).await?;
    let Some(c) = local.first() else {
        return Ok(());
    };
    // L'UID tient lieu d'adresse ; l'étiquette de chaque événement est son texte (inchangé : rien à réécrire).
    let mut tx = db.begin().await?;
    for (uid, cal) in &objects {
        store::store_remote::<Events>(&mut *tx, c.id, uid, None, &cal.to_string()).await?;
    }
    tx.commit().await?;
    let present: Vec<&str> = objects.iter().map(|(uid, _)| uid.as_str()).collect();
    store::drop_missing::<Events>(db, c.id, &present).await?;
    store::set_token::<Events>(db, c.id, etag.as_deref()).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn adresses_et_en_tete() {
        assert_eq!(
            super::normalize("webcal://example.com/f.ics").unwrap(),
            "https://example.com/f.ics"
        );
        assert!(super::normalize("http://example.com/f.ics").is_err());
        // Ligne pliée (RFC 5545 § 3.1) : lue par calcard, pas par un analyseur maison.
        let text = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Jours \r\n fériés\r\nX-APPLE-CALENDAR-COLOR:#00AA00\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20270101T000000Z\r\nX-WR-CALNAME:non\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let feed = super::ics::parse_feed(text, 10);
        assert_eq!(feed.name.as_deref(), Some("Jours fériés"));
        assert_eq!(feed.color.as_deref(), Some("#00AA00"));
        assert_eq!(feed.objects.len(), 1);
    }
}
