//! Microsoft Graph rejoué contre un faux serveur (pas de compte réel) : dossiers imbriqués et connus par un nom,
//! premier passage puis parcours des changements par pages jusqu'au `deltaLink`, changements (lu, déplacé sans
//! retéléchargement grâce aux identifiants immuables, nouveau message notifié, supprimé), actions, refus d'accès.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use envelope_core::role::FolderRole;
use serde_json::{json, Value};

use super::graph::{advance, sync_messages};
use super::state::sync_mailboxes;
use super::Store;
use crate::error::AppError;
use crate::mail::graph::Client;
use crate::mail::remote::{Flag, Msg, Place, Remote};
use crate::share::testing::{self, Reply, Request};

struct Mail {
    id: String,
    folder: String,
    read: bool,
    flagged: bool,
    date: i64,
    raw: String,
}

#[derive(Default)]
struct Fake {
    msgs: Vec<Mail>,
    /// Journal des changements : (numéro, dossier, message, sorti du dossier).
    log: Vec<(u64, String, String, bool)>,
    seq: u64,
    downloads: HashMap<String, usize>,
    created_folders: Vec<String>,
    denied: bool,
}

/// (identifiant, nom, parent, nom connu)
const FOLDERS: &[(&str, &str, &str, Option<&str>)] = &[
    ("I", "Inbox", "R", Some("inbox")),
    ("S", "Sent Items", "R", Some("sentitems")),
    ("D", "Deleted Items", "R", Some("deleteditems")),
    ("J", "Junk Email", "R", Some("junkemail")),
    ("Dr", "Drafts", "R", Some("drafts")),
    ("P", "Projets", "R", None),
    ("P2", "2026", "P", None),
];
/// Éléments par page du parcours (petit : plusieurs pages).
const PAGE: usize = 2;

impl Fake {
    fn touch(&mut self, folder: &str, id: &str, removed: bool) {
        self.seq += 1;
        self.log.push((self.seq, folder.into(), id.into(), removed));
    }

    fn add(&mut self, id: &str, folder: &str, read: bool, date: i64) {
        self.msgs.push(Mail {
            id: id.into(),
            folder: folder.into(),
            read,
            flagged: false,
            date,
            raw: format!(
                "From: bob@example.org\r\nTo: me@outlook.com\r\nSubject: Sujet {id}\r\nMessage-ID: <{id}@example.org>\r\nDate: Mon, 4 Jan 2027 10:00:00 +0000\r\n\r\nCorps.\r\n"
            ),
        });
        self.touch(folder, id, false);
    }

    fn item(m: &Mail) -> Value {
        json!({
            "id": m.id, "parentFolderId": m.folder, "isRead": m.read,
            "flag": { "flagStatus": if m.flagged { "flagged" } else { "notFlagged" } },
            "receivedDateTime": chrono::DateTime::from_timestamp(m.date, 0).unwrap().to_rfc3339(),
        })
    }

    fn folder_json(&self, (id, name, parent, _): &(&str, &str, &str, Option<&str>)) -> Value {
        let children = FOLDERS.iter().filter(|f| f.2 == *id).count();
        let total = self.msgs.iter().filter(|m| m.folder == *id).count();
        json!({ "id": id, "displayName": name, "parentFolderId": parent, "childFolderCount": children, "totalItemCount": total })
    }
}

fn handle(fake: &Mutex<Fake>, req: &Request, base: &str) -> Reply {
    let mut f = fake.lock().unwrap();
    if f.denied {
        return testing::json(403, json!({ "error": { "code": "ErrorAccessDenied" } }));
    }
    assert_eq!(
        req.header("Prefer").map(|p| p.contains("ImmutableId")),
        Some(true)
    );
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
        ("GET", ["mailFolders"]) => {
            let top: Vec<Value> = FOLDERS
                .iter()
                .filter(|x| x.2 == "R")
                .map(|x| f.folder_json(x))
                .collect();
            testing::json(200, json!({ "value": top }))
        }
        ("GET", ["mailFolders", parent, "childFolders"]) => {
            let kids: Vec<Value> = FOLDERS
                .iter()
                .filter(|x| x.2 == *parent)
                .map(|x| f.folder_json(x))
                .collect();
            testing::json(200, json!({ "value": kids }))
        }
        ("GET", ["mailFolders", "archive"]) => testing::json(404, json!({ "error": {} })),
        ("GET", ["mailFolders", name]) => {
            match FOLDERS.iter().find(|x| x.3 == Some(*name) || x.0 == *name) {
                Some(x) => testing::json(200, f.folder_json(x)),
                None => testing::json(404, json!({ "error": {} })),
            }
        }
        ("POST", ["mailFolders"]) => {
            let name = req.json()["displayName"].as_str().unwrap().to_string();
            f.created_folders.push(name);
            testing::json(201, json!({ "id": "New" }))
        }
        ("GET", ["mailFolders", folder, "messages"]) => {
            let top: usize = q["$top"].parse().unwrap();
            let mut list: Vec<&Mail> = f.msgs.iter().filter(|m| m.folder == *folder).collect();
            list.sort_by_key(|m| -m.date);
            let items: Vec<Value> = list.iter().take(top).map(|m| Fake::item(m)).collect();
            testing::json(200, json!({ "value": items }))
        }
        ("GET", ["mailFolders", folder, "messages", "delta"]) => {
            let link =
                |k: &str, v: String| format!("{base}/mailFolders/{folder}/messages/delta?{k}={v}");
            if let Some(token) = q.get("$deltatoken") {
                // Changements depuis le numéro donné.
                let since: u64 = token.parse().unwrap();
                let mut seen = HashSet::new();
                let items: Vec<Value> = f
                    .log
                    .iter()
                    .rev()
                    .filter(|(n, fo, ..)| *n > since && fo == folder)
                    .filter(|(_, _, id, _)| seen.insert(id.clone()))
                    .map(|(_, _, id, removed)| {
                        match f.msgs.iter().find(|m| &m.id == id && m.folder == *folder) {
                            Some(m) if !removed => Fake::item(m),
                            _ => json!({ "id": id, "@removed": { "reason": "deleted" } }),
                        }
                    })
                    .collect();
                return testing::json(
                    200,
                    json!({ "value": items, "@odata.deltaLink": link("$deltatoken", f.seq.to_string()) }),
                );
            }
            // Parcours complet, par pages.
            let from: usize = q.get("$skiptoken").map_or(0, |t| t.parse().unwrap());
            let list: Vec<&Mail> = f.msgs.iter().filter(|m| m.folder == *folder).collect();
            let items: Vec<Value> = list
                .iter()
                .skip(from)
                .take(PAGE)
                .map(|m| Fake::item(m))
                .collect();
            let mut out = json!({ "value": items });
            if from + PAGE < list.len() {
                out["@odata.nextLink"] = json!(link("$skiptoken", (from + PAGE).to_string()));
            } else {
                out["@odata.deltaLink"] = json!(link("$deltatoken", f.seq.to_string()));
            }
            testing::json(200, out)
        }
        ("GET", ["messages", id, "$value"]) => {
            let Some(raw) = f.msgs.iter().find(|m| m.id == *id).map(|m| m.raw.clone()) else {
                return testing::json(404, json!({ "error": {} }));
            };
            *f.downloads.entry(id.to_string()).or_default() += 1;
            Reply {
                status: 200,
                headers: vec![],
                body: raw,
            }
        }
        ("GET", ["messages", id]) => {
            let m = f.msgs.iter().find(|m| m.id == *id).unwrap();
            let headers: Vec<Value> = m
                .raw
                .split("\r\n\r\n")
                .next()
                .unwrap()
                .split("\r\n")
                .filter_map(|l| l.split_once(": "))
                .map(|(n, v)| json!({ "name": n, "value": v }))
                .collect();
            testing::json(200, json!({ "internetMessageHeaders": headers }))
        }
        ("PATCH", ["messages", id]) => {
            let body = req.json();
            let Some(m) = f.msgs.iter_mut().find(|m| m.id == *id) else {
                return testing::json(404, json!({ "error": {} }));
            };
            if let Some(read) = body["isRead"].as_bool() {
                m.read = read;
            }
            if let Some(status) = body["flag"]["flagStatus"].as_str() {
                m.flagged = status == "flagged";
            }
            let folder = m.folder.clone();
            f.touch(&folder, id, false);
            testing::json(200, json!({ "id": id }))
        }
        ("POST", ["messages", id, "move"]) => {
            let to = req.json()["destinationId"].as_str().unwrap().to_string();
            let m = f.msgs.iter_mut().find(|m| m.id == *id).unwrap();
            let from = std::mem::replace(&mut m.folder, to.clone());
            f.touch(&from, id, true);
            f.touch(&to, id, false);
            testing::json(201, json!({ "id": id }))
        }
        ("POST", ["messages", id, "permanentDelete"]) => {
            let Some(pos) = f.msgs.iter().position(|m| m.id == *id) else {
                return testing::json(404, json!({ "error": {} }));
            };
            let m = f.msgs.remove(pos);
            f.touch(&m.folder, id, true);
            testing::empty(204)
        }
        _ => testing::json(400, json!({ "error": { "message": req.path } })),
    }
}

async fn setup(fake: Fake) -> (Store, Client, Arc<Mutex<Fake>>, testing::Server) {
    let fake = Arc::new(Mutex::new(fake));
    let shared = fake.clone();
    let server = testing::serve(move |req, base| handle(&shared, req, base)).await;
    let pool = crate::db::init_memory().await.unwrap();
    sqlx::query(
        "INSERT INTO accounts (id,email,username,imap_host,smtp_host,provider,auth_kind,protocol) \
         VALUES ('a','me@outlook.com','me@outlook.com','outlook.office365.com','smtp.office365.com','outlook','oauth2','graph')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let dir = std::env::temp_dir().join(format!("envelope-graph-{}", uuid::Uuid::new_v4()));
    let store = Store {
        pool,
        attachments_dir: dir.join("att"),
        raw_dir: dir.join("raw"),
        account_id: "a".into(),
    };
    let client = Client::with(&server.base, "jeton").unwrap();
    (store, client, fake, server)
}

async fn pass(client: &Client, store: &Store) -> Vec<super::FreshMail> {
    let folders = sync_mailboxes(store, client.boxes().await.unwrap())
        .await
        .unwrap();
    let mut fresh = Vec::new();
    let mut touched = HashSet::new();
    sync_messages(client, store, &folders, &mut touched, &mut fresh)
        .await
        .unwrap();
    advance(client, store, &folders, &mut touched, || false)
        .await
        .unwrap();
    fresh
}

/// (chemin du dossier, lu, suivi) des lignes d'un message.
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

fn msg(id: &str) -> Msg {
    Msg {
        uid: 1,
        remote_id: Some(id.into()),
    }
}

fn place(path: &str, id: &str) -> Place {
    Place {
        path: path.into(),
        remote_id: Some(id.into()),
    }
}

#[tokio::test]
async fn dossiers_changements_et_actions() {
    let mut fake = Fake::default();
    fake.add("m0", "I", true, 100);
    fake.add("m1", "I", false, 300);
    fake.add("m2", "I", true, 200);
    fake.add("m3", "P2", true, 150);
    let (store, client, fake, server) = setup(fake).await;

    // Dossiers : imbriqués (chemin « Projets/2026 »), rôles d'après les noms connus (pas d'archive ici).
    let folders: Vec<(String, Option<FolderRole>)> = {
        sync_mailboxes(&store, client.boxes().await.unwrap())
            .await
            .unwrap();
        sqlx::query_as("SELECT path, role FROM folders WHERE account_id = 'a' ORDER BY path")
            .fetch_all(&store.pool)
            .await
            .unwrap()
    };
    assert_eq!(
        folders,
        [
            ("Deleted Items".into(), Some(FolderRole::Trash)),
            ("Drafts".into(), Some(FolderRole::Drafts)),
            ("Inbox".into(), Some(FolderRole::Inbox)),
            ("Junk Email".into(), Some(FolderRole::Junk)),
            ("Projets".into(), None),
            ("Projets/2026".into(), None),
            ("Sent Items".into(), Some(FolderRole::Sent)),
        ]
    );

    // Premier passage puis parcours complet (plusieurs pages) : rien de notifié, chaque message téléchargé une fois.
    assert!(pass(&client, &store).await.is_empty());
    assert_eq!(rows(&store, "m1").await, [("Inbox".into(), false, false)]);
    assert_eq!(
        rows(&store, "m3").await,
        [("Projets/2026".into(), true, false)]
    );
    // Parcours finis : chaque dossier n'a plus que son lien de changements.
    let unfinished: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM folders WHERE account_id = 'a' AND (backfill_token IS NOT NULL OR delta_link IS NULL)",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(unfinished, 0);
    assert!(fake.lock().unwrap().downloads.values().all(|n| *n == 1));

    // Changements : lu ailleurs, déplacé, nouveau, supprimé.
    let mut remote = Remote::Graph(Client::with(&server.base, "jeton").unwrap());
    remote
        .set_flag(&place("Inbox", "I"), &[msg("m1")], Flag::Seen, true)
        .await
        .unwrap();
    remote
        .move_to(&place("Inbox", "I"), &[msg("m2")], &place("Projets", "P"))
        .await
        .unwrap();
    fake.lock().unwrap().add("m4", "I", false, 400);
    remote
        .destroy(&place("Projets/2026", "P2"), &[msg("m3")])
        .await
        .unwrap();
    let fresh = pass(&client, &store).await;
    assert_eq!(
        fresh.iter().map(|f| f.subject.as_str()).collect::<Vec<_>>(),
        ["Sujet m4"]
    );
    assert_eq!(rows(&store, "m1").await, [("Inbox".into(), true, false)]);
    assert_eq!(rows(&store, "m2").await, [("Projets".into(), true, false)]);
    assert!(rows(&store, "m3").await.is_empty());
    assert_eq!(
        fake.lock().unwrap().downloads["m2"],
        1,
        "déplacé : même identifiant, pas retéléchargé"
    );

    // Suivi, puis archive absente : créée.
    remote
        .set_flag(&place("Inbox", "I"), &[msg("m4")], Flag::Flagged, true)
        .await
        .unwrap();
    pass(&client, &store).await;
    assert_eq!(rows(&store, "m4").await, [("Inbox".into(), false, true)]);
    let archive = remote
        .role_folder(FolderRole::Archive, "Archive")
        .await
        .unwrap();
    assert_eq!(archive.remote_id.as_deref(), Some("New"));
    assert_eq!(fake.lock().unwrap().created_folders, ["Archive"]);
    let sent = remote.role_folder(FolderRole::Sent, "Sent").await.unwrap();
    assert_eq!(sent, place("Sent Items", "S"));

    // En-tête seul (message volumineux) : reconstitué des champs, lisible.
    let header = crate::mail::sync::state::Fetch::header(&client, "m4")
        .await
        .unwrap();
    let parsed = crate::mail::ingest::parse_with(&header, None, false).unwrap();
    assert_eq!(parsed.subject, "Sujet m4");
    let _ = std::fs::remove_dir_all(store.raw_dir.parent().unwrap());
}

#[tokio::test]
async fn acces_refuse_dit_les_autorisations() {
    let (_store, client, fake, _server) = setup(Fake::default()).await;
    fake.lock().unwrap().denied = true;
    match client.check().await {
        Err(AppError::Auth(m)) => assert_eq!(m.code, "graph.mail_denied"),
        other => panic!("{other:?}"),
    }
}
