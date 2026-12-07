//! LAN 引き継ぎに使う暗号化した写しと、帳簿が分岐していないことの確認。

use std::path::Path;

use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use rusqlite::{types::ValueRef, Connection};
use sha2::{Digest, Sha256};

use crate::{audit, backup, vault, Database, MIGRATIONS};

const HISTORY: &str = "handoff_history";
const HISTORY_LIMIT: i64 = 128;
// 新しい端末設定は既定で送らない。鍵、通知の連携、同意、保存先は各端末に残す。
const PORTABLE: &str = "(key IN ('features', 'industry_template', 'documents.settings',
    'receipt.cash_account_id', 'receipt.card_account_id') OR key GLOB 'receipt.deleted.*' OR key GLOB 'white_deduction_[0-9][0-9][0-9][0-9]')";

pub type Revision = [u8; 32];

#[derive(PartialEq, Eq)]
struct Book {
    revision: Revision,
    empty: bool,
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::BackupInvalid)
}

fn conflict() -> AppError {
    AppError::new(ErrorCode::HandoffConflict)
}

fn feed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

// ページの並び、端末設定、WAL の状態に関係なく、すべての帳簿の行を比較する。
fn book(conn: &Connection) -> AppResult<Book> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name != ?1 ORDER BY name")?
        .query_map([HISTORY], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut empty = true;
    let mut hasher = Sha256::new();
    hasher.update(b"chobiyori/lan/book/v1");
    for table in tables {
        feed(&mut hasher, table.as_bytes());
        let order = if table == "sqlite_sequence" {
            "name".to_owned()
        } else {
            let keys: Vec<String> = conn
                .prepare("SELECT name FROM pragma_table_info(?1) WHERE pk > 0 ORDER BY pk")?
                .query_map([&table], |r| {
                    r.get::<_, String>(0).map(|name| identifier(&name))
                })?
                .collect::<Result<_, _>>()?;
            if keys.is_empty() {
                return Err(invalid());
            }
            keys.join(",")
        };
        let filter = if table == "settings" {
            format!(" WHERE {PORTABLE}")
        } else {
            String::new()
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM {}{filter} ORDER BY {order}",
            identifier(&table)
        ))?;
        let columns = stmt.column_count();
        hasher.update((columns as u64).to_be_bytes());
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            empty = false;
            hasher.update([1]);
            for i in 0..columns {
                match row.get_ref(i)? {
                    ValueRef::Null => hasher.update([0]),
                    ValueRef::Integer(n) => {
                        hasher.update([1]);
                        hasher.update(n.to_be_bytes());
                    }
                    ValueRef::Real(n) => {
                        hasher.update([2]);
                        hasher.update(n.to_bits().to_be_bytes());
                    }
                    ValueRef::Text(bytes) => {
                        hasher.update([3]);
                        feed(&mut hasher, bytes);
                    }
                    ValueRef::Blob(bytes) => {
                        hasher.update([4]);
                        feed(&mut hasher, bytes);
                    }
                }
            }
        }
        hasher.update([0]);
    }
    Ok(Book {
        revision: hasher.finalize().into(),
        empty,
    })
}

fn remember(conn: &Connection, revision: Revision) -> AppResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO handoff_history(revision) VALUES (?1)",
        [revision],
    )?;
    conn.execute(
        "DELETE FROM handoff_history WHERE id <= (SELECT MAX(id) FROM handoff_history) - ?1",
        [HISTORY_LIMIT],
    )?;
    Ok(())
}

fn is_ancestor(conn: &Connection, revision: Revision) -> AppResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM handoff_history WHERE revision=?1)",
        [revision],
        |row| row.get(0),
    )?)
}

/// 受信の開始時点。適用時にも同じ内容かもう一度確認する。
pub fn revision(db: &Database) -> AppResult<Revision> {
    Ok(book(&db.conn())?.revision)
}

/// 鍵は接続ごとに乱数で作る。帳簿のパスワードは送り先に渡さない。
pub fn snapshot(db: &Database, path: &Path, transfer_key: &str) -> AppResult<()> {
    let transfer_key = vault::validate_new(transfer_key)?;
    let live = db.conn();
    if db.key().is_none() {
        return Err(AppError::new(ErrorCode::BooksLocked));
    }
    let current = book(&live)?;
    if current.empty {
        return Err(AppError::new(ErrorCode::NotSetUp));
    }
    remember(&live, current.revision)?;
    vault::export_to(&live, path, Some(&transfer_key))?;
    drop(live);
    let staged = Connection::open(path)?;
    staged.pragma_update(None, "key", transfer_key.as_str())?;
    // VACUUM で未使用ページも除く。相手はこの転送専用鍵で写しを開ける。
    staged.execute_batch(&format!(
        "DELETE FROM settings WHERE NOT {PORTABLE}; VACUUM;"
    ))?;
    if book(&staged)? != current {
        return Err(invalid());
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct SchemaObject {
    kind: String,
    name: String,
    table: String,
    sql: Option<String>,
}

fn schema(conn: &Connection) -> AppResult<Vec<SchemaObject>> {
    Ok(conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name")?
        .query_map([], |row| {
            Ok(SchemaObject {
                kind: row.get(0)?,
                name: row.get(1)?,
                table: row.get(2)?,
                sql: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

/// 受信が完了した写しを帳簿のロック内で検証・適用する。
pub fn receive(
    db: &Database,
    path: &Path,
    transfer_key: &str,
    expected: Revision,
    backup_dir: &Path,
) -> AppResult<bool> {
    // SQLCipher re-encrypts through an attached, newly created file.
    if !path.is_file() {
        return Err(invalid());
    }
    let incoming = Connection::open(path).map_err(|_| invalid())?;
    incoming
        .pragma_update(None, "key", transfer_key)
        .map_err(|_| invalid())?;
    incoming.pragma_update(None, "trusted_schema", false)?;
    incoming.pragma_update(None, "cell_size_check", true)?;
    let mut live = db.conn();
    let live_key = db.key().ok_or(AppError::new(ErrorCode::BooksLocked))?;
    let version: i64 = incoming
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|_| invalid())?;
    if version != MIGRATIONS.len() as i64 || schema(&incoming)? != schema(&live)? {
        return Err(invalid());
    }
    let ok: String = incoming.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    let foreign_conflicts: bool = incoming.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |r| r.get(0),
    )?;
    let local_settings: bool = incoming.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM settings WHERE NOT {PORTABLE})"),
        [],
        |r| r.get(0),
    )?;
    if ok != "ok" || foreign_conflicts || local_settings {
        return Err(invalid());
    }
    let local = book(&live)?;
    let remote = book(&incoming)?;
    if local.revision != expected {
        return Err(conflict());
    }
    if remote == local {
        // Both PCs have this revision. Keep it for a later transfer in the opposite direction.
        remember(&live, local.revision)?;
        return Ok(false);
    }
    if remote.empty
        || !is_ancestor(&incoming, remote.revision)?
        || (!local.empty && !is_ancestor(&incoming, local.revision)?)
        || is_ancestor(&live, remote.revision)?
    {
        return Err(conflict());
    }
    audit::ensure_restore_preserves_book_history(&live, &incoming)?;

    let parent = db
        .path()
        .and_then(Path::parent)
        .ok_or(AppError::new(ErrorCode::FileWrite))?;
    let staged = tempfile::tempdir_in(parent).map_err(|_| AppError::new(ErrorCode::FileWrite))?;
    let ready_path = staged.path().join("incoming.db");
    vault::export_to(&incoming, &ready_path, Some(&live_key))?;
    let ready = crate::connect(&ready_path, Some(live_key.as_str()))?;
    let mut settings = live.prepare(&format!(
        "SELECT key, value FROM settings WHERE NOT {PORTABLE}"
    ))?;
    let mut rows = settings.query([])?;
    while let Some(row) = rows.next()? {
        ready.execute(
            "INSERT INTO settings(key,value) VALUES (?1,?2)",
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
        )?;
    }
    drop(rows);
    drop(settings);

    backup::replace_locked(db, &mut live, &ready, backup_dir)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{setup, transactions};
    use tempfile::TempDir;

    const TRANSFER: &str = "a one-time transfer key";

    fn open(dir: &TempDir, name: &str) -> Database {
        vault::create(
            &dir.path().join(format!("{name}.db")),
            &format!("password for {name}"),
        )
        .unwrap()
    }

    fn add(db: &Database, amount: i64) {
        let (cash, supplies) = {
            let conn = db.conn();
            (
                crate::test_support::account(&conn, "101"),
                crate::test_support::account(&conn, "610"),
            )
        };
        transactions::create(
            db,
            2026,
            &crate::test_support::entry("2026-03-01", supplies, cash, amount),
        )
        .unwrap();
    }

    fn migrate_book(source: &Database, dest: &Database, disk: &TempDir) -> AppResult<bool> {
        let encrypted = disk.path().join("transfer.db");
        snapshot(source, &encrypted, TRANSFER)?;
        receive(
            dest,
            &encrypted,
            TRANSFER,
            revision(dest)?,
            &disk.path().join("backups"),
        )
    }

    #[test]
    fn encrypted_snapshot_moves_between_passwords_leaves_settings_local_and_supports_return() {
        let disk = tempfile::tempdir().unwrap();
        let source = open(&disk, "source");
        let dest = open(&disk, "destination");
        setup::complete(&source, &crate::test_support::input()).unwrap();
        add(&source, 1200);
        source
            .conn()
            .execute(
                "INSERT INTO settings VALUES ('local-credential','source-only')",
                [],
            )
            .unwrap();
        dest.conn()
            .execute(
                "INSERT INTO settings VALUES ('local-credential','destination-only')",
                [],
            )
            .unwrap();

        crate::receipts::set_import_folder(&source.conn(), Some("/source")).unwrap();
        crate::receipts::set_import_folder(&dest.conn(), Some("/destination")).unwrap();
        let jpeg = crate::test_support::jpeg(1);
        source
            .transaction(|tx| {
                crate::receipts::add_files(tx, &[("receipt.jpg".into(), jpeg.clone())])
            })
            .unwrap();
        let id = crate::receipts::list(&source.conn()).unwrap()[0].id;
        source
            .transaction(|tx| crate::receipts::delete(tx, id))
            .unwrap();

        assert!(migrate_book(&source, &dest, &disk).unwrap());
        assert_eq!(revision(&source).unwrap(), revision(&dest).unwrap());
        let copied: String = dest
            .conn()
            .query_row(
                "SELECT value FROM settings WHERE key='local-credential'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(copied, "destination-only");
        assert_eq!(
            crate::receipts::import_folder(&dest.conn())
                .unwrap()
                .as_deref(),
            Some("/destination")
        );
        let skipped = dest
            .transaction(|tx| {
                crate::receipts::add_registered_folder_file(tx, "receipt.jpg".into(), jpeg.clone())
            })
            .unwrap();
        assert_eq!(skipped.duplicates, 1);
        let exported = disk.path().join("transfer.db");
        assert!(backup::inspect(&exported, None).is_err());
        assert!(backup::inspect(&exported, Some("password for source")).is_err());
        assert_eq!(
            backup::inspect(&exported, Some(TRANSFER))
                .unwrap()
                .transactions,
            1
        );

        add(&dest, 3300);
        assert!(migrate_book(&dest, &source, &disk).unwrap());
        assert_eq!(revision(&source).unwrap(), revision(&dest).unwrap());
        assert!(!migrate_book(&dest, &source, &disk).unwrap());
    }

    #[test]
    fn matching_books_establish_a_common_revision_without_overwriting() {
        let disk = tempfile::tempdir().unwrap();
        let source = open(&disk, "first");
        setup::complete(&source, &crate::test_support::input()).unwrap();
        add(&source, 1200);

        // A second PC already has the same book, copied before either PC used LAN transfer.
        let copied_path = disk.path().join("copied.db");
        let copied_key = vault::validate_new("different copy password").unwrap();
        vault::export_to(&source.conn(), &copied_path, Some(&copied_key)).unwrap();
        let copied = vault::unlock(&copied_path, copied_key.as_str()).unwrap();
        let initial = revision(&source).unwrap();

        assert!(!migrate_book(&source, &copied, &disk).unwrap());
        assert_eq!(revision(&copied).unwrap(), initial);
        assert!(backup::list(&disk.path().join("backups"))
            .unwrap()
            .is_empty());

        add(&copied, 3300);
        assert!(migrate_book(&copied, &source, &disk).unwrap());
        assert_eq!(revision(&source).unwrap(), revision(&copied).unwrap());
    }

    #[test]
    fn rejects_rollback_and_unexpected_schema_before_installing() {
        let disk = tempfile::tempdir().unwrap();
        let a = open(&disk, "first");
        let b = open(&disk, "second");
        setup::complete(&a, &crate::test_support::input()).unwrap();
        let older = disk.path().join("older.db");
        snapshot(&a, &older, TRANSFER).unwrap();
        migrate_book(&a, &b, &disk).unwrap();
        add(&a, 700);
        migrate_book(&a, &b, &disk).unwrap();
        let before = revision(&b).unwrap();
        let backup_dir = disk.path().join("backups");
        assert_eq!(
            receive(&b, &older, TRANSFER, before, &backup_dir)
                .unwrap_err()
                .code,
            ErrorCode::HandoffConflict
        );
        let unexpected = disk.path().join("schema.db");
        snapshot(&a, &unexpected, TRANSFER).unwrap();
        let incoming = Connection::open(&unexpected).unwrap();
        incoming.pragma_update(None, "key", TRANSFER).unwrap();
        incoming
            .execute("CREATE TABLE unexpected (id INTEGER PRIMARY KEY)", [])
            .unwrap();
        drop(incoming);
        assert_eq!(
            receive(&b, &unexpected, TRANSFER, before, &backup_dir)
                .unwrap_err()
                .code,
            ErrorCode::BackupInvalid
        );
        assert_eq!(revision(&b).unwrap(), before);
    }

    #[test]
    fn keeps_both_books_when_a_receiver_changes_or_their_changes_diverge() {
        let disk = tempfile::tempdir().unwrap();
        let a = open(&disk, "first");
        let b = open(&disk, "second");
        setup::complete(&a, &crate::test_support::input()).unwrap();
        migrate_book(&a, &b, &disk).unwrap();
        let stale = revision(&b).unwrap();
        add(&a, 700);
        add(&b, 800);
        let a_revision = revision(&a).unwrap();
        let b_revision = revision(&b).unwrap();
        let encrypted = disk.path().join("from-a.db");
        snapshot(&a, &encrypted, TRANSFER).unwrap();
        let backups = disk.path().join("backups");
        assert_eq!(
            receive(&b, &encrypted, TRANSFER, stale, &backups)
                .unwrap_err()
                .code,
            ErrorCode::HandoffConflict
        );
        assert_eq!(
            migrate_book(&a, &b, &disk).unwrap_err().code,
            ErrorCode::HandoffConflict
        );
        assert_eq!(a_revision, revision(&a).unwrap());
        assert_eq!(b_revision, revision(&b).unwrap());
    }
}
