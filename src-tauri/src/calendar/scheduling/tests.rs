use super::*;
use crate::calendar::edit::{self, Fields, Scope, Timing};
use crate::calendar::ics::{Freq, Repeat};
use calcard::common::timezone::Tz;
use chrono::TimeZone;

/// Nos adresses.
const MINE: &dyn Fn(&str) -> bool = &|a| a == "moi@x.fr";

fn at(d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, d, 0, 0, 0)
        .single()
        .expect("date")
}

fn person(email: &str) -> Person {
    Person {
        email: email.into(),
        name: None,
    }
}

fn me() -> Person {
    Person {
        email: "moi@x.fr".into(),
        name: Some("Moi".into()),
    }
}

fn fields<'a>(
    summary: &'a str,
    repeat: Option<&'a Repeat>,
    who: &'a (Person, Vec<Person>),
) -> Fields<'a> {
    let paris: Tz = "Europe/Paris".parse().expect("fuseau");
    Fields {
        summary,
        location: None,
        description: None,
        url: None,
        timing: Timing::from_display(
            false,
            "2026-03-02T09:00",
            "2026-03-02T10:00",
            &paris,
            Some("Europe/Paris"),
        )
        .expect("heures"),
        repeat,
        alarms: &[],
        busy: true,
        attendees: Some((&who.0, &who.1)),
    }
}

fn weekly() -> Repeat {
    Repeat {
        freq: Freq::Weekly,
        interval: 1,
        count: Some(5),
        until: None,
        by_day: vec![],
        by_month_day: vec![],
    }
}

fn reread(text: &str) -> ICalendar {
    ICalendar::parse(text).expect("relu")
}

fn has(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim_end() == line)
}

#[test]
fn invitations_mises_a_jour_et_annulations() {
    let who = (me(), vec![person("Bob@Y.org"), person("carol@z.org")]);
    let r = weekly();
    let cal = edit::create("u1@envelope", &fields("Point", Some(&r), &who), at(1));

    // Création : une invitation aux deux participants, depuis notre adresse, sans nos alarmes.
    let sent = after_update(None, &[&cal], MINE, at(1));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].from, "moi@x.fr");
    assert_eq!(sent[0].to, ["bob@y.org", "carol@z.org"]);
    assert_eq!(sent[0].method, "REQUEST");
    assert!(has(&sent[0].ics, "METHOD:REQUEST"));
    assert!(!sent[0].ics.contains("BEGIN:VALARM"));
    let org = ics::master(&cal).expect("événement");
    assert_eq!(organizer(org).as_deref(), Some("moi@x.fr"));
    assert!(sent[0].ics.contains("PARTSTAT=NEEDS-ACTION"));

    // Une alarme changée seule : rien à envoyer.
    let alarms = [edit::Alarm { minutes: 10 }];
    let mut f = fields("Point", Some(&r), &who);
    f.alarms = &alarms;
    let edited = edit::update(&cal, None, Scope::All, &f, "x", at(2)).expect("modifié");
    assert!(after_update(Some(&cal), &[&edited.object], MINE, at(2)).is_empty());

    // Carol retirée, titre changé : mise à jour pour Bob, annulation pour Carol.
    let fewer = (me(), vec![person("bob@y.org")]);
    let edited = edit::update(
        &cal,
        None,
        Scope::All,
        &fields("Revue", Some(&r), &fewer),
        "x",
        at(3),
    )
    .expect("modifié");
    let sent = after_update(Some(&cal), &[&edited.object], MINE, at(3));
    assert_eq!(sent.len(), 2);
    assert_eq!(
        (sent[0].method, sent[0].to.clone()),
        ("REQUEST", vec!["bob@y.org".to_string()])
    );
    assert_eq!(
        (sent[1].method, sent[1].to.clone()),
        ("CANCEL", vec!["carol@z.org".to_string()])
    );
    assert!(sent[1].is_cancel());
    assert!(has(&sent[1].ics, "STATUS:CANCELLED"));

    // Une occurrence supprimée : son annulation, avec son RECURRENCE-ID.
    let rid = "20260309T090000";
    let kept = edit::delete(&cal, Some(rid), Scope::This, at(4)).expect("supprimée");
    let sent = after_delete(&cal, Some(rid), kept.as_ref(), MINE, at(4));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "CANCEL");
    assert!(has(
        &sent[0].ics,
        "RECURRENCE-ID;TZID=Europe/Paris:20260309T090000"
    ));
    assert!(!sent[0].ics.contains("RRULE:FREQ=WEEKLY"));

    // Les suivantes supprimées : la série raccourcie part en mise à jour.
    let kept = edit::delete(&cal, Some(rid), Scope::Following, at(4)).expect("coupée");
    let sent = after_delete(&cal, Some(rid), kept.as_ref(), MINE, at(4));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "REQUEST");

    // Tout l'événement : annulation pour tous.
    let sent = after_delete(&cal, None, None, MINE, at(4));
    assert_eq!(sent[0].to, ["bob@y.org", "carol@z.org"]);
    assert_eq!(sent[0].method, "CANCEL");

    // Sans participant : un simple événement, rien à envoyer.
    let alone = (me(), vec![]);
    let plain = edit::create("u2@envelope", &fields("Seul", None, &alone), at(1));
    assert!(after_update(None, &[&plain], MINE, at(1)).is_empty());
    assert!(ics::master(&plain).and_then(organizer).is_none());
}

#[test]
fn participants_gardent_leur_reponse() {
    let who = (me(), vec![person("bob@y.org")]);
    let cal = edit::create("u1@envelope", &fields("Point", None, &who), at(1));
    let reply = reread(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:u1@envelope\r\n\
DTSTAMP:20260102T000000Z\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:bob@y.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    // Une réponse au nom d'un autre est ignorée.
    assert!(apply_reply(&cal, &reply, "mallory@evil.org").is_none());
    let answered = apply_reply(&cal, &reply, "Bob@Y.org").expect("notée");
    assert!(answered.to_string().contains("PARTSTAT=ACCEPTED"));
    assert!(apply_reply(&answered, &reply, "bob@y.org").is_none());

    // Un nouveau participant n'efface pas la réponse de Bob.
    let more = (me(), vec![person("bob@y.org"), person("dan@w.org")]);
    let edited = edit::update(
        &answered,
        None,
        Scope::All,
        &fields("Point", None, &more),
        "x",
        at(3),
    )
    .expect("modifié");
    // Lignes dépliées (RFC 5545 § 3.1).
    let text = edited.object.to_string().replace("\r\n ", "");
    assert!(text.contains("PARTSTAT=ACCEPTED"));
    assert!(text.contains("PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:dan@w.org"));
}

const INVITE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//T//EN\r\n\
BEGIN:VEVENT\r\nUID:ext-1\r\nSEQUENCE:1\r\nDTSTAMP:20260101T080000Z\r\n\
DTSTART;TZID=Europe/Paris:20260302T090000\r\nDTEND;TZID=Europe/Paris:20260302T100000\r\n\
RRULE:FREQ=WEEKLY;COUNT=3\r\nSUMMARY:Comité\r\nORGANIZER:mailto:alice@a.org\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:moi@x.fr\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Cliquez ici\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn invitation_recue_rangee_puis_mise_a_jour() {
    let first = reread(INVITE);
    // Ajoutée sans l'alarme de l'expéditeur.
    let stored = merge_request(None, &first).expect("ajoutée");
    assert!(!stored.to_string().contains("VALARM"));
    // Organisée par quelqu'un d'autre : la modifier ici ne prévient personne.
    assert!(after_update(None, &[&stored], MINE, at(1)).is_empty());
    // La même, ou une plus ancienne : rien ne change.
    assert!(merge_request(Some(&stored), &first).is_none());

    // Notre réponse, puis une alarme à nous.
    let mut ours = stored.clone();
    record_reply(&mut ours, "moi@x.fr", Reply::Accepted);
    assert!(ours.to_string().contains("PARTSTAT=ACCEPTED"));
    let mi = ics::master_id(&ours).expect("événement");
    let mut with_alarm = reread(&ours.to_string().replace(
        "END:VEVENT",
        "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT",
    ));
    assert_eq!(edit::alarms(&with_alarm, mi as u32).len(), 1);

    // Version suivante : remplace l'objet, garde notre alarme.
    let next = reread(
        &INVITE
            .replace("SEQUENCE:1", "SEQUENCE:2")
            .replace("Comité", "Comité (salle 4)"),
    );
    let updated = merge_request(Some(&with_alarm), &next).expect("mise à jour");
    let text = updated.to_string();
    assert!(text.contains("Comité (salle 4)"));
    assert!(text.contains("TRIGGER:-PT15M"));
    assert!(!text.contains("Cliquez ici"));
    with_alarm = updated;

    // Une seule occurrence déplacée : exception ajoutée à la série.
    let moved = reread(
        &INVITE
            .replace("SEQUENCE:1", "SEQUENCE:3")
            .replace(
                "RRULE:FREQ=WEEKLY;COUNT=3\r\n",
                "RECURRENCE-ID;TZID=Europe/Paris:20260309T090000\r\n",
            )
            .replace("20260302T090000", "20260310T140000")
            .replace("20260302T100000", "20260310T150000"),
    );
    let merged = merge_request(Some(&with_alarm), &moved).expect("exception");
    let paris: Tz = "Europe/Paris".parse().expect("fuseau");
    let starts: Vec<String> = ics::occurrences(
        &merged,
        paris,
        at(1),
        Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(),
    )
    .iter()
    .map(|o| o.start.format("%m-%d %H:%M").to_string())
    .collect();
    assert_eq!(starts, ["03-02 09:00", "03-10 14:00", "03-16 09:00"]);
    assert!(merge_request(Some(&merged), &moved).is_none());

    // Annulation d'une occurrence, puis de tout l'événement.
    let cancel_one = reread(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ext-1\r\nSEQUENCE:4\r\n\
RECURRENCE-ID;TZID=Europe/Paris:20260316T090000\r\nDTSTART;TZID=Europe/Paris:20260316T090000\r\n\
STATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let cut = apply_cancel(&merged, &cancel_one).expect("exclue");
    let left = ics::occurrences(
        &cut,
        paris,
        at(1),
        Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(),
    );
    assert_eq!(left.len(), 2);
    let cancel_all = reread(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ext-1\r\nSEQUENCE:5\r\n\
STATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let gone = apply_cancel(&cut, &cancel_all).expect("annulée");
    assert_eq!(
        ics::master(&gone).and_then(|m| m.status()),
        Some(&ICalendarStatus::Cancelled)
    );
    assert!(apply_cancel(&gone, &cancel_all).is_none());
}
