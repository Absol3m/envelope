//! Invitations vues de l'agenda (iTIP, RFC 5546, envoyées par courrier : iMIP, RFC 6047) :
//! - événement qu'on organise : ses participants, les messages `REQUEST` (invitation, mise à jour) et `CANCEL`
//!   (annulation, participant retiré) à leur envoyer, les réponses (`REPLY`) reçues reportées sur l'événement ;
//! - invitation reçue : ajoutée à l'agenda (sans ses alarmes : le texte d'un rappel viendrait de l'expéditeur),
//!   mise à jour par une version plus récente, marquée annulée par un `CANCEL`.
//!
//! L'iCalendar d'une invitation vient de l'expéditeur (entrée non fiable) : lu par calcard, borné en taille par
//! l'appelant, jamais interprété comme du HTML.

use std::collections::HashSet;

use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarMethod,
    ICalendarParameter, ICalendarParameterName, ICalendarParameterValue,
    ICalendarParticipationRole, ICalendarParticipationStatus, ICalendarProperty, ICalendarStatus,
    ICalendarValue,
};
use chrono::{DateTime, Utc};

use super::edit;
use super::ics;
use crate::invite::{address, Person, Reply};

type P = ICalendarProperty;

fn organizer(c: &ICalendarComponent) -> Option<String> {
    c.property(&P::Organizer).and_then(address)
}

/// Participants (hors organisateur) d'un composant.
fn attendee_addresses(c: &ICalendarComponent) -> Vec<String> {
    let org = organizer(c);
    c.properties(&P::Attendee)
        .filter_map(address)
        .filter(|a| Some(a) != org.as_ref())
        .collect()
}

/// Écrit l'organisateur et les participants d'un événement qu'on organise ; ceux qui y étaient gardent leur réponse.
/// Sans participant : plus d'organisateur non plus (un simple événement).
pub fn set_attendees(c: &mut ICalendarComponent, me: &Person, attendees: &[Person]) {
    let kept: Vec<ICalendarEntry> = c.properties(&P::Attendee).cloned().collect();
    c.entries
        .retain(|e| !matches!(e.name, P::Attendee | P::Organizer));
    if attendees.is_empty() {
        return;
    }
    let cn = |p: &Person| {
        p.name
            .as_ref()
            .map(|n| ICalendarParameter::cn(n.trim().to_string()))
    };
    c.entries.push(
        ICalendarEntry::new(P::Organizer)
            .with_param_opt(cn(me))
            .with_value(format!("mailto:{}", me.email)),
    );
    let mut seen = HashSet::from([me.email.to_ascii_lowercase()]);
    for p in attendees {
        let email = p.email.trim().to_ascii_lowercase();
        if !email.contains('@') || !seen.insert(email.clone()) {
            continue;
        }
        let entry = kept
            .iter()
            .find(|e| address(e).as_deref() == Some(email.as_str()))
            .cloned()
            .unwrap_or_else(|| {
                ICalendarEntry::new(P::Attendee)
                    .with_param_opt(cn(p))
                    .with_param(ICalendarParameter::role(
                        ICalendarParticipationRole::ReqParticipant,
                    ))
                    .with_param(ICalendarParameter::partstat(
                        ICalendarParticipationStatus::NeedsAction,
                    ))
                    .with_param(ICalendarParameter::rsvp(true))
                    .with_value(format!("mailto:{email}"))
            });
        c.entries.push(entry);
    }
}

/// Message iTIP : l'objet, avec `METHOD`, sans les alarmes (elles sont propres à chacun).
fn with_method(cal: &ICalendar, method: ICalendarMethod) -> String {
    let mut out = without_alarms(cal);
    if let Some(root) = out.components.first_mut() {
        root.entries.retain(|e| e.name != P::Method);
        root.add_property(P::Method, method);
    }
    out.to_string()
}
/// Message à envoyer depuis l'adresse de l'organisateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub from: String,
    pub to: Vec<String>,
    pub method: &'static str,
    pub ics: String,
}

impl Notice {
    /// Annulation (texte d'annulation) plutôt qu'invitation.
    pub fn is_cancel(&self) -> bool {
        self.method == "CANCEL"
    }
}

/// Événement qu'on organise (`mine` : l'une de nos adresses) : organisateur et participants de son événement
/// principal. Une invitation reçue n'est jamais « à nous » : la modifier ou la supprimer ici ne prévient personne.
fn scheduled(cal: &ICalendar, mine: &dyn Fn(&str) -> bool) -> Option<(String, Vec<String>)> {
    let m = ics::master(cal)?;
    let org = organizer(m).filter(|o| mine(o))?;
    let to = attendee_addresses(m);
    (!to.is_empty()).then_some((org, to))
}

/// Ce que voient les participants : le message d'invitation (sans nos alarmes), lignes dépliées (RFC 5545 § 3.1),
/// sans horodatages, dans un ordre fixe. Une alarme changée n'est pas une mise à jour à leur envoyer.
fn essence(cal: &ICalendar) -> Vec<String> {
    let text = with_method(cal, ICalendarMethod::Request).replace("\r\n ", "");
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !l.starts_with("DTSTAMP") && !l.starts_with("LAST-MODIFIED"))
        .map(str::to_string)
        .collect();
    lines.sort_unstable();
    lines
}

fn uid(cal: &ICalendar) -> Option<&str> {
    ics::master(cal).and_then(|m| m.uid())
}

/// Après une écriture (`before` : l'objet d'avant, s'il existait) : invitation (ou mise à jour) aux participants de
/// chaque objet écrit qui a changé pour eux, annulation pour ceux qui n'y sont plus.
pub fn after_update(
    before: Option<&ICalendar>,
    written: &[&ICalendar],
    mine: &dyn Fn(&str) -> bool,
    now: DateTime<Utc>,
) -> Vec<Notice> {
    let mut out = Vec::new();
    let mut still: HashSet<String> = HashSet::new();
    let was = before.map(|b| (uid(b), essence(b)));
    for cal in written {
        if let Some((from, to)) = scheduled(cal, mine) {
            still.extend(to.iter().cloned());
            if was
                .as_ref()
                .is_some_and(|(u, e)| *u == uid(cal) && *e == essence(cal))
            {
                continue;
            }
            out.push(Notice {
                from,
                to,
                method: "REQUEST",
                ics: with_method(cal, ICalendarMethod::Request),
            });
        }
    }
    if let Some((from, everyone)) = before.and_then(|b| scheduled(b, mine)) {
        let gone: Vec<String> = everyone
            .into_iter()
            .filter(|a| !still.contains(a))
            .collect();
        if let (Some(before), false) = (before, gone.is_empty()) {
            out.push(Notice {
                from,
                to: gone,
                method: "CANCEL",
                ics: cancelled(before, None, now),
            });
        }
    }
    out
}

/// Après une suppression : annulation de l'occurrence `rid` (« cette occurrence ») ou de tout l'événement ; la suite
/// d'une série coupée (« les suivantes ») est une mise à jour.
pub fn after_delete(
    before: &ICalendar,
    rid: Option<&str>,
    kept: Option<&ICalendar>,
    mine: &dyn Fn(&str) -> bool,
    now: DateTime<Utc>,
) -> Vec<Notice> {
    let Some((from, to)) = scheduled(before, mine) else {
        return vec![];
    };
    match kept {
        // Série coupée : la règle raccourcie part en mise à jour.
        Some(k) if rid.is_some() && !has_new_exdate(before, k) => {
            after_update(Some(before), &[k], mine, now)
        }
        // Une occurrence exclue (`kept`), ou tout l'événement.
        _ => vec![Notice {
            from,
            to,
            method: "CANCEL",
            ics: cancelled(before, kept.and(rid), now),
        }],
    }
}

fn has_new_exdate(before: &ICalendar, after: &ICalendar) -> bool {
    let count = |cal: &ICalendar| ics::master(cal).map_or(0, |m| m.properties(&P::Exdate).count());
    count(after) > count(before)
}

/// `CANCEL` (RFC 5546 § 3.2.5) : l'événement (ou la seule occurrence `rid`), `STATUS:CANCELLED`, version suivante.
fn cancelled(cal: &ICalendar, rid: Option<&str>, now: DateTime<Utc>) -> String {
    let Some(mi) = ics::master_id(cal) else {
        return String::new();
    };
    let mut out = ICalendar {
        components: vec![cal.components[0].clone(), cal.components[mi].clone()],
    };
    out.components[0].component_ids = vec![1];
    out.components[1].component_ids.clear();
    let c = &mut out.components[1];
    if let Some(rid) = rid {
        let form = edit::Form::of(c.property(&P::Dtstart));
        c.entries
            .retain(|e| !matches!(e.name, P::Rrule | P::Rdate | P::Exdate | P::RecurrenceId));
        if let Some(entry) = edit::rid_entry(&form, rid) {
            c.entries.push(entry);
        }
    }
    let seq = ics::sequence(c);
    c.entries
        .retain(|e| !matches!(e.name, P::Status | P::Sequence | P::Dtstamp));
    c.add_property(P::Status, ICalendarStatus::Cancelled);
    c.add_sequence(seq + 1);
    c.add_dtstamp(calcard::common::PartialDateTime::from_utc_timestamp(
        now.timestamp(),
    ));
    out.copy_timezones(cal);
    with_method(&out, ICalendarMethod::Cancel)
}

/// Participation de `who` dans un composant (gardée avec ses autres paramètres) ; `true` si elle a changé.
pub(crate) fn set_partstat(
    c: &mut ICalendarComponent,
    who: &str,
    status: ICalendarParticipationStatus,
) -> bool {
    let mut changed = false;
    let wanted = ICalendarParameterValue::Partstat(status.clone());
    for e in c.entries.iter_mut().filter(|e| e.name == P::Attendee) {
        if address(e).as_deref() == Some(who)
            && e.parameter(&ICalendarParameterName::Partstat) != Some(&wanted)
        {
            e.params.retain(|p| {
                !matches!(
                    p.name,
                    ICalendarParameterName::Partstat | ICalendarParameterName::Rsvp
                )
            });
            e.params.push(ICalendarParameter::partstat(status.clone()));
            changed = true;
        }
    }
    changed
}

/// Notre réponse, reportée sur l'événement enregistré (toutes ses occurrences).
pub fn record_reply(cal: &mut ICalendar, me: &str, reply: Reply) {
    for c in cal.components.iter_mut().filter(|c| ics::is_event(c)) {
        set_partstat(c, me, reply.status());
    }
}

/// Réponse (`REPLY`) d'un participant, reçue de l'adresse `from` : sa participation est reportée sur l'événement
/// qu'on organise (seulement la sienne, et seulement s'il en est participant). `None` si rien ne change.
pub fn apply_reply(stored: &ICalendar, reply: &ICalendar, from: &str) -> Option<ICalendar> {
    let from = from.trim().to_ascii_lowercase();
    let mut out = stored.clone();
    let mut changed = false;
    for rc in reply.components.iter().filter(|c| ics::is_event(c)) {
        let Some(status) = rc
            .properties(&P::Attendee)
            .find(|e| address(e).as_deref() == Some(from.as_str()))
            .and_then(|e| match e.parameter(&ICalendarParameterName::Partstat) {
                Some(ICalendarParameterValue::Partstat(s)) => Some(s.clone()),
                _ => None,
            })
        else {
            continue;
        };
        // La réponse vise une occurrence (`RECURRENCE-ID`) ou toute la série.
        let rid = recurrence_id(rc);
        for c in out
            .components
            .iter_mut()
            .filter(|c| ics::is_event(c) && (rid.is_none() || recurrence_id(c) == rid))
        {
            changed |= set_partstat(c, &from, status.clone());
        }
    }
    changed.then_some(out)
}

fn without_alarms(cal: &ICalendar) -> ICalendar {
    let mut out = cal.clone();
    for c in out.components.iter_mut() {
        c.component_ids.retain(|&i| {
            cal.components
                .get(i as usize)
                .is_none_or(|a| a.component_type != ICalendarComponentType::VAlarm)
        });
    }
    out
}

fn recurrence_id(c: &ICalendarComponent) -> Option<chrono::NaiveDateTime> {
    ics::date_value(c, &P::RecurrenceId).and_then(ics::wall)
}

/// Alarmes qu'on avait mises sur l'événement principal de `from`, reportées sur celui de `to`.
fn keep_alarms(from: &ICalendar, to: &mut ICalendar) {
    let (Some(src), Some(dst)) = (ics::master_id(from), ics::master_id(to)) else {
        return;
    };
    for &i in &from.components[src].component_ids {
        let Some(a) = from.components.get(i as usize) else {
            continue;
        };
        if a.component_type == ICalendarComponentType::VAlarm && a.component_ids.is_empty() {
            let id = to.components.len() as u32;
            to.components.push(a.clone());
            to.components[dst].component_ids.push(id);
        }
    }
}

/// Invitation reçue (`REQUEST`, objet d'un seul UID, sans `METHOD` : voir `ics::split`), à ranger dans l'agenda :
/// sans les alarmes de l'expéditeur (on garde les nôtres), et seulement si elle est plus récente que ce qu'on a
/// (`None` sinon). Une invitation qui ne vise qu'une occurrence devient une exception de la série enregistrée.
pub fn merge_request(stored: Option<&ICalendar>, incoming: &ICalendar) -> Option<ICalendar> {
    let Some(stored) = stored else {
        return Some(without_alarms(incoming));
    };
    let inc = ics::master(incoming)?;
    match recurrence_id(inc) {
        None => {
            if version(incoming) <= version(stored) {
                return None;
            }
            let mut incoming = without_alarms(incoming);
            keep_alarms(stored, &mut incoming);
            Some(incoming)
        }
        Some(rid) => {
            let mut out = stored.clone();
            let mut comp = inc.clone();
            comp.component_ids.clear();
            match out
                .components
                .iter()
                .position(|c| ics::is_event(c) && recurrence_id(c) == Some(rid))
            {
                Some(i) => {
                    if component_version(&comp) <= component_version(&out.components[i]) {
                        return None;
                    }
                    out.components[i] = comp;
                }
                None => {
                    let id = out.components.len() as u32;
                    out.components.push(comp);
                    out.components[0].component_ids.push(id);
                }
            }
            // Fuseaux : ceux de la série (une exception reprend le fuseau de sa série ; calcard lit aussi les noms
            // IANA et Windows sans `VTIMEZONE`).
            Some(out)
        }
    }
}

/// Version d'une invitation (`SEQUENCE`, puis `DTSTAMP`) : une plus ancienne ne remplace pas ce qu'on a.
pub fn version(cal: &ICalendar) -> (i64, String) {
    ics::master(cal).map(component_version).unwrap_or_default()
}

fn component_version(m: &ICalendarComponent) -> (i64, String) {
    let seq = ics::sequence(m);
    let stamp = m
        .property(&P::Dtstamp)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_partial_date_time)
        .and_then(ics::wall)
        .map(|w| w.to_string())
        .unwrap_or_default();
    (seq, stamp)
}

/// `CANCEL` reçu : l'événement (ou l'occurrence visée) est marqué annulé ; `None` si rien ne change.
pub fn apply_cancel(stored: &ICalendar, cancel: &ICalendar) -> Option<ICalendar> {
    let mut out = stored.clone();
    let mut changed = false;
    for cc in cancel.components.iter().filter(|c| ics::is_event(c)) {
        let rid = recurrence_id(cc);
        let master = ics::master_id(&out)?;
        let target = match rid {
            None => Some(master),
            Some(r) => out
                .components
                .iter()
                .position(|c| ics::is_event(c) && recurrence_id(c) == Some(r)),
        };
        match target {
            Some(i) => {
                let c = &mut out.components[i];
                if c.status() != Some(&ICalendarStatus::Cancelled) {
                    c.entries.retain(|e| e.name != P::Status);
                    c.add_property(P::Status, ICalendarStatus::Cancelled);
                    changed = true;
                }
            }
            // Occurrence d'une série sans exception : exclue de la série.
            None => {
                if let Some(e) = cc.property(&P::RecurrenceId) {
                    let mut ex = e.clone();
                    ex.name = P::Exdate;
                    out.components[master].entries.push(ex);
                    changed = true;
                }
            }
        }
    }
    changed.then_some(out)
}

#[cfg(test)]
mod tests;
