//! Invitations d'agenda reçues par mail (iMIP, RFC 6047 ; iTIP, RFC 5546) : lecture de l'objet iCalendar joint,
//! réponse à l'organisateur (accepter, peut-être, refuser) et ouverture dans l'agenda du système.
//!
//! L'iCalendar vient de l'expéditeur (entrée non fiable) : lu par `calcard` (bibliothèque de Stalwart, éprouvée sur
//! les invitations réelles, dont les fuseaux propres à Outlook) plutôt que par un analyseur maison, et borné en taille.
//! L'agenda lui-même reste celui du système (Calendrier, Outlook…) : on lui confie le fichier, il fait l'ajout.

use calcard::common::timezone::Tz;
use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarEntry, ICalendarMethod,
    ICalendarParameter, ICalendarParameterName, ICalendarParameterValue,
    ICalendarParticipationStatus, ICalendarProperty, ICalendarStatus, ICalendarValue,
};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use ts_rs::TS;

use crate::error::{AppError, Result};
use crate::mail::account::Account;
use crate::AppState;
use envelope_core::attachment::{is_calendar, CALENDAR_MAX};
/// Participants détaillés au plus (une invitation à toute une entreprise en compte des milliers).
const MAX_ATTENDEES: usize = 100;

/// Ce que l'invitation demande (`METHOD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum InviteMethod {
    /// Invitation (ou mise à jour) : on peut répondre.
    Request,
    /// Événement annulé par l'organisateur.
    Cancel,
    /// Réponse d'un participant (on est l'organisateur).
    Reply,
    /// Événement publié, sans réponse attendue.
    Publish,
    Other,
}

/// Participation d'une personne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum PartStat {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
    Delegated,
}

/// Réponse qu'on peut envoyer (et qu'on garde en base, `invite_replies.partstat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, sqlx::Type)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Reply {
    Accepted,
    Tentative,
    Declined,
}

impl Reply {
    pub(crate) fn status(self) -> ICalendarParticipationStatus {
        match self {
            Reply::Accepted => ICalendarParticipationStatus::Accepted,
            Reply::Tentative => ICalendarParticipationStatus::Tentative,
            Reply::Declined => ICalendarParticipationStatus::Declined,
        }
    }
}

/// Instant de début ou de fin. `floating` : heure « locale où qu'on soit » (ou journée entière) : `at` est alors
/// l'heure murale lue comme UTC, à afficher en UTC ; sinon `at` est un vrai instant, à afficher dans le fuseau local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct When {
    /// Millisecondes depuis l'époque.
    pub at: i64,
    pub floating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Attendee {
    #[serde(flatten)]
    #[ts(flatten)]
    pub person: Person,
    pub status: PartStat,
}

/// Invitation jointe à un message, telle que l'interface l'affiche.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub method: InviteMethod,
    /// Texte venu de l'expéditeur (non fiable) : affiché comme texte, jamais comme HTML.
    pub summary: Option<String>,
    pub location: Option<String>,
    pub start: Option<When>,
    pub end: Option<When>,
    /// Journée(s) entière(s) : pas d'heure à afficher.
    pub all_day: bool,
    /// Événement répété (règle `RRULE`) : la date affichée est la première occurrence.
    pub recurring: bool,
    /// Annulé (`METHOD:CANCEL` ou `STATUS:CANCELLED`).
    pub cancelled: bool,
    pub organizer: Option<Person>,
    /// Au plus `MAX_ATTENDEES` ; `attendee_count` donne le total.
    pub attendees: Vec<Attendee>,
    pub attendee_count: usize,
    /// Notre adresse parmi les participants (celle du compte ou d'un de ses alias).
    pub me: Option<String>,
    /// Réponse déjà envoyée depuis Envelope à cette version de l'invitation.
    pub replied: Option<Reply>,
    /// Événement de l'agenda qui la porte (une invitation reçue y est ajoutée d'elle-même).
    pub event_id: Option<i64>,
    /// Événements « occupé » de l'agenda qui chevauchent sa première occurrence, en heure murale du fuseau demandé.
    pub conflicts: Vec<crate::calendar::EventOccurrence>,
}

/// Invitation lue, avec ce qu'il faut pour répondre.
struct Parsed {
    calendar: ICalendar,
    /// Indice de l'événement retenu (l'événement principal, pas une exception de répétition).
    event: usize,
    invite: Invite,
    uid: String,
    recurrence_id: String,
    sequence: i64,
}

pub(crate) fn text(comp: &ICalendarComponent, prop: ICalendarProperty) -> Option<String> {
    comp.property(&prop)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_text)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn param_text<'a>(entry: &'a ICalendarEntry, name: &ICalendarParameterName) -> Option<&'a str> {
    entry
        .parameter(name)
        .and_then(ICalendarParameterValue::as_text)
}

/// Adresse d'un `ORGANIZER` / `ATTENDEE` (`mailto:` retiré), en minuscules ; rien si ce n'est pas une adresse.
pub(crate) fn address(entry: &ICalendarEntry) -> Option<String> {
    entry
        .calendar_address()
        .map(str::trim)
        .filter(|a| a.contains('@'))
        .map(str::to_ascii_lowercase)
}

pub(crate) fn person(entry: &ICalendarEntry) -> Option<Person> {
    Some(Person {
        email: address(entry)?,
        name: param_text(entry, &ICalendarParameterName::Cn)
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string),
    })
}

/// Participants d'un événement (ceux sans adresse sont ignorés).
pub(crate) fn attendees(comp: &ICalendarComponent) -> Vec<Attendee> {
    comp.properties(&ICalendarProperty::Attendee)
        .filter_map(|e| {
            Some(Attendee {
                person: person(e)?,
                status: partstat(e),
            })
        })
        .collect()
}

fn partstat(entry: &ICalendarEntry) -> PartStat {
    use ICalendarParticipationStatus as S;
    match entry.parameter(&ICalendarParameterName::Partstat) {
        Some(ICalendarParameterValue::Partstat(S::Accepted)) => PartStat::Accepted,
        Some(ICalendarParameterValue::Partstat(S::Tentative)) => PartStat::Tentative,
        Some(ICalendarParameterValue::Partstat(S::Declined)) => PartStat::Declined,
        Some(ICalendarParameterValue::Partstat(S::Delegated)) => PartStat::Delegated,
        _ => PartStat::NeedsAction,
    }
}

fn when(dt: &DateTime<Tz>) -> When {
    match dt.timezone() {
        Tz::Floating => When {
            at: dt.naive_local().and_utc().timestamp_millis(),
            floating: true,
        },
        _ => When {
            at: dt.timestamp_millis(),
            floating: false,
        },
    }
}

/// Lit un objet iCalendar ; rien si ce n'est pas un événement (tâche, fiche, texte quelconque).
fn parse(ics: &str) -> Option<Parsed> {
    let calendar = ICalendar::parse(ics).ok()?;
    let root = calendar.components.first()?;
    let method = match root
        .property(&ICalendarProperty::Method)
        .and_then(|e| e.values.first())
    {
        Some(ICalendarValue::Method(m)) => match m {
            ICalendarMethod::Request | ICalendarMethod::Add => InviteMethod::Request,
            ICalendarMethod::Cancel => InviteMethod::Cancel,
            ICalendarMethod::Reply => InviteMethod::Reply,
            ICalendarMethod::Publish => InviteMethod::Publish,
            _ => InviteMethod::Other,
        },
        // Sans `METHOD` : un simple fichier d'événement, à ajouter à l'agenda.
        None => InviteMethod::Publish,
        Some(_) => InviteMethod::Other,
    };
    let event = crate::calendar::ics::master_id(&calendar)?;
    let comp = &calendar.components[event];
    let all_day = crate::calendar::ics::all_day(comp);
    // Première occurrence (fuseaux de l'invitation, y compris les noms Windows d'Outlook ; sans fuseau : heure murale).
    let first = calendar
        .expand_dates(Tz::Floating, 1)
        .events
        .into_iter()
        .find(|e| e.comp_id as usize == event);
    let (start, end) = match &first {
        Some(e) => (
            Some(when(&e.start)),
            Some(when(&crate::calendar::ics::end_of(e))),
        ),
        None => (None, None),
    };

    let organizer = comp
        .property(&ICalendarProperty::Organizer)
        .and_then(person);
    let mut attendees = attendees(comp);
    let attendee_count = attendees.len();
    attendees.truncate(MAX_ATTENDEES);
    let cancelled =
        method == InviteMethod::Cancel || matches!(comp.status(), Some(ICalendarStatus::Cancelled));
    let sequence = crate::calendar::ics::sequence(comp);
    let recurrence_id = comp
        .property(&ICalendarProperty::RecurrenceId)
        .and_then(|e| e.values.first())
        .and_then(ICalendarValue::as_partial_date_time)
        .and_then(|d| d.to_rfc3339())
        .unwrap_or_default();
    let invite = Invite {
        method,
        summary: text(comp, ICalendarProperty::Summary),
        location: text(comp, ICalendarProperty::Location),
        start,
        end,
        all_day,
        recurring: comp.is_recurrent(),
        cancelled,
        organizer,
        attendees,
        attendee_count,
        me: None,
        replied: None,
        event_id: None,
        conflicts: vec![],
    };
    Some(Parsed {
        uid: comp.uid()?.to_string(),
        calendar,
        event,
        invite,
        recurrence_id,
        sequence,
    })
}

impl Parsed {
    /// L'événement à ranger dans l'agenda (sans `METHOD`, avec ses fuseaux).
    fn object(&self) -> Option<ICalendar> {
        crate::calendar::ics::split(&self.calendar)
            .into_iter()
            .next()
            .map(|(_, cal)| cal)
    }
}

/// Notre adresse parmi les participants : celle du compte, sinon celle d'un alias.
fn my_address(account: &Account, attendees: &[Attendee]) -> Option<String> {
    attendees
        .iter()
        .find(|a| account.owns_address(&a.person.email))
        .map(|a| a.person.email.clone())
}

/// Réponse (`METHOD:REPLY`, RFC 5546 § 3.2.3) : l'événement réduit à ce qui l'identifie (UID, RECURRENCE-ID,
/// SEQUENCE, dates, organisateur), notre seule ligne `ATTENDEE` avec la participation choisie, et les fuseaux utilisés.
pub(crate) fn reply_ics(
    calendar: &ICalendar,
    event: usize,
    me: &str,
    reply: Reply,
    now: DateTime<chrono::Utc>,
) -> String {
    use ICalendarProperty as P;
    const KEPT: &[ICalendarProperty] = &[
        P::Uid,
        P::RecurrenceId,
        P::Sequence,
        P::Dtstart,
        P::Dtend,
        P::Duration,
        P::Summary,
        P::Organizer,
    ];
    let source = &calendar.components[event];
    let mut event = ICalendarComponent::new(ICalendarComponentType::VEvent);
    event.entries = source
        .entries
        .iter()
        .filter(|e| KEPT.contains(&e.name))
        .cloned()
        .collect();
    event.add_dtstamp(calcard::common::PartialDateTime::from_utc_timestamp(
        now.timestamp(),
    ));
    let cn = source
        .properties(&P::Attendee)
        .find(|e| address(e).as_deref() == Some(me))
        .and_then(|e| param_text(e, &ICalendarParameterName::Cn).map(str::to_string));
    let mut params = vec![ICalendarParameter::partstat(reply.status())];
    if let Some(cn) = cn {
        params.push(ICalendarParameter::cn(cn));
    }
    event.add_property_with_params(P::Attendee, params, format!("mailto:{me}"));

    let mut root = ICalendarComponent::new(ICalendarComponentType::VCalendar);
    root.add_property(P::Prodid, crate::calendar::ics::PRODID);
    root.add_property(P::Version, "2.0");
    root.add_property(P::Method, ICalendarMethod::Reply);
    let mut out = ICalendar {
        components: vec![root, event],
    };
    out.components[0].component_ids = vec![1];
    out.copy_timezones(calendar);
    out.to_string()
}

/// Pièce jointe iCalendar d'un message (la plus probable s'il y en a plusieurs) : même règle que l'interface.
async fn calendar_attachment(pool: &SqlitePool, message_id: i64) -> Result<Option<i64>> {
    let rows: Vec<(i64, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT id, mime_type, filename, size FROM attachments WHERE message_id = ? ORDER BY id",
    )
    .bind(message_id)
    .fetch_all(pool)
    .await?;
    let mut found: Vec<_> = rows
        .into_iter()
        .filter(|(_, mime, name, size)| is_calendar(mime, name.as_deref(), (*size).max(0) as u64))
        .collect();
    found.sort_by_key(|(_, mime, ..)| !mime.eq_ignore_ascii_case("text/calendar"));
    Ok(found.first().map(|(id, ..)| *id))
}

/// Invitation jointe au message (fichier et contenu lu) ; rien si le message n'en a pas.
async fn read(state: &AppState, message_id: i64) -> Result<Option<(std::path::PathBuf, Parsed)>> {
    read_in(&Store::of(state), message_id).await
}

/// Base et dossiers où lire les pièces jointes (l'état de l'application, ou un dossier d'essai).
pub struct Store<'a> {
    pub db: &'a SqlitePool,
    pub attachments_dir: &'a std::path::Path,
    pub raw_dir: &'a std::path::Path,
}

impl<'a> Store<'a> {
    pub fn of(state: &'a AppState) -> Self {
        Self {
            db: &state.db,
            attachments_dir: &state.attachments_dir,
            raw_dir: &state.raw_dir,
        }
    }
}

async fn read_in(
    store: &Store<'_>,
    message_id: i64,
) -> Result<Option<(std::path::PathBuf, Parsed)>> {
    let Some(attachment) = calendar_attachment(store.db, message_id).await? else {
        return Ok(None);
    };
    let file = crate::attachments::attachment_file(
        store.db,
        store.attachments_dir,
        store.raw_dir,
        attachment,
    )
    .await?;
    if tokio::fs::metadata(&file.path).await?.len() > CALENDAR_MAX {
        return Ok(None);
    }
    let bytes = tokio::fs::read(&file.path).await?;
    Ok(parse(&String::from_utf8_lossy(&bytes)).map(|p| (file.path, p)))
}

/// Compte du message.
async fn account_of(pool: &SqlitePool, message_id: i64) -> Result<Account> {
    let account_id: String = sqlx::query_scalar("SELECT account_id FROM messages WHERE id = ?")
        .bind(message_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AppError::NotFound(msg!(
                "not_found.message",
                "message not found: {id}",
                id = message_id
            ))
        })?;
    crate::mail::account::get(pool, &account_id).await
}

async fn replied(pool: &SqlitePool, account_id: &str, p: &Parsed) -> Result<Option<Reply>> {
    Ok(sqlx::query_scalar(
        "SELECT partstat FROM invite_replies WHERE account_id = ? AND uid = ? AND recurrence_id = ? AND sequence >= ?",
    )
    .bind(account_id)
    .bind(&p.uid)
    .bind(&p.recurrence_id)
    .bind(p.sequence)
    .fetch_optional(pool)
    .await?)
}

/// L'invitation jointe au message, vue du compte qui l'a reçue ; rien si le message n'en a pas. Elle est aussi
/// reportée dans l'agenda (voir `file`) ; `tz` : fuseau d'affichage des conflits.
pub async fn for_message(state: &AppState, message_id: i64, tz: &str) -> Result<Option<Invite>> {
    let Some((_, parsed)) = read(state, message_id).await? else {
        return Ok(None);
    };
    let account = account_of(&state.db, message_id).await?;
    let replied = replied(&state.db, &account.id, &parsed).await?;
    let me = my_address(&account, &parsed.invite.attendees);
    let event_id = file(&state.db, message_id, &account, &parsed, me.is_some()).await?;
    let conflicts = match (&parsed.invite.start, &parsed.invite.end) {
        (Some(start), Some(end))
            if parsed.invite.method == InviteMethod::Request && !parsed.invite.all_day =>
        {
            crate::calendar::busy_during(&state.db, *start, *end, tz, event_id).await?
        }
        _ => vec![],
    };
    Ok(Some(Invite {
        me,
        replied,
        event_id,
        conflicts,
        ..parsed.invite
    }))
}

/// Reporte l'invitation dans l'agenda, comme le font Calendrier d'Apple ou Outlook : une invitation qui nous
/// est adressée (`invited`) y est ajoutée ou mise à jour (si elle est plus récente), une annulation y marque
/// l'événement annulé, la réponse d'un participant à un événement qu'on organise y est notée (seulement la sienne,
/// et seulement s'il l'envoie lui-même). Rien pour un message des indésirables. Rend l'événement qui la porte.
async fn file(
    pool: &SqlitePool,
    message_id: i64,
    account: &Account,
    parsed: &Parsed,
    invited: bool,
) -> Result<Option<i64>> {
    use crate::calendar::{scheduling, Filing};
    let (from, junk): (String, bool) = sqlx::query_as(
        "SELECT m.from_addr, COALESCE(f.role = ?, 0) FROM messages m JOIN folders f ON f.id = m.folder_id \
         WHERE m.id = ?",
    )
    .bind(envelope_core::role::FolderRole::Junk)
    .bind(message_id)
    .fetch_one(pool)
    .await?;
    let Some(object) = parsed.object() else {
        return Ok(None);
    };
    let organizer_is_me = parsed
        .invite
        .organizer
        .as_ref()
        .is_some_and(|o| account.owns_address(&o.email));
    let method = parsed.invite.method;
    crate::calendar::file_by_uid(pool, &parsed.uid, |stored| match (method, stored) {
        _ if junk => Filing::Keep,
        (InviteMethod::Request, _) if invited && !parsed.invite.cancelled => {
            scheduling::merge_request(stored, &object).into()
        }
        (InviteMethod::Cancel, Some(s)) if !organizer_is_me => {
            scheduling::apply_cancel(s, &object).into()
        }
        (InviteMethod::Reply, Some(s)) if organizer_is_me => {
            scheduling::apply_reply(s, &object, &from).into()
        }
        _ => Filing::Keep,
    })
    .await
}

/// Reporte dans l'agenda les invitations arrivées depuis la dernière passe (messages de moins de 60 jours, chacun
/// examiné une fois : une erreur est journalisée, la lecture du message la retentera). Rend le nombre
/// d'événements touchés.
pub async fn file_new(store: &Store<'_>, account_id: &str) -> Result<usize> {
    const RECENT_DAYS: i64 = 60;
    const BATCH: i64 = 200;
    let since = chrono::DateTime::from_timestamp(crate::clock::now() - RECENT_DAYS * 86_400, 0)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    // Filtre large (type ou extension) ; `read` applique la règle exacte de l'interface. Les indésirables attendent
    // d'en sortir.
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
         WHERE m.account_id = ? AND m.date >= ? AND COALESCE(f.role, '') <> ? \
           AND NOT EXISTS (SELECT 1 FROM invites_filed i WHERE i.message_id = m.id) \
           AND EXISTS (SELECT 1 FROM attachments a WHERE a.message_id = m.id \
                       AND (lower(a.mime_type) IN ('text/calendar', 'application/ics') \
                            OR lower(a.filename) LIKE '%.ics')) \
         ORDER BY m.date LIMIT ?",
    )
    .bind(account_id)
    .bind(since)
    .bind(envelope_core::role::FolderRole::Junk)
    .bind(BATCH)
    .fetch_all(store.db)
    .await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let account = crate::mail::account::get(store.db, account_id).await?;
    let mut filed = 0;
    for &id in &ids {
        match file_message(store, &account, id).await {
            Ok(true) => filed += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!("invitation of message {id}: {e}"),
        }
    }
    sqlx::query("INSERT OR IGNORE INTO invites_filed (message_id) SELECT value FROM json_each(?)")
        .bind(crate::address_book::json(&ids))
        .execute(store.db)
        .await?;
    Ok(filed)
}

/// Reporte l'invitation d'un message dans l'agenda ; vrai si un événement la porte.
async fn file_message(store: &Store<'_>, account: &Account, message_id: i64) -> Result<bool> {
    let Some((_, parsed)) = read_in(store, message_id).await? else {
        return Ok(false);
    };
    let invited = my_address(account, &parsed.invite.attendees).is_some();
    Ok(file(store.db, message_id, account, &parsed, invited)
        .await?
        .is_some())
}

/// Réponse prête à envoyer : le message (objet et texte rédigés par l'interface, dans sa langue) et ce qu'il faut
/// noter une fois parti.
pub struct Prepared {
    pub account: Account,
    pub message: crate::mail::smtp::OutgoingMessage,
    uid: String,
    recurrence_id: String,
    sequence: i64,
    reply: Reply,
}

/// Prépare la réponse à l'invitation du message ; refusée si ce n'est pas une invitation qui attend une réponse de
/// notre part.
pub async fn prepare(
    state: &AppState,
    message_id: i64,
    reply: Reply,
    subject: String,
    body: String,
) -> Result<Prepared> {
    let not_invited = || {
        AppError::Invalid(msg!(
            "invite.cannot_reply",
            "this invitation doesn't expect an answer from this account"
        ))
    };
    let (_, parsed) = read(state, message_id).await?.ok_or_else(not_invited)?;
    let account = account_of(&state.db, message_id).await?;
    let me = my_address(&account, &parsed.invite.attendees).ok_or_else(not_invited)?;
    let organizer = parsed.invite.organizer.clone().ok_or_else(not_invited)?;
    if parsed.invite.method != InviteMethod::Request || parsed.invite.cancelled {
        return Err(not_invited());
    }
    // Fil de la réponse, comme « Répondre » : références du message, puis son propre identifiant.
    let (parent, refs): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT message_id, references_ids FROM messages WHERE id = ?")
            .bind(message_id)
            .fetch_one(&state.db)
            .await?;
    let mut references: Vec<String> = refs
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();
    if let Some(p) = &parent {
        if !references.contains(p) {
            references.push(p.clone());
        }
    }
    let ics = reply_ics(
        &parsed.calendar,
        parsed.event,
        &me,
        reply,
        chrono::Utc::now(),
    );
    let message = crate::mail::smtp::OutgoingMessage {
        in_reply_to: parent,
        references,
        ..crate::mail::smtp::OutgoingMessage::imip(
            me.clone(),
            vec![organizer.email],
            subject,
            body,
            "REPLY",
            ics,
        )
    };
    Ok(Prepared {
        account,
        message,
        uid: parsed.uid,
        recurrence_id: parsed.recurrence_id,
        sequence: parsed.sequence,
        reply,
    })
}

/// Invitation (toute la série) rangée dans un agenda dont le serveur planifie lui-même : la réponse y est notée, et
/// c'est lui qui la transmet (un courrier la doublerait chez l'organisateur). Rend `false` sinon (à envoyer).
pub async fn reply_by_server(pool: &SqlitePool, p: &Prepared) -> Result<bool> {
    if !p.recurrence_id.is_empty() {
        return Ok(false);
    }
    let Some(event) = crate::calendar::server_scheduled(pool, &p.uid).await? else {
        return Ok(false);
    };
    let me = p.message.from_email.as_deref().unwrap_or_default();
    crate::calendar::set_own_reply(pool, event, me, p.reply).await?;
    note_sent(pool, &p.account.id, &p.uid, "", p.sequence, p.reply).await?;
    Ok(true)
}

/// Note la réponse envoyée (elle s'affiche sur l'invitation, et sur ses copies).
pub async fn record(pool: &SqlitePool, p: &Prepared) -> Result<()> {
    let me = p.message.from_email.as_deref().unwrap_or_default();
    note_reply(
        pool,
        &p.account.id,
        &p.uid,
        &p.recurrence_id,
        p.sequence,
        me,
        p.reply,
    )
    .await
}

/// Réponse `reply` de notre adresse `me` à l'invitation `uid` : notée pour les messages qui la portent, et sur
/// l'événement de l'agenda (retiré si on refuse toute la série).
pub(crate) async fn note_reply(
    pool: &SqlitePool,
    account_id: &str,
    uid: &str,
    recurrence_id: &str,
    sequence: i64,
    me: &str,
    reply: Reply,
) -> Result<()> {
    note_sent(pool, account_id, uid, recurrence_id, sequence, reply).await?;
    use crate::calendar::Filing;
    crate::calendar::file_by_uid(pool, uid, |stored| match (stored, reply) {
        (Some(_), Reply::Declined) if recurrence_id.is_empty() => Filing::Remove,
        (Some(s), _) => {
            let mut cal = s.clone();
            crate::calendar::scheduling::record_reply(&mut cal, me, reply);
            Filing::Put(cal)
        }
        (None, _) => Filing::Keep,
    })
    .await?;
    Ok(())
}

/// Réponse notée pour les messages qui portent l'invitation (seulement).
pub(crate) async fn note_sent(
    pool: &SqlitePool,
    account_id: &str,
    uid: &str,
    recurrence_id: &str,
    sequence: i64,
    reply: Reply,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO invite_replies (account_id, uid, recurrence_id, sequence, partstat, replied_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (account_id, uid, recurrence_id) DO UPDATE SET \
         sequence = excluded.sequence, partstat = excluded.partstat, replied_at = excluded.replied_at",
    )
    .bind(account_id)
    .bind(uid)
    .bind(recurrence_id)
    .bind(sequence)
    .bind(reply)
    .bind(crate::clock::now())
    .execute(pool)
    .await?;
    Ok(())
}

/// Ajoute l'événement du message à l'agenda (fichier d'événement, invitation qui ne nous est pas adressée) ; une
/// version déjà enregistrée n'est remplacée que par une plus récente. Rend l'événement.
pub async fn add_to_calendar(state: &AppState, message_id: i64) -> Result<i64> {
    let not_found =
        || AppError::NotFound(msg!("invite.not_found", "this message has no invitation"));
    let (_, parsed) = read(state, message_id).await?.ok_or_else(not_found)?;
    let object = parsed.object().ok_or_else(not_found)?;
    crate::calendar::file_by_uid(&state.db, &parsed.uid, |stored| {
        crate::calendar::scheduling::merge_request(stored, &object).into()
    })
    .await?
    .ok_or_else(not_found)
}

/// Copie l'invitation dans un fichier `.ics` (dossier des pièces jointes) et le rend : l'agenda du système l'ouvre
/// (le nom de la pièce jointe peut manquer ou ne pas finir en `.ics`).
pub async fn calendar_file(state: &AppState, message_id: i64) -> Result<std::path::PathBuf> {
    let (src, _) = read(state, message_id).await?.ok_or_else(|| {
        AppError::NotFound(msg!("invite.not_found", "this message has no invitation"))
    })?;
    let dir = state.attachments_dir.join("calendar");
    crate::private::create_dir_all(&dir).await?;
    let path = dir.join(format!("invitation-{message_id}.ics"));
    tokio::fs::copy(&src, &path).await?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const REQUEST: &str = "BEGIN:VCALENDAR\r\nPRODID:-//Test//EN\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\n\
BEGIN:VTIMEZONE\r\nTZID:Romance Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\n\
TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\n\
BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:abc-123\r\nSEQUENCE:2\r\nDTSTAMP:20270101T080000Z\r\n\
DTSTART;TZID=Romance Standard Time:20270115T100000\r\nDTEND;TZID=Romance Standard Time:20270115T113000\r\n\
SUMMARY:Point projet\r\nLOCATION:Salle 3\r\nORGANIZER;CN=Alice Martin:mailto:alice@example.org\r\n\
ATTENDEE;CN=Moi;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:Me@X.fr\r\n\
ATTENDEE;CN=Bob;PARTSTAT=ACCEPTED:mailto:bob@example.org\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn invitation_lue_avec_le_fuseau_d_outlook() {
        let p = parse(REQUEST).unwrap();
        let i = &p.invite;
        assert_eq!(i.method, InviteMethod::Request);
        assert_eq!(i.summary.as_deref(), Some("Point projet"));
        assert_eq!(i.location.as_deref(), Some("Salle 3"));
        // 10 h à Paris en hiver = 9 h UTC.
        let start = i.start.unwrap();
        assert!(!start.floating);
        assert_eq!(
            start.at,
            chrono::Utc
                .with_ymd_and_hms(2027, 1, 15, 9, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(i.end.unwrap().at - start.at, 90 * 60 * 1000);
        assert!(!i.all_day && !i.recurring && !i.cancelled);
        assert_eq!(i.organizer.as_ref().unwrap().email, "alice@example.org");
        assert_eq!(
            i.organizer.as_ref().unwrap().name.as_deref(),
            Some("Alice Martin")
        );
        assert_eq!(i.attendee_count, 2);
        assert_eq!(i.attendees[0].person.email, "me@x.fr");
        assert_eq!(i.attendees[0].status, PartStat::NeedsAction);
        assert_eq!(i.attendees[1].status, PartStat::Accepted);
        assert_eq!((p.uid.as_str(), p.sequence), ("abc-123", 2));
    }

    #[test]
    fn journee_entiere_et_heure_flottante() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20270301\r\n\
DTEND;VALUE=DATE:20270302\r\nSUMMARY:Congé\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let p = parse(ics).unwrap();
        assert_eq!(
            p.invite.method,
            InviteMethod::Publish,
            "sans METHOD : fichier d'événement"
        );
        assert!(p.invite.all_day && p.invite.recurring);
        let start = p.invite.start.unwrap();
        assert!(start.floating);
        assert_eq!(
            start.at,
            chrono::Utc
                .with_ymd_and_hms(2027, 3, 1, 0, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn annulation_et_contenu_qui_n_est_pas_un_evenement() {
        let cancel = REQUEST.replace("METHOD:REQUEST", "METHOD:CANCEL");
        let p = parse(&cancel).unwrap();
        assert!(p.invite.cancelled && p.invite.method == InviteMethod::Cancel);
        assert!(parse("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:t\r\nEND:VTODO\r\nEND:VCALENDAR\r\n").is_none());
        assert!(parse("pas un calendrier").is_none());
        assert!(parse("").is_none());
    }

    #[test]
    fn notre_adresse_y_compris_par_un_alias() {
        let p = parse(REQUEST).unwrap();
        let mut account = Account::fixture();
        account.email = "autre@x.fr".into();
        assert_eq!(my_address(&account, &p.invite.attendees), None);
        account.identities.push(crate::mail::account::Identity {
            id: 1,
            name: String::new(),
            email: "ME@x.fr".into(),
            signature: String::new(),
        });
        assert_eq!(
            my_address(&account, &p.invite.attendees).as_deref(),
            Some("me@x.fr")
        );
    }

    /// Le message part en `multipart/alternative` : texte, puis l'objet iCalendar en `text/calendar; method=REPLY`
    /// (RFC 6047 § 2.4), que l'agenda de l'organisateur traite tout seul.
    #[test]
    fn message_de_reponse_imip() {
        let p = parse(REQUEST).unwrap();
        let account = Account::fixture();
        let out = crate::mail::smtp::OutgoingMessage {
            to: vec!["alice@example.org".into()],
            subject: "Accepté : Point projet".into(),
            body_text: "J'ai accepté.".into(),
            calendar: Some(crate::mail::smtp::CalendarPart {
                method: "REPLY",
                ics: reply_ics(
                    &p.calendar,
                    p.event,
                    "me@x.fr",
                    Reply::Accepted,
                    chrono::Utc::now(),
                ),
            }),
            ..Default::default()
        };
        let raw = String::from_utf8(
            crate::mail::smtp::build_message(&account, &out)
                .unwrap()
                .formatted(),
        )
        .unwrap();
        assert!(raw.contains("multipart/alternative"), "{raw}");
        assert!(
            raw.contains("Content-Type: text/calendar; method=REPLY; charset=utf-8"),
            "{raw}"
        );
        let parsed = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .unwrap();
        let ics = parsed
            .attachments()
            .find(|a| {
                a.content_type()
                    .is_some_and(|c| c.subtype() == Some("calendar"))
            })
            .map(|a| String::from_utf8_lossy(&a.decoded()).into_owned())
            .unwrap();
        assert_eq!(
            parse(&ics).unwrap().invite.attendees[0].status,
            PartStat::Accepted
        );
    }

    /// La réponse se relit : méthode REPLY, même UID et séquence, une seule ligne ATTENDEE (la nôtre, avec la
    /// participation choisie), le fuseau de l'invitation, sans alarme ni autres participants.
    #[test]
    fn reponse_conforme_et_relue() {
        let p = parse(REQUEST).unwrap();
        let now = chrono::Utc.with_ymd_and_hms(2027, 1, 2, 12, 0, 0).unwrap();
        let ics = reply_ics(&p.calendar, p.event, "me@x.fr", Reply::Tentative, now);
        assert!(ics.contains("METHOD:REPLY"), "{ics}");
        assert!(
            ics.contains("BEGIN:VTIMEZONE") && !ics.contains("VALARM"),
            "{ics}"
        );
        assert!(!ics.contains("bob@example.org"), "{ics}");
        let back = parse(&ics).unwrap();
        assert_eq!(back.invite.method, InviteMethod::Reply);
        assert_eq!((back.uid.as_str(), back.sequence), ("abc-123", 2));
        assert_eq!(back.invite.attendee_count, 1);
        assert_eq!(back.invite.attendees[0].person.email, "me@x.fr");
        assert_eq!(back.invite.attendees[0].status, PartStat::Tentative);
        assert_eq!(back.invite.attendees[0].person.name.as_deref(), Some("Moi"));
        assert_eq!(back.invite.start, p.invite.start);
        assert_eq!(back.invite.organizer, p.invite.organizer);
    }

    #[tokio::test]
    async fn invitations_rangees_des_la_synchro() {
        let db = crate::db::init_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("envelope-invites-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ics = dir.join("invite.ics");
        std::fs::write(&ics, REQUEST).unwrap();
        for q in [
            "INSERT INTO accounts (id,email,username,imap_host,smtp_host) VALUES ('a','me@x.fr','a','i','s')",
            "INSERT INTO folders (id,account_id,path,name,role) VALUES (900,'a','INBOX','INBOX','inbox')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let now = chrono::Utc::now();
        let recent = (now - chrono::Duration::days(1)).to_rfc3339();
        let old = (now - chrono::Duration::days(90)).to_rfc3339();
        // 1 : récent avec invitation ; 2 : trop ancien ; 3 : sans invitation.
        for (id, date, with_ics) in [(1, &recent, true), (2, &old, true), (3, &recent, false)] {
            sqlx::query("INSERT INTO messages (id,account_id,folder_id,uid,from_addr,date) VALUES (?,'a',900,?,'alice@example.org',?)")
                .bind(id).bind(id).bind(date).execute(&db).await.unwrap();
            let (mime, name) = if with_ics {
                ("text/calendar", "invite.ics")
            } else {
                ("application/pdf", "a.pdf")
            };
            sqlx::query("INSERT INTO attachments (message_id, filename, mime_type, size, storage_path) VALUES (?,?,?,?,?)")
                .bind(id).bind(name).bind(mime).bind(REQUEST.len() as i64)
                .bind(ics.to_string_lossy().to_string()).execute(&db).await.unwrap();
        }
        let store = Store {
            db: &db,
            attachments_dir: &dir,
            raw_dir: &dir,
        };
        assert_eq!(file_new(&store, "a").await.unwrap(), 1);
        let uids: Vec<String> = sqlx::query_scalar("SELECT uid FROM events")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(uids, ["abc-123"]);
        let examined: Vec<i64> = sqlx::query_scalar("SELECT message_id FROM invites_filed")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(examined, [1]);
        // Déjà examiné : rien de plus à la passe suivante.
        assert_eq!(file_new(&store, "a").await.unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
