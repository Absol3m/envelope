//! Nextcloud : connexion par « Login Flow v2 » (l'utilisateur se connecte dans son navigateur, le serveur
//! crée un mot de passe d'application révocable : l'application ne voit jamais son mot de passe), dépôt
//! WebDAV par morceaux (« chunked upload v2 ») dans un dossier `Envelope/<lot>`, puis lien public en
//! lecture seule sur ce dossier (API OCS de partage), avec date d'expiration.
//! Documentation : <https://docs.nextcloud.com/server/latest/developer_manual/client_apis/>.

use std::time::Duration;

use reqwest::{Method, Url};
use serde::Deserialize;

use super::{checked, chunks, join, unexpected, Job, Kind, SharedLink};
use crate::error::{AppError, Result};

/// Taille des morceaux (le serveur accepte de 5 Mo à 5 Go, sauf le dernier).
const CHUNK: u64 = 10 * 1024 * 1024;
const ROOT: &str = "Envelope";
/// Attente de la connexion dans le navigateur.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const POLL_EVERY: Duration = Duration::from_secs(2);

/// Adresse du serveur saisie par l'utilisateur : HTTPS obligatoire (sauf machine locale, pour les essais).
pub fn server_url(input: &str) -> Result<Url> {
    let raw = input.trim().trim_end_matches('/');
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let invalid = || {
        AppError::Invalid(msg!(
            "share.server_url",
            "invalid server address (https:// required): {url}",
            url = raw
        ))
    };
    let url = super::checked_url(Kind::Nextcloud, &with_scheme).map_err(|_| invalid())?;
    if url.query().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

pub struct Login {
    pub server: String,
    pub user: String,
    pub app_password: String,
}

impl Login {
    pub fn label(&self) -> String {
        let host = Url::parse(&self.server)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        format!("{}@{host}", self.user)
    }
}

#[derive(Deserialize)]
struct Flow {
    poll: Poll,
    login: String,
}
#[derive(Deserialize)]
struct Poll {
    token: String,
    endpoint: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Granted {
    login_name: String,
    app_password: String,
}

/// Login Flow v2 : ouvre la page de connexion du serveur, attend l'accord de l'utilisateur.
pub async fn login(input: &str, open_browser: impl FnOnce(&str) -> Result<()>) -> Result<Login> {
    let base = server_url(input)?;
    let http = super::http_client()?;
    let flow: Flow = checked(
        Kind::Nextcloud,
        http.post(join(&base, &["index.php", "login", "v2"]))
            .header("User-Agent", "Envelope")
            .send()
            .await?,
    )
    .await?
    .json()
    .await?;
    // Le serveur désigne la page de connexion et l'adresse d'attente : elles doivent rester chez lui.
    let same_host = |u: &str| {
        Url::parse(u)
            .ok()
            .is_some_and(|u| u.host_str() == base.host_str() && u.scheme() == base.scheme())
    };
    if !same_host(&flow.login) || !same_host(&flow.poll.endpoint) {
        return Err(unexpected(Kind::Nextcloud));
    }
    open_browser(&flow.login)?;

    let deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        if tokio::time::Instant::now() > deadline {
            return Err(AppError::Auth(msg!(
                "share.login_timeout",
                "timed out: sign-in not completed in the browser"
            )));
        }
        let resp = http
            .post(&flow.poll.endpoint)
            .form(&[("token", &flow.poll.token)])
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            continue; // pas encore accordé
        }
        let granted: Granted = checked(Kind::Nextcloud, resp).await?.json().await?;
        return Ok(Login {
            // L'adresse saisie (vérifiée), pas celle que renvoie le serveur.
            server: base.to_string().trim_end_matches('/').to_string(),
            user: granted.login_name,
            app_password: granted.app_password,
        });
    }
}

#[derive(Deserialize)]
struct Ocs {
    ocs: OcsBody,
}
#[derive(Deserialize)]
struct OcsBody {
    data: OcsShare,
}
#[derive(Deserialize)]
struct OcsShare {
    url: String,
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let user = job
        .service
        .username
        .as_deref()
        .ok_or_else(|| unexpected(Kind::Nextcloud))?;
    let dav = |req: reqwest::RequestBuilder| req.basic_auth(user, Some(job.secret));
    let in_files = |rest: &[&str]| {
        join(
            &job.base,
            &[&["remote.php", "dav", "files", user][..], rest].concat(),
        )
    };
    let mkcol = Method::from_bytes(b"MKCOL").map_err(|_| unexpected(Kind::Nextcloud))?;
    let mv = Method::from_bytes(b"MOVE").map_err(|_| unexpected(Kind::Nextcloud))?;

    // Dossier racine (déjà là : 405), puis dossier du lot.
    let resp = dav(job.http.request(mkcol.clone(), in_files(&[ROOT])))
        .send()
        .await?;
    if resp.status() != reqwest::StatusCode::METHOD_NOT_ALLOWED {
        checked(Kind::Nextcloud, resp).await?;
    }
    job.ok(dav(job
        .http
        .request(mkcol.clone(), in_files(&[ROOT, &job.batch]))))
        .await?;

    for file in job.files {
        let dest = in_files(&[ROOT, &job.batch, &file.name]);
        let upload_dir = join(
            &job.base,
            &[
                "remote.php",
                "dav",
                "uploads",
                user,
                &uuid::Uuid::new_v4().simple().to_string(),
            ],
        );
        let to_dest = |req: reqwest::RequestBuilder| dav(req).header("Destination", dest.as_str());
        job.ok(to_dest(job.http.request(mkcol.clone(), upload_dir.clone())))
            .await?;
        for (i, (start, len)) in chunks(file.size, CHUNK).enumerate() {
            job.check_cancel()?;
            let bytes = file.read(start, len).await?;
            let part = join(&upload_dir, &[&format!("{:05}", i + 1)]);
            job.ok(to_dest(job.http.put(part))
                .header("OC-Total-Length", file.size)
                .body(bytes))
                .await?;
            job.advance(len)?;
        }
        job.ok(
            to_dest(job.http.request(mv.clone(), join(&upload_dir, &[".file"])))
                .header("OC-Total-Length", file.size),
        )
        .await?;
    }

    let expire = chrono::DateTime::from_timestamp(job.expires_at(), 0)
        .unwrap_or_default()
        .format("%Y-%m-%d")
        .to_string();
    let share: Ocs = job
        .json(
            dav(job
                .http
                .post(job.api("/ocs/v2.php/apps/files_sharing/api/v1/shares")))
            .query(&[("format", "json")])
            .header("OCS-APIRequest", "true")
            .form(&[
                ("path", format!("/{ROOT}/{}", job.batch)),
                ("shareType", "3".into()),   // lien public
                ("permissions", "1".into()), // lecture seule
                ("expireDate", expire),
            ]),
        )
        .await?;
    Ok(job.link(share.ocs.data.url))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve};
    use super::*;

    #[test]
    fn adresse_du_serveur() {
        assert_eq!(
            server_url("cloud.exemple.fr/").unwrap().as_str(),
            "https://cloud.exemple.fr/"
        );
        assert_eq!(
            server_url("https://exemple.fr/nextcloud").unwrap().as_str(),
            "https://exemple.fr/nextcloud"
        );
        assert!(
            server_url("http://cloud.exemple.fr").is_err(),
            "HTTP refusé hors machine locale"
        );
        assert!(server_url("http://127.0.0.1:8080").is_ok());
        assert!(server_url("https://u:p@exemple.fr").is_err());
        assert!(server_url("").is_err());
    }

    #[test]
    fn segments_encodes() {
        let base = Url::parse("https://exemple.fr/nc").unwrap();
        assert_eq!(
            join(&base, &["a b", "../x", "é?"]).as_str(),
            "https://exemple.fr/nc/a%20b/..%2Fx/%C3%A9%3F"
        );
    }

    #[tokio::test]
    async fn depot_par_morceaux_puis_lien_public() {
        let server = serve(|req, _| match (req.method.as_str(), req.path.as_str()) {
            ("MKCOL", "/remote.php/dav/files/alice/Envelope") => empty(405),
            ("MKCOL", _) | ("PUT", _) | ("MOVE", _) => empty(201),
            ("POST", p) if p.starts_with("/ocs/") => json(
                200,
                serde_json::json!({ "ocs": { "data": { "url": "https://cloud/s/abc" } } }),
            ),
            _ => empty(404),
        })
        .await;
        let fx = testing::Fixture::new(&[3]).await;
        let service = testing::service(Kind::Nextcloud, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://cloud/s/abc");

        let log = server.log.lock().unwrap();
        assert!(log[0]
            .header("authorization")
            .unwrap()
            .starts_with("Basic "));
        assert_eq!(
            log[1].path,
            "/remote.php/dav/files/alice/Envelope/Envelope%20lot"
        );
        let put = log.iter().find(|r| r.method == "PUT").unwrap();
        assert!(put.path.ends_with("/00001"));
        assert_eq!(
            put.header("destination").unwrap(),
            format!(
                "{}/remote.php/dav/files/alice/Envelope/Envelope%20lot/fichier%200.bin",
                server.base
            )
        );
        assert_eq!(put.body, testing::bytes(0, 3));
        let mv = log.iter().find(|r| r.method == "MOVE").unwrap();
        assert!(mv.path.ends_with("/.file"));
        let share = log.last().unwrap();
        assert_eq!(share.header("ocs-apirequest"), Some("true"));
        let form = String::from_utf8_lossy(&share.body);
        assert!(
            form.contains("path=%2FEnvelope%2FEnvelope+lot")
                && form.contains("shareType=3")
                && form.contains("permissions=1")
        );
    }
}

/// Essai contre un vrai Nextcloud (`scripts/nextcloud-test-server.sh start`) :
/// `ENVELOPE_TEST_NEXTCLOUD=http://127.0.0.1:8089 cargo test -p envelope -- --ignored nextcloud_reel`.
#[cfg(test)]
mod real {
    use super::super::testing;
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn nextcloud_reel() {
        let Ok(server) = std::env::var("ENVELOPE_TEST_NEXTCLOUD") else {
            return;
        };
        // Début du Login Flow v2 : page de connexion chez le serveur saisi.
        let mut opened = String::new();
        let err = login(&server, |url| {
            opened = url.to_string();
            Err(AppError::Invalid("arrêt de l'essai".into()))
        })
        .await;
        assert!(err.is_err());
        assert!(
            opened.starts_with(&server) && opened.contains("/login/v2/flow/"),
            "{opened}"
        );

        // Dépôt réel (mot de passe du compte d'essai à la place d'un mot de passe d'application).
        let fx = testing::Fixture::new(&[CHUNK as usize + 1234, 10]).await;
        let service = testing::service(Kind::Nextcloud, &server);
        let report = |_| {};
        let http = reqwest::Client::new();
        let mut job = fx.job(&http, &service, &report);
        job.secret = "envelope-test-pw";
        job.batch = super::super::batch_name();
        let link = upload(&job).await.unwrap();
        assert!(link.url.contains("/s/"), "{}", link.url);

        // Le lien public sert bien les fichiers, sans identifiants (WebDAV public du partage).
        let token = link.url.rsplit('/').next().unwrap();
        let resp = http
            .get(format!(
                "{server}/public.php/dav/files/{token}/fichier%200.bin"
            ))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{}", resp.status());
        let body = resp.bytes().await.unwrap();
        assert_eq!(body.len(), CHUNK as usize + 1234);
        assert_eq!(&body[..], &testing::bytes(0, CHUNK as usize + 1234)[..]);
    }
}
