//! 同期フォルダの登録と、ボタンで開始するレシート取り込み。

use super::files;
use crate::receipt::folder::{self, FolderImportResult};
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_storage::{receipts, Database};
use tauri::{AppHandle, Manager, State};

#[tauri::command]
pub async fn get_receipt_import_folder(db: State<'_, Database>) -> AppResult<Option<String>> {
    receipts::import_folder(&db.conn())
}

#[tauri::command]
pub async fn choose_receipt_import_folder(
    app: AppHandle,
    db: State<'_, Database>,
) -> AppResult<Option<String>> {
    let Some(path) = files::pick_folder(app).await else {
        return Ok(None);
    };
    let folder = path
        .to_str()
        .filter(|_| path.is_absolute())
        .ok_or(AppError::new(ErrorCode::FileRead))?;
    receipts::set_import_folder(&db.conn(), Some(folder))?;
    Ok(Some(folder.to_owned()))
}

#[tauri::command]
pub async fn clear_receipt_import_folder(db: State<'_, Database>) -> AppResult<()> {
    receipts::set_import_folder(&db.conn(), None)
}

#[tauri::command]
pub async fn import_receipts_from_registered_folder(
    app: AppHandle,
    db: State<'_, Database>,
) -> AppResult<FolderImportResult> {
    let folder = receipts::import_folder(&db.conn())?.ok_or(AppError::new(ErrorCode::NotFound))?;
    tauri::async_runtime::spawn_blocking(move || folder::import(&app.state::<Database>(), &folder))
        .await
        .map_err(|_| AppError::new(ErrorCode::Database))?
}
