//! Synchro CardDAV contre un faux serveur en mémoire (le serveur d'essai de `share::testing`) : découverte, envoi
//! et lecture dans les deux sens, conflit, jeton périmé, serveur sans `sync-collection`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sqlx::SqlitePool;

use super::super::vcard::{Label, Labeled};
use super::super::{ContactDraft, ContactFields};
use crate::dav::Auth;
use crate::share::testing::{self, empty, Reply, Request};
use crate::sync_accounts::{self, Kind, SyncAccount};

const BOOK: &str = "/ab/main/";

#[derive(Default)]
struct Fake {
    /// Adresse → (étiquette, vCard).
    cards: BTreeMap<String, (String, String)>,
    /// Journal des changements : (version, adresse, supprimée ?).
    log: Vec<(u64, String, bool)>,
    version: u64,
    /// Jetons plus anciens que celui-ci refusés (`valid-sync-token`).
    oldest_token: u64,
    no_sync: bool,
}

impl Fake {
    fn put(&mut self, href: &str, vcard: &str) -> String {
        self.version += 1;
        let etag = format!("\"e{}\"", self.version);
        self.cards.insert(href.into(), (etag.clone(), vcard.into()));
        self.log.push((self.version, href.into(), false));
        etag
    }
    fn delete(&mut self, href: &str) {
        self.version += 1;
        self.cards.remove(href);
        self.log.push((self.version, href.into(), true));
    }
}

fn card(uid: &str, name: &str, email: &str) -> String {
    format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:{name};;;;\r\nEMAIL:{email}\r\nEND:VCARD\r\n")
}

fn multistatus(inner: &str) -> Reply {
    Reply {
        status: 207,
        headers: vec![(
            "Content-Type".into(),
            "application/xml; charset=utf-8".into(),
        )],
        body: format!(
            r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">{inner}</d:multistatus>"#
        ),
    }
}

fn prop(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop>\
         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

/// Adresses citées dans le corps d'un `addressbook-multiget`.
fn hrefs(body: &str) -> Vec<String> {
    body.split("href>")
        .filter_map(|s| s.split('<').next())
        .map(str::trim)
        .filter(|s| s.starts_with('/'))
        .map(str::to_string)
        .collect()
}

fn handle(fake: &Mutex<Fake>, req: &Request) -> Reply {
    let mut f = fake.lock().unwrap();
    let body = String::from_utf8_lossy(&req.body).to_string();
    match req.method.as_str() {
        "OPTIONS" => Reply {
            status: 200,
            headers: vec![("DAV".into(), "1, 3, addressbook".into())],
            body: String::new(),
        },
        "PROPFIND" if body.contains("current-user-principal") => multistatus(&prop(
            &req.path,
            "<d:current-user-principal><d:href>/principals/u/</d:href></d:current-user-principal>",
        )),
        "PROPFIND" if body.contains("addressbook-home-set") => multistatus(&prop(
            &req.path,
            "<c:addressbook-home-set><d:href>/ab/</d:href></c:addressbook-home-set>",
        )),
        "PROPFIND" if req.path == "/ab/" => multistatus(&prop(
            BOOK,
            "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>Main</d:displayname>",
        )),
        "PROPFIND" if req.path == BOOK => {
            let items: String = f
                .cards
                .iter()
                .map(|(h, (e, _))| {
                    prop(h, &format!("<d:resourcetype/><d:getcontenttype>text/vcard</d:getcontenttype><d:getetag>{e}</d:getetag>"))
                })
                .collect();
            multistatus(&items)
        }
        "REPORT" if body.contains("sync-collection") => {
            if f.no_sync {
                return empty(501);
            }
            let since: u64 = body
                .split("sync-token>")
                .nth(1)
                .and_then(|s| s.split('<').next())
                .and_then(|s| s.trim().trim_start_matches("t").parse().ok())
                .unwrap_or(0);
            if since != 0 && since < f.oldest_token {
                return Reply {
                    status: 403,
                    headers: vec![("Content-Type".into(), "application/xml".into())],
                    body: r#"<?xml version="1.0"?><d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#.into(),
                };
            }
            let mut latest: BTreeMap<&str, bool> = BTreeMap::new();
            for (v, h, deleted) in &f.log {
                if *v > since {
                    latest.insert(h, *deleted);
                }
            }
            let mut items = String::new();
            for (h, deleted) in latest {
                match (deleted, f.cards.get(h)) {
                    (false, Some((e, _))) => items.push_str(&prop(h, &format!("<d:getetag>{e}</d:getetag>"))),
                    _ => items.push_str(&format!(
                        "<d:response><d:href>{h}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>"
                    )),
                }
            }
            items.push_str(&format!("<d:sync-token>t{}</d:sync-token>", f.version));
            multistatus(&items)
        }
        "REPORT" if body.contains("addressbook-multiget") => {
            let items: String = hrefs(&body)
                .iter()
                .filter_map(|h| f.cards.get(h).map(|(e, v)| (h, e, v)))
                .map(|(h, e, v)| prop(h, &format!("<d:getetag>{e}</d:getetag><c:address-data>{v}</c:address-data>")))
                .collect();
            multistatus(&items)
        }
        "PUT" => {
            let current = f.cards.get(&req.path).map(|(e, _)| e.clone());
            let stale = match (req.header("If-None-Match"), req.header("If-Match")) {
                (Some("*"), _) => current.is_some(),
                (_, Some(want)) => current.as_deref() != Some(want),
                _ => false,
            };
            if stale {
                return empty(412);
            }
            let etag = f.put(&req.path, &body);
            Reply {
                status: 201,
                headers: vec![("ETag".into(), etag)],
                body: String::new(),
            }
        }
        "DELETE" => match f.cards.get(&req.path).map(|(e, _)| e.clone()) {
            None => empty(404),
            Some(e) if req.header("If-Match").is_some_and(|w| w != e) => empty(412),
            Some(_) => {
                f.delete(&req.path);
                empty(204)
            }
        },
        _ => empty(405),
    }
}

async fn setup(fake: Fake) -> (SqlitePool, SyncAccount, Arc<Mutex<Fake>>) {
    let fake = Arc::new(Mutex::new(fake));
    let shared = fake.clone();
    let server = testing::serve(move |req, _| handle(&shared, req)).await;
    let db = crate::db::init_memory().await.expect("base");
    let mut a = sync_accounts::new(Kind::Dav, "essai".into());
    a.url = Some(format!("{}/", server.base));
    a.username = Some("u".into());
    sync_accounts::insert(&db, &a, None).await.unwrap();
    (db, a, fake)
}

fn auth() -> Auth {
    Auth::Basic {
        user: "u".into(),
        password: "p".into(),
    }
}

async fn sync(db: &SqlitePool, a: &SyncAccount) {
    super::carddav::sync(db, a, &auth()).await.expect("synchro");
}

/// (nom, adresse) des fiches du carnet distant, triées.
async fn local(db: &SqlitePool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT c.display_name, COALESCE(c.href, '') FROM cards c JOIN address_books b ON b.id = c.book_id \
         WHERE b.sync_account_id IS NOT NULL ORDER BY c.display_name",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

async fn remote_book(db: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT id FROM address_books WHERE sync_account_id IS NOT NULL")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn card_id(db: &SqlitePool, name: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM cards WHERE display_name = ?")
        .bind(name)
        .fetch_one(db)
        .await
        .unwrap()
}

fn draft(book_id: i64, id: Option<i64>, given: &str, email: &str) -> ContactDraft {
    ContactDraft {
        id,
        book_id,
        fields: ContactFields {
            given: given.into(),
            emails: vec![Labeled {
                value: email.into(),
                label: Label::Other,
                pref: false,
            }],
            ..Default::default()
        },
        member_ids: vec![],
        group_ids: vec![],
    }
}

#[tokio::test]
async fn synchro_dans_les_deux_sens() {
    let mut f = Fake::default();
    f.put("/ab/main/alice.vcf", &card("alice", "Alice", "alice@x.fr"));
    let (db, a, fake) = setup(f).await;

    // Première synchro : le carnet du serveur apparaît, avec sa fiche.
    sync(&db, &a).await;
    let book = remote_book(&db).await;
    let books = super::super::books(&db).await.unwrap();
    let b = books.iter().find(|b| b.id == book).unwrap();
    assert_eq!(b.name.as_deref(), Some("Main"));
    assert_eq!(b.sync_account_id.as_deref(), Some(a.id.as_str()));
    assert_eq!(
        local(&db).await,
        vec![("Alice".into(), "/ab/main/alice.vcf".into())]
    );

    // Ici : une fiche créée, une modifiée ; là-bas : une fiche ajoutée.
    let bob = super::super::save(&db, draft(book, None, "Bob", "bob@x.fr"))
        .await
        .unwrap();
    let alice = card_id(&db, "Alice").await;
    super::super::save(&db, draft(book, Some(alice), "Alicia", "alice@x.fr"))
        .await
        .unwrap();
    fake.lock()
        .unwrap()
        .put("/ab/main/carol.vcf", &card("carol", "Carol", "carol@x.fr"));
    sync(&db, &a).await;
    let bob_href: String = sqlx::query_scalar("SELECT href FROM cards WHERE id = ?")
        .bind(bob.id)
        .fetch_one(&db)
        .await
        .unwrap();
    {
        let f = fake.lock().unwrap();
        let (_, text) = f.cards.get(&bob_href).expect("Bob créé sur le serveur");
        assert!(
            text.contains("VERSION:3.0"),
            "vCard 3.0 pour un carnet distant : {text}"
        );
        assert!(f.cards["/ab/main/alice.vcf"].1.contains("Alicia"));
    }
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia", "Bob", "Carol"]);
    let dirty: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cards WHERE dirty = 1")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(dirty, 0);

    // Conflit : la fiche change des deux côtés, le serveur l'emporte.
    fake.lock().unwrap().put(
        "/ab/main/alice.vcf",
        &card("alice", "Alice Serveur", "alice@x.fr"),
    );
    super::super::save(&db, draft(book, Some(alice), "Alice Ici", "alice@x.fr"))
        .await
        .unwrap();
    sync(&db, &a).await;
    assert!(fake.lock().unwrap().cards["/ab/main/alice.vcf"]
        .1
        .contains("Alice Serveur"));
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alice Serveur", "Bob", "Carol"]);

    // Suppressions : Carol ici, Bob là-bas.
    let carol = card_id(&db, "Carol").await;
    super::super::delete(&db, &[carol]).await.unwrap();
    fake.lock().unwrap().delete(&bob_href);
    sync(&db, &a).await;
    assert!(!fake
        .lock()
        .unwrap()
        .cards
        .contains_key("/ab/main/carol.vcf"));
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alice Serveur"]);
    let tombstones: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM card_tombstones")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(tombstones, 0);

    // Jeton périmé : relecture complète, sans perte ni doublon.
    {
        let mut f = fake.lock().unwrap();
        f.oldest_token = f.version + 1;
        f.put("/ab/main/dan.vcf", &card("dan", "Dan", "dan@x.fr"));
    }
    sync(&db, &a).await;
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alice Serveur", "Dan"]);
}

#[tokio::test]
async fn serveur_sans_sync_collection() {
    let mut f = Fake {
        no_sync: true,
        ..Default::default()
    };
    f.put("/ab/main/alice.vcf", &card("alice", "Alice", "alice@x.fr"));
    f.put("/ab/main/bob.vcf", &card("bob", "Bob", "bob@x.fr"));
    let (db, a, fake) = setup(f).await;
    sync(&db, &a).await;
    assert_eq!(local(&db).await.len(), 2);
    {
        let mut f = fake.lock().unwrap();
        f.delete("/ab/main/bob.vcf");
        f.put(
            "/ab/main/alice.vcf",
            &card("alice", "Alice 2", "alice@x.fr"),
        );
    }
    sync(&db, &a).await;
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alice 2"]);
}

#[tokio::test]
async fn adresse_non_sure_refusee() {
    let Err(err) = super::carddav::discover("http://exemple.fr/", &auth()).await else {
        panic!("adresse HTTP acceptée");
    };
    assert!(
        err.to_wire().contains("dav.insecure_url"),
        "{}",
        err.to_wire()
    );
}

/// Essai réel : `scripts/nextcloud-test-server.sh start` puis
/// `ENVELOPE_TEST_CARDDAV=http://127.0.0.1:8089 cargo test -p envelope -- --ignored carddav_reel` (identifiants du
/// script par défaut, sinon `ENVELOPE_TEST_CARDDAV_USER` / `_PASS`).
#[tokio::test]
#[ignore]
async fn carddav_reel() {
    let url = std::env::var("ENVELOPE_TEST_CARDDAV").expect("ENVELOPE_TEST_CARDDAV");
    let user = std::env::var("ENVELOPE_TEST_CARDDAV_USER").unwrap_or_else(|_| "alice".into());
    let password =
        std::env::var("ENVELOPE_TEST_CARDDAV_PASS").unwrap_or_else(|_| "envelope-test-pw".into());
    let auth = Auth::Basic { user, password };
    let found = super::carddav::discover(&url, &auth)
        .await
        .expect("découverte");
    let ctx = found.client.base_url.to_string();
    assert!(
        !found.collections.is_empty(),
        "carnets trouvés depuis {ctx}"
    );

    let account = |db: &SqlitePool| {
        let db = db.clone();
        let ctx = ctx.clone();
        async move {
            let mut a = sync_accounts::new(Kind::Dav, format!("réel {}", uuid::Uuid::new_v4()));
            a.url = Some(ctx);
            sync_accounts::insert(&db, &a, None).await.unwrap();
            a
        }
    };
    // Un appareil crée une fiche ; un second la lit, la modifie ; le premier voit la modification, puis la supprime.
    let (db1, db2) = (
        crate::db::init_memory().await.unwrap(),
        crate::db::init_memory().await.unwrap(),
    );
    let (a1, a2) = (account(&db1).await, account(&db2).await);
    super::carddav::sync(&db1, &a1, &auth)
        .await
        .expect("synchro 1");
    let book1: i64 = sqlx::query_scalar(
        "SELECT id FROM address_books WHERE sync_account_id = ? ORDER BY id LIMIT 1",
    )
    .bind(&a1.id)
    .fetch_one(&db1)
    .await
    .unwrap();
    let marker = format!("essai-{}", uuid::Uuid::new_v4().simple());
    let created = super::super::save(&db1, draft(book1, None, &marker, "essai@exemple.fr"))
        .await
        .unwrap();
    super::carddav::sync(&db1, &a1, &auth).await.expect("envoi");

    super::carddav::sync(&db2, &a2, &auth)
        .await
        .expect("lecture");
    let on2: i64 = card_id(&db2, &marker).await;
    let book2: i64 = sqlx::query_scalar("SELECT book_id FROM cards WHERE id = ?")
        .bind(on2)
        .fetch_one(&db2)
        .await
        .unwrap();
    let renamed = format!("{marker}-bis");
    super::super::save(&db2, draft(book2, Some(on2), &renamed, "essai@exemple.fr"))
        .await
        .unwrap();
    super::carddav::sync(&db2, &a2, &auth)
        .await
        .expect("envoi 2");

    super::carddav::sync(&db1, &a1, &auth)
        .await
        .expect("relecture");
    let name: String = sqlx::query_scalar("SELECT display_name FROM cards WHERE id = ?")
        .bind(created.id)
        .fetch_one(&db1)
        .await
        .unwrap();
    assert_eq!(name, renamed);
    super::super::delete(&db1, &[created.id]).await.unwrap();
    super::carddav::sync(&db1, &a1, &auth)
        .await
        .expect("suppression");
    super::carddav::sync(&db2, &a2, &auth)
        .await
        .expect("relecture 2");
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cards WHERE display_name = ?")
        .bind(&renamed)
        .fetch_one(&db2)
        .await
        .unwrap();
    assert_eq!(left, 0, "supprimée partout");
}

// ---------------------------------------------------------------------------------------------------------------
// JMAP Contacts

#[derive(Default)]
struct FakeJmap {
    /// Identifiant → fiche JSContact (avec `id` et `addressBookIds`).
    cards: BTreeMap<String, serde_json::Value>,
    log: Vec<(u64, String, bool)>,
    version: u64,
    next: u64,
    /// `ContactCard/changes` répond `cannotCalculateChanges`.
    forgetful: bool,
}

impl FakeJmap {
    fn put(&mut self, id: &str, mut card: serde_json::Value) {
        self.version += 1;
        card["id"] = serde_json::json!(id);
        self.cards.insert(id.into(), card);
        self.log.push((self.version, id.into(), false));
    }
    fn destroy(&mut self, id: &str) {
        self.version += 1;
        self.cards.remove(id);
        self.log.push((self.version, id.into(), true));
    }
    fn call(&mut self, method: &str, args: &serde_json::Value) -> (String, serde_json::Value) {
        use serde_json::json;
        let state = self.version.to_string();
        let out = match method {
            "AddressBook/get" => json!({ "state": "1", "list": [
                { "id": "b1", "name": "Personnel", "myRights": { "mayWrite": true } }
            ] }),
            "ContactCard/get" => {
                let list: Vec<_> = args["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| self.cards.get(id.as_str().unwrap_or_default()).cloned())
                    .collect();
                json!({ "state": state, "list": list })
            }
            "ContactCard/query" => {
                let pos = args["position"].as_u64().unwrap_or(0) as usize;
                let ids: Vec<&String> = self.cards.keys().skip(pos).take(2).collect();
                json!({ "ids": ids, "total": self.cards.len(), "position": pos })
            }
            "ContactCard/changes" => {
                if self.forgetful {
                    return ("error".into(), json!({ "type": "cannotCalculateChanges" }));
                }
                let since: u64 = args["sinceState"]
                    .as_str()
                    .unwrap_or("0")
                    .parse()
                    .unwrap_or(0);
                let mut latest: BTreeMap<String, bool> = BTreeMap::new();
                for (v, id, gone) in &self.log {
                    if *v > since {
                        latest.insert(id.clone(), *gone);
                    }
                }
                let (gone, kept): (Vec<_>, Vec<_>) = latest.into_iter().partition(|(_, g)| *g);
                json!({
                    "oldState": since.to_string(), "newState": state, "hasMoreChanges": false,
                    "created": [], "updated": kept.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
                    "destroyed": gone.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
                })
            }
            "ContactCard/set" => {
                let (mut created, mut updated, mut destroyed) =
                    (serde_json::Map::new(), serde_json::Map::new(), vec![]);
                for (key, card) in args["create"].as_object().into_iter().flatten() {
                    self.next += 1;
                    let id = format!("n{}", self.next);
                    self.put(&id, card.clone());
                    created.insert(key.clone(), json!({ "id": id }));
                }
                for (id, patch) in args["update"].as_object().into_iter().flatten() {
                    let mut card = self.cards[id].clone();
                    for (k, v) in patch.as_object().unwrap() {
                        if v.is_null() {
                            card.as_object_mut().unwrap().remove(k);
                        } else {
                            card[k] = v.clone();
                        }
                    }
                    self.put(id, card);
                    updated.insert(id.clone(), serde_json::Value::Null);
                }
                for id in args["destroy"].as_array().into_iter().flatten() {
                    self.destroy(id.as_str().unwrap());
                    destroyed.push(id.clone());
                }
                json!({ "created": created, "updated": updated, "destroyed": destroyed })
            }
            other => panic!("méthode inattendue {other}"),
        };
        (method.into(), out)
    }
}

fn jscard(uid: &str, name: &str, email: &str) -> serde_json::Value {
    serde_json::json!({
        "@type": "Card", "version": "1.0", "uid": uid, "addressBookIds": { "b1": true },
        "name": { "full": name }, "emails": { "e1": { "address": email } },
    })
}

async fn setup_jmap(
    fake: FakeJmap,
) -> (
    SqlitePool,
    SyncAccount,
    crate::mail::jmap::Client,
    Arc<Mutex<FakeJmap>>,
) {
    let fake = Arc::new(Mutex::new(fake));
    let shared = fake.clone();
    let server = testing::serve(move |req, base| {
        if req.method == "GET" {
            return testing::json(200, serde_json::json!({
                "capabilities": {
                    "urn:ietf:params:jmap:core": { "maxObjectsInGet": 2, "maxObjectsInSet": 2 },
                    "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:contacts": {},
                },
                "accounts": {}, "username": "u", "state": "s",
                "primaryAccounts": { "urn:ietf:params:jmap:mail": "A", "urn:ietf:params:jmap:contacts": "A" },
                "apiUrl": format!("{base}/api"),
                "downloadUrl": format!("{base}/d/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
                "uploadUrl": format!("{base}/u/{{accountId}}"),
                "eventSourceUrl": format!("{base}/e"),
            }));
        }
        let body = req.json();
        let using = body["using"].to_string();
        let mut f = shared.lock().unwrap();
        let responses: Vec<serde_json::Value> = body["methodCalls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                assert!(using.contains("jmap:contacts"), "capacité contacts annoncée : {using}");
                assert_eq!(c[1]["accountId"], "A");
                let (name, out) = f.call(c[0].as_str().unwrap(), &c[1]);
                serde_json::json!([name, out, c[2]])
            })
            .collect();
        testing::json(200, serde_json::json!({ "methodResponses": responses, "sessionState": "s" }))
    })
    .await;
    let db = crate::db::init_memory().await.expect("base");
    let mail = crate::mail::account::Account {
        protocol: envelope_core::kinds::Protocol::Jmap,
        jmap_url: Some(format!("{}/session", server.base)),
        id: format!("jmap-{}", uuid::Uuid::new_v4()),
        ..crate::mail::account::Account::fixture()
    };
    let cred = crate::mail::account::Credential::Password {
        user: "u".into(),
        password: "p".into(),
    };
    let client = crate::mail::jmap::Client::open_fresh(&mail, &cred)
        .await
        .expect("session");
    let a = sync_accounts::new(Kind::Jmap, "jmap".into());
    sync_accounts::insert(&db, &a, None).await.unwrap();
    (db, a, client, fake)
}

#[tokio::test]
async fn synchro_jmap_contacts() {
    let mut f = FakeJmap::default();
    f.put("c1", jscard("u1", "Alice", "alice@x.fr"));
    let (db, a, client, fake) = setup_jmap(f).await;
    let sync = || super::jmap::sync_with(&db, &a, &client);

    sync().await.expect("synchro 1");
    let book = remote_book(&db).await;
    assert_eq!(local(&db).await, vec![("Alice".into(), "c1".into())]);
    let email: String = sqlx::query_scalar("SELECT email FROM card_emails")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(email, "alice@x.fr", "adresse lue depuis JSContact");

    // Ici : création et modification ; là-bas : ajout.
    super::super::save(&db, draft(book, None, "Bob", "bob@x.fr"))
        .await
        .unwrap();
    let alice = card_id(&db, "Alice").await;
    super::super::save(&db, draft(book, Some(alice), "Alicia", "alice@x.fr"))
        .await
        .unwrap();
    fake.lock()
        .unwrap()
        .put("c2", jscard("u2", "Carol", "carol@x.fr"));
    sync().await.expect("synchro 2");
    {
        let f = fake.lock().unwrap();
        assert!(
            f.cards["c1"].to_string().contains("Alicia"),
            "{}",
            f.cards["c1"]
        );
        let bob = f
            .cards
            .values()
            .find(|c| c.to_string().contains("bob@x.fr"))
            .expect("Bob créé");
        assert_eq!(bob["addressBookIds"], serde_json::json!({ "b1": true }));
    }
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia", "Bob", "Carol"]);

    // Suppressions croisées.
    let bob = card_id(&db, "Bob").await;
    super::super::delete(&db, &[bob]).await.unwrap();
    fake.lock().unwrap().destroy("c2");
    sync().await.expect("synchro 3");
    assert_eq!(fake.lock().unwrap().cards.len(), 1);
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia"]);

    // Changements incalculables : relecture complète.
    {
        let mut f = fake.lock().unwrap();
        f.forgetful = true;
        f.put("c3", jscard("u3", "Dan", "dan@x.fr"));
        f.put("c4", jscard("u4", "Eve", "eve@x.fr"));
    }
    sync().await.expect("synchro 4");
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia", "Dan", "Eve"]);
}

// ---------------------------------------------------------------------------------------------------------------
// Microsoft Graph

#[test]
fn graph_aller_retour_des_champs() {
    let c = serde_json::json!({
        "id": "x", "displayName": "Dr Ada Lovelace", "title": "Dr", "givenName": "Ada", "surname": "Lovelace",
        "companyName": "Analytical", "jobTitle": "Mathématicienne",
        "emailAddresses": [{ "address": "ada@x.org", "name": "Ada" }],
        "businessPhones": ["+44 1"], "homePhones": [], "mobilePhone": "+44 7",
        "homeAddress": { "street": "12 St James", "city": "London", "postalCode": "W1", "countryOrRegion": "UK" },
        "birthday": "1604-12-10T11:59:00Z", "personalNotes": "Note",
    });
    let f = super::graph::from_graph(&c);
    assert_eq!(
        (f.given.as_str(), f.family.as_str(), f.prefix.as_str()),
        ("Ada", "Lovelace", "Dr")
    );
    assert_eq!(
        f.birthday.as_deref(),
        Some("--12-10"),
        "anniversaire sans année"
    );
    assert_eq!(f.phones.len(), 2);
    assert_eq!(f.addresses[0].locality, "London");
    let back = super::graph::to_graph(&f);
    assert_eq!(back["birthday"], "1604-12-10T11:59:00Z");
    assert_eq!(back["mobilePhone"], "+44 7");
    assert_eq!(back["emailAddresses"][0]["address"], "ada@x.org");
    assert_eq!(back["homeAddress"]["city"], "London");
}

#[derive(Default)]
struct FakeGraph {
    contacts: BTreeMap<String, serde_json::Value>,
    log: Vec<(u64, String, bool)>,
    version: u64,
    next: u64,
}

impl FakeGraph {
    fn put(&mut self, id: &str, mut c: serde_json::Value) {
        self.version += 1;
        c["id"] = serde_json::json!(id);
        c["@odata.etag"] = serde_json::json!(format!("W/\"{}\"", self.version));
        self.contacts.insert(id.into(), c);
        self.log.push((self.version, id.into(), false));
    }
}

#[tokio::test]
async fn synchro_graph() {
    use serde_json::json;
    let fake = Arc::new(Mutex::new(FakeGraph::default()));
    fake.lock().unwrap().put("g1", json!({ "givenName": "Alice", "surname": "A", "emailAddresses": [{ "address": "alice@x.fr" }] }));
    let shared = fake.clone();
    let server = testing::serve(move |req, base| {
        let mut f = shared.lock().unwrap();
        let path = req.path.split('?').next().unwrap_or_default().to_string();
        match (req.method.as_str(), path.as_str()) {
            ("GET", "/me/contactFolders") => testing::json(200, json!({ "value": [] })),
            ("GET", "/me/contacts/delta") => {
                let since: u64 = req
                    .path
                    .split("since=")
                    .nth(1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut latest: BTreeMap<String, bool> = BTreeMap::new();
                for (v, id, gone) in &f.log {
                    if *v > since {
                        latest.insert(id.clone(), *gone);
                    }
                }
                let value: Vec<_> = latest
                    .into_iter()
                    .map(|(id, gone)| match (gone, f.contacts.get(&id)) {
                        (false, Some(c)) => c.clone(),
                        _ => json!({ "id": id, "@removed": { "reason": "deleted" } }),
                    })
                    .collect();
                testing::json(
                    200,
                    json!({ "value": value,
                    "@odata.deltaLink": format!("{base}/me/contacts/delta?since={}", f.version) }),
                )
            }
            ("POST", "/me/contacts") => {
                f.next += 1;
                let id = format!("n{}", f.next);
                f.put(&id, req.json());
                testing::json(201, f.contacts[&id].clone())
            }
            ("PATCH", p) => {
                let id = p.trim_start_matches("/me/contacts/").to_string();
                if req.header("If-Match")
                    != f.contacts.get(&id).and_then(|c| c["@odata.etag"].as_str())
                {
                    return empty(412);
                }
                let mut c = f.contacts[&id].clone();
                for (k, v) in req.json().as_object().unwrap() {
                    c[k] = v.clone();
                }
                f.put(&id, c);
                testing::json(200, f.contacts[&id].clone())
            }
            ("DELETE", p) => {
                let id = p.trim_start_matches("/me/contacts/").to_string();
                f.contacts.remove(&id);
                f.version += 1;
                let v = f.version;
                f.log.push((v, id, true));
                empty(204)
            }
            _ => empty(404),
        }
    })
    .await;
    let db = crate::db::init_memory().await.expect("base");
    let mut a = sync_accounts::new(Kind::Graph, "graph".into());
    a.url = Some(server.base.clone());
    sync_accounts::insert(&db, &a, None).await.unwrap();
    let auth = Auth::Bearer("jeton".into());
    let sync = || super::graph::sync(&db, &a, &auth);

    sync().await.expect("synchro 1");
    assert_eq!(local(&db).await, vec![("Alice A".into(), "g1".into())]);
    let book = remote_book(&db).await;

    super::super::save(&db, draft(book, None, "Bob", "bob@x.fr"))
        .await
        .unwrap();
    let alice = card_id(&db, "Alice A").await;
    super::super::save(&db, draft(book, Some(alice), "Alicia", "alice@x.fr"))
        .await
        .unwrap();
    sync().await.expect("synchro 2");
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.contacts["g1"]["givenName"], "Alicia");
        assert!(f.contacts.values().any(|c| c["givenName"] == "Bob"));
    }
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia", "Bob"]);

    let bob = card_id(&db, "Bob").await;
    super::super::delete(&db, &[bob]).await.unwrap();
    sync().await.expect("synchro 3");
    assert_eq!(fake.lock().unwrap().contacts.len(), 1);
    let names: Vec<String> = local(&db).await.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["Alicia"]);
}
