//! アプリの情報と、開発元への案内を扱うコマンド。

use chobiyori_core::{
    document,
    error::{AppError, AppResult, ErrorCode},
};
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

/// ビルド時に指定した問い合わせ先への下書きを、OS のメールソフトで開く。
#[tauri::command]
pub async fn open_feedback_email(subject: String, body: String) -> AppResult<()> {
    let url = feedback_mailto(
        option_env!("VITE_CHOBIYORI_FEEDBACK_EMAIL").unwrap_or_default(),
        &subject,
        &body,
    )?;
    tauri_plugin_opener::open_url(url, None::<&str>)
        .map_err(|_| AppError::new(ErrorCode::MailFailed))
}

fn feedback_mailto(recipient: &str, subject: &str, body: &str) -> AppResult<String> {
    let to = document::email(recipient, "to")?;
    let valid_recipient = to.split_once('@').is_some_and(|(local, domain)| {
        local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    });
    if !valid_recipient {
        return Err(AppError::field(ErrorCode::InvalidFormat, "to"));
    }
    if subject.trim().is_empty() || subject.chars().any(char::is_control) {
        return Err(AppError::field(ErrorCode::InvalidFormat, "subject"));
    }
    if body.chars().any(|c| c.is_control() && c != '\n') {
        return Err(AppError::field(ErrorCode::InvalidFormat, "body"));
    }
    let subject = document::text(subject, 200, "subject")?;
    let body = document::text(body, 1_000, "body")?;
    Ok(document::mailto(&to, &subject, &body))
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

    #[test]
    fn feedback_mailto_encodes_the_template_and_validates_headers() {
        assert_eq!(
            feedback_mailto("support+app@example.org", "帳日和", "手順\nOS").unwrap(),
            "mailto:support+app@example.org?subject=%E5%B8%B3%E6%97%A5%E5%92%8C&body=%E6%89%8B%E9%A0%86%0D%0AOS"
        );
        for recipient in ["", "https://example.org", "support@example.org,other.org"] {
            assert!(feedback_mailto(recipient, "subject", "body").is_err());
        }
        assert!(feedback_mailto("support@example.org", "subject\nBcc:", "body").is_err());
    }
}
