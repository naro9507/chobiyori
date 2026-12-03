use chobiyori_core::error::AppResult;
use chobiyori_storage::Database;
use tauri::{AppHandle, State};

use crate::handoff::{HandoffState, Mode, Status};

#[tauri::command]
pub async fn handoff_registered(
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
) -> AppResult<bool> {
    state.has_peer()
}

#[tauri::command]
pub async fn handoff_start(
    app: AppHandle,
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
    mode: Mode,
) -> AppResult<String> {
    state.start(app, mode)
}

#[tauri::command]
pub async fn handoff_status(
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
    id: String,
) -> AppResult<Status> {
    state.status(&id)
}

#[tauri::command]
pub async fn handoff_choose(
    app: AppHandle,
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
    id: String,
    peer: String,
) -> AppResult<()> {
    state.choose(app, &id, &peer)
}

#[tauri::command]
pub async fn handoff_confirm(
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
    id: String,
) -> AppResult<()> {
    state.confirm(&id)
}

#[tauri::command]
pub async fn handoff_stop(state: State<'_, HandoffState>, id: String) -> AppResult<()> {
    state.stop(&id);
    Ok(())
}

#[tauri::command]
pub async fn handoff_forget(
    _db: State<'_, Database>,
    state: State<'_, HandoffState>,
) -> AppResult<()> {
    state.forget()
}
