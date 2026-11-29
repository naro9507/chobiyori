//! アプリの情報と、開発元への案内を扱うコマンド。

use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use reqwest::Url;
use serde::Serialize;

/// 画面に表示するアプリの情報。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

impl AppInfo {
    /// ビルド時の Cargo.toml の値から作る。
    pub fn current() -> Self {
        Self {
            name: env!("CARGO_PKG_NAME").to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// アプリ名とバージョンを返す。画面とバックエンドの接続確認にも使う。
#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo::current()
}

/// ビルド時に指定した受付フォームを OS のブラウザで開く。
#[tauri::command]
pub async fn open_feedback_form() -> AppResult<()> {
    let url = option_env!("VITE_CHOBIYORI_FEEDBACK_FORM_URL")
        .and_then(|value| Url::parse(value.trim()).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or_else(|| AppError::new(ErrorCode::FileWrite))?;
    tauri_plugin_opener::open_url(url.as_str(), None::<&str>)
        .map_err(|_| AppError::new(ErrorCode::FileWrite))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_matches_cargo_metadata() {
        let info = app_info();
        assert_eq!(info.name, "chobiyori");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn app_info_serializes_with_camel_case_keys() {
        let json = serde_json::to_value(AppInfo {
            name: "chobiyori".into(),
            version: "0.1.0".into(),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "name": "chobiyori", "version": "0.1.0" })
        );
    }
}
