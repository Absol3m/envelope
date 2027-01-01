//! Commandes de l'agenda (#14, A1).

use chrono::NaiveDate;
use tauri::{AppHandle, State};

use super::{Calendar, EventDetail, EventOccurrence, IcsImport, IMPORT_MAX_BYTES};
use crate::error::{AppError, Result};
use crate::{picks, AppState};

fn date(text: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| AppError::Invalid(msg!("calendar.date", "invalid date: {date}", date = text)))
}

#[tauri::command]
pub async fn calendars(state: State<'_, AppState>) -> Result<Vec<Calendar>> {
    super::calendars(&state.db).await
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
    name: Option<String>,
    color: Option<String>,
    visible: Option<bool>,
) -> Result<()> {
    super::update_calendar(&state.db, id, name.as_deref(), color.as_deref(), visible).await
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
    super::occurrences(&state.db, date(&from)?, date(&to)?, &tz).await
}

#[tauri::command]
pub async fn event_detail(state: State<'_, AppState>, id: i64, comp: u32) -> Result<EventDetail> {
    super::detail(&state.db, id, comp).await
}

#[tauri::command]
pub async fn delete_events(state: State<'_, AppState>, ids: Vec<i64>) -> Result<()> {
    super::delete_events(&state.db, &ids).await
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
    super::import(&state.db, calendar_id, &text).await.map(Some)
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
