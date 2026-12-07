//! フォルダからの取り込みを、実ファイルと帳簿を使って確かめる。

use crate::receipt::folder::import;
use chobiyori_core::error::ErrorCode;
use chobiyori_storage::{attachments, receipts, Database};
use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;

fn jpg(seed: u8) -> Vec<u8> {
    vec![0xff, 0xd8, 0xff, 0xda, 0, 2, seed, 0xff, 0xd9]
}

fn register(db: &Database, folder: &Path) {
    receipts::set_import_folder(&db.conn(), Some(folder.to_str().unwrap())).unwrap();
}

#[test]
fn imports_only_on_request_and_retries_partial_files_on_the_next_request() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    let db = Database::open_in_memory().unwrap();
    let jpg_path = folder.join("領収書.JPG");
    let already_synced = folder.join("first.pdf");
    let pdf = b"%PDF-1.7\nfake\n%%EOF\n";
    fs::write(&already_synced, pdf).unwrap();
    fs::write(&jpg_path, &jpg(1)[..7]).unwrap();
    fs::write(folder.join("offline.jpg"), []).unwrap();
    fs::write(folder.join("copy.jpg.part"), jpg(9)).unwrap();
    let nested = folder.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("nested.jpg"), jpg(2)).unwrap();
    register(&db, folder);
    assert!(receipts::list(&db.conn()).unwrap().is_empty());

    let folder_name = folder.to_str().unwrap();
    let first = import(&db, folder_name).unwrap();
    assert_eq!(first.totals.added, 1);
    assert_eq!(first.pending, 2);
    assert_eq!(first.totals.rejected, 0);

    let mut writer = fs::OpenOptions::new().append(true).open(&jpg_path).unwrap();
    writer.write_all(&jpg(1)[7..]).unwrap();
    drop(writer);
    assert_eq!(receipts::list(&db.conn()).unwrap().len(), 1);

    let second = import(&db, folder_name).unwrap();
    assert_eq!(second.totals.added, 1);
    assert_eq!(second.totals.duplicates, 1);
    assert_eq!(second.pending, 1);
    let waiting = receipts::list(&db.conn()).unwrap();
    assert_eq!(waiting.len(), 2);
    assert!(waiting
        .iter()
        .all(|r| r.status == receipts::ReceiptStatus::Waiting));
    assert_eq!(fs::read(jpg_path).unwrap(), jpg(1));
    assert_eq!(fs::read(already_synced).unwrap(), pdf);
}

#[test]
fn keeps_the_old_folder_setting_and_deduplication_after_reopening_the_books() {
    let temp = tempfile::tempdir().unwrap();
    let books = temp.path().join("books.db");
    let folder = temp.path().join("receipts");
    fs::create_dir(&folder).unwrap();
    let db = Database::open(&books, None).unwrap();
    let folder_setting = folder.to_str().unwrap();
    // 以前の自動取り込みと同じキーで保存した設定を開く。
    db.conn()
        .execute(
            "INSERT INTO settings (key, value) VALUES ('receipt_watch_folder', ?1)",
            [folder_setting],
        )
        .unwrap();
    db.transaction(|tx| receipts::add_files(tx, &[("manual.jpg".into(), jpg(1))]))
        .unwrap();
    fs::write(folder.join("a.jpg"), jpg(1)).unwrap();
    fs::write(folder.join("b.jpg"), jpg(1)).unwrap();
    fs::write(folder.join("c.jpg"), jpg(2)).unwrap();
    let first = import(&db, folder_setting).unwrap();
    assert_eq!((first.totals.added, first.totals.duplicates), (1, 2));
    let waiting = receipts::list(&db.conn()).unwrap();
    assert_eq!(waiting.len(), 2);
    for receipt in waiting {
        db.transaction(|tx| receipts::delete(tx, receipt.id))
            .unwrap();
    }
    drop(db);

    fs::rename(folder.join("a.jpg"), folder.join("renamed.jpg")).unwrap();
    fs::write(folder.join("c.jpg"), jpg(3)).unwrap();
    let db = Database::open(&books, None).unwrap();
    assert_eq!(
        receipts::import_folder(&db.conn()).unwrap().as_deref(),
        Some(folder_setting)
    );
    assert!(receipts::list(&db.conn()).unwrap().is_empty());
    let second = import(&db, folder_setting).unwrap();
    assert_eq!((second.totals.added, second.totals.duplicates), (1, 2));
    let waiting = receipts::list(&db.conn()).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        waiting[0].attachment.sha256,
        attachments::sha256_hex(&jpg(3))
    );

    // 手で画像を選んだ場合は、削除した画像も取り込み直せる。
    let manual = db
        .transaction(|tx| receipts::add_files(tx, &[("manual.jpg".into(), jpg(1))]))
        .unwrap();
    assert_eq!(manual.added, 1);
    receipts::set_import_folder(&db.conn(), None).unwrap();
    fs::write(folder.join("fresh.jpg"), jpg(4)).unwrap();
    assert_eq!(receipts::import_folder(&db.conn()).unwrap(), None);
    assert_eq!(
        import(&db, folder_setting).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(receipts::list(&db.conn()).unwrap().len(), 2);
}

#[test]
fn reports_unavailable_folders_and_retries_files_replaced_after_rejection() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("offline");
    let db = Database::open_in_memory().unwrap();
    register(&db, &folder);
    let folder_name = folder.to_str().unwrap();
    assert_eq!(
        import(&db, folder_name).unwrap_err().code,
        ErrorCode::FileRead
    );
    fs::create_dir(&folder).unwrap();
    let rejected = folder.join("wrong.jpg");
    fs::write(&rejected, b"not a jpeg").unwrap();
    File::create(folder.join("big.png"))
        .unwrap()
        .set_len(attachments::FILE_MAX as u64 + 1)
        .unwrap();
    assert_eq!(import(&db, folder_name).unwrap().totals.rejected, 2);
    fs::write(&rejected, jpg(3)).unwrap();
    let result = import(&db, folder_name).unwrap();
    assert_eq!(result.pending, 0);
    assert_eq!(result.totals.rejected, 1);
    assert_eq!(result.totals.added, 1);
}

#[test]
fn parallel_import_requests_still_add_each_file_only_once() {
    let folder = tempfile::tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    register(&db, folder.path());
    fs::write(folder.path().join("receipt.jpg"), jpg(1)).unwrap();
    let path = folder.path().to_str().unwrap();
    std::thread::scope(|scope| {
        let one = scope.spawn(|| import(&db, path).unwrap());
        let two = import(&db, path).unwrap();
        let one = one.join().unwrap();
        assert_eq!(one.totals.added + two.totals.added, 1);
        assert_eq!(one.totals.duplicates + two.totals.duplicates, 1);
    });
    assert_eq!(receipts::list(&db.conn()).unwrap().len(), 1);
}
