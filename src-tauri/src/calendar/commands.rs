//! Commandes de l'agenda (#14, A1).

use chrono::NaiveDate;
use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, State};
use ts_rs::TS;

use super::edit::Scope;
use super::{
    Calendar, CalendarChanges, EventDetail, EventDraft, EventOccurrence, IcsImport, Notice,
    IMPORT_MAX_BYTES,
};
use crate::error::{AppError, Result};
use crate::invite::Reply;
use crate::mail::account;
use crate::mail::smtp::OutgoingMessage;
use crate::sync_accounts::then_push;
use crate::{picks, AppState};

fn date(text: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| AppError::Invalid(msg!("calendar.date", "invalid date: {date}", date = text)))
}

#[tauri::command]
pub async fn calendars(state: State<'_, AppState>) -> Result<Vec<Calendar>> {
    Ok(super::calendars(&state.db).await?)
}

#[tauri::command]
pub async fn create_calendar(
    state: State<'_, AppState>,
    name: String,
    color: String,
) -> Result<i64> {
    super::create_calendar(&state.db, &name, &color).await
}

#[tauri::command]
pub async fn update_calendar(
    state: State<'_, AppState>,
    id: i64,
    changes: CalendarChanges,
) -> Result<()> {
    super::update_calendar(&state.db, id, &changes).await
}

#[tauri::command]
pub async fn delete_calendar(state: State<'_, AppState>, id: i64) -> Result<()> {
    super::delete_calendar(&state.db, id).await
}

/// Occurrences des agendas visibles du jour `from` au jour `to` (exclu), en heure murale du fuseau `tz` (nom IANA).
#[tauri::command]
pub async fn calendar_occurrences(
    state: State<'_, AppState>,
    from: String,
    to: String,
    tz: String,
) -> Result<Vec<EventOccurrence>> {
    let mine = account::addresses(&state.db).await?;
    Ok(super::occurrences(
        &state.db,
        date(&from)?,
        date(&to)?,
        super::display_tz(&tz),
        &mine,
    )
    .await?)
}

/// Événements trouvés (titre, lieu, notes, participants), chacun par sa prochaine occurrence depuis le jour `today`,
/// sinon la plus récente.
#[tauri::command]
pub async fn search_events(
    state: State<'_, AppState>,
    query: String,
    today: String,
    tz: String,
) -> Result<Vec<EventOccurrence>> {
    let mine = account::addresses(&state.db).await?;
    Ok(super::search(
        &state.db,
        &query,
        date(&today)?,
        super::display_tz(&tz),
        &mine,
        SEARCH_LIMIT,
    )
    .await?)
}

const SEARCH_LIMIT: usize = 50;

#[tauri::command]
pub async fn event_detail(state: State<'_, AppState>, id: i64, comp: u32) -> Result<EventDetail> {
    let mine = account::addresses(&state.db).await?;
    super::detail(&state.db, id, comp, &mine).await
}

/// Objet et texte d'un message aux participants, rédigés par l'interface (dans sa langue).
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct MailText {
    pub subject: String,
    pub body: String,
}

/// Textes des messages aux participants : invitation (ou mise à jour) et annulation.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export)]
pub struct InviteTexts {
    pub request: MailText,
    pub cancel: MailText,
}

/// L'organisateur d'un brouillon doit être l'une de nos adresses (on n'invite pas au nom d'un autre).
fn check_organizer(draft: &EventDraft, mine: &[String]) -> Result<()> {
    match &draft.organizer {
        Some(o) if !super::ours(mine, &o.email) => Err(AppError::Invalid(msg!(
            "calendar.organizer",
            "{email} isn't one of your addresses",
            email = o.email
        ))),
        _ => Ok(()),
    }
}

/// Envoie les messages aux participants, en tâche de fond (l'événement est déjà enregistré) : chacun part du compte
/// de l'organisateur (l'une de nos adresses : voir `scheduling::after_update`). Un envoi manqué est signalé à
/// l'interface (`calendar:unsent`, nombre de messages).
fn send_notices(app: &AppHandle, notices: Vec<Notice>, texts: InviteTexts) {
    if notices.is_empty() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let accounts = account::list(&state.db).await.unwrap_or_default();
        let mut failed = 0u32;
        for n in notices {
            let text = if n.is_cancel() {
                &texts.cancel
            } else {
                &texts.request
            };
            let method = n.method;
            let sent = match accounts.iter().find(|a| a.owns_address(&n.from)) {
                Some(acct) => {
                    let message = OutgoingMessage::imip(
                        n.from,
                        n.to,
                        text.subject.clone(),
                        text.body.clone(),
                        n.method,
                        n.ics,
                    );
                    crate::commands::deliver(&app, &state, &acct.id, &message, None).await
                }
                None => Err(AppError::NotFound(msg!(
                    "calendar.organizer_gone",
                    "organizer account not found"
                ))),
            };
            if let Err(e) = sent {
                tracing::warn!(method, "calendar notice not sent: {e}");
                failed += 1;
            }
        }
        if failed > 0 {
            let _ = app.emit("calendar:unsent", failed);
        }
    });
}

/// Crée un événement (heures du brouillon dans le fuseau d'affichage `tz`) ; rend son identifiant. Les participants
/// reçoivent leur invitation (`texts`).
#[tauri::command]
pub async fn create_event(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: EventDraft,
    tz: String,
    texts: InviteTexts,
) -> Result<i64> {
    let mine = account::addresses(&state.db).await?;
    check_organizer(&draft, &mine)?;
    let (id, notices) = then_push(
        &app,
        super::create_event(&state.db, &draft, &tz, &mine).await,
    )?;
    send_notices(&app, notices, texts);
    Ok(id)
}

/// Modifie l'occurrence `rid` (ou tout l'événement) selon `scope` ; rend l'événement qui la porte désormais. Les
/// participants reçoivent la mise à jour, ceux qui n'y sont plus l'annulation.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn update_event(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
    rid: Option<String>,
    scope: Scope,
    draft: EventDraft,
    tz: String,
    texts: InviteTexts,
) -> Result<i64> {
    let mine = account::addresses(&state.db).await?;
    check_organizer(&draft, &mine)?;
    let (out, notices) = then_push(
        &app,
        super::update_event(&state.db, id, rid.as_deref(), scope, &draft, &tz, &mine).await,
    )?;
    send_notices(&app, notices, texts);
    Ok(out)
}

#[tauri::command]
pub async fn delete_event(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
    rid: Option<String>,
    scope: Scope,
    texts: InviteTexts,
) -> Result<()> {
    let mine = account::addresses(&state.db).await?;
    let notices = then_push(
        &app,
        super::delete_event(&state.db, id, rid.as_deref(), scope, &mine).await,
    )?;
    send_notices(&app, notices, texts);
    Ok(())
}

/// Répond à une invitation depuis l'agenda (toute la série ; objet et texte rédigés par l'interface), puis note la
/// réponse (sur l'événement, et sur les messages qui portent l'invitation).
#[tauri::command]
pub async fn respond_to_event(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
    reply: Reply,
    text: MailText,
) -> Result<()> {
    let accounts = account::list(&state.db).await?;
    let mine = account::addresses(&state.db).await?;
    let r = super::rsvp(&state.db, id, reply, &accounts, &mine).await?;
    // Agenda dont le serveur transmet la réponse : elle part avec la synchro de l'événement.
    if r.by_server {
        return then_push(
            &app,
            super::set_own_reply(&state.db, id, &r.me, reply).await,
        );
    }
    let message = OutgoingMessage::imip(
        r.me.clone(),
        vec![r.organizer],
        text.subject,
        text.body,
        "REPLY",
        r.ics,
    );
    crate::commands::deliver(&app, &state, &r.account_id, &message, None).await?;
    let noted = crate::invite::note_reply(
        &state.db,
        &r.account_id,
        &r.uid,
        "",
        r.sequence,
        &r.me,
        reply,
    )
    .await;
    then_push(&app, noted)
}

/// Choisit un fichier `.ics` et en importe les événements dans l'agenda. `None` si l'utilisateur annule.
#[tauri::command]
pub async fn import_ics(
    app: AppHandle,
    state: State<'_, AppState>,
    calendar_id: i64,
) -> Result<Option<IcsImport>> {
    let texts = crate::native_text::get();
    let exts = ["ics", "ical", "ifb", "icalendar"];
    let too_large = || {
        AppError::Invalid(msg!(
            "calendar.file_too_large",
            "this calendar file is too large (64 MB at most)"
        ))
    };
    let Some(text) = picks::pick_text(
        &app,
        &texts.ics_pick_title,
        &texts.ics_filter,
        &exts,
        IMPORT_MAX_BYTES,
        too_large,
    )
    .await?
    else {
        return Ok(None);
    };
    then_push(&app, super::import(&state.db, calendar_id, &text).await).map(Some)
}

/// Enregistre tout l'agenda dans un fichier `.ics`. Renvoie le nombre d'événements écrits, `None` si l'utilisateur
/// annule.
#[tauri::command]
pub async fn export_ics(
    app: AppHandle,
    state: State<'_, AppState>,
    calendar_id: i64,
    default_name: String,
) -> Result<Option<usize>> {
    let texts = crate::native_text::get();
    let Some(path) = picks::save_path(&app, &default_name, &texts.ics_filter, "ics")? else {
        return Ok(None);
    };
    let (text, count) = super::export(&state.db, calendar_id).await?;
    tokio::fs::write(&path, text).await?;
    Ok(Some(count))
}
