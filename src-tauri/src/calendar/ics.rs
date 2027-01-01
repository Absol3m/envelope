//! Objets iCalendar de l'agenda, lus par `calcard` (bibliothèque de Stalwart, éprouvée sur les agendas réels, dont
//! les fuseaux propres à Outlook) : index d'un objet, occurrences d'une période (répétitions, exceptions, dates
//! exclues), découpage d'un fichier importé en un objet par UID.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use calcard::common::timezone::Tz;
use calcard::common::PartialDateTime;
use calcard::icalendar::dates::{CalendarEvent, TimeOrDelta};
use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarFrequency,
    ICalendarParameter, ICalendarProperty, ICalendarRecurrenceRule, ICalendarStatus,
    ICalendarValue, ICalendarWeekday,
};
use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Occurrences calculées au plus par objet : une répétition quotidienne de plus de cinquante ans. Au-delà, les
/// occurrences suivantes ne sont pas montrées (calcard énumère depuis le début de la répétition, d'où `narrowed`).
pub const EXPAND_LIMIT: usize = 20_000;

pub fn is_event(c: &ICalendarComponent) -> bool {
    c.component_type == ICalendarComponentType::VEvent
}

/// Indice de l'événement principal de l'objet (pas une exception de répétition), sinon du premier.
pub fn master_id(cal: &ICalendar) -> Option<usize> {
    cal.components
        .iter()
        .position(|c| is_event(c) && !c.has_property(&ICalendarProperty::RecurrenceId))
        .or_else(|| cal.components.iter().position(is_event))
}

pub fn master(cal: &ICalendar) -> Option<&ICalendarComponent> {
    master_id(cal).map(|i| &cal.components[i])
}

/// `SEQUENCE` d'un composant (0 sans).
pub fn sequence(c: &ICalendarComponent) -> i64 {
    c.property(&ICalendarProperty::Sequence)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_integer)
        .unwrap_or(0)
}

/// Date seule (`VALUE=DATE`) : journée entière.
pub fn all_day(comp: &ICalendarComponent) -> bool {
    comp.property(&ICalendarProperty::Dtstart)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_partial_date_time)
        .is_some_and(|d| !d.has_time())
}

pub fn rrule(comp: &ICalendarComponent) -> Option<&ICalendarRecurrenceRule> {
    comp.property(&ICalendarProperty::Rrule)
        .and_then(|e| e.values.first())
        .and_then(|v| match v {
            ICalendarValue::RecurrenceRule(r) => Some(r.as_ref()),
            _ => None,
        })
}

/// Défauts de calcard 0.3.14 (`expand_dates`, figé : son dépôt est archivé, voir #158), corrigés sur une copie avant
/// de calculer, sans changer le sens de l'objet :
/// - un début en UTC (`…Z`) sans `TZID` prend le fuseau par défaut (toutes les occurrences décalées d'autant) : on
///   lui donne `TZID=UTC` ;
/// - `UNTIL` est lu comme une heure flottante, même en UTC (`…Z`, la forme exigée quand le début a un fuseau, celle
///   de Google et d'Outlook) : la dernière occurrence disparaissait à l'est de Greenwich. On l'écrit en heure murale
///   du fuseau du début ;
/// - une exception (`RECURRENCE-ID`) n'est reliée à sa série que si leurs `SEQUENCE` sont égaux, alors qu'Outlook et
///   Google n'augmentent souvent que celui de l'exception : l'occurrence d'origine restait affichée à côté. On
///   donne aux exceptions le `SEQUENCE` de la série.
fn for_calcard(cal: Cow<'_, ICalendar>) -> Cow<'_, ICalendar> {
    use super::edit::Form;
    let events = || cal.components.iter().filter(|c| is_event(c));
    let is_utc_start = |e: &ICalendarEntry| {
        e.name == ICalendarProperty::Dtstart
            && e.tz_id().is_none()
            && e.values
                .first()
                .and_then(ICalendarValue::as_partial_date_time)
                .is_some_and(|d| {
                    d.has_time() && d.tz_hour == Some(0) && d.tz_minute.unwrap_or(0) == 0
                })
    };
    let utc_until = |c: &ICalendarComponent| {
        rrule(c)
            .and_then(|r| r.until.as_ref())
            .is_some_and(|u| u.tz_hour.is_some())
    };
    let seq = sequence;
    let series_seq = master(&cal).filter(|m| m.is_recurrent()).map(seq);
    let uneven = series_seq.is_some_and(|s| {
        events().any(|c| c.has_property(&ICalendarProperty::RecurrenceId) && seq(c) != s)
    });
    if !uneven && !events().any(|c| c.entries.iter().any(is_utc_start) || utc_until(c)) {
        return cal;
    }
    let resolver_cal = cal.clone().into_owned();
    let mut cal = cal.into_owned();
    for c in cal.components.iter_mut().filter(|c| is_event(c)) {
        for e in c.entries.iter_mut().filter(|e| is_utc_start(e)) {
            e.params.push(ICalendarParameter::tzid("UTC".to_string()));
        }
        let zone = Form::of(c.property(&ICalendarProperty::Dtstart)).tz(&resolver_cal);
        for e in c.entries.iter_mut() {
            match (&e.name, e.values.first_mut()) {
                (ICalendarProperty::Rrule, Some(ICalendarValue::RecurrenceRule(r))) => {
                    if let Some(u) = r.until.as_mut().filter(|u| u.tz_hour.is_some()) {
                        if let Some(at) = wall(u) {
                            let local = match zone {
                                Tz::Floating => at,
                                z => z.from_utc_datetime(&at).naive_local(),
                            };
                            let mut v = super::edit::Form::Floating.value(local);
                            if !u.has_time() {
                                (v.hour, v.minute, v.second) = (None, None, None);
                            }
                            *u = v;
                        }
                    }
                }
                (ICalendarProperty::Sequence, Some(ICalendarValue::Integer(n))) => {
                    if let Some(s) = series_seq {
                        *n = s;
                    }
                }
                _ => {}
            }
        }
        if let Some(s) = series_seq.filter(|_| !c.has_property(&ICalendarProperty::Sequence)) {
            c.add_sequence(s);
        }
    }
    Cow::Owned(cal)
}

/// Heure murale d'une valeur iCalendar (UTC : l'heure en UTC).
pub(crate) fn wall(d: &PartialDateTime) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(i32::from(d.year?), u32::from(d.month?), u32::from(d.day?))?
        .and_hms_opt(
            u32::from(d.hour.unwrap_or(0)),
            u32::from(d.minute.unwrap_or(0)),
            u32::from(d.second.unwrap_or(0)),
        )
}

pub(crate) fn date_value<'a>(
    c: &'a ICalendarComponent,
    p: &ICalendarProperty,
) -> Option<&'a PartialDateTime> {
    c.property(p)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_partial_date_time)
}

/// calcard énumère une répétition depuis son DTSTART jusqu'à sa fin (ou `EXPAND_LIMIT`), sans borne de période :
/// lire une semaine de 2027 d'une réunion quotidienne sans fin commencée en 2010 en calculait vingt mille (mesuré :
/// 0,7 s pour 300 d'entre elles). On borne donc la règle à la période, sur une copie, sans rien changer aux
/// occurrences qui la touchent (vérifié par `decalage_du_debut_sans_effet`) :
/// - la fin : `UNTIL` juste après la période, mais jamais avant l'origine d'une exception déplacée vers la période ;
/// - le début : DTSTART (et DTEND, même écart d'heure murale) avance d'un nombre entier de périodes de la règle
///   (même rythme, mêmes jours, même heure) jusqu'avant la période, moins la durée d'une occurrence et une marge de
///   fuseau ; seulement au jour ou plus (pas d'heure d'été à traverser), jour du mois ≤ 28 pour le mois et l'année
///   (pas de jour absent d'un mois), jamais au-delà de l'origine d'une exception déplacée vers la période. Le
///   nouveau DTSTART, compté comme occurrence même hors règle, tombe avant la période : l'appelant l'écarte.
///
/// Uniquement pour une seule RRULE sans COUNT (qui compte depuis le vrai début et exclut UNTIL).
fn narrowed<'a>(
    cal: Cow<'a, ICalendar>,
    from: NaiveDateTime,
    to: NaiveDateTime,
) -> Cow<'a, ICalendar> {
    let plan = (|| {
        let i = master_id(&cal)?;
        let m = &cal.components[i];
        if m.properties(&ICalendarProperty::Rrule).count() != 1 {
            return None;
        }
        let r = rrule(m)?;
        if r.count.is_some() {
            return None;
        }
        let start_value = date_value(m, &ICalendarProperty::Dtstart)?;
        let start = wall(start_value)?;
        let span = expand(&cal, Tz::UTC, 1, None)
            .first()
            .map_or(TimeDelta::zero(), |e| end_of(e) - e.start);
        let margin = TimeDelta::days(2);
        let (mut target, mut until) = (from - span - margin, to + margin);
        // Exceptions (origine, nouvelle date) : une occurrence déplacée vers la période garde son origine calculée.
        for c in cal.components.iter().filter(|c| is_event(c)) {
            let (Some(rid), Some(at)) = (
                date_value(c, &ICalendarProperty::RecurrenceId).and_then(wall),
                date_value(c, &ICalendarProperty::Dtstart).and_then(wall),
            ) else {
                continue;
            };
            if at >= target - margin {
                target = target.min(rid - margin);
            }
            if at <= until + margin {
                until = until.max(rid + margin);
            }
        }
        let until = (r.until.as_ref().and_then(wall).is_none_or(|u| u > until)).then(|| {
            let mut u = PartialDateTime {
                year: u16::try_from(until.year()).ok(),
                month: u8::try_from(until.month()).ok(),
                day: u8::try_from(until.day()).ok(),
                ..Default::default()
            };
            if start_value.has_time() {
                // Même forme que DTSTART (RFC 5545) : en UTC s'il a un fuseau, flottant sinon ; marge d'un jour.
                (u.hour, u.minute, u.second) = (Some(0), Some(0), Some(0));
                if start_value.tz_hour.is_some()
                    || m.property(&ICalendarProperty::Dtstart)
                        .is_some_and(|e| e.tz_id().is_some())
                {
                    (u.tz_hour, u.tz_minute) = (Some(0), Some(0));
                }
            }
            u
        });
        let step = i64::from(r.interval.unwrap_or(1).max(1));
        let days = (target - start).num_days();
        let months = i64::from(target.year() - start.year()) * 12 + i64::from(target.month())
            - i64::from(start.month())
            - 1;
        let shifted = match r.freq {
            ICalendarFrequency::Daily => {
                Some(start + TimeDelta::days(days.div_euclid(step) * step))
            }
            ICalendarFrequency::Weekly => {
                Some(start + TimeDelta::weeks((days / 7).div_euclid(step) * step))
            }
            ICalendarFrequency::Monthly if start.day() <= 28 => {
                u32::try_from(months.div_euclid(step) * step)
                    .ok()
                    .and_then(|n| start.checked_add_months(Months::new(n)))
            }
            ICalendarFrequency::Yearly if start.day() <= 28 => {
                u32::try_from((months / 12).div_euclid(step) * step * 12)
                    .ok()
                    .and_then(|n| start.checked_add_months(Months::new(n)))
            }
            _ => None,
        };
        let delta = shifted
            .filter(|&n| n > start && n <= target)
            .map(|n| n - start);
        (delta.is_some() || until.is_some()).then_some((i, delta, until))
    })();
    let Some((i, delta, until)) = plan else {
        return cal;
    };
    let mut cal = cal.into_owned();
    for e in cal.components[i].entries.iter_mut() {
        match (&e.name, e.values.first_mut()) {
            (
                ICalendarProperty::Dtstart | ICalendarProperty::Dtend,
                Some(ICalendarValue::PartialDateTime(d)),
            ) => {
                if let Some(at) = delta.and_then(|delta| wall(d).map(|w| w + delta)) {
                    d.year = u16::try_from(at.year()).ok();
                    d.month = u8::try_from(at.month()).ok();
                    d.day = u8::try_from(at.day()).ok();
                }
            }
            (ICalendarProperty::Rrule, Some(ICalendarValue::RecurrenceRule(r)))
                if until.is_some() =>
            {
                r.until.clone_from(&until);
            }
            _ => {}
        }
    }
    Cow::Owned(cal)
}

/// `window` : seules les occurrences qui touchent cette période comptent (`narrowed`).
fn expand(
    cal: &ICalendar,
    tz: Tz,
    limit: usize,
    window: Option<(DateTime<Utc>, DateTime<Utc>)>,
) -> Vec<Expanded> {
    let cal = match window {
        Some((from, to)) => narrowed(Cow::Borrowed(cal), from.naive_utc(), to.naive_utc()),
        None => Cow::Borrowed(cal),
    };
    for_calcard(cal).expand_dates(tz, limit).events
}

/// Toutes les occurrences (jusqu'à `EXPAND_LIMIT`).
pub(crate) fn expand_all(cal: &ICalendar, tz: Tz) -> Vec<Expanded> {
    expand(cal, tz, EXPAND_LIMIT, None)
}

pub(crate) type Expanded = CalendarEvent<DateTime<Tz>, TimeOrDelta<DateTime<Tz>, TimeDelta>>;

pub fn end_of(e: &Expanded) -> DateTime<Tz> {
    match &e.end {
        TimeOrDelta::Time(t) => *t,
        TimeOrDelta::Delta(d) => e.start + *d,
    }
}

/// Colonnes d'index d'un objet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub summary: String,
    pub location: Option<String>,
    /// Secondes UTC (heure murale lue comme UTC) de la première occurrence et de la fin de la dernière ; `last_end`
    /// `None` : répétition sans fin.
    pub first_start: Option<i64>,
    pub last_end: Option<i64>,
    pub recurring: bool,
    /// Porte au moins un rappel (`VALARM`) : vu par la boucle des rappels.
    pub has_alarms: bool,
}

pub fn index(cal: &ICalendar) -> Index {
    let master = master(cal);
    let text = |p| master.and_then(|c| crate::invite::text(c, p));
    let endless = cal
        .components
        .iter()
        .filter(|c| is_event(c))
        .filter_map(rrule)
        .any(|r| r.until.is_none() && r.count.is_none());
    // Sans fin : seul le début compte (les premières occurrences et les exceptions suffisent à le trouver).
    let expanded = expand(cal, Tz::UTC, if endless { 64 } else { EXPAND_LIMIT }, None);
    let last_end = expanded.iter().map(|e| end_of(e).timestamp()).max();
    Index {
        summary: text(ICalendarProperty::Summary).unwrap_or_default(),
        location: text(ICalendarProperty::Location),
        first_start: expanded.iter().map(|e| e.start.timestamp()).min(),
        last_end: if endless || expanded.len() >= EXPAND_LIMIT {
            None
        } else {
            last_end
        },
        recurring: master.is_some_and(|c| c.is_recurrent()),
        has_alarms: cal
            .components
            .iter()
            .any(|c| c.component_type == ICalendarComponentType::VAlarm),
    }
}

/// Une occurrence, en heure murale du fuseau d'affichage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    /// Composant (événement principal ou exception) dont elle vient.
    pub comp: u32,
    pub start: NaiveDateTime,
    /// Exclue ; au moins `start` (une journée entière dure au moins un jour).
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub cancelled: bool,
    /// Origine (`RECURRENCE-ID`) d'une occurrence de série, sous sa forme iCalendar (`edit::Form::text`).
    pub rid: Option<String>,
}

/// Occurrences qui touchent `[from, to)`. Les heures flottantes et les journées entières sont lues dans `tz`.
pub fn occurrences(
    cal: &ICalendar,
    tz: Tz,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<Occurrence> {
    in_range(
        cal,
        expand(cal, tz, EXPAND_LIMIT, Some((from, to))),
        tz,
        from,
        to,
    )
}

fn in_range(
    cal: &ICalendar,
    expanded: Vec<Expanded>,
    tz: Tz,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<Occurrence> {
    use super::edit::Form;
    let mut out = Vec::new();
    let series = master(cal).filter(|m| m.is_recurrent()).map(|m| {
        let form = Form::of(m.property(&ICalendarProperty::Dtstart));
        let zone = match &form {
            Form::Zoned(name) => cal.build_tz_resolver().resolve_or_default(Some(name)),
            _ => Tz::Floating,
        };
        (form, zone)
    });
    for e in expanded {
        let Some(comp) = cal.component_by_id(e.comp_id).filter(|c| is_event(c)) else {
            continue;
        };
        let (start, end) = (e.start, end_of(&e));
        let touches = if end > start {
            start < to && end > from
        } else {
            start >= from && start < to
        };
        if !touches {
            continue;
        }
        let all_day = all_day(comp);
        let start_local = start.with_timezone(&tz).naive_local();
        let mut end_local = end.with_timezone(&tz).naive_local().max(start_local);
        if all_day && end_local <= start_local {
            end_local = start_local + TimeDelta::days(1);
        }
        let rid = match comp.property(&ICalendarProperty::RecurrenceId) {
            Some(r) => r
                .values
                .first()
                .and_then(ICalendarValue::as_partial_date_time)
                .and_then(wall)
                .map(|w| Form::of(Some(r)).text(w)),
            None => series.as_ref().map(|(form, zone)| {
                form.text(match form {
                    Form::Utc => start.naive_utc(),
                    Form::Zoned(_) => start.with_timezone(zone).naive_local(),
                    _ => start.naive_local(),
                })
            }),
        };
        out.push(Occurrence {
            comp: e.comp_id,
            start: start_local,
            end: end_local,
            all_day,
            cancelled: comp.status() == Some(&ICalendarStatus::Cancelled),
            rid,
        });
    }
    out
}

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
                .then(|| crate::invite::text(c, ICalendarProperty::Tzid))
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
                && !tzids.insert(crate::invite::text(c, ICalendarProperty::Tzid))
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

pub fn parse_feed(text: &str, max: usize) -> Feed {
    let mut parser = calcard::Parser::new(text);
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
                    let x = |name: &str| {
                        crate::invite::text(root, ICalendarProperty::Other(name.to_string()))
                    };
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
    use chrono::TimeZone;
    use std::str::FromStr;

    fn utc(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    const WEEKLY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\nUID:w1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART;TZID=Europe/Paris:20260105T090000\r\nDTEND;TZID=Europe/Paris:20260105T100000\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\nEXDATE;TZID=Europe/Paris:20260112T090000\r\nSUMMARY:Point\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:w1\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID;TZID=Europe/Paris:20260119T090000\r\nDTSTART;TZID=Europe/Paris:20260119T140000\r\nDTEND;TZID=Europe/Paris:20260119T150000\r\nSUMMARY:Point déplacé\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn repetition_exception_et_fuseau() {
        let cal = ICalendar::parse(WEEKLY).unwrap();
        let idx = index(&cal);
        assert_eq!(idx.summary, "Point");
        assert!(idx.recurring);
        assert_eq!(idx.last_end, None, "répétition sans fin");
        // Vue en heure de New York : 9 h à Paris = 3 h.
        let ny = Tz::from_str("America/New_York").unwrap();
        let occ = occurrences(&cal, ny, utc(2026, 1, 1), utc(2026, 1, 27));
        let starts: Vec<String> = occ
            .iter()
            .map(|o| o.start.format("%m-%d %H:%M").to_string())
            .collect();
        assert_eq!(starts, ["01-05 03:00", "01-19 08:00", "01-26 03:00"]);
        assert_eq!(
            cal.component_by_id(occ[1].comp)
                .and_then(|c| crate::invite::text(c, ICalendarProperty::Summary))
                .as_deref(),
            Some("Point déplacé")
        );
        let r = repeat(rrule(master(&cal).unwrap()).unwrap(), &Tz::UTC);
        assert_eq!(
            (r.freq, r.interval, r.by_day.clone()),
            (
                Freq::Weekly,
                1,
                vec![RepeatDay {
                    nth: None,
                    day: Weekday::Mo
                }]
            )
        );
    }

    /// `for_calcard` : sans lui, calcard 0.3.14 recale les occurrences suivantes sur le fuseau d'affichage.
    #[test]
    fn repetition_en_utc_sans_tzid() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:u\r\nDTSTART:20260301T080000Z\r\nDURATION:PT30M\r\nRRULE:FREQ=DAILY;COUNT=2\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let cal = ICalendar::parse(text).unwrap();
        let paris = Tz::from_str("Europe/Paris").unwrap();
        let occ = occurrences(&cal, paris, utc(2026, 3, 1), utc(2026, 3, 3));
        let starts: Vec<String> = occ
            .iter()
            .map(|o| o.start.format("%d %H:%M").to_string())
            .collect();
        assert_eq!(starts, ["01 09:00", "02 09:00"]);
    }

    /// `for_calcard` : `UNTIL` en UTC (forme de Google) et exception dont seul le `SEQUENCE` a augmenté (Outlook).
    #[test]
    fn fin_en_utc_et_exception_plus_recente() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:g\r\nSEQUENCE:0\r\nDTSTART;TZID=Europe/Paris:20260302T093000\r\nDURATION:PT1H\r\nRRULE:FREQ=WEEKLY;UNTIL=20260316T083000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:g\r\nSEQUENCE:2\r\nRECURRENCE-ID;TZID=Europe/Paris:20260309T093000\r\nDTSTART;TZID=Europe/Paris:20260310T140000\r\nDURATION:PT1H\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let cal = ICalendar::parse(text).unwrap();
        let paris = Tz::from_str("Europe/Paris").unwrap();
        let occ = occurrences(&cal, paris, utc(2026, 3, 1), utc(2026, 4, 1));
        let starts: Vec<String> = occ
            .iter()
            .map(|o| o.start.format("%d %H:%M").to_string())
            .collect();
        assert_eq!(starts, ["02 09:30", "10 14:00", "16 09:30"]);
        assert_eq!(occ[1].rid.as_deref(), Some("20260309T093000"));
        assert_eq!(occ[2].rid.as_deref(), Some("20260316T093000"));
    }

    #[test]
    fn journee_entiere_dans_le_fuseau_d_affichage() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:d1\r\nDTSTART;VALUE=DATE:20260310\r\nSUMMARY:Congé\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let cal = ICalendar::parse(text).unwrap();
        let tokyo = Tz::from_str("Asia/Tokyo").unwrap();
        let occ = occurrences(&cal, tokyo, utc(2026, 3, 1), utc(2026, 4, 1));
        assert_eq!(occ.len(), 1);
        assert!(occ[0].all_day);
        assert_eq!(
            occ[0].start.format("%Y-%m-%d %H:%M").to_string(),
            "2026-03-10 00:00"
        );
        assert_eq!(occ[0].end.format("%Y-%m-%d").to_string(), "2026-03-11");
        let idx = index(&cal);
        assert!(!idx.recurring);
        assert!(idx.last_end.is_some());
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

    /// `narrowed` ne change rien aux occurrences : pour chaque règle et chaque période, mêmes résultats qu'en
    /// dépliant depuis le vrai début.
    #[test]
    fn decalage_du_debut_sans_effet() {
        let event = |uid: &str, body: &str| {
            format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20100101T000000Z\r\n{body}\r\nSUMMARY:r\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
        };
        let cases = [
            event("d3", "DTSTART;TZID=Europe/Paris:20100104T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=DAILY;INTERVAL=3\r\nEXDATE;TZID=Europe/Paris:20270105T090000"),
            event("w2", "DTSTART;TZID=America/New_York:20100106T233000\r\nDURATION:PT2H\r\nRRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,SA"),
            event("wlong", "DTSTART;VALUE=DATE:20100104\r\nDTEND;VALUE=DATE:20100114\r\nRRULE:FREQ=WEEKLY;INTERVAL=3"),
            event("m", "DTSTART;TZID=Europe/Paris:20100315T080000\r\nDURATION:PT1H\r\nRRULE:FREQ=MONTHLY;INTERVAL=5"),
            event("m2", "DTSTART;TZID=Europe/Paris:20100309T080000\r\nDURATION:PT1H\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU,-1FR"),
            event("m31", "DTSTART;TZID=Europe/Paris:20100131T080000\r\nDURATION:PT1H\r\nRRULE:FREQ=MONTHLY"),
            event("y", "DTSTART;VALUE=DATE:20080229\r\nRRULE:FREQ=YEARLY"),
            event("y2", "DTSTART;VALUE=DATE:20090610\r\nRRULE:FREQ=YEARLY;INTERVAL=2"),
            event("z", "DTSTART:20100104T230000Z\r\nDURATION:PT30M\r\nRRULE:FREQ=DAILY;UNTIL=20300101T000000Z"),
            event("u", "DTSTART;TZID=Europe/Paris:20100104T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=DAILY;UNTIL=20261230T000000Z"),
            event("c", "DTSTART;TZID=Europe/Paris:20100104T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=DAILY;COUNT=7000"),
            // Occurrence de 2015 déplacée en 2027 : son origine doit rester calculée.
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=Europe/Paris:20100104T090000\r\nDURATION:PT1H\r\nRRULE:FREQ=WEEKLY\r\nSUMMARY:x\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:x\r\nRECURRENCE-ID;TZID=Europe/Paris:20150105T090000\r\nDTSTART;TZID=Europe/Paris:20270106T150000\r\nDURATION:PT1H\r\nSUMMARY:déplacée\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".to_string(),
        ];
        let windows = [
            (utc(2027, 1, 4), utc(2027, 1, 11)),
            (utc(2027, 1, 1), utc(2027, 2, 12)),
            (utc(2026, 12, 27), utc(2027, 1, 3)),
            (utc(2028, 2, 20), utc(2028, 3, 5)),
        ];
        let paris = Tz::from_str("Europe/Paris").unwrap();
        for text in &cases {
            let cal = ICalendar::parse(text).unwrap();
            // Assez pour atteindre la dernière période (mars 2028) depuis 2010, même au jour le jour.
            let all = expand(&cal, paris, 7_000, None);
            for (from, to) in windows {
                let full = in_range(&cal, all.clone(), paris, from, to);
                assert_eq!(occurrences(&cal, paris, from, to), full, "{text} {from}");
            }
        }
        // La réunion quotidienne de 2010 n'est plus dépliée depuis 2010 ni jusqu'à la limite.
        let cal = ICalendar::parse(&cases[0]).unwrap();
        assert!(
            expand(
                &cal,
                paris,
                EXPAND_LIMIT,
                Some((utc(2027, 1, 4), utc(2027, 1, 11)))
            )
            .len()
                < 10
        );
    }

    /// Noms de fuseau venus d'autres logiciels, résolus par calcard : nom d'affichage d'Outlook, identifiant préfixé
    /// (Mozilla), `X-LIC-LOCATION` sous un nom maison. (Un nom inventé sans aucun de ces repères n'est pas résolu :
    /// calcard ne lit pas les règles du VTIMEZONE ; cas marginal, écarté plutôt que d'écrire un moteur de fuseaux.)
    #[test]
    fn fuseaux_d_autres_logiciels() {
        let zone = |tzid: &str, extra: &str| {
            format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:{tzid}\r\n{extra}BEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:f\r\nDTSTART;TZID=\"{tzid}\":20260105T090000\r\nDURATION:PT1H\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
        };
        for text in [
            zone(
                "(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna",
                "",
            ),
            zone("/mozilla.org/20050126_1/Europe/Paris", ""),
            zone("Bureau", "X-LIC-LOCATION:Europe/Paris\r\n"),
        ] {
            let cal = ICalendar::parse(&text).unwrap();
            let occ = occurrences(&cal, Tz::UTC, utc(2026, 1, 1), utc(2026, 1, 10));
            assert_eq!(
                occ[0].start.format("%d %H:%M").to_string(),
                "05 08:00",
                "{text}"
            );
        }
    }
}
