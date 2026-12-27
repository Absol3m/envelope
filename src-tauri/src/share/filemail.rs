//! Filemail (API 2.0, clé `x-api-key` d'un compte payant : l'offre gratuite n'a pas d'accès à l'API) :
//! initialisation du transfert, envoi de chaque fichier par morceaux de taille fixe au serveur de fichiers
//! désigné, puis fin du transfert qui donne le lien. Documentation : <https://docs.filemail.com/>.

use serde::Deserialize;

use super::{checked, checked_url, chunks, unexpected, Job, Kind, SharedLink};
use crate::error::Result;

pub const BASE: &str = "https://api-public.filemail.com";
/// Taille des morceaux (le service conseille 5 à 50 Mo et ne garantit rien au-delà de 50 Mo).
const CHUNK: u64 = 10_000_000;
/// Essais par morceau : 406 (serveur occupé) et 449 (morceau à renvoyer) se rejouent.
const TRIES: usize = 3;

#[derive(Deserialize)]
struct Envelope<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct Init {
    transferid: String,
    transferkey: String,
    transferurl: String,
}

#[derive(Deserialize)]
struct Complete {
    downloadurl: String,
}

/// Appel à l'API (enveloppe `{ data }`).
async fn call<T: serde::de::DeserializeOwned>(
    job: &Job<'_>,
    req: reqwest::RequestBuilder,
) -> Result<T> {
    let env: Envelope<T> = job
        .json(
            req.header("x-api-version", "2.0")
                .header("x-api-key", job.secret),
        )
        .await?;
    env.data.ok_or_else(|| unexpected(Kind::Filemail))
}

pub async fn upload(job: &Job<'_>) -> Result<SharedLink> {
    let body = serde_json::json!({
        "subject": job.batch,
        "days": job.service.expiry_days,
        "transfersize": job.total,
        "sourcedetails": "Envelope",
    });
    let init: Init = call(
        job,
        job.http.post(job.api("/transfer/initialize")).json(&body),
    )
    .await?;
    // Le serveur de fichiers est désigné par l'API.
    let target = checked_url(Kind::Filemail, &init.transferurl)?;

    for file in job.files {
        let count = file.size.div_ceil(CHUNK).to_string();
        let chunk_size = CHUNK.to_string();
        for (i, (start, len)) in chunks(file.size, CHUNK).enumerate() {
            job.check_cancel()?;
            let index = i.to_string();
            let query = [
                ("transferid", init.transferid.as_str()),
                ("transferkey", init.transferkey.as_str()),
                ("thefilename", file.name.as_str()),
                ("chunksize", chunk_size.as_str()),
                ("chunks", count.as_str()),
                ("chunk", index.as_str()),
            ];
            for attempt in 1..=TRIES {
                // Relu à chaque essai (rare) plutôt que copié d'avance.
                let bytes = file.read(start, len).await?;
                let resp = job
                    .http
                    .post(target.clone())
                    .query(&query)
                    .header("x-api-version", "2.0")
                    .header("x-api-key", job.secret)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes)
                    .send()
                    .await?;
                if matches!(resp.status().as_u16(), 406 | 449) && attempt < TRIES {
                    tokio::time::sleep(std::time::Duration::from_secs(attempt as u64)).await;
                    continue;
                }
                let _ = checked(Kind::Filemail, resp).await?.bytes().await;
                break;
            }
            job.advance(len)?;
        }
    }

    let done: Complete = call(
        job,
        job.http.put(job.api("/transfer/complete")).json(
            &serde_json::json!({ "transferid": init.transferid, "transferkey": init.transferkey }),
        ),
    )
    .await?;
    if done.downloadurl.is_empty() {
        return Err(unexpected(Kind::Filemail));
    }
    Ok(job.link(done.downloadurl))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, empty, json, serve};
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn morceaux_numerotes_essai_repete_puis_lien() {
        let busy = std::sync::Arc::new(AtomicUsize::new(0));
        let busy2 = busy.clone();
        let server = serve(move |req, base| match (req.method.as_str(), req.path.split('?').next().unwrap()) {
            ("POST", "/transfer/initialize") => json(200, serde_json::json!({ "responsestatus": "OK",
                "data": { "transferid": "T", "transferkey": "K", "transferurl": format!("{base}/savefile.ashx") } })),
            ("POST", "/savefile.ashx") => {
                // Le premier envoi est refusé « occupé » : il doit être rejoué.
                if busy2.fetch_add(1, Ordering::SeqCst) == 0 { empty(406) } else { empty(200) }
            }
            ("PUT", "/transfer/complete") => json(200, serde_json::json!({ "data": { "downloadurl": "https://filemail.com/d/T", "status": "STATUS_COMPLETE" } })),
            _ => empty(404),
        })
        .await;
        let fx = testing::Fixture::new(&[4]).await;
        let service = testing::service(Kind::Filemail, &server.base);
        let report = |_| {};
        let http = reqwest::Client::new();
        let link = upload(&fx.job(&http, &service, &report)).await.unwrap();
        assert_eq!(link.url, "https://filemail.com/d/T");

        let log = server.log.lock().unwrap();
        assert_eq!(log[0].header("x-api-version"), Some("2.0"));
        assert_eq!(log[0].json()["days"], 7);
        let chunks: Vec<_> = log
            .iter()
            .filter(|r| r.path.starts_with("/savefile.ashx"))
            .collect();
        assert_eq!(chunks.len(), 2, "un refus 406, puis le même morceau rejoué");
        assert!(
            chunks[1].path.contains("thefilename=fichier+0.bin")
                && chunks[1].path.contains("chunks=1&chunk=0")
        );
        assert_eq!(chunks[1].body, testing::bytes(0, 4));
        assert_eq!(log.last().unwrap().json()["transferkey"], "K");
    }
}
