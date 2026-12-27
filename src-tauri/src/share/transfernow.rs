//! TransferNow (API v1, clé `x-api-key`) : le transfert est créé avec la liste des fichiers ; le serveur
//! découpe chaque fichier en parties, chacune envoyée à une adresse signée (S3) obtenue à la demande.
//! Documentation : <https://developers.transfernow.net/api-docs>.

use serde::Deserialize;

use super::{checked_url, unexpected, Job, Kind, SharedLink};
use crate::error::Result;

pub const BASE: &str = "https://api.transfernow.net";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    transfer_id: String,
    link: String,
    files: Vec<File>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: String,
    name: String,
    multipart_upload: Multipart,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Multipart {
    upload_id: String,
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    part_number: u32,
    start: u64,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartUrl {
    upload_url: String,
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let api = |req: reqwest::RequestBuilder| req.header("x-api-key", job.secret);
    let end = chrono::DateTime::from_timestamp(job.expires_at(), 0).unwrap_or_default();
    let body = serde_json::json!({
        "subject": job.batch,
        "files": job.files.iter().map(|f| serde_json::json!({ "name": f.name, "size": f.size })).collect::<Vec<_>>(),
        "validityEnd": end.to_rfc3339(),
        "region": "closest",
    });
    let created: Created = job
        .json(api(job.http.post(job.api("/v1/transfers"))).json(&body))
        .await?;
    let tid = &created.transfer_id;

    // Fichiers renvoyés dans l'ordre de la demande (deux fichiers peuvent porter le même nom).
    if created.files.len() != job.files.len()
        || created
            .files
            .iter()
            .zip(job.files)
            .any(|(r, l)| r.name != l.name)
    {
        return Err(unexpected(Kind::Transfernow));
    }
    for (remote, local) in created.files.iter().zip(job.files) {
        let mp = &remote.multipart_upload;
        let file_path = format!("/v1/transfers/{tid}/files/{}", remote.id);
        for part in &mp.parts {
            job.check_cancel()?;
            let url: PartUrl = job
                .json(
                    api(job
                        .http
                        .get(job.api(&format!("{file_path}/parts/{}", part.part_number))))
                    .query(&[("uploadId", &mp.upload_id)]),
                )
                .await?;
            let target = checked_url(Kind::Transfernow, &url.upload_url)?;
            let bytes = local.read(part.start, part.size).await?;
            // Adresse signée : la clé d'API n'y est pas envoyée.
            job.ok(job.http.put(target).body(bytes)).await?;
            job.advance(part.size)?;
        }
        job.ok(
            api(job.http.put(job.api(&format!("{file_path}/upload-done"))))
                .query(&[("uploadId", &mp.upload_id)]),
        )
        .await?;
    }
    job.ok(api(job
        .http
        .put(job.api(&format!("/v1/transfers/{tid}/upload-done")))))
        .await?;
    Ok(job.link(created.link))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve};
    use super::*;

    #[tokio::test]
    async fn transfert_en_parties_puis_lien() {
        let server = serve(|req, base| match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/transfers") => {
                let files = req.json()["files"].clone();
                json(201, serde_json::json!({
                    "transferId": "T1", "link": "https://www.transfernow.net/dl/T1/S",
                    "files": [
                        { "id": "F0", "name": files[0]["name"], "size": 7,
                          "multipartUpload": { "uploadId": "U/0", "parts": [ { "partNumber": 1, "start": 0, "size": 5 }, { "partNumber": 2, "start": 5, "size": 2 } ] } },
                        { "id": "F1", "name": files[1]["name"], "size": 3,
                          "multipartUpload": { "uploadId": "U1", "parts": [ { "partNumber": 1, "start": 0, "size": 3 } ] } }
                    ]
                }))
            }
            ("GET", p) if p.contains("/parts/") => json(200, serde_json::json!({ "uploadUrl": format!("{base}/s3{p}") })),
            ("PUT", p) if p.starts_with("/s3/") => empty(200),
            ("PUT", _) => empty(200),
            _ => empty(404),
        })
        .await;
        let fx = testing::Fixture::new(&[7, 3]).await;
        let service = testing::service(Kind::Transfernow, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://www.transfernow.net/dl/T1/S");
        assert_eq!(link.size, 10);
        assert!(link.expires_at.is_some());

        let log = server.log.lock().unwrap();
        let create = &log[0];
        assert_eq!(create.header("x-api-key"), Some("SECRET"));
        assert_eq!(create.json()["files"][1]["size"], 3);
        let puts: Vec<_> = log.iter().filter(|r| r.path.starts_with("/s3/")).collect();
        assert_eq!(puts.len(), 3);
        assert_eq!(puts[0].body, testing::bytes(0, 5));
        assert_eq!(puts[1].body, testing::bytes(5, 2));
        assert!(
            puts.iter().all(|r| r.header("x-api-key").is_none()),
            "clé jamais envoyée au stockage"
        );
        assert!(log
            .iter()
            .any(|r| r.path == "/v1/transfers/T1/files/F0/upload-done?uploadId=U%2F0"));
        assert_eq!(log.last().unwrap().path, "/v1/transfers/T1/upload-done");
    }
}
