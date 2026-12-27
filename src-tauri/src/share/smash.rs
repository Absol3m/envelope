//! Smash (API « transfer », jeton `Bearer`, région liée à la clé) : transfert créé, puis pour chaque
//! fichier des parties découpées par le serveur et envoyées à des adresses signées ; chaque partie est
//! confirmée avec son `etag` et son CRC-32, puis le transfert est verrouillé, ce qui donne son lien.
//! Pas de documentation REST publique : chemins et champs relevés dans le SDK officiel
//! (github.com/fromsmash/smash-sdk-js, version d'API 07-2022, et smash-uploader-js).

use serde::Deserialize;

use super::{checked_url, unexpected, Job, Kind, SharedLink};
use crate::error::{AppError, Result};

const VERSION: &str = "07-2022";
const REGIONS: [&str; 9] = [
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
];

/// Région de la clé (elle figure à côté de la clé dans le tableau de bord de Smash).
pub fn check_region(region: &str) -> Result<String> {
    let r = region.trim();
    if REGIONS.contains(&r) {
        Ok(r.to_string())
    } else {
        Err(AppError::Invalid(msg!(
            "share.smash_region",
            "unknown Smash region: {region}",
            region = r
        )))
    }
}

/// Adresse de l'API pour la région de la clé.
pub fn base(region: &str) -> Result<String> {
    Ok(format!(
        "https://transfer.{}.fromsmash.co",
        check_region(region)?
    ))
}

#[derive(Deserialize)]
struct TransferResp {
    transfer: Transfer,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transfer {
    id: String,
    transfer_url: Option<String>,
}

#[derive(Deserialize)]
struct FileResp {
    file: File,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: String,
    parts_count: u32,
    max_inline_parts: u32,
}

#[derive(Deserialize)]
struct PartsResp {
    parts: Vec<Part>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    id: u32,
    url: String,
    start_index: u64,
    length_to_read: u64,
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let call =
        |req: reqwest::RequestBuilder| req.bearer_auth(job.secret).query(&[("version", VERSION)]);
    let body = serde_json::json!({
        "title": job.batch,
        "size": job.total,
        "filesNumber": job.files.len(),
        "availabilityDuration": job.service.expiry_days * 86_400,
        "delivery": { "type": "Link" },
    });
    let created: TransferResp = job
        .json(call(job.http.post(job.api("/transfer"))).json(&body))
        .await?;
    let tid = &created.transfer.id;

    for local in job.files {
        let file: FileResp = job
            .json(
                call(job.http.post(job.api(&format!("/transfer/{tid}/file"))))
                    .json(&serde_json::json!({ "name": local.name, "size": local.size })),
            )
            .await?;
        let file = file.file;
        let file_path = format!("/transfer/{tid}/file/{}", file.id);
        let batch = file.max_inline_parts.max(1) as usize;
        let inline = file.parts_count <= file.max_inline_parts;
        let ids: Vec<u32> = (1..=file.parts_count).collect();
        let mut done = Vec::new();
        for group in ids.chunks(batch) {
            let ids = group
                .iter()
                .map(|id| serde_json::json!({ "id": id }))
                .collect::<Vec<_>>();
            let parts: PartsResp = job
                .json(
                    call(job.http.post(job.api(&format!("{file_path}/parts"))))
                        .json(&serde_json::json!({ "parts": ids })),
                )
                .await?;
            let mut confirmed = Vec::new();
            for part in parts.parts {
                job.check_cancel()?;
                let target = checked_url(Kind::Smash, &part.url)?;
                let bytes = local.read(part.start_index, part.length_to_read).await?;
                let crc = crc32fast::hash(&bytes);
                // Adresse signée : le jeton n'y est pas envoyé.
                let resp = job.send(job.http.put(target).body(bytes)).await?;
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| unexpected(Kind::Smash))?
                    .to_string();
                let _ = resp.bytes().await;
                confirmed.push(serde_json::json!({ "id": part.id, "etag": etag, "crc32": crc }));
                job.advance(part.length_to_read)?;
            }
            if inline {
                done.extend(confirmed);
            } else {
                job.ok(call(job.http.put(job.api(&format!("{file_path}/parts"))))
                    .json(&serde_json::json!({ "parts": confirmed })))
                    .await?;
            }
        }
        let body = if inline {
            serde_json::json!({ "parts": done })
        } else {
            serde_json::json!({})
        };
        job.ok(call(job.http.put(job.api(&file_path))).json(&body))
            .await?;
    }

    let locked: TransferResp = job
        .json(call(
            job.http.put(job.api(&format!("/transfer/{tid}/lock"))),
        ))
        .await?;
    let url = locked
        .transfer
        .transfer_url
        .ok_or_else(|| unexpected(Kind::Smash))?;
    Ok(job.link(url))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve, Reply};
    use super::*;

    #[test]
    fn region_de_la_cle() {
        assert_eq!(check_region(" eu-west-3 ").unwrap(), "eu-west-3");
        assert!(check_region("mars-1").is_err());
        assert_eq!(
            base("eu-west-3").unwrap(),
            "https://transfer.eu-west-3.fromsmash.co"
        );
    }

    #[tokio::test]
    async fn parties_confirmees_puis_transfert_verrouille() {
        let server = serve(|req, base| {
            let path = req.path.split('?').next().unwrap();
            match (req.method.as_str(), path) {
                ("POST", "/transfer") => json(201, serde_json::json!({ "transfer": { "id": "T" } })),
                ("POST", "/transfer/T/file") => json(201, serde_json::json!({ "file": { "id": "F", "partsCount": 2, "maxInlineParts": 1 } })),
                ("POST", "/transfer/T/file/F/parts") => {
                    let id = req.json()["parts"][0]["id"].as_u64().unwrap();
                    let (start, len) = if id == 1 { (0, 4) } else { (4, 2) };
                    json(200, serde_json::json!({ "parts": [ { "id": id, "url": format!("{base}/s3/{id}"), "startIndex": start, "endIndex": start + len - 1, "lengthToRead": len } ] }))
                }
                ("PUT", p) if p.starts_with("/s3/") => Reply { status: 200, headers: vec![("ETag".into(), format!("\"e{}\"", &p[4..]))], body: String::new() },
                ("PUT", "/transfer/T/lock") => json(200, serde_json::json!({ "transfer": { "id": "T", "transferUrl": "https://fromsmash.com/T" } })),
                ("PUT", _) => json(200, serde_json::json!({})),
                _ => empty(404),
            }
        })
        .await;
        let fx = testing::Fixture::new(&[6]).await;
        let service = testing::service(Kind::Smash, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://fromsmash.com/T");

        let log = server.log.lock().unwrap();
        assert_eq!(log[0].header("authorization"), Some("Bearer SECRET"));
        assert!(log[0].path.ends_with("?version=07-2022"));
        assert_eq!(log[0].json()["availabilityDuration"], 7 * 86_400);
        // Plus de parties que d'envois groupés : chaque lot est confirmé à part, avec son CRC-32.
        let confirm: Vec<_> = log
            .iter()
            .filter(|r| r.method == "PUT" && r.path.starts_with("/transfer/T/file/F/parts"))
            .collect();
        assert_eq!(confirm.len(), 2);
        assert_eq!(confirm[0].json()["parts"][0]["etag"], "\"e1\"");
        assert_eq!(
            confirm[0].json()["parts"][0]["crc32"],
            crc32fast::hash(&testing::bytes(0, 4))
        );
        let s3: Vec<_> = log.iter().filter(|r| r.path.starts_with("/s3/")).collect();
        assert!(s3.iter().all(|r| r.header("authorization").is_none()));
        assert_eq!(s3[1].body, testing::bytes(4, 2));
    }
}
