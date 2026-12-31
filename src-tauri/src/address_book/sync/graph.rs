//! Microsoft Graph (contacts d'Outlook.com et de Microsoft 365) : le dossier « Contacts » et les autres dossiers de
//! contacts deviennent des carnets ; lecture par requêtes delta (`…/contacts/delta`, lien delta gardé comme jeton),
//! écriture par POST / PATCH conditionnel (`If-Match`) / DELETE. Graph n'a pas de vCard : la fiche est reconstruite
//! depuis ses champs (ce que Graph ne connaît pas n'y est pas gardé, voir `to_graph`).

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::header::IF_MATCH;
use reqwest::{Method, StatusCode};
use serde_json::{json, Map, Value};
use sqlx::SqlitePool;

use super::super::vcard::{self, ContactFields, Label, Labeled, PostalAddress};
use super::{LocalBook, RemoteBook};
use crate::dav::Auth;
use crate::error::{AppError, Result};
use crate::sync_accounts::SyncAccount;

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
/// Carnet du dossier « Contacts » par défaut (absent de `contactFolders`).
const DEFAULT_FOLDER: &str = "default";
/// Année qu'Outlook met à un anniversaire sans année.
const NO_YEAR: &str = "1604";
/// Pages de réponses suivies au plus pour un carnet (100 000 fiches environ).
const MAX_PAGES: usize = 1000;

fn failed(status: StatusCode) -> AppError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => AppError::Auth(msg!(
            "graph.refused",
            "Microsoft refused access to the contacts"
        )),
        s => AppError::Invalid(msg!(
            "graph.http",
            "Microsoft Graph answered {status}",
            status = s
        )),
    }
}

/// Appels à Graph : adresse de base (celle de Microsoft, ou d'un serveur d'essai) et jeton.
struct Api {
    base: String,
    token: String,
}

impl Api {
    /// Adresse vérifiée : sous la base de l'API (les liens `nextLink` / `deltaLink` viennent du serveur).
    fn url(&self, path_or_link: &str) -> Result<String> {
        let url = if path_or_link.starts_with("http") {
            path_or_link.to_string()
        } else {
            format!("{}{path_or_link}", self.base)
        };
        if !url.starts_with(&self.base) || crate::tls::secure_url(&url).is_none() {
            return Err(crate::dav::insecure(&url));
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        etag: Option<&str>,
    ) -> Result<(StatusCode, Value)> {
        // Même client que JMAP (certificats vérifiés par le système, délais) ; jeton marqué sensible.
        let mut req = crate::mail::jmap::http_client()?
            .request(method, self.url(path)?)
            .bearer_auth(&self.token);
        if let Some(e) = etag {
            req = req.header(IF_MATCH, e);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let mut resp = req.send().await.map_err(crate::dav::net_error)?;
        let status = resp.status();
        let body = crate::dav::read_body(&mut resp)
            .await
            .map_err(crate::dav::failed)?;
        Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
    }

    async fn get(&self, path: &str) -> Result<Value> {
        match self.send(Method::GET, path, None, None).await? {
            (s, v) if s.is_success() => Ok(v),
            (s, _) => Err(failed(s)),
        }
    }
}

fn folder_path(remote: &str) -> String {
    if remote == DEFAULT_FOLDER {
        "/me/contacts".into()
    } else {
        format!("/me/contactFolders/{}/contacts", segment(remote))
    }
}

/// Identifiant Graph (venu du serveur) dans un chemin.
fn segment(id: &str) -> String {
    utf8_percent_encode(id, NON_ALPHANUMERIC).to_string()
}

pub async fn sync(db: &SqlitePool, a: &SyncAccount, auth: &Auth) -> Result<()> {
    let Auth::Bearer(token) = auth else {
        return Err(AppError::Invalid(msg!(
            "sync.kind",
            "unsupported account kind"
        )));
    };
    let api = Api {
        base: a.url.clone().unwrap_or_else(|| GRAPH.to_string()),
        token: token.clone(),
    };
    let folders = api.get("/me/contactFolders?$top=100").await?;
    let mut remote = vec![RemoteBook {
        remote: DEFAULT_FOLDER.into(),
        name: None,
        read_only: false,
    }];
    remote.extend(
        folders["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| {
                Some(RemoteBook {
                    remote: f["id"].as_str()?.to_string(),
                    name: f["displayName"].as_str().map(str::to_string),
                    read_only: false,
                })
            }),
    );
    let books = super::reconcile_books(db, &a.id, &remote).await?;
    for book in &books {
        push(db, &api, book).await?;
        pull(db, &api, book).await?;
    }
    Ok(())
}

async fn push(db: &SqlitePool, api: &Api, book: &LocalBook) -> Result<()> {
    for (id, _) in super::tombstones(db, book.id).await? {
        let (s, _) = api
            .send(
                Method::DELETE,
                &format!("/me/contacts/{}", segment(&id)),
                None,
                None,
            )
            .await?;
        if !(s.is_success() || s == StatusCode::NOT_FOUND) {
            return Err(failed(s));
        }
        super::forget_tombstone(db, book.id, &id).await?;
    }
    for d in super::dirty(db, book.id).await? {
        let Some(card) = vcard::parse_all(&d.vcard, 1).pop() else {
            continue;
        };
        let fields = vcard::read(&card);
        if fields.group {
            // Graph n'a pas de groupes de contacts : le groupe reste sur cet appareil.
            super::conflict(db, d.id).await?;
            continue;
        }
        let body = Value::Object(to_graph(&fields));
        let (status, resp) = match &d.href {
            None => {
                api.send(Method::POST, &folder_path(&book.remote), Some(&body), None)
                    .await?
            }
            Some(id) => {
                api.send(
                    Method::PATCH,
                    &format!("/me/contacts/{}", segment(id)),
                    Some(&body),
                    d.etag.as_deref(),
                )
                .await?
            }
        };
        match status {
            s if s.is_success() => {
                let id = resp["id"].as_str().map(str::to_string).or(d.href.clone());
                if let Some(id) = id {
                    super::pushed(db, &d, &id, resp["@odata.etag"].as_str()).await?;
                }
            }
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                super::conflict(db, d.id).await?
            }
            StatusCode::NOT_FOUND => {
                if let Some(id) = &d.href {
                    super::drop_remote(db, book.id, std::slice::from_ref(id)).await?;
                }
            }
            s => return Err(failed(s)),
        }
    }
    Ok(())
}

async fn pull(db: &SqlitePool, api: &Api, book: &LocalBook) -> Result<()> {
    let mut token = book.sync_token.clone();
    'read: loop {
        let full = token.is_none();
        let mut link = token
            .take()
            .unwrap_or_else(|| format!("{}/delta", folder_path(&book.remote)));
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..MAX_PAGES {
            let (status, page) = api.send(Method::GET, &link, None, None).await?;
            if !full && (status == StatusCode::GONE || status == StatusCode::BAD_REQUEST) {
                // Lien delta expiré : relecture complète.
                super::set_token(db, book.id, None).await?;
                continue 'read;
            }
            if !status.is_success() {
                return Err(failed(status));
            }
            let mut removed = Vec::new();
            let mut tx = db.begin().await?;
            for item in page["value"].as_array().into_iter().flatten() {
                let Some(id) = item["id"].as_str() else {
                    continue;
                };
                if item.get("@removed").is_some() {
                    removed.push(id.to_string());
                    continue;
                }
                seen.push(id.to_string());
                let mut card = vcard::new_card(id, false);
                vcard::apply(&mut card, &from_graph(item), crate::clock::now());
                let etag = item["@odata.etag"].as_str();
                super::store_remote(&mut *tx, book.id, id, etag, &card.to_string()).await?;
            }
            super::drop_remote(&mut *tx, book.id, &removed).await?;
            tx.commit().await?;
            if let Some(next) = page["@odata.nextLink"].as_str() {
                link = next.to_string();
                continue;
            }
            if full {
                // Relecture complète : ce que le serveur n'a plus disparaît d'ici.
                let present: Vec<&str> = seen.iter().map(String::as_str).collect();
                super::drop_missing(db, book.id, &present).await?;
            }
            return super::set_token(db, book.id, page["@odata.deltaLink"].as_str()).await;
        }
        return Err(AppError::Invalid(msg!(
            "graph.too_many_pages",
            "too many contacts to read at once"
        )));
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_string()
}

fn phones(list: &Value, label: Label) -> Vec<Labeled> {
    list.as_array()
        .into_iter()
        .flatten()
        .map(s)
        .filter(|p| !p.is_empty())
        .map(|value| Labeled {
            value,
            label,
            pref: false,
        })
        .collect()
}

fn address(v: &Value, label: Label) -> Option<PostalAddress> {
    let a = PostalAddress {
        street: s(&v["street"]),
        locality: s(&v["city"]),
        region: s(&v["state"]),
        postcode: s(&v["postalCode"]),
        country: s(&v["countryOrRegion"]),
        label,
        pref: false,
    };
    (!a.street.is_empty()
        || !a.locality.is_empty()
        || !a.postcode.is_empty()
        || !a.country.is_empty())
    .then_some(a)
}

/// Champs d'une fiche d'après un contact Graph.
pub fn from_graph(c: &Value) -> ContactFields {
    let mut phones_all = phones(&c["businessPhones"], Label::Work);
    phones_all.extend(phones(&c["homePhones"], Label::Home));
    let mobile = s(&c["mobilePhone"]);
    if !mobile.is_empty() {
        phones_all.push(Labeled {
            value: mobile,
            label: Label::Mobile,
            pref: false,
        });
    }
    let birthday = c["birthday"].as_str().and_then(|b| {
        let date = b.get(..10)?;
        Some(match date.strip_prefix(NO_YEAR) {
            Some(rest) => format!("-{rest}"),
            None => date.to_string(),
        })
    });
    let home_page = s(&c["businessHomePage"]);
    ContactFields {
        group: false,
        full_name: s(&c["displayName"]),
        prefix: s(&c["title"]),
        given: s(&c["givenName"]),
        middle: s(&c["middleName"]),
        family: s(&c["surname"]),
        suffix: s(&c["generation"]),
        nickname: s(&c["nickName"]),
        org: s(&c["companyName"]),
        department: s(&c["department"]),
        title: s(&c["jobTitle"]),
        emails: c["emailAddresses"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| s(&e["address"]))
            .filter(|a| !a.is_empty())
            .map(|value| Labeled {
                value,
                label: Label::Other,
                pref: false,
            })
            .collect(),
        phones: phones_all,
        addresses: [
            ("homeAddress", Label::Home),
            ("businessAddress", Label::Work),
            ("otherAddress", Label::Other),
        ]
        .into_iter()
        .filter_map(|(k, l)| address(&c[k], l))
        .collect(),
        urls: (!home_page.is_empty())
            .then_some(Labeled {
                value: home_page,
                label: Label::Work,
                pref: false,
            })
            .into_iter()
            .collect(),
        birthday,
        note: s(&c["personalNotes"]),
    }
}

/// Contact Graph d'après les champs d'une fiche. Graph limite : 3 adresses électroniques, 2 téléphones
/// professionnels, 2 personnels, 1 mobile, une adresse postale par type, un site ; le reste n'y est pas envoyé.
pub fn to_graph(f: &ContactFields) -> Map<String, Value> {
    let by_label = |label: Label| -> Vec<&str> {
        f.phones
            .iter()
            .filter(|p| p.label == label)
            .map(|p| p.value.as_str())
            .collect()
    };
    let mut home = by_label(Label::Home);
    home.extend(by_label(Label::Other));
    let postal = |label: Label| -> Value {
        f.addresses
            .iter()
            .find(|a| a.label == label)
            .map_or(json!({}), |a| {
                json!({ "street": a.street, "city": a.locality, "state": a.region,
                        "postalCode": a.postcode, "countryOrRegion": a.country })
            })
    };
    let birthday = f.birthday.as_deref().map(|b| match b.strip_prefix("--") {
        Some(md) => format!("{NO_YEAR}-{md}T11:59:00Z"),
        None => format!("{b}T11:59:00Z"),
    });
    let mut out = Map::new();
    for (k, v) in [
        ("displayName", f.full_name.as_str()),
        ("title", &f.prefix),
        ("givenName", &f.given),
        ("middleName", &f.middle),
        ("surname", &f.family),
        ("generation", &f.suffix),
        ("nickName", &f.nickname),
        ("companyName", &f.org),
        ("department", &f.department),
        ("jobTitle", &f.title),
        ("personalNotes", &f.note),
    ] {
        out.insert(k.into(), json!(v));
    }
    out.insert(
        "emailAddresses".into(),
        json!(f
            .emails
            .iter()
            .take(3)
            .map(|e| json!({ "address": e.value }))
            .collect::<Vec<_>>()),
    );
    out.insert(
        "businessPhones".into(),
        json!(by_label(Label::Work)
            .into_iter()
            .take(2)
            .collect::<Vec<_>>()),
    );
    out.insert(
        "homePhones".into(),
        json!(home.into_iter().take(2).collect::<Vec<_>>()),
    );
    out.insert(
        "mobilePhone".into(),
        json!(by_label(Label::Mobile).first().copied()),
    );
    out.insert("homeAddress".into(), postal(Label::Home));
    out.insert("businessAddress".into(), postal(Label::Work));
    out.insert("otherAddress".into(), postal(Label::Other));
    out.insert(
        "businessHomePage".into(),
        json!(f.urls.first().map(|u| u.value.as_str())),
    );
    out.insert("birthday".into(), json!(birthday));
    out
}
