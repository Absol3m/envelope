//! Objets iCalendar de l'agenda côté application : règle de répétition décrite pour l'interface, découpage d'un
//! fichier importé en un objet par UID, fusion pour l'export. Le dépliage des occurrences et l'index sont dans
//! `envelope_core::calendar::ics` (partagés avec le serveur MCP), ré-exportés ici.

use std::collections::{HashMap, HashSet};

use calcard::common::timezone::Tz;
use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarFrequency, ICalendarProperty,
    ICalendarRecurrenceRule, ICalendarWeekday,
};
use chrono::TimeZone;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use envelope_core::calendar::ics::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, rename = "RepeatFreq")]
#[serde(rename_all = "lowercase")]
pub enum Freq {
    Yearly,
    Monthly,
    Weekly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum Weekday {
    #[serde(rename = "MO")]
    Mo,
    #[serde(rename = "TU")]
    Tu,
    #[serde(rename = "WE")]
    We,
    #[serde(rename = "TH")]
    Th,
    #[serde(rename = "FR")]
    Fr,
    #[serde(rename = "SA")]
    Sa,
    #[serde(rename = "SU")]
    Su,
}

/// Jour d'une règle : `nth` 1 pour « le premier », -1 pour « le dernier » ; `None` : chaque semaine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RepeatDay {
    pub nth: Option<i16>,
    pub day: Weekday,
}

/// Règle de répétition, telle que l'interface la décrit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Repeat {
    pub freq: Freq,
    pub interval: u16,
    pub count: Option<u32>,
    /// Dernier jour (inclus), `AAAA-MM-JJ`, dans le fuseau de l'événement.
    pub until: Option<String>,
    pub by_day: Vec<RepeatDay>,
    pub by_month_day: Vec<i8>,
}

/// `tz` : fuseau du début de l'événement (un `UNTIL` en UTC y est ramené pour en prendre le jour).
pub fn repeat(r: &ICalendarRecurrenceRule, tz: &Tz) -> Repeat {
    let freq = match r.freq {
        ICalendarFrequency::Yearly => Freq::Yearly,
        ICalendarFrequency::Monthly => Freq::Monthly,
        ICalendarFrequency::Weekly => Freq::Weekly,
        ICalendarFrequency::Daily => Freq::Daily,
        ICalendarFrequency::Hourly => Freq::Hourly,
        ICalendarFrequency::Minutely => Freq::Minutely,
        ICalendarFrequency::Secondly => Freq::Secondly,
    };
    let day = |w: &ICalendarWeekday| match w {
        ICalendarWeekday::Monday => Weekday::Mo,
        ICalendarWeekday::Tuesday => Weekday::Tu,
        ICalendarWeekday::Wednesday => Weekday::We,
        ICalendarWeekday::Thursday => Weekday::Th,
        ICalendarWeekday::Friday => Weekday::Fr,
        ICalendarWeekday::Saturday => Weekday::Sa,
        ICalendarWeekday::Sunday => Weekday::Su,
    };
    Repeat {
        freq,
        interval: r.interval.unwrap_or(1).max(1),
        count: r.count,
        until: r.until.as_ref().and_then(|u| {
            let at = wall(u)?;
            let local = if u.tz_hour.is_some() && !matches!(tz, Tz::Floating) {
                tz.from_utc_datetime(&at).naive_local()
            } else {
                at
            };
            Some(local.format("%Y-%m-%d").to_string())
        }),
        by_day: r
            .byday
            .iter()
            .map(|d| RepeatDay {
                nth: d.ordwk,
                day: day(&d.weekday),
            })
            .collect(),
        by_month_day: r.bymonthday.clone(),
    }
}

fn copy(from: &ICalendar, id: u32, into: &mut ICalendar) -> Option<u32> {
    let c = from.components.get(id as usize)?;
    let new_id = into.components.len() as u32;
    into.components.push(ICalendarComponent {
        component_type: c.component_type.clone(),
        entries: c.entries.clone(),
        component_ids: vec![],
    });
    for child in &c.component_ids {
        if let Some(cid) = copy(from, *child, into) {
            into.components[new_id as usize].component_ids.push(cid);
        }
    }
    Some(new_id)
}

/// Un objet par UID (un fichier exporté en contient souvent des milliers), avec les fuseaux du fichier. Seuls les
/// événements sont gardés (les tâches et notes ne sont pas encore gérées). `METHOD` est retiré : ce n'est plus un
/// message d'invitation.
pub fn split(cal: &ICalendar) -> Vec<(String, ICalendar)> {
    let Some(root) = cal.components.first() else {
        return vec![];
    };
    let mut groups: Vec<(String, Vec<u32>)> = Vec::new();
    let mut by_uid: HashMap<&str, usize> = HashMap::new();
    for id in &root.component_ids {
        let Some(c) = cal.components.get(*id as usize).filter(|c| is_event(c)) else {
            continue;
        };
        let Some(uid) = c.uid().map(str::trim).filter(|u| !u.is_empty()) else {
            continue;
        };
        match by_uid.get(uid) {
            Some(&i) => groups[i].1.push(*id),
            None => {
                by_uid.insert(uid, groups.len());
                groups.push((uid.to_string(), vec![*id]));
            }
        }
    }
    let zones: Vec<(String, u32)> = root
        .component_ids
        .iter()
        .filter_map(|id| {
            let c = cal.components.get(*id as usize)?;
            (c.component_type == ICalendarComponentType::VTimezone)
                .then(|| text(c, ICalendarProperty::Tzid))
                .flatten()
                .map(|tzid| (tzid, *id))
        })
        .collect();
    groups
        .into_iter()
        .map(|(uid, ids)| {
            let mut one = ICalendar {
                components: vec![ICalendarComponent {
                    component_type: ICalendarComponentType::VCalendar,
                    entries: root
                        .entries
                        .iter()
                        .filter(|e| e.name != ICalendarProperty::Method)
                        .cloned()
                        .collect(),
                    component_ids: vec![],
                }],
            };
            for id in ids {
                if let Some(new_id) = copy(cal, id, &mut one) {
                    one.components[0].component_ids.push(new_id);
                }
            }
            // Les seuls fuseaux que l'objet nomme (un export d'Outlook en porte des dizaines).
            let used: HashSet<&str> = one
                .components
                .iter()
                .flat_map(|c| c.entries.iter().filter_map(|e| e.tz_id()))
                .collect();
            let wanted: Vec<u32> = zones
                .iter()
                .filter(|(tzid, _)| used.contains(tzid.as_str()))
                .map(|(_, id)| *id)
                .collect();
            for id in wanted {
                if let Some(new_id) = copy(cal, id, &mut one) {
                    one.components[0].component_ids.push(new_id);
                }
            }
            (uid, one)
        })
        .collect()
}

/// En-tête des objets créés ici.
pub const PRODID: &str = "-//Envelope//Envelope//EN";
const EMPTY: &str =
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Envelope//Envelope//EN\r\nEND:VCALENDAR\r\n";

fn empty() -> ICalendar {
    ICalendar::parse(EMPTY).unwrap_or_default()
}

/// Un seul `VCALENDAR` pour tous ces objets (export) : les fuseaux de même nom n'y sont mis qu'une fois.
pub fn merge(objects: &[ICalendar]) -> ICalendar {
    let mut out = empty();
    let mut tzids = std::collections::HashSet::new();
    for cal in objects {
        let Some(root) = cal.components.first() else {
            continue;
        };
        for id in &root.component_ids {
            let Some(c) = cal.components.get(*id as usize) else {
                continue;
            };
            if c.component_type == ICalendarComponentType::VTimezone
                && !tzids.insert(text(c, ICalendarProperty::Tzid))
            {
                continue;
            }
            if let Some(new_id) = copy(cal, *id, &mut out) {
                out.components[0].component_ids.push(new_id);
            }
        }
    }
    out
}

/// Tous les objets d'un fichier (plusieurs `VCALENDAR` possibles), au plus `max`.
pub fn parse_file(text: &str, max: usize) -> Vec<(String, ICalendar)> {
    parse_feed(text, max).objects
}

/// Fichier lu : ses objets, et ce que son premier `VCALENDAR` dit de lui-même (agenda publié).
pub struct Feed {
    pub objects: Vec<(String, ICalendar)>,
    /// `X-WR-CALNAME`.
    pub name: Option<String>,
    /// `X-APPLE-CALENDAR-COLOR`.
    pub color: Option<String>,
}

pub fn parse_feed(input: &str, max: usize) -> Feed {
    let mut parser = calcard::Parser::new(input);
    let mut feed = Feed {
        objects: Vec::new(),
        name: None,
        color: None,
    };
    let mut first = true;
    while feed.objects.len() < max {
        match parser.entry() {
            calcard::Entry::ICalendar(cal) => {
                if std::mem::take(&mut first) {
                    let root = &cal.components[0];
                    let x = |name: &str| text(root, ICalendarProperty::Other(name.to_string()));
                    feed.name = x("X-WR-CALNAME");
                    feed.color = x("X-APPLE-CALENDAR-COLOR");
                }
                feed.objects.extend(split(&cal));
            }
            calcard::Entry::Eof => break,
            _ => {}
        }
    }
    feed.objects.truncate(max);
    feed
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn utc(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[test]
    fn regle_decrite_pour_l_interface() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:w1\r\nDTSTART;TZID=Europe/Paris:20260105T090000\r\nRRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20260302T080000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let cal = ICalendar::parse(text).unwrap();
        let paris: Tz = "Europe/Paris".parse().unwrap();
        let r = repeat(rrule(master(&cal).unwrap()).unwrap(), &paris);
        assert_eq!(
            (r.freq, r.interval, r.until.as_deref(), r.by_day),
            (
                Freq::Weekly,
                1,
                Some("2026-03-02"),
                vec![RepeatDay {
                    nth: None,
                    day: Weekday::Mo
                }]
            )
        );
    }

    #[test]
    fn decoupage_par_uid() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:PUBLISH\r\nBEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=W. Europe Standard Time:20260101T100000\r\nSUMMARY:A\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nUID:t\r\nEND:VTODO\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART:20260102T100000Z\r\nSUMMARY:B\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let parts = parse_file(text, 10);
        let uids: Vec<&str> = parts.iter().map(|(u, _)| u.as_str()).collect();
        assert_eq!(uids, ["a", "b"]);
        let a = parts[0].1.to_string();
        assert!(
            a.contains("BEGIN:VALARM")
                && a.contains("TZID:W. Europe Standard Time")
                && !a.contains("METHOD"),
            "{a}"
        );
        // Relu : le fuseau propre au fichier s'applique (10 h à +01:00 = 9 h UTC).
        let again = ICalendar::parse(&a).unwrap();
        assert_eq!(
            index(&again).first_start,
            Some(utc(2026, 1, 1).timestamp() + 9 * 3600)
        );
        // Export : un seul VCALENDAR, le fuseau une fois.
        let all: Vec<ICalendar> = parts.into_iter().map(|(_, c)| c).collect();
        let merged = merge(&all).to_string();
        assert_eq!(merged.matches("BEGIN:VCALENDAR").count(), 1);
        assert_eq!(merged.matches("BEGIN:VEVENT").count(), 2);
        assert_eq!(
            merged.matches("TZID:W. Europe Standard Time\r\n").count(),
            1,
            "{merged}"
        );
    }
}
