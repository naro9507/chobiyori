//! 登録フォルダの直下から、読み取れるファイルを 1 件ずつ取り込む。

use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_storage::{attachments, receipts, Database};
use serde::Serialize;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

/// 開く前と読んだ後でファイルが変わっていないかを確かめるための情報。
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn of(metadata: &Metadata) -> io::Result<Self> {
        if !metadata.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderImportResult {
    #[serde(flatten)]
    pub(crate) totals: receipts::AddReceiptsResult,
    pub(crate) pending: usize,
}

pub(crate) fn import(db: &Database, folder: &str) -> AppResult<FolderImportResult> {
    let entries = fs::read_dir(folder)
        .and_then(Iterator::collect::<io::Result<Vec<_>>>)
        .map_err(|_| AppError::new(ErrorCode::FileRead))?;
    let mut result = FolderImportResult::default();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(mime) = attachments::mime_of(&name) else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            result.pending += 1;
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let path = entry.path();
        let Ok(stamp) = fs::symlink_metadata(&path).and_then(|m| Stamp::of(&m)) else {
            result.pending += 1;
            continue;
        };
        if stamp.size > attachments::FILE_MAX as u64 {
            result.totals.rejected += 1;
            continue;
        }
        let Some(bytes) = stable_bytes(&path, &stamp) else {
            result.pending += 1;
            continue;
        };
        if appears_incomplete(mime, &bytes) {
            result.pending += 1;
            continue;
        }

        let imported = db.transaction(|tx| {
            // 読み込み中に設定を変えたり帳簿を復元したりした場合は、古い指定で登録しない。
            if receipts::import_folder(tx)?.as_deref() != Some(folder) {
                return Err(AppError::new(ErrorCode::NotFound));
            }
            receipts::add_registered_folder_file(tx, name, bytes)
        })?;
        result.totals.added += imported.added;
        result.totals.restored += imported.restored;
        result.totals.duplicates += imported.duplicates;
        result.totals.rejected += imported.rejected;
    }
    Ok(result)
}

fn stable_bytes(path: &Path, stamp: &Stamp) -> Option<Vec<u8>> {
    if stamp.size == 0 {
        return None;
    }
    let file = File::open(path).ok()?;
    if Stamp::of(&file.metadata().ok()?).ok()? != *stamp {
        return None;
    }
    let mut bytes = Vec::with_capacity(stamp.size as usize);
    file.take(stamp.size + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != stamp.size
        || Stamp::of(&fs::symlink_metadata(path).ok()?).ok()? != *stamp
    {
        return None;
    }
    Some(bytes)
}

/// 典型的な書き込み途中のファイルは、次に利用者が取り込むときに読み直す。
/// 別形式のファイルは通常の取り込み処理に渡し、形式エラーとして扱う。
fn appears_incomplete(mime: &str, bytes: &[u8]) -> bool {
    if !attachments::looks_like(mime, bytes) {
        return false;
    }
    match mime {
        "image/jpeg" => !has_jpeg_end(&bytes[2..]),
        "image/png" => !bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"),
        "image/webp" => {
            let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default());
            u64::from(size) + 8 > bytes.len() as u64
        }
        "image/heic" | "image/heif" => !has_complete_boxes(bytes),
        "application/pdf" => !bytes
            .iter()
            .rposition(|b| !b.is_ascii_whitespace() && *b != 0)
            .is_some_and(|end| bytes[..=end].ends_with(b"%%EOF")),
        _ => false,
    }
}

fn has_jpeg_end(mut bytes: &[u8]) -> bool {
    while let [0xff, marker, rest @ ..] = bytes {
        match marker {
            0xff => bytes = &bytes[1..],
            0x01 => bytes = rest,
            0xd9 => return true,
            // サムネイルを含むヘッダは飛ばし、画像データが始まってから終端を探す。
            _ => {
                let Some((&[high, low], _)) = rest.split_first_chunk::<2>() else {
                    break;
                };
                let length = usize::from(u16::from_be_bytes([high, low]));
                let Some(body) = rest.get(length..).filter(|_| length >= 2) else {
                    break;
                };
                if *marker == 0xda {
                    return body.windows(2).any(|pair| pair == b"\xff\xd9");
                }
                bytes = body;
            }
        }
    }
    false
}

fn has_complete_boxes(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let Some((&size, _)) = bytes.split_first_chunk::<4>() else {
            return false;
        };
        let (size, header) = match u32::from_be_bytes(size) {
            0 => (bytes.len() as u64, 8), // EOF まで続くボックス
            1 => {
                let Some(size) = bytes.get(8..16).and_then(|b| b.try_into().ok()) else {
                    return false;
                };
                (u64::from_be_bytes(size), 16)
            }
            size => (u64::from(size), 8),
        };
        if size < header || size > bytes.len() as u64 {
            return false;
        }
        bytes = &bytes[size as usize..];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpg(seed: u8) -> Vec<u8> {
        vec![0xff, 0xd8, 0xff, 0xda, 0, 2, seed, 0xff, 0xd9]
    }

    #[test]
    fn recognizes_container_lengths_and_end_markers() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xae\x42\x60\x82";
        let webp = b"RIFF\x0c\0\0\0WEBPVP8 \0\0\0\0";
        let heic = b"\0\0\0\x10ftypheic\0\0\0\0\0\0\0\x0cmdatdata";
        let pdf = b"%PDF-1.7\n%%EOF\n";
        for (mime, bytes, cut) in [
            ("image/png", png.as_slice(), png.len() - 1),
            ("image/webp", webp.as_slice(), webp.len() - 1),
            ("image/heic", heic.as_slice(), heic.len() - 1),
            ("application/pdf", pdf.as_slice(), pdf.len() - 3),
        ] {
            assert!(!appears_incomplete(mime, bytes), "{mime}");
            assert!(appears_incomplete(mime, &bytes[..cut]), "{mime}");
        }
        let jpeg_with_thumbnail = b"\xff\xd8\xff\xe1\0\x06\xff\xd8\xff\xd9\xff\xda\0\x02abc";
        assert!(appears_incomplete("image/jpeg", jpeg_with_thumbnail));
        assert!(!appears_incomplete("image/jpeg", &jpg(1)));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlinks_or_read_a_file_replaced_during_the_scan() {
        let folder = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let other = outside.path().join("outside.jpg");
        fs::write(&other, jpg(1)).unwrap();
        let link = folder.path().join("link.jpg");
        std::os::unix::fs::symlink(&other, &link).unwrap();

        let regular = folder.path().join("a.jpg");
        fs::write(&regular, jpg(2)).unwrap();
        let expected = Stamp::of(&fs::symlink_metadata(&regular).unwrap()).unwrap();
        fs::rename(&regular, folder.path().join("b.jpg")).unwrap();
        fs::rename(link, &regular).unwrap();
        assert!(stable_bytes(&regular, &expected).is_none());
    }
}
