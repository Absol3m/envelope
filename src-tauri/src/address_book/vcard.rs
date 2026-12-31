//! Correspondance entre une vCard (RFC 6350, et 3.0 encore produite par Apple et Google) et la fiche que
//! l'interface affiche et modifie.
//!
//! La vCard reste la source de vérité : une modification ne réécrit que les propriétés que la fiche gère et garde
//! tout le reste (propriétés inconnues, `X-…` des autres logiciels, photo), pour qu'un aller-retour avec un serveur
//! CardDAV ou un autre carnet ne perde rien. Lecture et écriture par `calcard` (bibliothèque de Stalwart), jamais
//! par un analyseur maison : les fichiers importés sont des entrées non fiables.

use calcard::common::{Data, PartialDateTime};
use calcard::vcard::{
    VCard, VCardEntry, VCardKind, VCardParameter, VCardParameterName, VCardParameterValue,
    VCardProperty as P, VCardType, VCardValue, VCardVersion,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Photo gardée au plus (une photo de contact fait quelques dizaines de Kio ; au-delà, c'est un fichier égaré).
pub const PHOTO_MAX: usize = 2 * 1024 * 1024;
/// Formats de photo servis (et acceptés au choix d'une photo), avec leurs extensions.
pub const PHOTO_TYPES: [(&str, &[&str]); 4] = [
    ("image/jpeg", &["jpg", "jpeg"]),
    ("image/png", &["png"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
];

/// Nature d'une adresse, d'un téléphone ou d'un site (`TYPE`). Les libellés libres (Apple `X-ABLabel`) sont lus
/// comme `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "ContactLabel")]
pub enum Label {
    Home,
    Work,
    Mobile,
    Fax,
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Labeled {
    pub value: String,
    pub label: Label,
    /// Valeur préférée (`PREF` en 4.0, `TYPE=pref` en 3.0).
    pub pref: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct PostalAddress {
    /// Rue, sur plusieurs lignes au besoin.
    pub street: String,
    pub locality: String,
    pub region: String,
    pub postcode: String,
    pub country: String,
    pub label: Label,
    pub pref: bool,
}

impl PostalAddress {
    fn is_empty(&self) -> bool {
        [
            &self.street,
            &self.locality,
            &self.region,
            &self.postcode,
            &self.country,
        ]
        .iter()
        .all(|s| s.trim().is_empty())
    }
}

/// Ce que la fiche montre et modifie.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct ContactFields {
    /// Groupe (`KIND:group`, ou la variante d'Apple) plutôt qu'une personne.
    pub group: bool,
    /// Nom affiché (`FN`). Vide à l'enregistrement : composé des parties du nom, de l'organisation ou de l'adresse.
    pub full_name: String,
    pub prefix: String,
    pub given: String,
    pub middle: String,
    pub family: String,
    pub suffix: String,
    pub nickname: String,
    pub org: String,
    pub department: String,
    pub title: String,
    pub emails: Vec<Labeled>,
    pub phones: Vec<Labeled>,
    pub addresses: Vec<PostalAddress>,
    pub urls: Vec<Labeled>,
    /// `AAAA-MM-JJ`, ou `--MM-JJ` sans l'année.
    pub birthday: Option<String>,
    pub note: String,
}

/// Propriétés Apple des groupes (iCloud, Contacts de macOS, en vCard 3.0).
const APPLE_KIND: &str = "X-ADDRESSBOOKSERVER-KIND";
const APPLE_MEMBER: &str = "X-ADDRESSBOOKSERVER-MEMBER";
/// Libellé libre d'Apple, rattaché à une propriété par un préfixe de groupe (`item1.EMAIL`, `item1.X-ABLabel`).
const APPLE_LABELS: [&str; 2] = ["X-ABLABEL", "X-ABADR"];

fn is_other(name: &P, wanted: &str) -> bool {
    matches!(name, P::Other(n) if n.eq_ignore_ascii_case(wanted))
}

/// Lit une suite de vCard (un fichier `.vcf` en contient souvent des centaines). Les entrées illisibles sont
/// sautées ; `max` borne le nombre de fiches.
pub fn parse_all(text: &str, max: usize) -> Vec<VCard> {
    let mut parser = calcard::Parser::new(text);
    let mut out = Vec::new();
    while out.len() < max {
        match parser.entry() {
            calcard::Entry::VCard(card) => out.push(card),
            calcard::Entry::Eof => break,
            _ => {}
        }
    }
    out
}

/// Fiche vide. vCard 3.0 pour un carnet distant (Google et Apple n'acceptent qu'elle), 4.0 sur cet appareil.
pub fn new_card(uid: &str, v3: bool) -> VCard {
    VCard {
        entries: vec![
            VCardEntry::new(P::Version).with_value(if v3 { "3.0" } else { "4.0" }.to_string()),
            VCardEntry::new(P::Uid).with_value(uid.to_string()),
        ],
    }
}

fn is_v4(card: &VCard) -> bool {
    card.version().unwrap_or_default() >= VCardVersion::V4_0
}

fn text(entry: &VCardEntry, i: usize) -> String {
    entry
        .values
        .get(i)
        .and_then(|v| v.as_text())
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn first_text(card: &VCard, prop: &P) -> String {
    card.property(prop).map(|e| text(e, 0)).unwrap_or_default()
}

/// Valeurs de `TYPE`, en minuscules (« HOME », « home », `TYPE=pref` de la 3.0…).
fn types(entry: &VCardEntry) -> impl Iterator<Item = String> + '_ {
    entry
        .parameters(&VCardParameterName::Type)
        .filter_map(|v| v.as_text())
        .map(str::to_ascii_lowercase)
}

fn label_of(entry: &VCardEntry) -> Label {
    let mut label = Label::Other;
    for t in types(entry) {
        label = match t.as_str() {
            "cell" | "mobile" | "iphone" => return Label::Mobile,
            "fax" => return Label::Fax,
            "home" => Label::Home,
            "work" => Label::Work,
            _ => label,
        };
    }
    label
}

fn pref_of(entry: &VCardEntry) -> bool {
    entry.parameters(&VCardParameterName::Pref).next().is_some()
        || types(entry).any(|t| t == "pref")
}

fn labeled(card: &VCard, prop: &P) -> Vec<Labeled> {
    card.properties(prop)
        .map(|e| Labeled {
            value: text(e, 0),
            label: label_of(e),
            pref: pref_of(e),
        })
        .filter(|l| !l.value.is_empty())
        .collect()
}

fn birthday(card: &VCard) -> Option<String> {
    let entry = card.property(&P::Bday)?;
    let d = match entry.values.first()? {
        VCardValue::PartialDateTime(d) => d.clone(),
        // En 3.0, une date sans année (`--MM-JJ`) reste du texte pour calcard.
        VCardValue::Text(t) => parse_birthday(t)?,
        _ => return None,
    };
    // Apple note une date sans année avec une année fictive (`X-APPLE-OMIT-YEAR=1604`).
    let omitted = entry
        .parameters(&VCardParameterName::Other("X-APPLE-OMIT-YEAR".into()))
        .filter_map(|v| v.as_text())
        .any(|y| d.year.is_some_and(|year| y.trim() == year.to_string()));
    let (month, day) = (d.month?, d.day?);
    Some(match d.year.filter(|_| !omitted) {
        Some(y) => format!("{y:04}-{month:02}-{day:02}"),
        None => format!("--{month:02}-{day:02}"),
    })
}

pub fn read(card: &VCard) -> ContactFields {
    let n = card.property(&P::N);
    let part = |i| n.map(|e| text(e, i)).unwrap_or_default();
    let org = card.property(&P::Org);
    ContactFields {
        group: is_group(card),
        full_name: first_text(card, &P::Fn),
        family: part(0),
        given: part(1),
        middle: part(2),
        prefix: part(3),
        suffix: part(4),
        nickname: first_text(card, &P::Nickname),
        org: org.map(|e| text(e, 0)).unwrap_or_default(),
        department: org.map(|e| text(e, 1)).unwrap_or_default(),
        title: first_text(card, &P::Title),
        emails: labeled(card, &P::Email),
        phones: labeled(card, &P::Tel),
        addresses: card
            .properties(&P::Adr)
            .map(|e| PostalAddress {
                street: text(e, 2),
                locality: text(e, 3),
                region: text(e, 4),
                postcode: text(e, 5),
                country: text(e, 6),
                label: label_of(e),
                pref: pref_of(e),
            })
            .filter(|a| !a.is_empty())
            .collect(),
        urls: labeled(card, &P::Url),
        birthday: birthday(card),
        note: card
            .property(&P::Note)
            .and_then(|e| e.values.first())
            .and_then(|v| v.as_text())
            .unwrap_or_default()
            .to_string(),
    }
}

pub fn is_group(card: &VCard) -> bool {
    card.entries.iter().any(|e| match &e.name {
        P::Kind => matches!(e.values.first(), Some(VCardValue::Kind(VCardKind::Group))),
        name if is_other(name, APPLE_KIND) => text(e, 0).eq_ignore_ascii_case("group"),
        _ => false,
    })
}

/// Nom affiché : `FN`, sinon composé (parties du nom, organisation, première adresse).
pub fn display_name(f: &ContactFields) -> String {
    let full = f.full_name.trim();
    if !full.is_empty() {
        return full.to_string();
    }
    let parts = [&f.prefix, &f.given, &f.middle, &f.family, &f.suffix]
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !parts.is_empty() {
        return parts;
    }
    [&f.org, &f.nickname]
        .into_iter()
        .chain(f.emails.iter().map(|e| &e.value))
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// UID d'un membre de groupe (`urn:uuid:…` ou l'UID nu).
fn member_uid(value: &str) -> &str {
    let v = value.trim();
    v.get(..9)
        .filter(|p| p.eq_ignore_ascii_case("urn:uuid:"))
        .map_or(v, |_| &v[9..])
}

/// UID des membres d'un groupe, dans l'ordre de la vCard.
pub fn members(card: &VCard) -> Vec<String> {
    card.entries
        .iter()
        .filter(|e| e.name == P::Member || is_other(&e.name, APPLE_MEMBER))
        .map(|e| member_uid(&text(e, 0)).to_string())
        .filter(|u| !u.is_empty())
        .collect()
}

/// Remplace les membres d'un groupe (`MEMBER` en 4.0, la variante d'Apple en 3.0).
pub fn set_members(card: &mut VCard, uids: &[String]) {
    card.entries
        .retain(|e| e.name != P::Member && !is_other(&e.name, APPLE_MEMBER));
    let name = if is_v4(card) {
        P::Member
    } else {
        P::Other(APPLE_MEMBER.to_string())
    };
    for uid in uids {
        card.entries
            .push(VCardEntry::new(name.clone()).with_value(format!("urn:uuid:{uid}")));
    }
}

/// Photo intégrée à la fiche (type, octets). Une photo désignée par une URL distante n'est jamais chargée (elle
/// signalerait la lecture de la fiche à son hébergeur) ; seules les images courantes sont servies.
pub fn photo(card: &VCard) -> Option<(&str, &[u8])> {
    card.properties(&P::Photo)
        .filter_map(|e| e.values.first()?.as_binary())
        .find_map(|d| {
            let mime = d.content_type.as_deref()?;
            let ok = PHOTO_TYPES
                .iter()
                .any(|(t, _)| t.eq_ignore_ascii_case(mime));
            (ok && !d.data.is_empty() && d.data.len() <= PHOTO_MAX)
                .then_some((mime, d.data.as_slice()))
        })
}

pub fn set_photo(card: &mut VCard, photo: Option<(String, Vec<u8>)>) {
    card.entries.retain(|e| e.name != P::Photo);
    if let Some((content_type, data)) = photo {
        card.entries.push(
            VCardEntry::new(P::Photo).with_value(VCardValue::Binary(Data {
                content_type: Some(content_type),
                data,
            })),
        );
    }
}

/// Propriétés que la fiche gère : réécrites à chaque enregistrement, tout le reste est gardé tel quel.
fn managed(name: &P) -> bool {
    matches!(
        name,
        P::Fn
            | P::N
            | P::Nickname
            | P::Org
            | P::Title
            | P::Email
            | P::Tel
            | P::Adr
            | P::Url
            | P::Bday
            | P::Note
            | P::Kind
            | P::Rev
    ) || is_other(name, APPLE_KIND)
}

fn type_param(label: Label) -> Option<VCardParameter> {
    let t = match label {
        Label::Home => VCardType::Home,
        Label::Work => VCardType::Work,
        Label::Mobile => VCardType::Cell,
        Label::Fax => VCardType::Fax,
        Label::Other => return None,
    };
    Some(VCardParameter::typ(t))
}

fn pref_param(v4: bool) -> VCardParameter {
    if v4 {
        VCardParameter::pref(1u32)
    } else {
        VCardParameter::new(
            VCardParameterName::Type,
            VCardParameterValue::Text("pref".into()),
        )
    }
}

fn entry(name: P, values: Vec<String>, label: Label, pref: bool, v4: bool) -> VCardEntry {
    let mut e =
        VCardEntry::new(name).with_values(values.into_iter().map(VCardValue::Text).collect());
    if let Some(p) = type_param(label) {
        e.add_param(p);
    }
    if pref {
        e.add_param(pref_param(v4));
    }
    e
}

fn parse_birthday(s: &str) -> Option<PartialDateTime> {
    let s = s.trim();
    let (year, rest) = match s.strip_prefix("--") {
        Some(rest) => (None, rest),
        None => {
            let (y, rest) = s.split_once('-')?;
            (Some(y.parse::<u16>().ok()?), rest)
        }
    };
    let (m, d) = rest.split_once('-')?;
    let (month, day) = (m.parse::<u8>().ok()?, d.parse::<u8>().ok()?);
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some(PartialDateTime {
        year,
        month: Some(month),
        day: Some(day),
        ..Default::default()
    })
}

/// Réécrit les propriétés gérées d'après la fiche ; garde tout le reste. `now` : horodatage de `REV` (secondes).
pub fn apply(card: &mut VCard, f: &ContactFields, now: i64) {
    let v4 = is_v4(card);
    // Libellés libres d'Apple rattachés à une propriété réécrite (`item1.X-ABLabel` de `item1.EMAIL`) : ils
    // désigneraient sinon une autre valeur.
    let orphaned: Vec<String> = card
        .entries
        .iter()
        .filter(|e| managed(&e.name))
        .filter_map(|e| e.group.clone())
        .collect();
    card.entries.retain(|e| {
        !managed(&e.name)
            && !(e.group.as_ref().is_some_and(|g| orphaned.contains(g))
                && APPLE_LABELS.iter().any(|l| is_other(&e.name, l)))
    });

    let mut push = |e: VCardEntry| card.entries.push(e);
    let one = |name: P, value: &str| {
        let v = value.trim();
        (!v.is_empty()).then(|| VCardEntry::new(name).with_value(v.to_string()))
    };
    if f.group {
        push(if v4 {
            VCardEntry::new(P::Kind).with_value(VCardKind::Group)
        } else {
            VCardEntry::new(P::Other(APPLE_KIND.into())).with_value("group".to_string())
        });
    }
    push(VCardEntry::new(P::Fn).with_value(display_name(f)));
    let n = [&f.family, &f.given, &f.middle, &f.prefix, &f.suffix];
    if !f.group && n.iter().any(|s| !s.trim().is_empty()) {
        push(
            VCardEntry::new(P::N).with_values(
                n.iter()
                    .map(|s| VCardValue::Text(s.trim().to_string()))
                    .collect(),
            ),
        );
    }
    if let Some(e) = one(P::Nickname, &f.nickname) {
        push(e);
    }
    if !f.org.trim().is_empty() || !f.department.trim().is_empty() {
        let mut values = vec![f.org.trim().to_string()];
        if !f.department.trim().is_empty() {
            values.push(f.department.trim().to_string());
        }
        push(
            VCardEntry::new(P::Org).with_values(values.into_iter().map(VCardValue::Text).collect()),
        );
    }
    if let Some(e) = one(P::Title, &f.title) {
        push(e);
    }
    for (prop, list) in [
        (P::Email, &f.emails),
        (P::Tel, &f.phones),
        (P::Url, &f.urls),
    ] {
        for l in list.iter().filter(|l| !l.value.trim().is_empty()) {
            push(entry(
                prop.clone(),
                vec![l.value.trim().to_string()],
                l.label,
                l.pref,
                v4,
            ));
        }
    }
    for a in f.addresses.iter().filter(|a| !a.is_empty()) {
        let values = [
            "",
            "",
            &a.street,
            &a.locality,
            &a.region,
            &a.postcode,
            &a.country,
        ]
        .iter()
        .map(|s| s.trim().to_string())
        .collect();
        push(entry(P::Adr, values, a.label, a.pref, v4));
    }
    if let Some(d) = f.birthday.as_deref().and_then(parse_birthday) {
        let value = match (d.year, d.month, d.day) {
            // calcard écrit `--MM-JJ` en 3.0 et n'en relit que le mois : forme compacte, relue entière.
            (None, Some(m), Some(day)) if !v4 => VCardValue::Text(format!("--{m:02}{day:02}")),
            _ => VCardValue::PartialDateTime(d),
        };
        push(VCardEntry::new(P::Bday).with_value(value));
    }
    if !f.note.trim().is_empty() {
        push(VCardEntry::new(P::Note).with_value(f.note.trim_end().to_string()));
    }
    push(
        VCardEntry::new(P::Rev).with_value(VCardValue::PartialDateTime(
            PartialDateTime::from_utc_timestamp(now),
        )),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPLE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//iPhone OS 17//EN\r\n\
N:Dupont;Jean;Paul;Dr;Jr\r\nFN:Dr Jean Dupont\r\nORG:ACME;Ventes;\r\nTITLE:Chef\r\n\
EMAIL;type=INTERNET;type=HOME;type=pref:jean@ex.fr\r\nitem1.EMAIL;type=INTERNET:j@work.fr\r\n\
item1.X-ABLabel:Boulot\r\nTEL;type=CELL;type=VOICE;type=pref:+33 6 00 00 00 00\r\n\
item2.ADR;type=HOME;type=pref:;;1 rue X\\nBat B;Paris;;75001;France\r\nBDAY:1980-05-04\r\n\
NOTE:Ligne1\\nLigne2\\, ok\r\nPHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQ\r\nX-SOCIALPROFILE;type=x:y\r\nUID:u-1\r\nEND:VCARD\r\n";

    fn one(text: &str) -> VCard {
        parse_all(text, 10).remove(0)
    }

    #[test]
    fn lit_une_fiche_apple() {
        let card = one(APPLE);
        let f = read(&card);
        assert_eq!(f.full_name, "Dr Jean Dupont");
        assert_eq!(
            (f.family.as_str(), f.given.as_str(), f.middle.as_str()),
            ("Dupont", "Jean", "Paul")
        );
        assert_eq!((f.prefix.as_str(), f.suffix.as_str()), ("Dr", "Jr"));
        assert_eq!(
            (f.org.as_str(), f.department.as_str(), f.title.as_str()),
            ("ACME", "Ventes", "Chef")
        );
        assert_eq!(
            f.emails,
            vec![
                Labeled {
                    value: "jean@ex.fr".into(),
                    label: Label::Home,
                    pref: true
                },
                Labeled {
                    value: "j@work.fr".into(),
                    label: Label::Other,
                    pref: false
                },
            ]
        );
        assert_eq!(f.phones[0].label, Label::Mobile);
        assert!(f.phones[0].pref);
        assert_eq!(f.addresses[0].street, "1 rue X\nBat B");
        assert_eq!(f.addresses[0].postcode, "75001");
        assert_eq!(f.addresses[0].country, "France");
        assert_eq!(f.birthday.as_deref(), Some("1980-05-04"));
        assert_eq!(f.note, "Ligne1\nLigne2, ok");
        assert!(!f.group);
        assert_eq!(photo(&card).map(|p| p.0), Some("image/jpeg"));
    }

    #[test]
    fn reecrit_sans_perdre_le_reste() {
        let mut card = one(APPLE);
        let mut f = read(&card);
        f.emails.remove(1);
        f.title = "Directeur".into();
        f.birthday = Some("--12-24".into());
        apply(&mut card, &f, 1_700_000_000);
        let text = card.to_string();
        // Gardés : version, photo, propriété inconnue, UID.
        assert!(text.contains("VERSION:3.0"), "{text}");
        assert!(text.contains("X-SOCIALPROFILE"), "{text}");
        assert!(text.contains("PHOTO"), "{text}");
        assert!(text.contains("UID:u-1"), "{text}");
        // Le libellé libre de l'adresse retirée part avec elle.
        assert!(!text.contains("X-ABLabel"), "{text}");
        assert!(!text.contains("j@work.fr"), "{text}");
        let again = read(&one(&text));
        assert_eq!(again.title, "Directeur");
        assert_eq!(again.birthday.as_deref(), Some("--12-24"));
        assert_eq!(again.emails.len(), 1);
        assert!(again.emails[0].pref, "TYPE=pref en 3.0 : {text}");
        assert_eq!(again.addresses, f.addresses);
        assert_eq!(again.note, f.note);
    }

    #[test]
    fn groupes_standard_et_apple() {
        let v4 = one("BEGIN:VCARD\r\nVERSION:4.0\r\nKIND:group\r\nFN:Equipe\r\nMEMBER:urn:uuid:abc\r\nMEMBER:def\r\nUID:g\r\nEND:VCARD\r\n");
        assert!(is_group(&v4));
        assert_eq!(members(&v4), ["abc", "def"]);
        let mut apple = one("BEGIN:VCARD\r\nVERSION:3.0\r\nX-ADDRESSBOOKSERVER-KIND:group\r\nFN:Amis\r\nX-ADDRESSBOOKSERVER-MEMBER:urn:uuid:abc\r\nUID:g2\r\nEND:VCARD\r\n");
        assert!(is_group(&apple));
        set_members(&mut apple, &["x".into(), "y".into()]);
        let text = apple.to_string();
        assert!(
            text.contains("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:x"),
            "{text}"
        );
        assert_eq!(members(&one(&text)), ["x", "y"]);
        let mut f = read(&apple);
        f.full_name = "Copains".into();
        apply(&mut apple, &f, 0);
        assert!(
            is_group(&one(&apple.to_string())),
            "le type de groupe survit"
        );
    }

    #[test]
    fn nouvelle_fiche_en_4() {
        let mut card = new_card("abc", false);
        let f = ContactFields {
            given: "Ada".into(),
            family: "Lovelace".into(),
            emails: vec![Labeled {
                value: " ada@ex.org ".into(),
                label: Label::Work,
                pref: true,
            }],
            addresses: vec![PostalAddress::default()],
            birthday: Some("1815-12-10".into()),
            ..Default::default()
        };
        apply(&mut card, &f, 0);
        let text = card.to_string();
        assert!(text.contains("FN:Ada Lovelace"), "{text}");
        assert!(text.contains("EMAIL;TYPE=WORK;PREF=1:ada@ex.org"), "{text}");
        assert!(!text.contains("ADR"), "adresse vide omise : {text}");
        let back = read(&one(&text));
        assert_eq!(back.birthday.as_deref(), Some("1815-12-10"));
        assert_eq!(back.emails[0].value, "ada@ex.org");
    }

    #[test]
    fn nom_affiche_de_repli() {
        let f = |org: &str, email: &str| ContactFields {
            org: org.into(),
            emails: vec![Labeled {
                value: email.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(display_name(&f("ACME", "a@b.c")), "ACME");
        assert_eq!(display_name(&f("", "a@b.c")), "a@b.c");
    }

    #[test]
    fn anniversaire_sans_annee_apple() {
        let card = one("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:X\r\nBDAY;X-APPLE-OMIT-YEAR=1604:1604-12-24\r\nEND:VCARD\r\n");
        assert_eq!(read(&card).birthday.as_deref(), Some("--12-24"));
    }

    #[test]
    fn anniversaires_invalides_ignores() {
        for bad in ["", "1980", "1980-13-01", "--00-10", "abc-01-01", "1980-05"] {
            assert!(parse_birthday(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn photo_distante_jamais_servie() {
        let card = one("BEGIN:VCARD\r\nVERSION:4.0\r\nFN:X\r\nPHOTO:https://tracker.example/p.jpg\r\nEND:VCARD\r\n");
        assert!(photo(&card).is_none());
    }

    #[test]
    fn fichier_borne() {
        let many = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:X\r\nEND:VCARD\r\n".repeat(5);
        assert_eq!(parse_all(&many, 3).len(), 3);
        assert_eq!(parse_all("pas une vcard", 3).len(), 0);
    }
}
