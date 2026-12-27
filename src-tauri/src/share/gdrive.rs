//! Google Drive : autorisation `drive.file` (seulement les fichiers créés par l'application : le reste du
//! Drive de l'utilisateur reste hors de portée), dossier du lot, fichiers envoyés en dépôt « reprenable »
//! (morceaux multiples de 256 Kio), puis lecture ouverte à toute personne ayant le lien sur le dossier.
//! Documentation : <https://developers.google.com/drive/api/guides/manage-uploads#resumable>.

use serde::Deserialize;

use super::{checked_url, Job, Kind, SharedLink};
use crate::error::Result;

pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.file openid email";
/// Racine des API Google (`/drive/v3` pour l'API, `/upload/drive/v3` pour le dépôt).
pub const BASE: &str = "https://www.googleapis.com";
/// 32 × 256 Kio.
const CHUNK: u64 = 32 * 256 * 1024;
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

#[derive(Deserialize)]
struct Created {
    id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    web_view_link: String,
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let bearer = |req: reqwest::RequestBuilder| req.bearer_auth(job.secret);
    let folder: Created = job
        .json(
            bearer(job.http.post(job.api("/drive/v3/files")))
                .json(&serde_json::json!({ "name": job.batch, "mimeType": FOLDER_MIME })),
        )
        .await?;

    for file in job.files {
        let resp = job
            .send(
                bearer(job.http.post(job.api("/upload/drive/v3/files")))
                    .query(&[("uploadType", "resumable")])
                    .header("X-Upload-Content-Length", file.size)
                    .json(&serde_json::json!({ "name": file.name, "parents": [folder.id] })),
            )
            .await?;
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let session = checked_url(Kind::Gdrive, location)?;
        job.put_ranges(file, &session, CHUNK, true).await?;
    }

    let folder_path = format!("/drive/v3/files/{}", folder.id);
    job.ok(bearer(
        job.http
            .post(job.api(&format!("{folder_path}/permissions"))),
    )
    .json(&serde_json::json!({ "role": "reader", "type": "anyone" })))
        .await?;
    let fields: Fields = job
        .json(bearer(job.http.get(job.api(&folder_path))).query(&[("fields", "webViewLink")]))
        .await?;
    Ok(job.link(fields.web_view_link))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve, Reply};
    use super::*;

    #[tokio::test]
    async fn depot_reprenable_puis_lien_ouvert() {
        let server = serve(|req, base| match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/drive/v3/files") => json(200, serde_json::json!({ "id": "D" })),
            ("POST", "/upload/drive/v3/files?uploadType=resumable") => Reply {
                status: 200,
                headers: vec![("Location".into(), format!("{base}/session"))],
                body: String::new(),
            },
            ("PUT", "/session") => json(200, serde_json::json!({ "id": "F" })),
            ("POST", "/drive/v3/files/D/permissions") => {
                json(200, serde_json::json!({ "id": "anyoneWithLink" }))
            }
            ("GET", "/drive/v3/files/D?fields=webViewLink") => json(
                200,
                serde_json::json!({ "webViewLink": "https://drive.google.com/drive/folders/D" }),
            ),
            _ => empty(404),
        })
        .await;
        let fx = testing::Fixture::new(&[6]).await;
        let service = testing::service(Kind::Gdrive, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://drive.google.com/drive/folders/D");

        let log = server.log.lock().unwrap();
        assert_eq!(log[0].json()["mimeType"], FOLDER_MIME);
        assert_eq!(log[1].json()["parents"][0], "D");
        assert_eq!(log[1].header("x-upload-content-length"), Some("6"));
        assert_eq!(log[2].header("content-range"), Some("bytes 0-5/6"));
        assert_eq!(log[2].body, testing::bytes(0, 6));
        assert_eq!(log[3].json()["type"], "anyone");
    }
}
