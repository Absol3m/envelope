//! OneDrive (Microsoft Graph) : autorisation limitée au dossier de l'application (`Files.ReadWrite.AppFolder` :
//! le reste du OneDrive de l'utilisateur reste hors de portée), dossier du lot créé dedans, fichiers envoyés
//! par session de dépôt (morceaux multiples de 320 Kio), puis lien de lecture anonyme sur le dossier.
//! Documentation : <https://learn.microsoft.com/graph/api/driveitem-createuploadsession>.

use serde::Deserialize;

use super::{checked_url, join, Job, Kind, SharedLink};
use crate::error::Result;

pub const SCOPE: &str = "Files.ReadWrite.AppFolder offline_access openid email";
pub const BASE: &str = "https://graph.microsoft.com/v1.0";
/// 32 × 320 Kio (Graph exige des multiples de 320 Kio, au plus 60 Mio par requête).
const CHUNK: u64 = 32 * 320 * 1024;

#[derive(Deserialize)]
struct Item {
    id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    upload_url: String,
}
#[derive(Deserialize)]
struct Permission {
    link: Link,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    web_url: String,
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let bearer = |req: reqwest::RequestBuilder| req.bearer_auth(job.secret);
    let folder: Item = job
        .json(
            bearer(job.http.post(job.api("/me/drive/special/approot/children"))).json(
                &serde_json::json!({
                    "name": job.batch,
                    "folder": {},
                    "@microsoft.graph.conflictBehavior": "rename",
                }),
            ),
        )
        .await?;

    for file in job.files {
        // Syntaxe de chemin de Graph (`items/{id}:/{nom}:/…`) ; nom encodé comme un segment.
        let url = join(
            &job.base,
            &[
                "me",
                "drive",
                "items",
                &format!("{}:", folder.id),
                &format!("{}:", file.name),
                "createUploadSession",
            ],
        );
        let session: Session = job
            .json(bearer(job.http.post(url)).json(
                &serde_json::json!({ "item": { "@microsoft.graph.conflictBehavior": "rename" } }),
            ))
            .await?;
        // Adresse de session pré-autorisée : pas de jeton (Graph le refuserait).
        let target = checked_url(Kind::Onedrive, &session.upload_url)?;
        job.put_ranges(file, &target, CHUNK, false).await?;
    }

    let perm: Permission = job
        .json(
            bearer(
                job.http
                    .post(job.api(&format!("/me/drive/items/{}/createLink", folder.id))),
            )
            .json(&serde_json::json!({ "type": "view", "scope": "anonymous" })),
        )
        .await?;
    Ok(job.link(perm.link.web_url))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve};
    use super::*;

    #[tokio::test]
    async fn session_de_depot_puis_lien_anonyme() {
        let server = serve(|req, base| match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/me/drive/special/approot/children") => {
                json(201, serde_json::json!({ "id": "D" }))
            }
            ("POST", p) if p.ends_with("/createUploadSession") => json(
                200,
                serde_json::json!({ "uploadUrl": format!("{base}/up") }),
            ),
            ("PUT", "/up") => json(201, serde_json::json!({ "id": "F" })),
            ("POST", "/me/drive/items/D/createLink") => json(
                201,
                serde_json::json!({ "link": { "webUrl": "https://1drv.ms/f/x" } }),
            ),
            _ => empty(404),
        })
        .await;
        let fx = testing::Fixture::new(&[5]).await;
        let service = testing::service(Kind::Onedrive, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://1drv.ms/f/x");
        assert!(link.expires_at.is_none());

        let log = server.log.lock().unwrap();
        assert_eq!(log[0].header("authorization"), Some("Bearer SECRET"));
        assert_eq!(
            log[1].path,
            "/me/drive/items/D:/fichier%200.bin:/createUploadSession"
        );
        let put = log.iter().find(|r| r.method == "PUT").unwrap();
        assert_eq!(put.header("content-range"), Some("bytes 0-4/5"));
        assert!(put.header("authorization").is_none());
        assert_eq!(log.last().unwrap().json()["scope"], "anonymous");
    }
}
