//! API Gmail rejouée contre un faux serveur (pas de compte réel) : libellés comme dossiers (imbriqués, système), un
//! message à plusieurs libellés, premier passage, changements par l'historique (lu, nouveau message notifié,
//! suppression), historique trop ancien, actions (suivi, archiver, supprimer), erreur d'API non activée.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use envelope_core::role::FolderRole;
use serde_json::{json, Value};

use super::state::{load_state, sync_emails, sync_mailboxes, Source};
use super::Store;
use crate::error::AppError;
use crate::mail::gmail::{Client, ALL_MAIL};
use crate::mail::remote::{Flag, Msg, Place, Remote};
use crate::share::testing::{self, Reply, Request};

struct Mail {
    id: String,
    labels: Vec<String>,
    raw: String,
    date: i64,
}

#[derive(Default)]
struct Fake {
    msgs: Vec<Mail>,
    /// (numéro, enregistrement d'historique)
    history: Vec<(u64, Value)>,
    current: u64,
    /// Plus ancien état encore connu ; avant : 404.
    oldest: u64,
    raw_gets: HashMap<String, usize>,
    /// Répondre « API non activée » à tout.
    disabled: bool,
}

const LABELS: &[(&str, &str, &str)] = &[
    ("INBOX", "INBOX", "system"),
    ("SENT", "SENT", "system"),
    ("DRAFT", "DRAFT", "system"),
    ("SPAM", "SPAM", "system"),
    ("TRASH", "TRASH", "system"),
    ("UNREAD", "UNREAD", "system"),
    ("STARRED", "STARRED", "system"),
    ("CATEGORY_PERSONAL", "CATEGORY_PERSONAL", "system"),
    ("Label_1", "Projets", "user"),
    ("Label_2", "Projets/2026", "user"),
];

fn raw(subject: &str) -> String {
    format!(
        "From: Alice <alice@example.org>\r\nTo: me@gmail.com\r\nSubject: {subject}\r\nMessage-ID: <{}@example.org>\r\nDate: Mon, 4 Jan 2027 10:00:00 +0000\r\n\r\nBonjour.\r\n",
        subject.replace(' ', "-")
    )
}

impl Fake {
    fn record(&mut self, kind: &str, id: &str) {
        self.current += 1;
        let entry = json!({ "message": { "id": id } });
        self.history.push((
            self.current,
            json!({ "id": self.current.to_string(), kind: [entry] }),
        ));
    }

    fn add(&mut self, id: &str, labels: &[&str], subject: &str, date: i64) {
        self.msgs.push(Mail {
            id: id.into(),
            labels: labels.iter().map(|l| l.to_string()).collect(),
            raw: raw(subject),
            date,
        });
        self.record("messagesAdded", id);
    }

    fn relabel(&mut self, id: &str, add: &[String], remove: &[String]) {
        if let Some(m) = self.msgs.iter_mut().find(|m| m.id == id) {
            m.labels.retain(|l| !remove.contains(l));
            for l in add {
                if !m.labels.contains(l) {
                    m.labels.push(l.clone());
                }
            }
            self.record("labelsAdded", id);
        }
    }

    fn delete(&mut self, id: &str) {
        self.msgs.retain(|m| m.id != id);
        self.record("messagesDeleted", id);
    }

    fn minimal(m: &Mail) -> Value {
        json!({ "id": m.id, "labelIds": m.labels, "sizeEstimate": m.raw.len(), "internalDate": m.date.to_string() })
    }
}

fn handle(fake: &Mutex<Fake>, req: &Request, base: &str) -> Reply {
    let mut f = fake.lock().unwrap();
    if f.disabled {
        return testing::json(
            403,
            json!({ "error": { "code": 403, "errors": [{ "reason": "accessNotConfigured" }] } }),
        );
    }
    let url = url::Url::parse(&format!("{base}{}", req.path)).unwrap();
    let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let segs: Vec<String> = url
        .path_segments()
        .unwrap()
        .map(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        })
        .collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    match (req.method.as_str(), segs.as_slice()) {
        ("GET", ["profile"]) => testing::json(200, json!({ "historyId": f.current.to_string() })),
        ("GET", ["labels"]) => testing::json(
            200,
            json!({ "labels": LABELS.iter().map(|(id, name, kind)| json!({ "id": id, "name": name, "type": kind })).collect::<Vec<_>>() }),
        ),
        ("GET", ["labels", id]) => {
            let (id, name, kind) = LABELS.iter().find(|(l, ..)| l == id).unwrap();
            let total = f
                .msgs
                .iter()
                .filter(|m| m.labels.iter().any(|l| l == id))
                .count();
            testing::json(
                200,
                json!({ "id": id, "name": name, "type": kind, "messagesTotal": total }),
            )
        }
        ("GET", ["messages"]) => {
            let label = &q["labelIds"];
            let max: usize = q["maxResults"].parse().unwrap();
            let from: usize = q.get("pageToken").map_or(0, |t| t.parse().unwrap());
            let mut list: Vec<&Mail> = f.msgs.iter().filter(|m| m.labels.contains(label)).collect();
            list.sort_by_key(|m| -m.date);
            let page: Vec<Value> = list
                .iter()
                .skip(from)
                .take(max)
                .map(|m| json!({ "id": m.id }))
                .collect();
            let mut out = json!({ "messages": page });
            if from + max < list.len() {
                out["nextPageToken"] = json!((from + max).to_string());
            }
            testing::json(200, out)
        }
        ("GET", ["messages", id]) => {
            let Some(m) = f.msgs.iter().find(|m| m.id == *id) else {
                return testing::json(404, json!({ "error": { "code": 404 } }));
            };
            match q["format"].as_str() {
                "minimal" => testing::json(200, Fake::minimal(m)),
                "raw" => {
                    let v = json!({ "id": m.id, "raw": URL_SAFE_NO_PAD.encode(&m.raw) });
                    *f.raw_gets.entry(id.to_string()).or_default() += 1;
                    testing::json(200, v)
                }
                _ => {
                    let headers: Vec<Value> = m
                        .raw
                        .split("\r\n\r\n")
                        .next()
                        .unwrap()
                        .split("\r\n")
                        .filter_map(|l| l.split_once(": "))
                        .map(|(n, v)| json!({ "name": n, "value": v }))
                        .collect();
                    testing::json(
                        200,
                        json!({ "id": m.id, "payload": { "headers": headers } }),
                    )
                }
            }
        }
        ("POST", ["messages", "batchModify"]) => {
            let body = req.json();
            let list = |k: &str| -> Vec<String> {
                body[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            };
            let (add, remove) = (list("addLabelIds"), list("removeLabelIds"));
            for id in list("ids") {
                f.relabel(&id, &add, &remove);
            }
            testing::empty(204)
        }
        ("POST", ["messages", "batchDelete"]) => {
            for id in req.json()["ids"].as_array().unwrap() {
                f.delete(id.as_str().unwrap());
            }
            testing::empty(204)
        }
        ("GET", ["history"]) => {
            let since: u64 = q["startHistoryId"].parse().unwrap();
            if since < f.oldest {
                return testing::json(404, json!({ "error": { "code": 404 } }));
            }
            let records: Vec<Value> = f
                .history
                .iter()
                .filter(|(n, _)| *n > since)
                .map(|(_, r)| r.clone())
                .collect();
            testing::json(
                200,
                json!({ "history": records, "historyId": f.current.to_string() }),
            )
        }
        ("POST", ["drafts"]) => {
            let id = format!("d{}", f.msgs.len() + 1);
            let raw = req.json()["message"]["raw"].as_str().unwrap().to_string();
            let raw = String::from_utf8(URL_SAFE_NO_PAD.decode(raw).unwrap()).unwrap();
            f.msgs.push(Mail {
                id: id.clone(),
                labels: vec!["DRAFT".into()],
                raw,
                date: 0,
            });
            testing::json(200, json!({ "id": "r1", "message": { "id": id } }))
        }
        _ => testing::json(
            400,
            json!({ "error": { "code": 400, "message": req.path } }),
        ),
    }
}

async fn setup(fake: Fake) -> (Store, Client, Arc<Mutex<Fake>>, testing::Server) {
    let fake = Arc::new(Mutex::new(fake));
    let shared = fake.clone();
    let server = testing::serve(move |req, base| handle(&shared, req, base)).await;
    let pool = crate::db::init_memory().await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id,email,username,imap_host,smtp_host,provider,auth_kind,protocol) \
         VALUES ('a','me@gmail.com','me@gmail.com','imap.gmail.com','smtp.gmail.com','gmail','oauth2','gmail')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let dir = std::env::temp_dir().join(format!("envelope-gmail-{}", uuid::Uuid::new_v4()));
    let store = Store {
        pool,
        attachments_dir: dir.join("att"),
        raw_dir: dir.join("raw"),
        account_id: "a".into(),
    };
    let client = Client::with(&server.base, "jeton").unwrap();
    (store, client, fake, server)
}

async fn resync(client: &Client, store: &Store) -> Vec<super::FreshMail> {
    let folders = sync_mailboxes(store, client.boxes().await.unwrap())
        .await
        .unwrap();
    let mut fresh = Vec::new();
    sync_emails(client, store, &folders, &mut HashSet::new(), &mut fresh)
        .await
        .unwrap();
    fresh
}

/// (chemin du dossier, lu, suivi) des lignes d'un message, triées.
async fn rows(store: &Store, id: &str) -> Vec<(String, bool, bool)> {
    sqlx::query_as(
        "SELECT f.path, m.is_read, m.is_starred FROM messages m JOIN folders f ON f.id = m.folder_id \
         WHERE m.remote_id = ? ORDER BY f.path",
    )
    .bind(id)
    .fetch_all(&store.pool)
    .await
    .unwrap()
}

fn place(label: &str) -> Place {
    Place {
        path: label.into(),
        remote_id: Some(label.into()),
    }
}

fn msg(id: &str) -> Msg {
    Msg {
        uid: 1,
        remote_id: Some(id.into()),
    }
}

#[tokio::test]
async fn libelles_historique_et_actions() {
    let mut fake = Fake::default();
    fake.add(
        "m1",
        &["INBOX", "UNREAD", "Label_1", "CATEGORY_PERSONAL"],
        "Un",
        3_000,
    );
    fake.add("m2", &["SENT"], "Deux", 2_000);
    let (store, client, fake, server) = setup(fake).await;

    // Dossiers : libellés du système qui en tiennent lieu, de l'utilisateur (imbriqués), et « Tous les messages ».
    let folders: Vec<(String, String, Option<FolderRole>)> = {
        sync_mailboxes(&store, client.boxes().await.unwrap())
            .await
            .unwrap();
        sqlx::query_as("SELECT path, name, role FROM folders WHERE account_id = 'a' ORDER BY path")
            .fetch_all(&store.pool)
            .await
            .unwrap()
    };
    let paths: Vec<&str> = folders.iter().map(|(p, ..)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "ALL_MAIL",
            "DRAFT",
            "INBOX",
            "Projets",
            "Projets/2026",
            "SENT",
            "SPAM",
            "TRASH"
        ]
    );
    assert!(folders.contains(&("Projets/2026".into(), "2026".into(), None)));
    assert!(folders.contains(&(ALL_MAIL.into(), "All Mail".into(), Some(FolderRole::All))));
    assert!(folders.contains(&("SPAM".into(), "Spam".into(), Some(FolderRole::Junk))));

    // Premier passage : un message à deux libellés a deux lignes, son brut n'est téléchargé qu'une fois.
    assert!(
        resync(&client, &store).await.is_empty(),
        "historique : rien à notifier"
    );
    assert_eq!(
        rows(&store, "m1").await,
        [
            ("INBOX".into(), false, false),
            ("Projets".into(), false, false)
        ]
    );
    assert_eq!(rows(&store, "m2").await, [("SENT".into(), true, false)]);
    assert_eq!(fake.lock().unwrap().raw_gets["m1"], 1);
    let state = load_state(&store.pool, "a").await.unwrap().unwrap();

    // Changements : lu ailleurs, nouveau message, suppression.
    {
        let mut f = fake.lock().unwrap();
        f.relabel("m1", &[], &["UNREAD".into()]);
        f.add("m3", &["INBOX", "UNREAD"], "Trois", 4_000);
        f.delete("m2");
    }
    let fresh = resync(&client, &store).await;
    assert_eq!(
        fresh.iter().map(|f| f.subject.as_str()).collect::<Vec<_>>(),
        ["Trois"]
    );
    assert_eq!(
        rows(&store, "m1").await,
        [
            ("INBOX".into(), true, false),
            ("Projets".into(), true, false)
        ]
    );
    assert!(rows(&store, "m2").await.is_empty());
    assert_ne!(load_state(&store.pool, "a").await.unwrap().unwrap(), state);

    // Historique oublié par Gmail : tout est relu, sans retélécharger ce qui est déjà rangé.
    {
        let mut f = fake.lock().unwrap();
        f.oldest = f.current + 10;
        f.current += 10;
    }
    resync(&client, &store).await;
    assert_eq!(rows(&store, "m3").await, [("INBOX".into(), false, false)]);
    assert_eq!(fake.lock().unwrap().raw_gets["m1"], 1, "brut déjà rangé");

    // Actions : suivi, archiver (retirer « Boîte de réception »), supprimer d'un libellé (il reste ailleurs), vider.
    let mut remote = Remote::Gmail(Client::with(&server.base, "jeton").unwrap());
    remote
        .set_flag(&place("INBOX"), &[msg("m3")], Flag::Flagged, true)
        .await
        .unwrap();
    let archive = remote
        .role_folder(FolderRole::Archive, "Archive")
        .await
        .unwrap();
    assert_eq!(archive.remote_id.as_deref(), Some(ALL_MAIL));
    remote
        .move_to(&place("INBOX"), &[msg("m3")], &archive)
        .await
        .unwrap();
    remote
        .destroy(&place("Label_1"), &[msg("m1")])
        .await
        .unwrap();
    {
        let f = fake.lock().unwrap();
        let labels = |id: &str| f.msgs.iter().find(|m| m.id == id).unwrap().labels.clone();
        assert_eq!(labels("m3"), ["UNREAD", "STARRED"]);
        assert_eq!(labels("m1"), ["INBOX", "CATEGORY_PERSONAL"]);
    }
    resync(&client, &store).await;
    assert!(
        rows(&store, "m3").await.is_empty(),
        "archivé : hors des dossiers synchronisés"
    );
    assert_eq!(rows(&store, "m1").await, [("INBOX".into(), true, false)]);

    // Corbeille : supprimer y est définitif.
    remote
        .move_to(&place("INBOX"), &[msg("m1")], &place("TRASH"))
        .await
        .unwrap();
    remote.empty(&place("TRASH")).await.unwrap();
    assert!(fake.lock().unwrap().msgs.iter().all(|m| m.id != "m1"));

    // Brouillon déposé, puis retiré.
    let drafts = remote
        .role_folder(FolderRole::Drafts, "Drafts")
        .await
        .unwrap();
    let (draft, validity) = remote
        .append_draft(&drafts, b"Subject: Brouillon\r\n\r\ncorps")
        .await
        .unwrap();
    assert!(validity.is_none());
    let by_path = std::collections::BTreeMap::from([(drafts.path.clone(), vec![draft.clone()])]);
    remote.destroy_drafts(&by_path).await.unwrap();
    assert!(fake
        .lock()
        .unwrap()
        .msgs
        .iter()
        .all(|m| Some(&m.id) != draft.remote_id.as_ref()));

    // En-tête seul (message volumineux) : reconstitué des champs, lisible.
    let header = crate::mail::sync::state::Fetch::header(&client, "m3")
        .await
        .unwrap();
    let parsed = crate::mail::ingest::parse_with(&header, None, false).unwrap();
    assert_eq!(parsed.subject, "Trois");
    let _ = std::fs::remove_dir_all(store.raw_dir.parent().unwrap());
}

#[tokio::test]
async fn api_non_activee_dite_clairement() {
    let (_store, client, fake, _server) = setup(Fake::default()).await;
    fake.lock().unwrap().disabled = true;
    match client.check().await {
        Err(AppError::Auth(m)) => assert_eq!(m.code, "gmail.api_disabled"),
        other => panic!("{other:?}"),
    }
}
