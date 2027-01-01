use super::*;
use crate::calendar::ics::{occurrences, Occurrence, RepeatDay};

fn utc(y: i32, m: u32, d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, 0, 0, 0)
        .single()
        .expect("date")
}

fn paris() -> Tz {
    "Europe/Paris".parse().expect("fuseau")
}

fn now() -> DateTime<Utc> {
    utc(2026, 1, 1)
}

/// Occurrences d'un objet relu depuis son texte (comme en base), en heure de Paris, sur 2026.
fn occ(cal: &ICalendar) -> Vec<Occurrence> {
    let cal = ICalendar::parse(cal.to_string()).expect("relu");
    occurrences(&cal, paris(), utc(2026, 1, 1), utc(2027, 1, 1))
}

fn starts(cal: &ICalendar) -> Vec<String> {
    occ(cal)
        .iter()
        .map(|o| o.start.format("%m-%d %H:%M").to_string())
        .collect()
}

fn timing(start: &str, end: &str) -> Timing {
    Timing::from_display(false, start, end, &paris(), Some("Europe/Paris")).expect("heures")
}

fn fields<'a>(summary: &'a str, t: Timing, repeat: Option<&'a Repeat>) -> Fields<'a> {
    Fields {
        summary,
        location: None,
        description: None,
        url: None,
        timing: t,
        repeat,
        alarms: &[],
        busy: true,
        attendees: None,
    }
}

fn weekly(count: Option<u32>) -> Repeat {
    Repeat {
        freq: Freq::Weekly,
        interval: 1,
        count,
        until: None,
        by_day: vec![],
        by_month_day: vec![],
    }
}

/// Réunion du lundi 9 h, 5 fois à partir du 2 mars 2026.
fn series() -> ICalendar {
    let r = weekly(Some(5));
    create(
        "s@x",
        &fields(
            "Point",
            timing("2026-03-02T09:00", "2026-03-02T10:00"),
            Some(&r),
        ),
        now(),
    )
}

fn rid_of(cal: &ICalendar, n: usize) -> String {
    occ(cal)[n].rid.clone().expect("origine")
}

#[test]
fn creation_dans_un_autre_fuseau() {
    let ny: Tz = "America/New_York".parse().expect("fuseau");
    let t = Timing::from_display(
        false,
        "2026-03-02T09:00",
        "2026-03-02T10:30",
        &ny,
        Some("Europe/Paris"),
    )
    .expect("heures");
    assert_eq!(t.start.format("%H:%M").to_string(), "15:00");
    let alarms = [Alarm { minutes: 15 }, Alarm { minutes: -540 }];
    let f = Fields {
        alarms: &alarms,
        url: Some("https://exemple.fr/r"),
        ..fields("Réunion", t, None)
    };
    let cal = create("a@x", &f, now());
    let text = cal.to_string();
    assert!(
        text.contains("DTSTART;TZID=Europe/Paris:20260302T150000"),
        "{text}"
    );
    assert!(text.contains("BEGIN:VTIMEZONE"), "{text}");
    assert!(text.contains("TRIGGER:-PT15M"), "{text}");
    assert!(text.contains("TRIGGER:PT9H"), "{text}");
    assert!(text.contains("TRANSP:OPAQUE"), "{text}");
    let back = ICalendar::parse(&text).expect("relu");
    assert_eq!(
        alarms_of(&back),
        vec![Alarm { minutes: 15 }, Alarm { minutes: -540 }]
    );
    assert_eq!(starts(&cal), ["03-02 15:00"]);
    assert_eq!(occ(&cal)[0].rid, None);
}

fn alarms_of(cal: &ICalendar) -> Vec<Alarm> {
    alarms(cal, ics::master_id(cal).expect("événement") as u32)
}

#[test]
fn journee_entiere_en_date() {
    let t = Timing::from_display(
        true,
        "2026-05-01",
        "2026-05-03",
        &paris(),
        Some("Europe/Paris"),
    )
    .expect("dates");
    let cal = create("j@x", &fields("Pont", t, None), now());
    let text = cal.to_string();
    assert!(text.contains("DTSTART;VALUE=DATE:20260501"), "{text}");
    assert!(text.contains("DTEND;VALUE=DATE:20260503"), "{text}");
    assert!(!text.contains("VTIMEZONE"), "{text}");
    let o = &occ(&cal)[0];
    assert!(o.all_day);
    assert_eq!(o.end.format("%m-%d").to_string(), "05-03");
    assert!(Timing::from_display(true, "2026-05-01", "2026-05-01", &paris(), None).is_err());
}

#[test]
fn cette_occurrence() {
    let cal = series();
    let rid = rid_of(&cal, 2);
    assert_eq!(rid, "20260316T090000");
    let once = update(
        &cal,
        Some(&rid),
        Scope::This,
        &fields(
            "Point décalé",
            timing("2026-03-17T14:00", "2026-03-17T15:00"),
            None,
        ),
        "n@x",
        now(),
    )
    .expect("modifié");
    assert!(once.split.is_none());
    assert_eq!(
        starts(&once.object),
        [
            "03-02 09:00",
            "03-09 09:00",
            "03-17 14:00",
            "03-23 09:00",
            "03-30 09:00"
        ]
    );
    let o = &occ(&once.object)[2];
    assert_eq!(o.rid.as_deref(), Some("20260316T090000"));
    // Deuxième modification de la même occurrence : l'exception est reprise, pas dupliquée.
    let twice = update(
        &once.object,
        Some(&rid),
        Scope::This,
        &fields(
            "Point décalé",
            timing("2026-03-18T08:00", "2026-03-18T09:00"),
            None,
        ),
        "n@x",
        now(),
    )
    .expect("modifié");
    assert_eq!(starts(&twice.object)[2], "03-18 08:00");
    assert_eq!(twice.object.to_string().matches("RECURRENCE-ID").count(), 1);
}

#[test]
fn celle_ci_et_les_suivantes() {
    let cal = series();
    let rid = rid_of(&cal, 2);
    let r = weekly(Some(5));
    let out = update(
        &cal,
        Some(&rid),
        Scope::Following,
        &fields(
            "Nouveau point",
            timing("2026-03-16T11:00", "2026-03-16T12:00"),
            Some(&r),
        ),
        "suite@x",
        now(),
    )
    .expect("coupé");
    assert_eq!(starts(&out.object), ["03-02 09:00", "03-09 09:00"]);
    let tail = out.split.expect("suite");
    assert_eq!(starts(&tail), ["03-16 11:00", "03-23 11:00", "03-30 11:00"]);
    assert!(tail.to_string().contains("UID:suite@x"));
    assert!(tail.to_string().contains("SUMMARY:Nouveau point"));
    // Au premier jour : toute la série.
    let first = rid_of(&cal, 0);
    let all = update(
        &cal,
        Some(&first),
        Scope::Following,
        &fields(
            "Point",
            timing("2026-03-02T10:00", "2026-03-02T11:00"),
            Some(&r),
        ),
        "x@x",
        now(),
    )
    .expect("modifié");
    assert!(all.split.is_none());
    assert_eq!(starts(&all.object)[4], "03-30 10:00");
}

#[test]
fn suite_d_une_serie_sans_fin() {
    let r = weekly(None);
    let cal = create(
        "e@x",
        &fields(
            "Sport",
            timing("2026-03-02T18:00", "2026-03-02T19:00"),
            Some(&r),
        ),
        now(),
    );
    let rid = rid_of(&cal, 3);
    let out = update(
        &cal,
        Some(&rid),
        Scope::Following,
        &fields(
            "Sport",
            timing("2026-03-23T19:00", "2026-03-23T20:00"),
            Some(&r),
        ),
        "s2@x",
        now(),
    )
    .expect("coupé");
    assert_eq!(
        starts(&out.object),
        ["03-02 18:00", "03-09 18:00", "03-16 18:00"]
    );
    let tail = out.split.expect("suite");
    assert_eq!(starts(&tail)[..2], ["03-23 19:00", "03-30 19:00"]);
}

#[test]
fn toute_la_serie_deplacee_avec_ses_exceptions() {
    let cal = series();
    // Une exception de texte (heure inchangée) et une occurrence supprimée.
    let renamed = update(
        &cal,
        Some(&rid_of(&cal, 1)),
        Scope::This,
        &fields(
            "Point spécial",
            timing("2026-03-09T09:00", "2026-03-09T10:00"),
            None,
        ),
        "n@x",
        now(),
    )
    .expect("modifié")
    .object;
    let cut = delete(&renamed, Some(&rid_of(&renamed, 3)), Scope::This, now())
        .expect("supprimé")
        .expect("reste");
    assert_eq!(
        starts(&cut),
        ["03-02 09:00", "03-09 09:00", "03-16 09:00", "03-30 09:00"]
    );
    // On glisse la troisième d'une heure et demie plus tard, pour toute la série.
    let r = weekly(Some(5));
    let moved = update(
        &cut,
        Some(&rid_of(&cut, 2)),
        Scope::All,
        &fields(
            "Point",
            timing("2026-03-16T10:30", "2026-03-16T11:30"),
            Some(&r),
        ),
        "n@x",
        now(),
    )
    .expect("déplacé")
    .object;
    assert_eq!(
        starts(&moved),
        ["03-02 10:30", "03-09 10:30", "03-16 10:30", "03-30 10:30"]
    );
    let summaries: Vec<String> = occ(&moved)
        .iter()
        .map(|o| {
            let c = moved.component_by_id(o.comp).expect("composant");
            crate::invite::text(c, P::Summary).unwrap_or_default()
        })
        .collect();
    assert_eq!(summaries[1], "Point spécial");
    assert_eq!(summaries[0], "Point");
}

#[test]
fn textes_propages_aux_exceptions_inchangees() {
    let cal = series();
    let moved = update(
        &cal,
        Some(&rid_of(&cal, 1)),
        Scope::This,
        &fields(
            "Point",
            timing("2026-03-10T09:00", "2026-03-10T10:00"),
            None,
        ),
        "n@x",
        now(),
    )
    .expect("modifié")
    .object;
    let r = weekly(Some(5));
    let renamed = update(
        &moved,
        Some(&rid_of(&moved, 0)),
        Scope::All,
        &fields(
            "Revue",
            timing("2026-03-02T09:00", "2026-03-02T10:00"),
            Some(&r),
        ),
        "n@x",
        now(),
    )
    .expect("renommé")
    .object;
    let text = renamed.to_string();
    assert!(!text.contains("SUMMARY:Point"), "{text}");
    assert_eq!(starts(&renamed)[1], "03-10 09:00");
}

#[test]
fn suppressions() {
    let cal = series();
    let one = delete(&cal, Some(&rid_of(&cal, 1)), Scope::This, now())
        .expect("supprimé")
        .expect("reste");
    assert!(one
        .to_string()
        .contains("EXDATE;TZID=Europe/Paris:20260309T090000"));
    assert_eq!(starts(&one).len(), 4);
    let tail = delete(&cal, Some(&rid_of(&cal, 3)), Scope::Following, now())
        .expect("coupé")
        .expect("reste");
    assert_eq!(starts(&tail), ["03-02 09:00", "03-09 09:00", "03-16 09:00"]);
    assert!(
        delete(&cal, Some(&rid_of(&cal, 0)), Scope::Following, now())
            .expect("tout")
            .is_none()
    );
    assert!(delete(&cal, None, Scope::This, now())
        .expect("tout")
        .is_none());
}

#[test]
fn fin_de_repetition_au_jour_pres() {
    let r = Repeat {
        until: Some("2026-03-16".into()),
        by_day: vec![
            RepeatDay {
                nth: None,
                day: Weekday::Mo,
            },
            RepeatDay {
                nth: None,
                day: Weekday::We,
            },
        ],
        ..weekly(None)
    };
    // Tard le soir : en UTC, la fin tombe déjà le lendemain ; relue, elle reste au 16.
    let cal = create(
        "u@x",
        &fields(
            "Soir",
            timing("2026-03-02T23:30", "2026-03-02T23:45"),
            Some(&r),
        ),
        now(),
    );
    assert_eq!(
        starts(&cal),
        [
            "03-02 23:30",
            "03-04 23:30",
            "03-09 23:30",
            "03-11 23:30",
            "03-16 23:30"
        ]
    );
    let back = ICalendar::parse(cal.to_string()).expect("relu");
    let m = ics::master(&back).expect("événement");
    let read = ics::repeat(ics::rrule(m).expect("règle"), &paris());
    assert_eq!(read, r);
}

#[test]
fn fuseau_decrit_pour_les_autres_agendas() {
    let text = vtimezone("Europe/Paris", 2026).expect("fuseau");
    assert!(text.contains("BEGIN:DAYLIGHT\r\nDTSTART:20260329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200"), "{text}");
    assert!(text.contains("BEGIN:STANDARD\r\nDTSTART:20261025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100"), "{text}");
    let tokyo = vtimezone("Asia/Tokyo", 2026).expect("fuseau");
    assert!(
        tokyo.contains("TZOFFSETFROM:+0900\r\nTZOFFSETTO:+0900"),
        "{tokyo}"
    );
    assert!(ICalendar::parse(&text).is_ok());
    assert!(vtimezone("Nulle/Part", 2026).is_none());
}

#[test]
fn proprietes_inconnues_gardees() {
    let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:k@x\r\nDTSTART:20260302T090000\r\nDTEND:20260302T100000\r\nSUMMARY:A\r\nCATEGORIES:Travail\r\nX-APPLE-TRAVEL-ADVISORY-BEHAVIOR:AUTOMATIC\r\nBEGIN:VALARM\r\nACTION:EMAIL\r\nTRIGGER:-PT1H\r\nSUMMARY:x\r\nDESCRIPTION:x\r\nATTENDEE:mailto:a@x\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let cal = ICalendar::parse(text).expect("lu");
    let f = Fields {
        alarms: &[Alarm { minutes: 10 }],
        ..fields(
            "B",
            Timing::from_display(
                false,
                "2026-03-02T10:00",
                "2026-03-02T11:00",
                &paris(),
                None,
            )
            .expect("heures"),
            None,
        )
    };
    let out = update(&cal, None, Scope::All, &f, "n@x", now())
        .expect("modifié")
        .object
        .to_string();
    assert!(out.contains("CATEGORIES:Travail"), "{out}");
    assert!(out.contains("X-APPLE-TRAVEL-ADVISORY-BEHAVIOR"), "{out}");
    assert!(out.contains("ACTION:EMAIL"), "{out}");
    assert!(out.contains("TRIGGER:-PT10M"), "{out}");
    assert!(out.contains("DTSTART:20260302T100000"), "{out}");
    assert!(out.contains("SEQUENCE:1"), "{out}");
}
