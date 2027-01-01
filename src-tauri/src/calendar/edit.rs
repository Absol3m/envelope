//! Écriture des événements (#14, A2) : création, modification, déplacement et suppression d'un événement, d'une
//! occurrence (« cette occurrence »), de la suite d'une série (« celle-ci et les suivantes ») ou de toute la série.
//!
//! Tout se fait sur l'objet iCalendar (calcard) : seules les propriétés que l'interface édite sont réécrites, les
//! autres (catégories, pièces jointes, propriétés `X-`, alarmes qu'on ne sait pas montrer…) sont gardées.
//!
//! Identité d'une occurrence : son origine (`RECURRENCE-ID`, RFC 5545 § 3.8.4.4), le début que la règle lui donne,
//! même si une exception l'a déplacée. Elle circule sous sa forme iCalendar (`20260301T090000`, `…Z`, `20260301`),
//! dans le fuseau du début de la série ; on la compare par instant (`key`).

use calcard::common::timezone::Tz;
use calcard::common::PartialDateTime;
use calcard::icalendar::{
    ICalendar, ICalendarAction, ICalendarComponent, ICalendarComponentType, ICalendarDay,
    ICalendarDuration, ICalendarEntry, ICalendarFrequency, ICalendarParameter,
    ICalendarParameterName, ICalendarParameterValue, ICalendarProperty, ICalendarRecurrenceRule,
    ICalendarRelated, ICalendarTransparency, ICalendarValue, ICalendarValueType, ICalendarWeekday,
    Uri,
};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ics::{self, wall, Freq, Repeat, Weekday};
use crate::error::{AppError, Result};

type P = ICalendarProperty;

/// Portée d'une modification ou d'une suppression dans une série.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
#[ts(export, rename = "EditScope")]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    This,
    Following,
    All,
}

/// Rappel (`VALARM` affiché) relatif au début de l'événement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Alarm {
    /// Minutes avant le début ; négatif : après (journée entière : 9 h le jour même = -540).
    pub minutes: i32,
}

/// Forme des dates d'un événement (celle de son `DTSTART`) : les `RECURRENCE-ID`, `EXDATE` et `UNTIL` la suivent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    Date,
    Floating,
    Utc,
    Zoned(String),
}

impl Form {
    pub fn of(entry: Option<&ICalendarEntry>) -> Form {
        let Some(e) = entry else {
            return Form::Floating;
        };
        let value = e
            .values
            .first()
            .and_then(ICalendarValue::as_partial_date_time);
        match (value, e.tz_id()) {
            (Some(d), _) if !d.has_time() => Form::Date,
            (_, Some(tz)) => Form::Zoned(tz.to_string()),
            (Some(d), None) if d.tz_hour.is_some() => Form::Utc,
            _ => Form::Floating,
        }
    }

    pub fn tz(&self, cal: &ICalendar) -> Tz {
        match self {
            Form::Zoned(name) => cal.build_tz_resolver().resolve_or_default(Some(name)),
            Form::Utc => Tz::UTC,
            _ => Tz::Floating,
        }
    }

    /// Valeur iCalendar d'une heure murale de cette forme (UTC : l'instant en UTC).
    pub(crate) fn value(&self, at: NaiveDateTime) -> PartialDateTime {
        let mut d = PartialDateTime {
            year: u16::try_from(at.year()).ok(),
            month: u8::try_from(at.month()).ok(),
            day: u8::try_from(at.day()).ok(),
            ..Default::default()
        };
        if *self != Form::Date {
            (d.hour, d.minute, d.second) = (
                u8::try_from(at.hour()).ok(),
                u8::try_from(at.minute()).ok(),
                u8::try_from(at.second()).ok(),
            );
        }
        if *self == Form::Utc {
            (d.tz_hour, d.tz_minute) = (Some(0), Some(0));
        }
        d
    }

    fn entry(&self, prop: ICalendarProperty, at: NaiveDateTime) -> ICalendarEntry {
        let e = ICalendarEntry::new(prop).with_value(self.value(at));
        match self {
            Form::Date => e.with_param(ICalendarParameter::value(ICalendarValueType::Date)),
            Form::Zoned(tz) => e.with_param(ICalendarParameter::tzid(tz.clone())),
            _ => e,
        }
    }

    /// Texte d'une origine d'occurrence (`rid`).
    pub fn text(&self, at: NaiveDateTime) -> String {
        match self {
            Form::Date => at.format("%Y%m%d").to_string(),
            Form::Utc => at.format("%Y%m%dT%H%M%SZ").to_string(),
            _ => at.format("%Y%m%dT%H%M%S").to_string(),
        }
    }
}

fn parse_text(text: &str) -> Option<(NaiveDateTime, bool)> {
    let (body, utc) = match text.strip_suffix('Z') {
        Some(b) => (b, true),
        None => (text, false),
    };
    let at = NaiveDateTime::parse_from_str(body, "%Y%m%dT%H%M%S")
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(body, "%Y%m%d")
                .ok()
                .map(|d| d.and_time(chrono::NaiveTime::MIN))
        })?;
    Some((at, utc))
}

/// Instant (UTC) d'une heure murale dans ce fuseau ; heure flottante ou date : l'heure murale lue comme UTC.
fn instant_in(tz: &Tz, at: NaiveDateTime) -> NaiveDateTime {
    if matches!(tz, Tz::Floating) {
        return at;
    }
    tz.from_local_datetime(&at)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(at + TimeDelta::hours(1)))
                .earliest()
        })
        .map_or(at, |d| d.naive_utc())
}

/// Heure murale, dans ce fuseau, d'un instant rendu par `instant_in`.
fn wall_in(tz: &Tz, key: NaiveDateTime) -> NaiveDateTime {
    if matches!(tz, Tz::Floating) {
        return key;
    }
    tz.from_utc_datetime(&key).naive_local()
}

/// Clé de comparaison d'une date d'un composant (`RECURRENCE-ID`, `EXDATE`…) : l'instant, ou l'heure murale.
fn entry_key(cal: &ICalendar, e: &ICalendarEntry) -> Option<NaiveDateTime> {
    let at = wall(e.values.first()?.as_partial_date_time()?)?;
    Some(instant_in(&Form::of(Some(e)).tz(cal), at))
}

/// `RECURRENCE-ID` d'une origine d'occurrence (`Form::text`) dans la forme de la série.
pub(crate) fn rid_entry(form: &Form, rid: &str) -> Option<ICalendarEntry> {
    let (at, utc) = parse_text(rid)?;
    Some(if utc {
        Form::Utc.entry(P::RecurrenceId, at)
    } else {
        form.entry(P::RecurrenceId, at)
    })
}

/// Clé d'une origine d'occurrence, lue dans la forme de la série.
fn rid_key(cal: &ICalendar, form: &Form, rid: &str) -> Option<NaiveDateTime> {
    let (at, utc) = parse_text(rid)?;
    Some(if utc {
        at
    } else {
        instant_in(&form.tz(cal), at)
    })
}

/// Champs qu'édite l'interface, prêts à écrire.
#[derive(Clone)]
pub struct Fields<'a> {
    pub summary: &'a str,
    pub location: Option<&'a str>,
    pub description: Option<&'a str>,
    pub url: Option<&'a str>,
    pub timing: Timing,
    pub repeat: Option<&'a Repeat>,
    pub alarms: &'a [Alarm],
    pub busy: bool,
    /// Événement qu'on organise : notre adresse (organisateur) et les participants ; `None` : inchangés.
    pub attendees: Option<(&'a crate::invite::Person, &'a [crate::invite::Person])>,
}

/// Début et fin (exclue) dans la forme voulue : dates à minuit (journée entière), heures murales du fuseau, ou
/// heures flottantes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    pub form: Form,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
}

fn invalid_times() -> AppError {
    AppError::Invalid(msg!("calendar.times", "the event must end after it starts"))
}

impl Timing {
    /// Depuis l'interface : dates (`AAAA-MM-JJ`) ou heures murales (`AAAA-MM-JJTHH:MM`) du fuseau d'affichage,
    /// rendues dans le fuseau de l'événement (`None` : heure flottante).
    pub fn from_display(
        all_day: bool,
        start: &str,
        end: &str,
        display: &Tz,
        zone: Option<&str>,
    ) -> Result<Timing> {
        let bad = |text: &str| {
            AppError::Invalid(msg!("calendar.date", "invalid date: {date}", date = text))
        };
        if all_day {
            let day = |t: &str| {
                NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .map(|d| d.and_time(chrono::NaiveTime::MIN))
                    .map_err(|_| bad(t))
            };
            let (start, end) = (day(start)?, day(end)?);
            if end <= start {
                return Err(invalid_times());
            }
            return Ok(Timing {
                form: Form::Date,
                start,
                end,
            });
        }
        let time = |t: &str| NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").map_err(|_| bad(t));
        let (start, end) = (time(start)?, time(end)?);
        if end < start {
            return Err(invalid_times());
        }
        let Some(zone) = zone else {
            return Ok(Timing {
                form: Form::Floating,
                start,
                end,
            });
        };
        let tz: Tz = zone.parse().map_err(|_| {
            AppError::Invalid(msg!(
                "calendar.timezone",
                "unknown time zone: {zone}",
                zone = zone
            ))
        })?;
        let shift = |at| wall_in(&tz, instant_in(display, at));
        Ok(Timing {
            form: if tz.is_utc() {
                Form::Utc
            } else {
                Form::Zoned(zone.to_string())
            },
            start: shift(start),
            end: shift(end),
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Propriétés

fn remove(c: &mut ICalendarComponent, props: &[ICalendarProperty]) {
    c.entries.retain(|e| !props.contains(&e.name));
}

fn set_text(c: &mut ICalendarComponent, prop: ICalendarProperty, value: Option<&str>) {
    remove(c, std::slice::from_ref(&prop));
    if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
        if prop == P::Url {
            c.entries.push(
                ICalendarEntry::new(prop).with_value(ICalendarValue::Uri(Uri::Location(v.into()))),
            );
        } else {
            c.add_property(prop, v.to_string());
        }
    }
}

fn set_times(c: &mut ICalendarComponent, t: &Timing) {
    remove(c, &[P::Dtstart, P::Dtend, P::Duration]);
    c.entries.push(t.form.entry(P::Dtstart, t.start));
    c.entries.push(t.form.entry(P::Dtend, t.end));
}

fn weekday(w: Weekday) -> ICalendarWeekday {
    match w {
        Weekday::Mo => ICalendarWeekday::Monday,
        Weekday::Tu => ICalendarWeekday::Tuesday,
        Weekday::We => ICalendarWeekday::Wednesday,
        Weekday::Th => ICalendarWeekday::Thursday,
        Weekday::Fr => ICalendarWeekday::Friday,
        Weekday::Sa => ICalendarWeekday::Saturday,
        Weekday::Su => ICalendarWeekday::Sunday,
    }
}

/// `UNTIL` du dernier jour `until` (inclus) : dans la forme du début (RFC 5545 : date, ou UTC s'il a un fuseau).
fn until_value(form: &Form, tz: &Tz, last_day: NaiveDate) -> PartialDateTime {
    let end_of_day = last_day.and_hms_opt(23, 59, 59).unwrap_or_default();
    match form {
        Form::Date => Form::Date.value(end_of_day),
        Form::Floating => Form::Floating.value(end_of_day),
        Form::Utc | Form::Zoned(_) => Form::Utc.value(instant_in(tz, end_of_day)),
    }
}

/// Règle iCalendar d'une répétition décrite par l'interface ; les parties qu'elle ne montre pas (`BYSETPOS`,
/// `BYMONTH`…) sont reprises de l'ancienne règle quand le rythme ne change pas.
fn rule(
    r: &Repeat,
    old: Option<&ICalendarRecurrenceRule>,
    form: &Form,
    tz: &Tz,
) -> ICalendarRecurrenceRule {
    let freq = match r.freq {
        Freq::Yearly => ICalendarFrequency::Yearly,
        Freq::Monthly => ICalendarFrequency::Monthly,
        Freq::Weekly => ICalendarFrequency::Weekly,
        Freq::Daily => ICalendarFrequency::Daily,
        Freq::Hourly => ICalendarFrequency::Hourly,
        Freq::Minutely => ICalendarFrequency::Minutely,
        Freq::Secondly => ICalendarFrequency::Secondly,
    };
    let mut out =
        old.filter(|o| o.freq == freq)
            .cloned()
            .unwrap_or_else(|| ICalendarRecurrenceRule {
                freq,
                until: None,
                count: None,
                interval: None,
                bysecond: vec![],
                byminute: vec![],
                byhour: vec![],
                byday: vec![],
                bymonthday: vec![],
                byyearday: vec![],
                byweekno: vec![],
                bymonth: vec![],
                bysetpos: vec![],
                wkst: None,
                rscale: None,
                skip: None,
            });
    out.interval = (r.interval > 1).then_some(r.interval);
    out.count = r.count.filter(|&n| n > 0);
    out.until = match (&r.until, out.count) {
        (Some(day), None) => NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .ok()
            .map(|d| until_value(form, tz, d)),
        _ => None,
    };
    out.byday = r
        .by_day
        .iter()
        .map(|d| ICalendarDay {
            ordwk: d.nth,
            weekday: weekday(d.day),
        })
        .collect();
    out.bymonthday.clone_from(&r.by_month_day);
    out
}

fn set_rule(c: &mut ICalendarComponent, rule: Option<ICalendarRecurrenceRule>) {
    match rule {
        Some(r) => {
            remove(c, &[P::Rrule]);
            c.add_property(P::Rrule, r);
        }
        None => remove(c, &[P::Rrule, P::Rdate, P::Exdate]),
    }
}

fn set_busy(c: &mut ICalendarComponent, busy: bool) {
    remove(c, &[P::Transp]);
    c.add_property(
        P::Transp,
        if busy {
            ICalendarTransparency::Opaque
        } else {
            ICalendarTransparency::Transparent
        },
    );
}

/// Déclencheur d'un rappel `minutes` avant le début (négatif : après).
fn trigger(minutes: i32) -> ICalendarDuration {
    let m = minutes.unsigned_abs();
    ICalendarDuration {
        neg: minutes > 0,
        weeks: 0,
        days: m / 1440,
        hours: m % 1440 / 60,
        minutes: m % 60,
        seconds: 0,
    }
}

/// Rappel qu'on sait montrer : affiché ou sonore, relatif au début.
fn alarm_minutes(a: &ICalendarComponent) -> Option<i32> {
    let action = a
        .property(&P::Action)
        .and_then(|e| e.values.first())
        .cloned();
    if !matches!(
        action,
        Some(ICalendarValue::Action(
            ICalendarAction::Display | ICalendarAction::Audio
        ))
    ) {
        return None;
    }
    let trigger = a.property(&P::Trigger)?;
    if matches!(
        trigger.parameter(&ICalendarParameterName::Related),
        Some(ICalendarParameterValue::Related(ICalendarRelated::End))
    ) {
        return None;
    }
    match trigger.values.first()? {
        ICalendarValue::Duration(d) => i32::try_from(-d.as_seconds().div_euclid(60)).ok(),
        _ => None,
    }
}

/// Rappels relatifs au début d'un composant (en minutes avant), dans l'ordre.
pub fn alarms(cal: &ICalendar, comp_id: u32) -> Vec<Alarm> {
    let mut out: Vec<Alarm> = cal
        .alarms_for_id(comp_id)
        .filter_map(alarm_minutes)
        .map(|minutes| Alarm { minutes })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.minutes));
    out.dedup();
    out
}

/// Remplace les rappels qu'on sait montrer ; les autres (par e-mail, à heure fixe, relatifs à la fin) restent.
fn set_alarms(cal: &mut ICalendar, comp_id: usize, wanted: &[Alarm], summary: &str) {
    let children = std::mem::take(&mut cal.components[comp_id].component_ids);
    let kept: Vec<u32> = children
        .into_iter()
        .filter(|id| {
            cal.components.get(*id as usize).is_none_or(|c| {
                c.component_type != ICalendarComponentType::VAlarm || alarm_minutes(c).is_none()
            })
        })
        .collect();
    cal.components[comp_id].component_ids = kept;
    let mut seen = std::collections::HashSet::new();
    for a in wanted.iter().filter(|a| seen.insert(a.minutes)) {
        let mut alarm = ICalendarComponent::new(ICalendarComponentType::VAlarm);
        alarm.add_property(P::Action, ICalendarAction::Display);
        alarm.add_property(P::Description, summary.to_string());
        alarm.add_property(P::Trigger, trigger(a.minutes));
        let id = cal.components.len() as u32;
        cal.components.push(alarm);
        cal.components[comp_id].component_ids.push(id);
    }
}

/// Horodatage (`DTSTAMP`, `LAST-MODIFIED`) et, si l'heure ou la règle change, numéro de version (`SEQUENCE`).
fn touch(c: &mut ICalendarComponent, now: DateTime<Utc>, bump: bool) {
    let seq = sequence(c) + i64::from(bump);
    remove(c, &[P::Dtstamp, P::LastModified, P::Sequence]);
    let stamp = PartialDateTime::from_utc_timestamp(now.timestamp());
    c.add_dtstamp(stamp.clone());
    c.add_property(P::LastModified, stamp);
    c.add_sequence(seq);
}

/// Écrit les champs dans un composant (la règle à part : seulement pour la série).
fn write_fields(cal: &mut ICalendar, id: usize, f: &Fields) {
    let c = &mut cal.components[id];
    set_text(c, P::Summary, Some(f.summary));
    set_text(c, P::Location, f.location);
    set_text(c, P::Description, f.description);
    set_text(c, P::Url, f.url);
    set_times(c, &f.timing);
    set_busy(c, f.busy);
    if let Some((me, list)) = f.attendees {
        super::scheduling::set_attendees(c, me, list);
    }
    set_alarms(cal, id, f.alarms, f.summary);
}

pub(crate) fn timing_of(cal: &ICalendar, c: &ICalendarComponent) -> Option<Timing> {
    let entry = c.property(&P::Dtstart);
    let form = Form::of(entry);
    let start = wall(entry?.values.first()?.as_partial_date_time()?)?;
    let end = match c.property(&P::Dtend).and_then(|e| {
        let v = wall(e.values.first()?.as_partial_date_time()?)?;
        // Fin dans un autre fuseau que le début : ramenée à celui du début.
        let f = Form::of(Some(e));
        Some(if f == form {
            v
        } else {
            wall_in(&form.tz(cal), instant_in(&f.tz(cal), v))
        })
    }) {
        Some(end) => end,
        None => match c
            .property(&P::Duration)
            .and_then(|e| e.values.first())
            .and_then(|v| match v {
                ICalendarValue::Duration(d) => d.to_time_delta(),
                _ => None,
            }) {
            Some(d) => start + d,
            None if form == Form::Date => start + TimeDelta::days(1),
            None => start,
        },
    };
    Some(Timing { form, start, end })
}

// ---------------------------------------------------------------------------------------------------------------
// Objet

use super::ics::{sequence, PRODID};

/// Nouvel objet : un événement, avec le `VTIMEZONE` de son fuseau.
pub fn create(uid: &str, f: &Fields, now: DateTime<Utc>) -> ICalendar {
    let mut root = ICalendarComponent::new(ICalendarComponentType::VCalendar);
    root.add_property(P::Prodid, PRODID);
    root.add_property(P::Version, "2.0");
    root.component_ids = vec![1];
    let mut event = ICalendarComponent::new(ICalendarComponentType::VEvent);
    event.add_uid(uid);
    event.add_property(
        P::Created,
        PartialDateTime::from_utc_timestamp(now.timestamp()),
    );
    let mut cal = ICalendar {
        components: vec![root, event],
    };
    let tz = f.timing.form.tz(&cal);
    let r = f.repeat.map(|r| rule(r, None, &f.timing.form, &tz));
    write_fields(&mut cal, 1, f);
    set_rule(&mut cal.components[1], r);
    touch(&mut cal.components[1], now, false);
    add_timezone(&mut cal, &f.timing);
    cal
}

/// Composants d'événement reliés à la racine (les exceptions détachées n'en font plus partie).
fn event_ids(cal: &ICalendar) -> Vec<usize> {
    cal.components
        .first()
        .map(|root| {
            root.component_ids
                .iter()
                .map(|&i| i as usize)
                .filter(|&i| cal.components.get(i).is_some_and(ics::is_event))
                .collect()
        })
        .unwrap_or_default()
}

fn master_of(cal: &ICalendar) -> Result<usize> {
    event_ids(cal)
        .into_iter()
        .find(|&i| !cal.components[i].has_property(&P::RecurrenceId))
        .or_else(|| event_ids(cal).into_iter().next())
        .ok_or_else(|| AppError::NotFound(msg!("calendar.event_not_found", "event not found")))
}

fn override_of(cal: &ICalendar, key: NaiveDateTime) -> Option<usize> {
    event_ids(cal).into_iter().find(|&i| {
        cal.components[i]
            .property(&P::RecurrenceId)
            .and_then(|e| entry_key(cal, e))
            == Some(key)
    })
}

fn detach(cal: &mut ICalendar, ids: &[usize]) {
    if let Some(root) = cal.components.first_mut() {
        root.component_ids.retain(|i| !ids.contains(&(*i as usize)));
    }
}

/// Objet à écrire après une modification : l'objet modifié et, pour « celle-ci et les suivantes », la nouvelle série.
#[derive(Debug)]
pub struct Edited {
    pub object: ICalendar,
    pub split: Option<ICalendar>,
}

fn not_recurring(cal: &ICalendar, master: usize) -> bool {
    !cal.components[master].is_recurrent()
}

/// Modifie l'occurrence `rid` (ou l'événement, s'il n'est pas répété) selon `scope`.
pub fn update(
    cal: &ICalendar,
    rid: Option<&str>,
    scope: Scope,
    f: &Fields,
    new_uid: &str,
    now: DateTime<Utc>,
) -> Result<Edited> {
    let mut cal = cal.clone();
    let master = master_of(&cal)?;
    let form = Form::of(cal.components[master].property(&P::Dtstart));
    let key = rid.and_then(|r| rid_key(&cal, &form, r));
    let scope = match key {
        None => Scope::All,
        Some(_) if not_recurring(&cal, master) => Scope::All,
        Some(k) if scope == Scope::Following && k <= first_key(&cal, master, &form) => Scope::All,
        Some(_) => scope,
    };
    match (scope, key) {
        (Scope::This, Some(key)) => {
            let id = match override_of(&cal, key) {
                Some(id) => id,
                None => new_override(&mut cal, master, &form, key),
            };
            let bump = timing_of(&cal, &cal.components[id]).as_ref() != Some(&f.timing);
            write_fields(&mut cal, id, f);
            touch(&mut cal.components[id], now, bump);
            add_timezone(&mut cal, &f.timing);
            Ok(Edited {
                object: cal,
                split: None,
            })
        }
        (Scope::Following, Some(key)) => {
            let mut tail = cal.clone();
            end_before(&mut cal, master, &form, key);
            touch(&mut cal.components[master], now, true);
            // La suite : la même série, qui commence à l'occurrence choisie, sous un autre UID.
            let old_rule = ics::rrule(&tail.components[master]).cloned();
            keep_from(&mut tail, master, &form, key);
            set_uid(&mut tail, new_uid);
            let mut f_tail = f.clone();
            let counted = remaining_count(&cal, master, old_rule.as_ref(), f.repeat);
            let adjusted;
            if let Some(r) = counted {
                adjusted = r;
                f_tail.repeat = Some(&adjusted);
            }
            let object = apply_all(tail, master, &form, key, &f_tail, now)?;
            Ok(Edited {
                object: cal,
                split: Some(object),
            })
        }
        _ => {
            let key = key.unwrap_or_else(|| first_key(&cal, master, &form));
            Ok(Edited {
                object: apply_all(cal, master, &form, key, f, now)?,
                split: None,
            })
        }
    }
}

/// Clé du début de la série.
fn first_key(cal: &ICalendar, master: usize, form: &Form) -> NaiveDateTime {
    timing_of(cal, &cal.components[master])
        .map_or(NaiveDateTime::MIN, |t| instant_in(&form.tz(cal), t.start))
}

fn set_uid(cal: &mut ICalendar, uid: &str) {
    for i in event_ids(cal) {
        remove(&mut cal.components[i], &[P::Uid]);
        cal.components[i].add_uid(uid);
    }
}

/// Exception pour l'occurrence `key` : copie de la série, sans sa règle, avec son origine.
fn new_override(cal: &mut ICalendar, master: usize, form: &Form, key: NaiveDateTime) -> usize {
    let m = &cal.components[master];
    let mut c = ICalendarComponent::new(ICalendarComponentType::VEvent);
    c.entries = m
        .entries
        .iter()
        .filter(|e| !matches!(e.name, P::Rrule | P::Rdate | P::Exdate | P::RecurrenceId))
        .cloned()
        .collect();
    let wall = wall_in(&form.tz(cal), key);
    c.entries.push(form.entry(P::RecurrenceId, wall));
    if let Some(t) = timing_of(cal, m) {
        let span = t.end - t.start;
        set_times(
            &mut c,
            &Timing {
                form: form.clone(),
                start: wall,
                end: wall + span,
            },
        );
    }
    let alarms: Vec<ICalendarComponent> = cal.alarms_for_id(master as u32).cloned().collect();
    let id = cal.components.len();
    cal.components.push(c);
    for a in alarms {
        let aid = cal.components.len() as u32;
        cal.components.push(a);
        cal.components[id].component_ids.push(aid);
    }
    if let Some(root) = cal.components.first_mut() {
        root.component_ids.push(id as u32);
    }
    id
}

/// Arrête la série juste avant l'occurrence `key` : `UNTIL` (ou `COUNT` réduit), exceptions et dates exclues
/// suivantes retirées.
fn end_before(cal: &mut ICalendar, master: usize, form: &Form, key: NaiveDateTime) {
    let count = ics::rrule(&cal.components[master])
        .and_then(|r| r.count)
        .map(|_| before_count(cal, master, form, key));
    let tz = form.tz(cal);
    let until = match form {
        Form::Date => Form::Date.value(wall_in(&tz, key) - TimeDelta::days(1)),
        Form::Floating => Form::Floating.value(key - TimeDelta::seconds(1)),
        Form::Utc | Form::Zoned(_) => Form::Utc.value(key - TimeDelta::seconds(1)),
    };
    for e in cal.components[master].entries.iter_mut() {
        if let (P::Rrule, Some(ICalendarValue::RecurrenceRule(r))) = (&e.name, e.values.first_mut())
        {
            match count {
                Some(n) => r.count = Some(n.max(1)),
                None => r.until = Some(until.clone()),
            }
        }
    }
    let later: Vec<usize> = event_ids(cal)
        .into_iter()
        .filter(|&i| {
            cal.components[i]
                .property(&P::RecurrenceId)
                .and_then(|e| entry_key(cal, e))
                .is_some_and(|k| k >= key)
        })
        .collect();
    detach(cal, &later);
    filter_exdates(cal, master, |k| k < key);
}

/// Garde la suite de la série à partir de l'occurrence `key` : exceptions et dates exclues antérieures retirées.
fn keep_from(cal: &mut ICalendar, master: usize, form: &Form, key: NaiveDateTime) {
    if let Some(t) = timing_of(cal, &cal.components[master]) {
        let start = wall_in(&form.tz(cal), key);
        set_times(
            &mut cal.components[master],
            &Timing {
                form: t.form.clone(),
                start,
                end: start + (t.end - t.start),
            },
        );
    }
    let earlier: Vec<usize> = event_ids(cal)
        .into_iter()
        .filter(|&i| {
            cal.components[i]
                .property(&P::RecurrenceId)
                .and_then(|e| entry_key(cal, e))
                .is_some_and(|k| k < key)
        })
        .collect();
    detach(cal, &earlier);
    filter_exdates(cal, master, |k| k >= key);
    remove(&mut cal.components[master], &[P::Rdate]);
}

fn filter_exdates(cal: &mut ICalendar, master: usize, keep: impl Fn(NaiveDateTime) -> bool) {
    let c = cal.clone();
    let m = &mut cal.components[master];
    m.entries.retain_mut(|e| {
        if e.name != P::Exdate {
            return true;
        }
        let form = Form::of(Some(e));
        let tz = form.tz(&c);
        e.values.retain(|v| {
            v.as_partial_date_time()
                .and_then(wall)
                .is_none_or(|w| keep(instant_in(&tz, w)))
        });
        !e.values.is_empty()
    });
}

/// Occurrences de la règle avant `key` (dates exclues comprises : `COUNT` les compte).
fn before_count(cal: &ICalendar, master: usize, form: &Form, key: NaiveDateTime) -> u32 {
    let mut only = ICalendar {
        components: vec![cal.components[0].clone(), cal.components[master].clone()],
    };
    only.components[0].component_ids = vec![1];
    only.components[1].component_ids.clear();
    remove(&mut only.components[1], &[P::Exdate]);
    only.copy_timezones(cal);
    let n = ics::expand_all(&only, Tz::UTC)
        .iter()
        .filter(|e| occurrence_key(e.start, form) < key)
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Clé d'une occurrence calculée par calcard (instant, ou heure murale pour une heure flottante ou une date).
pub(crate) fn occurrence_key<T: TimeZone>(start: DateTime<T>, form: &Form) -> NaiveDateTime {
    match form {
        Form::Date | Form::Floating => start.naive_local(),
        _ => start.naive_utc(),
    }
}

/// `COUNT` de la suite d'une série coupée : ce qui reste, si l'interface n'a pas changé la répétition.
fn remaining_count(
    head: &ICalendar,
    master: usize,
    old: Option<&ICalendarRecurrenceRule>,
    wanted: Option<&Repeat>,
) -> Option<Repeat> {
    let (old, wanted) = (old?, wanted?);
    let total = old.count?;
    if wanted.count != Some(total) {
        return None;
    }
    let done = ics::rrule(&head.components[master])?.count?;
    Some(Repeat {
        count: Some(total.saturating_sub(done).max(1)),
        ..wanted.clone()
    })
}

/// Toute la série (ou l'événement) : mêmes champs ; l'écart d'heure de l'occurrence `key` déplace toute la série,
/// exceptions et dates exclues comprises.
fn apply_all(
    mut cal: ICalendar,
    master: usize,
    form: &Form,
    key: NaiveDateTime,
    f: &Fields,
    now: DateTime<Utc>,
) -> Result<ICalendar> {
    let old_tz = form.tz(&cal);
    let old = timing_of(&cal, &cal.components[master]).ok_or_else(invalid_times)?;
    let new_tz = f.timing.form.tz(&cal);
    // L'occurrence choisie (son heure actuelle, exception comprise) et le début de la série, dans le nouveau fuseau.
    let current = override_of(&cal, key)
        .and_then(|i| timing_of(&cal, &cal.components[i]))
        .map_or_else(|| wall_in(&old_tz, key), |t| t.start);
    let to_new = |at: NaiveDateTime| match (&old.form, &f.timing.form) {
        (Form::Date, _) | (_, Form::Date) | (Form::Floating, _) | (_, Form::Floating) => at,
        _ => wall_in(&new_tz, instant_in(&old_tz, at)),
    };
    let delta = f.timing.start - to_new(current);
    let start = to_new(old.start) + delta;
    let timing = Timing {
        form: f.timing.form.clone(),
        start,
        end: start + (f.timing.end - f.timing.start),
    };
    let moved = timing != old;
    let old_rule = ics::rrule(&cal.components[master]).cloned();
    // Textes propagés aux exceptions qui gardaient ceux de la série.
    let before: Vec<(ICalendarProperty, Option<String>)> =
        [P::Summary, P::Location, P::Description]
            .into_iter()
            .map(|p| (p.clone(), crate::invite::text(&cal.components[master], p)))
            .collect();
    let fields = Fields {
        timing: timing.clone(),
        ..f.clone()
    };
    write_fields(&mut cal, master, &fields);
    let new_rule = f
        .repeat
        .map(|r| rule(r, old_rule.as_ref(), &timing.form, &new_tz));
    let rule_changed = new_rule != old_rule;
    if rule_changed {
        set_rule(&mut cal.components[master], new_rule);
    }
    touch(&mut cal.components[master], now, moved || rule_changed);
    let overrides: Vec<usize> = event_ids(&cal)
        .into_iter()
        .filter(|&i| i != master && cal.components[i].has_property(&P::RecurrenceId))
        .collect();
    if f.repeat.is_none() {
        detach(&mut cal, &overrides);
    } else {
        let form_changed = old.form != timing.form;
        for &i in &overrides {
            for (p, was) in &before {
                if crate::invite::text(&cal.components[i], p.clone()) == *was {
                    let now_value = crate::invite::text(&cal.components[master], p.clone());
                    set_text(&mut cal.components[i], p.clone(), now_value.as_deref());
                }
            }
        }
        if moved {
            let shift = start - to_new(old.start);
            let mut dropped = vec![];
            for &i in &overrides {
                let c = &cal.components[i];
                let (Some(rid), Some(t)) = (
                    c.property(&P::RecurrenceId).and_then(|e| {
                        Some((
                            Form::of(Some(e)),
                            wall(e.values.first()?.as_partial_date_time()?)?,
                        ))
                    }),
                    timing_of(&cal, c),
                ) else {
                    continue;
                };
                if form_changed && (old.form == Form::Date || timing.form == Form::Date) {
                    dropped.push(i);
                    continue;
                }
                let rid_wall = to_new(wall_in(&old_tz, instant_in(&rid.0.tz(&cal), rid.1)));
                let unmoved = to_new(t.start) == rid_wall;
                let c = &mut cal.components[i];
                remove(c, &[P::RecurrenceId]);
                c.entries
                    .push(timing.form.entry(P::RecurrenceId, rid_wall + shift));
                if unmoved {
                    set_times(
                        c,
                        &Timing {
                            form: timing.form.clone(),
                            start: rid_wall + shift,
                            end: rid_wall + shift + (timing.end - timing.start),
                        },
                    );
                }
                touch(c, now, true);
            }
            detach(&mut cal, &dropped);
            let date_toggled =
                form_changed && (old.form == Form::Date || timing.form == Form::Date);
            shift_exdates(
                &mut cal,
                master,
                &old_tz,
                &timing.form,
                shift,
                &to_new,
                date_toggled,
            );
        }
    }
    add_timezone(&mut cal, &timing);
    Ok(cal)
}

fn shift_exdates(
    cal: &mut ICalendar,
    master: usize,
    old_tz: &Tz,
    form: &Form,
    shift: TimeDelta,
    to_new: &dyn Fn(NaiveDateTime) -> NaiveDateTime,
    drop_all: bool,
) {
    let c = cal.clone();
    let m = &mut cal.components[master];
    let mut dates = vec![];
    m.entries.retain(|e| {
        if e.name != P::Exdate {
            return true;
        }
        let f = Form::of(Some(e));
        for v in &e.values {
            if let Some(w) = v.as_partial_date_time().and_then(wall) {
                dates.push(to_new(wall_in(old_tz, instant_in(&f.tz(&c), w))) + shift);
            }
        }
        false
    });
    if drop_all {
        dates.clear();
    }
    for d in dates {
        m.entries.push(form.entry(P::Exdate, d));
    }
}

/// Supprime l'occurrence `rid` selon `scope` ; `None` : plus rien à garder, l'objet est à supprimer.
pub fn delete(
    cal: &ICalendar,
    rid: Option<&str>,
    scope: Scope,
    now: DateTime<Utc>,
) -> Result<Option<ICalendar>> {
    let mut cal = cal.clone();
    let master = master_of(&cal)?;
    let form = Form::of(cal.components[master].property(&P::Dtstart));
    let Some(key) = rid.and_then(|r| rid_key(&cal, &form, r)) else {
        return Ok(None);
    };
    if scope == Scope::All || not_recurring(&cal, master) {
        return Ok(None);
    }
    if scope == Scope::Following {
        if key <= first_key(&cal, master, &form) {
            return Ok(None);
        }
        end_before(&mut cal, master, &form, key);
    } else {
        if let Some(id) = override_of(&cal, key) {
            detach(&mut cal, &[id]);
        }
        let at = wall_in(&form.tz(&cal), key);
        cal.components[master]
            .entries
            .push(form.entry(P::Exdate, at));
    }
    touch(&mut cal.components[master], now, true);
    Ok(Some(cal))
}

// ---------------------------------------------------------------------------------------------------------------
// Fuseaux

/// Ajoute le `VTIMEZONE` du fuseau s'il manque. RFC 5545 l'exige pour chaque `TZID` ; Outlook s'en sert pour lire
/// l'heure. Ni calcard ni chrono-tz ne savent le produire : on le déduit des changements d'heure de l'année du début
/// (règle annuelle « n-ième dimanche du mois », comme le font les agendas courants).
fn add_timezone(cal: &mut ICalendar, t: &Timing) {
    let Form::Zoned(name) = &t.form else {
        return;
    };
    let known = cal.components.iter().any(|c| {
        c.component_type == ICalendarComponentType::VTimezone
            && crate::invite::text(c, P::Tzid).as_deref() == Some(name.as_str())
    });
    if known {
        return;
    }
    let Some(text) = vtimezone(name, t.start.year()) else {
        return;
    };
    if let Ok(tz) = ICalendar::parse(&text) {
        cal.copy_timezones(&tz);
    }
}

fn offset_text(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let s = seconds.unsigned_abs();
    format!("{sign}{:02}{:02}", s / 3600, s % 3600 / 60)
}

/// `VTIMEZONE` (dans un `VCALENDAR`) d'un fuseau IANA, d'après ses changements d'heure de l'année `year`.
pub fn vtimezone(name: &str, year: i32) -> Option<String> {
    let tz: Tz = name.parse().ok().filter(|t: &Tz| !t.is_floating())?;
    use chrono::Offset;
    let offset = |at: NaiveDateTime| tz.offset_from_utc_datetime(&at).fix().local_minus_utc();
    let start = NaiveDate::from_ymd_opt(year, 1, 1)?.and_time(chrono::NaiveTime::MIN);
    let mut transitions = vec![];
    let mut at = start;
    let mut before = offset(at);
    while at.year() == year {
        let next = at + TimeDelta::days(1);
        let after = offset(next);
        if after != before {
            // Heure du changement, à la minute près.
            let (mut lo, mut hi) = (at, next);
            while hi - lo > TimeDelta::minutes(1) {
                let mid = lo + TimeDelta::minutes((hi - lo).num_minutes() / 2);
                if offset(mid) == before {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            transitions.push((hi + TimeDelta::seconds(i64::from(before)), before, after));
            before = after;
        }
        at = next;
    }
    let mut out = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:{PRODID}\r\nBEGIN:VTIMEZONE\r\nTZID:{name}\r\n"
    );
    if transitions.is_empty() {
        let o = offset_text(before);
        out.push_str(&format!(
            "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:{o}\r\nTZOFFSETTO:{o}\r\nEND:STANDARD\r\n"
        ));
    }
    let days = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];
    for (local, from, to) in &transitions {
        let kind = if to > from { "DAYLIGHT" } else { "STANDARD" };
        let d = local.date();
        let last = d + TimeDelta::days(7);
        let nth = if last.month() != d.month() {
            -1
        } else {
            i64::from((d.day() - 1) / 7 + 1)
        };
        let day = days[d.weekday().num_days_from_sunday() as usize];
        out.push_str(&format!(
            "BEGIN:{kind}\r\nDTSTART:{}\r\nRRULE:FREQ=YEARLY;BYMONTH={};BYDAY={nth}{day}\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\nEND:{kind}\r\n",
            local.format("%Y%m%dT%H%M%S"),
            d.month(),
            offset_text(*from),
            offset_text(*to),
        ));
    }
    out.push_str("END:VTIMEZONE\r\nEND:VCALENDAR\r\n");
    Some(out)
}

#[cfg(test)]
mod tests;
