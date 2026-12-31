use super::vcard::{Label, Labeled};
use super::*;

async fn pool() -> SqlitePool {
    crate::db::init_memory().await.expect("base")
}

fn person(given: &str, family: &str, emails: &[&str]) -> ContactDraft {
    ContactDraft {
        id: None,
        book_id: DEFAULT_BOOK,
        fields: ContactFields {
            given: given.into(),
            family: family.into(),
            emails: emails
                .iter()
                .map(|e| Labeled {
                    value: (*e).into(),
                    label: Label::Other,
                    pref: false,
                })
                .collect(),
            ..Default::default()
        },
        member_ids: vec![],
        group_ids: vec![],
    }
}

fn group(name: &str, members: Vec<i64>) -> ContactDraft {
    ContactDraft {
        id: None,
        book_id: DEFAULT_BOOK,
        fields: ContactFields {
            group: true,
            full_name: name.into(),
            ..Default::default()
        },
        member_ids: members,
        group_ids: vec![],
    }
}

#[tokio::test]
async fn creer_lire_chercher() {
    let db = pool().await;
    let ada = save(&db, person("Ada", "Lovelace", &["Ada@Example.org"]))
        .await
        .unwrap();
    assert_eq!(ada.fields.full_name, "Ada Lovelace");
    let found = list(&db, None, None, "example").await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].email.as_deref(), Some("ada@example.org"));
    assert!(list(&db, None, None, "zzz").await.unwrap().is_empty());
    assert_eq!(
        by_email(&db, " ADA@example.org")
            .await
            .unwrap()
            .map(|c| c.id),
        Some(ada.id)
    );
    let books = books(&db).await.unwrap();
    assert_eq!((books[0].id, books[0].count), (DEFAULT_BOOK, 1));
}

#[tokio::test]
async fn groupes_et_appartenance() {
    let db = pool().await;
    let a = save(&db, person("Ada", "L", &["a@x.org"])).await.unwrap();
    let b = save(&db, person("Bob", "M", &[])).await.unwrap();
    let g = save(&db, group("Équipe", vec![a.id, b.id])).await.unwrap();
    assert_eq!(g.member_ids.len(), 2);
    assert_eq!(get(&db, a.id).await.unwrap().group_ids, vec![g.id]);
    assert_eq!(list(&db, None, Some(g.id), "").await.unwrap().len(), 2);

    // Retirer Bob du groupe depuis sa fiche.
    let mut draft = person("Bob", "M", &[]);
    draft.id = Some(b.id);
    save(&db, draft).await.unwrap();
    assert_eq!(get(&db, g.id).await.unwrap().member_ids, vec![a.id]);

    // Le groupe se propose avec les membres qui ont une adresse.
    let s = suggest_groups(&db, "quip", 5).await.unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].members[0].address, "a@x.org");

    // Supprimer Ada la retire du groupe.
    delete(&db, &[a.id]).await.unwrap();
    assert!(get(&db, g.id).await.unwrap().member_ids.is_empty());
}

#[tokio::test]
async fn import_puis_reimport_remplace() {
    let db = pool().await;
    let vcf = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Jean\r\nEMAIL:j@x.fr\r\nUID:u1\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Sans UID\r\nEND:VCARD\r\n";
    let r = import(&db, DEFAULT_BOOK, vcf).await.unwrap();
    assert_eq!((r.added, r.updated, r.skipped), (2, 0, 0));
    let r = import(&db, DEFAULT_BOOK, &vcf.replace("FN:Jean", "FN:Jean D"))
        .await
        .unwrap();
    assert_eq!(
        (r.added, r.updated),
        (1, 1),
        "même UID remplacé, fiche sans UID ajoutée"
    );
    let names: Vec<String> = list(&db, None, None, "jean")
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["Jean D"]);
    let (text, n) = export(&db, &[], Some(DEFAULT_BOOK)).await.unwrap();
    assert_eq!(n, 3);
    assert_eq!(text.matches("BEGIN:VCARD").count(), 3);
}

#[tokio::test]
async fn doublons_et_fusion() {
    let db = pool().await;
    let a = save(&db, person("Ada", "Lovelace", &["ada@x.org"]))
        .await
        .unwrap();
    let b = save(&db, person("Augusta", "King", &["ADA@x.org", "aug@y.org"]))
        .await
        .unwrap();
    let c = save(&db, person("ada ", "lovelace", &[])).await.unwrap();
    let other = save(&db, person("Charles", "Babbage", &["c@b.org"]))
        .await
        .unwrap();
    let g = save(&db, group("Amis", vec![b.id, other.id]))
        .await
        .unwrap();

    let dups = duplicates(&db).await.unwrap();
    assert_eq!(dups.len(), 1);
    let mut ids: Vec<i64> = dups[0].iter().map(|s| s.id).collect();
    ids.sort();
    assert_eq!(ids, vec![a.id, b.id, c.id]);

    let merged = merge(&db, &[a.id, b.id, c.id]).await.unwrap();
    assert_eq!(merged.fields.given, "Ada", "la fiche gardée l'emporte");
    let emails: Vec<&str> = merged
        .fields
        .emails
        .iter()
        .map(|e| e.value.as_str())
        .collect();
    assert_eq!(emails, ["ada@x.org", "aug@y.org"]);
    assert!(get(&db, b.id).await.is_err());
    let members = get(&db, g.id).await.unwrap().member_ids;
    assert!(
        members.contains(&a.id) && members.contains(&other.id),
        "{members:?}"
    );
    assert!(duplicates(&db).await.unwrap().is_empty());
}

#[tokio::test]
async fn carnet_par_defaut_protege() {
    let db = pool().await;
    assert!(delete_book(&db, DEFAULT_BOOK).await.is_err());
    let id = create_book(&db, " Famille ").await.unwrap();
    rename_book(&db, id, "Proches").await.unwrap();
    assert!(create_book(&db, "  ").await.is_err());
    let mut draft = person("Zoé", "Z", &[]);
    draft.book_id = id;
    save(&db, draft).await.unwrap();
    delete_book(&db, id).await.unwrap();
    assert_eq!(books(&db).await.unwrap().len(), 1);
    assert!(
        list(&db, None, None, "").await.unwrap().is_empty(),
        "fiches parties avec le carnet"
    );
}

#[tokio::test]
async fn photo_ajoutee_puis_retiree() {
    let db = pool().await;
    let a = save(&db, person("Ada", "L", &[])).await.unwrap();
    let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3];
    assert_eq!(image_type(&png), Some("image/png"));
    assert_eq!(image_type(b"<svg"), None);
    let a = set_photo(&db, a.id, Some(("image/png".into(), png.clone())))
        .await
        .unwrap();
    assert!(a.has_photo);
    assert_eq!(
        photo(&db, a.id).await.unwrap(),
        Some(("image/png".into(), png))
    );
    let a = set_photo(&db, a.id, None).await.unwrap();
    assert!(!a.has_photo);
    assert_eq!(photo(&db, a.id).await.unwrap(), None);
}

#[tokio::test]
async fn les_fiches_passent_en_tete_des_suggestions() {
    let db = pool().await;
    sqlx::query(
        "INSERT INTO accounts (id, email, username, imap_host, smtp_host) \
         VALUES ('a', 'moi@x.org', 'moi', 'h', 'h')",
    )
    .execute(&db)
    .await
    .unwrap();
    for (addr, name, uses) in [
        ("zed@x.org", "Zed vu souvent", 50),
        ("ada@x.org", "ada vue", 1),
    ] {
        sqlx::query("INSERT INTO contacts (account_id, address, name, uses, last_at) VALUES ('a', ?, ?, ?, '2026')")
            .bind(addr)
            .bind(name)
            .bind(uses)
            .execute(&db)
            .await
            .unwrap();
    }
    save(&db, person("Ada", "Lovelace", &["ada@x.org"]))
        .await
        .unwrap();
    save(&db, person("Moi", "Même", &["moi@x.org"]))
        .await
        .unwrap();
    let found = envelope_core::contacts::suggest(&db, None, "x.org", 8)
        .await
        .unwrap();
    let got: Vec<(&str, Option<&str>)> = found
        .iter()
        .map(|a| (a.address.as_str(), a.name.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("ada@x.org", Some("Ada Lovelace")),
            ("zed@x.org", Some("Zed vu souvent"))
        ]
    );
    // Une fiche trouvée par son nom, même si l'adresse ne correspond pas.
    let by_name = envelope_core::contacts::suggest(&db, None, "lovel", 8)
        .await
        .unwrap();
    assert_eq!(by_name.len(), 1);
}
