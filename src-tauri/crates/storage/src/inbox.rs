//! 取込受信箱。明細の行（フェーズ 6 ではレシート）を「仕訳の候補」としてためる。
//!
//! 候補は確認して確定したときに初めて取引になる（確認なしに記帳しない）。
//! 状態は保存した値から決める: 取引があれば確定済み、`ignored` なら対象外、どちらでもなければ確認待ち。
//! 確定した取引を消すと、候補は確認待ちに戻る。

use super::formats::ImportFormat;
use super::transactions::{self, Transaction};
use super::{deposits, rules, Database};
use chobiyori_core::allocation;
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_core::journal::{
    self, EntryMode, LineInput, Side, TransactionInput, TransactionKind,
};
use chobiyori_core::master::{self, TaxCategory, MEMO_MAX};
use chobiyori_core::receipt::{self, PointsAs};
use chobiyori_core::rules::{normalize, Rule, RuleResult};
use chobiyori_core::statement::{self, StatementRow};
use chobiyori_core::string_enum;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

string_enum! {
    /// 候補の状態。
    pub enum InboxStatus {
        /// 確認待ち
        Pending => "pending",
        /// 確定済み（取引になった）
        Posted => "posted",
        /// 対象外（私用など）
        Ignored => "ignored",
    }
}

string_enum! {
    /// 候補のもと。
    pub enum InboxSource {
        /// カード・銀行・電子マネーの明細
        Statement => "statement",
        /// レシート
        Receipt => "receipt",
    }
}

string_enum! {
    /// 候補の出どころ。
    pub enum SuggestionSource {
        /// 自動仕訳ルール
        Rule => "rule",
        /// 前に同じ店で確定した取引
        History => "history",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub source: SuggestionSource,
    pub rule_id: Option<i64>,
    pub result: RuleResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub id: i64,
    pub source: InboxSource,
    /// レシートから作った候補なら、そのレシート
    pub receipt_id: Option<i64>,
    pub format_id: Option<i64>,
    pub file_name: String,
    pub file_row: i64,
    pub payment_account_id: i64,
    pub payment_sub_account_id: Option<i64>,
    pub date: String,
    /// 出ていったお金。プラスは利用、マイナスは返金・入金
    pub spend: i64,
    pub merchant: String,
    pub memo: String,
    pub status: InboxStatus,
    pub transaction_id: Option<i64>,
    /// 推し量った科目など（確認待ちのときだけ）
    pub suggestion: Option<Suggestion>,
    /// 同じ口座・同じ金額・近い日付（前後 3 日）の取引がすでにある（手で入力した分や、
    /// 同じ買い物のレシート・明細から作った取引）。新しく作らず、この取引に紐付けられる
    pub possible_duplicate_id: Option<i64>,
    /// 同じ口座に日付・金額・店名が一致する別の明細がある。
    pub similar_statement: bool,
    /// 新しい取引を作らず、既存の取引に紐付けた
    pub linked: bool,
    /// 取引に、レシートと明細の両方がある（突合できている）
    pub paired: bool,
    pub pair_mismatch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddResult {
    /// 対象外から確認待ちに戻した数
    pub restored: usize,
    pub added: usize,
    /// 前に取り込んだ行と同じなので飛ばした数
    pub duplicates: usize,
}

/// 明細を受信箱に入れる。対象外の同じ行は確認待ちに戻す。
pub fn add_statement(
    conn: &Connection,
    format: &ImportFormat,
    file_name: &str,
    statement_hash: &str,
    rows: &[StatementRow],
) -> AppResult<AddResult> {
    let (Some(format_id), Some(account)) = (format.id, format.payment_account_id) else {
        return Err(AppError::field(ErrorCode::Required, "formatId"));
    };
    let account_key = format!("{account}:{}", format.payment_sub_account_id.unwrap_or(0));
    let keys = statement::row_keys(rows, &account_key, normalize);
    // 明細全体が同じときは、ファイル名を変えても同じ行として扱う。
    // 一部だけ重なる別の明細は受信箱に残し、取引が同じか確認してもらう。
    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO inbox_items
             (source, format_id, file_name, file_row, row_key, payment_account_id, payment_sub_account_id, date, spend, merchant, memo)
         VALUES ('statement', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    let mut restore = conn.prepare(
        "UPDATE inbox_items SET ignored = 0
         WHERE row_key = ?1 AND ignored = 1 AND transaction_id IS NULL",
    )?;
    let mut added = 0;
    let mut restored = 0;
    for (row, key) in rows.iter().zip(&keys) {
        let key = format!("{key}|file:{statement_hash}|row:{}", row.row);
        let inserted = insert.execute(params![
            format_id,
            file_name,
            row.row as i64,
            &key,
            account,
            format.payment_sub_account_id,
            row.date,
            row.spend,
            row.merchant,
            row.memo
        ])?;
        if inserted == 0 {
            restored += restore.execute([key])?;
        }
        added += inserted;
    }
    Ok(AddResult {
        added,
        restored,
        duplicates: rows.len() - added - restored,
    })
}

/// 前に同じ店（そろえた店名）で確定した取引の、口座でない側の明細行。新しいものを優先する。
fn history(conn: &Connection) -> AppResult<HashMap<String, RuleResult>> {
    let mut stmt = conn.prepare(
        "SELECT i.merchant, l.account_id, l.sub_account_id, l.partner_id, l.tax_category, t.memo
         FROM inbox_items i
         JOIN transactions t ON t.id = i.transaction_id
         JOIN journal_lines l ON l.transaction_id = t.id AND l.account_id <> i.payment_account_id
         ORDER BY i.id, l.line_no DESC",
    )?;
    let mut map = HashMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            RuleResult {
                account_id: Some(r.get(1)?),
                sub_account_id: r.get(2)?,
                partner_id: r.get(3)?,
                tax_category: r.get(4)?,
                memo: r.get(5)?,
                allocation_percent: None,
                ignore: false,
            },
        ))
    })?;
    // 後の行（新しい候補、按分なら経費の行）で上書きする
    for row in rows {
        let (merchant, result) = row?;
        map.insert(normalize(&merchant), result);
    }
    Ok(map)
}

/// 候補を推し量る。ルールが先、なければ前に同じ店で確定した取引。
fn suggest(
    rules: &[Rule],
    history: &HashMap<String, RuleResult>,
    item: &InboxItem,
) -> Option<Suggestion> {
    if let Some(rule) =
        chobiyori_core::rules::find(rules, &item.merchant, item.spend, item.format_id)
    {
        return Some(Suggestion {
            source: SuggestionSource::Rule,
            rule_id: Some(rule.id),
            result: rule.result.clone(),
        });
    }
    history
        .get(&normalize(&item.merchant))
        .map(|result| Suggestion {
            source: SuggestionSource::History,
            rule_id: None,
            result: result.clone(),
        })
}

const SELECT: &str = "
    SELECT i.id, i.format_id, i.file_name, i.file_row, i.payment_account_id, i.payment_sub_account_id, i.date, i.spend,
           i.merchant, i.memo, i.ignored, i.transaction_id,
           CASE WHEN i.transaction_id IS NULL AND i.ignored = 0 THEN (
               SELECT t.id FROM transactions t JOIN journal_lines l ON l.transaction_id = t.id
               WHERE l.account_id = i.payment_account_id AND l.amount = abs(i.spend)
                 AND (i.source = 'receipt' OR l.sub_account_id IS i.payment_sub_account_id)
                 AND l.side = CASE WHEN i.spend > 0 THEN 'credit' ELSE 'debit' END
                 AND abs(julianday(t.date) - julianday(i.date)) <= 3
                 AND NOT EXISTS (SELECT 1 FROM inbox_items o WHERE o.transaction_id = t.id AND o.source = i.source)
               ORDER BY abs(julianday(t.date) - julianday(i.date)) LIMIT 1)
           END,
           i.source, (SELECT r.id FROM receipts r WHERE r.inbox_item_id = i.id), i.linked,
           i.transaction_id IS NOT NULL AND EXISTS (
               SELECT 1 FROM inbox_items o WHERE o.transaction_id = i.transaction_id AND o.source <> i.source),
           i.source = 'statement' AND EXISTS (
               SELECT 1 FROM inbox_items o
               WHERE o.source = 'statement' AND o.id <> i.id AND o.date = i.date
                 AND o.spend = i.spend
                 AND o.payment_account_id = i.payment_account_id
                 AND o.payment_sub_account_id IS i.payment_sub_account_id),
           EXISTS (
               SELECT 1 FROM inbox_items linked
               WHERE linked.transaction_id = i.transaction_id
                 AND NOT EXISTS (
                     SELECT 1 FROM journal_lines l JOIN transactions t ON t.id = l.transaction_id
                     WHERE t.id = linked.transaction_id AND l.account_id = linked.payment_account_id
                       AND l.amount = abs(linked.spend)
                       AND l.side = CASE WHEN linked.spend > 0 THEN 'credit' ELSE 'debit' END
                       AND abs(julianday(t.date) - julianday(linked.date)) <= 7
                       AND (linked.source = 'receipt' OR l.sub_account_id IS linked.payment_sub_account_id)))
    FROM inbox_items i";

fn read_items(
    conn: &Connection,
    filter: &str,
    params: impl rusqlite::Params,
) -> AppResult<Vec<InboxItem>> {
    let mut stmt = conn.prepare(&format!("{SELECT} {filter}"))?;
    let rows = stmt.query_map(params, |r| {
        let ignored: bool = r.get(10)?;
        let transaction_id: Option<i64> = r.get(11)?;
        let pair_exists: bool = r.get(16)?;
        let pair_mismatch = pair_exists && r.get::<_, bool>(18)?;
        Ok(InboxItem {
            id: r.get(0)?,
            source: r.get(13)?,
            receipt_id: r.get(14)?,
            linked: transaction_id.is_some() && r.get(15)?,
            paired: pair_exists && !pair_mismatch,
            pair_mismatch,
            format_id: r.get(1)?,
            file_name: r.get(2)?,
            file_row: r.get(3)?,
            payment_account_id: r.get(4)?,
            payment_sub_account_id: r.get(5)?,
            date: r.get(6)?,
            spend: r.get(7)?,
            merchant: r.get(8)?,
            memo: r.get(9)?,
            status: if transaction_id.is_some() {
                InboxStatus::Posted
            } else if ignored {
                InboxStatus::Ignored
            } else {
                InboxStatus::Pending
            },
            transaction_id,
            suggestion: None,
            possible_duplicate_id: r.get(12)?,
            similar_statement: r.get(17)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// 受信箱の候補。`status` を渡すとその状態だけ。日付の順。
pub fn list(conn: &Connection, status: Option<InboxStatus>) -> AppResult<Vec<InboxItem>> {
    let filter = match status {
        None => "",
        Some(InboxStatus::Pending) => "WHERE i.transaction_id IS NULL AND i.ignored = 0",
        Some(InboxStatus::Posted) => "WHERE i.transaction_id IS NOT NULL",
        Some(InboxStatus::Ignored) => "WHERE i.transaction_id IS NULL AND i.ignored = 1",
    };
    let mut items = read_items(conn, &format!("{filter} ORDER BY i.date, i.id"), [])?;
    let rules = rules::list(conn)?;
    let history = history(conn)?;
    for item in items
        .iter_mut()
        .filter(|i| i.status == InboxStatus::Pending)
    {
        item.suggestion = suggest(&rules, &history, item);
    }
    Ok(items)
}

pub fn get(conn: &Connection, id: i64) -> AppResult<InboxItem> {
    read_items(conn, "WHERE i.id = ?1", [id])?
        .pop()
        .ok_or(AppError::new(ErrorCode::NotFound))
}

/// 確認待ちの数（ホームに出す）。
pub fn pending_count(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row(
        "SELECT count(*) FROM inbox_items WHERE transaction_id IS NULL AND ignored = 0",
        [],
        |r| r.get(0),
    )?)
}

/// 確定するときの入力。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmInput {
    /// 相手の科目（利用なら経費、返金なら同じ経費、入金なら売上など）
    pub account_id: i64,
    #[serde(default)]
    pub sub_account_id: Option<i64>,
    #[serde(default)]
    pub partner_id: Option<i64>,
    #[serde(default)]
    pub tax_category: Option<TaxCategory>,
    /// 摘要。空なら店名
    #[serde(default)]
    pub memo: String,
    /// 家事按分の事業割合（0〜100）。利用のときだけ使う。空なら按分しない
    #[serde(default)]
    pub allocation_percent: Option<i64>,
    /// 日付を直すとき。空なら明細の利用日
    #[serde(default)]
    pub date: Option<String>,
    /// 「次回から同じ店はこの科目にする」
    #[serde(default)]
    pub save_rule: bool,
    /// 入金の行を、請求書か定期売上の月に結び付けて記録する。このときは `account_id` などは使わない
    #[serde(default)]
    pub deposit: Option<deposits::DepositTarget>,
}

impl ConfirmInput {
    fn from_result(result: &RuleResult) -> Option<Self> {
        Some(Self {
            account_id: result.account_id?,
            sub_account_id: result.sub_account_id,
            partner_id: result.partner_id,
            tax_category: result.tax_category,
            memo: result.memo.clone(),
            allocation_percent: result.allocation_percent,
            date: None,
            save_rule: false,
            deposit: None,
        })
    }
}

/// 雑収入の科目（ポイントを事業で貯めたときの貸方）。
fn misc_income_account(conn: &Connection) -> AppResult<i64> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT id FROM accounts WHERE statement_line = 'pl.misc_income' ORDER BY is_system DESC, id LIMIT 1",
        [],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(AppError::field(ErrorCode::NotFound, "pointsAs"))
}

/// 候補から仕訳を作る。利用は「科目 / 口座」、返金・入金は「口座 / 科目」。
fn to_transaction(
    conn: &Connection,
    item: &InboxItem,
    input: &ConfirmInput,
) -> AppResult<(i64, TransactionInput, Option<allocation::Allocation>)> {
    let date = input.date.clone().unwrap_or_else(|| item.date.clone());
    let Some((year, _, _)) = journal::parse_date(date.trim()) else {
        return Err(AppError::field(ErrorCode::InvalidFormat, "date"));
    };
    let amount = item.spend.abs();
    // レシートの税率ごとの内訳・登録番号と、ポイントで払った分
    let (reduced, receipt_invoice, points, points_as) = match item.receipt_id {
        Some(id) => conn.query_row(
            "SELECT reduced_amount, invoice_no IS NOT NULL, points, points_as FROM receipts WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, PointsAs>(3)?,
                ))
            },
        )?,
        None => (0, false, 0, PointsAs::Owner),
    };
    // ポイントで払った分は、経費に含めて別の貸方にする（払った額は口座、ポイントは事業主借か雑収入）。
    // 口座の行は払った額のままにし、カードの明細と金額で突き合わせられるようにする
    let points = if item.spend > 0 { points } else { 0 };
    let expense = amount + points;
    let points_line = match (points > 0, points_as) {
        (false, _) => None,
        (true, PointsAs::Owner) => Some(LineInput::new(
            Side::Credit,
            transactions::owner_accounts(conn)?.contributions,
            points,
        )),
        (true, PointsAs::Income) => Some(LineInput {
            // ポイントの受け取りは売上ではないので、消費税は不課税
            tax_category: Some(TaxCategory::OutOfScope),
            ..LineInput::new(Side::Credit, misc_income_account(conn)?, points)
        }),
    };
    let mut counter = LineInput {
        partner_id: input.partner_id,
        sub_account_id: input.sub_account_id,
        tax_category: input.tax_category,
        is_qualified_invoice: receipt_invoice
            || transactions::has_invoice_no(conn, input.partner_id)?,
        ..LineInput::new(Side::Debit, input.account_id, expense)
    };
    let mut payment = LineInput {
        sub_account_id: item.payment_sub_account_id,
        ..LineInput::new(Side::Credit, item.payment_account_id, amount)
    };
    // 軽減税率（8%）と標準税率（10%）が混ざったレシートは、経費の行を税率ごとに分ける
    let split_rates = item.spend > 0
        && reduced > 0
        && matches!(
            input.tax_category,
            None | Some(TaxCategory::TaxablePurchase8 | TaxCategory::TaxablePurchase10)
        );
    let mut lines = if split_rates {
        let mut lines: Vec<LineInput> = receipt::split_by_rate(expense, reduced)
            .into_iter()
            .map(|(category, part)| LineInput {
                tax_category: Some(category),
                amount: part,
                ..counter.clone()
            })
            .collect();
        lines.push(payment);
        lines.extend(points_line);
        lines
    } else if item.spend > 0 {
        let mut lines = vec![counter, payment];
        lines.extend(points_line);
        lines
    } else {
        counter.side = Side::Credit;
        payment.side = Side::Debit;
        vec![payment, counter]
    };
    let mut allocation_preview = None;
    if item.spend > 0 {
        if let Some(percent) = input.allocation_percent {
            if !(0..=100).contains(&percent) {
                return Err(AppError::field(ErrorCode::OutOfRange, "allocationPercent"));
            }
            let drawings = transactions::owner_accounts(conn)?.drawings;
            let rounding = transactions::account_rounding(conn, input.account_id)?;
            let mut totals = allocation::Allocation {
                business: 0,
                private: 0,
            };
            // 税率別の経費行を後ろから分け、仕訳と同じ端数処理で合計する。
            let expense_lines = lines.iter().filter(|l| l.side == Side::Debit).count();
            for index in (0..expense_lines).rev() {
                let parts = allocation::allocate(lines[index].amount, percent, rounding);
                totals.business += parts.business;
                totals.private += parts.private;
                lines = allocation::split_line(&lines, index, drawings, percent, rounding);
            }
            allocation_preview = Some(totals);
        }
    }
    let memo = master::optional(&input.memo, MEMO_MAX, "memo")?;
    Ok((
        year,
        TransactionInput {
            date,
            entry_mode: match item.source {
                InboxSource::Statement => EntryMode::Card,
                InboxSource::Receipt => EntryMode::Receipt,
            },
            memo: if memo.is_empty() {
                item.merchant.chars().take(MEMO_MAX).collect()
            } else {
                memo
            },
            lines,
        },
        allocation_preview,
    ))
}

/// 記帳時と同じ仕訳を組み立てて、実際に分ける金額だけを返す。
pub fn preview_allocation(conn: &Connection, id: i64, input: &ConfirmInput) -> AppResult<[i64; 2]> {
    let item = get(conn, id)?;
    let (_, _, preview) = to_transaction(conn, &item, input)?;
    let parts = preview.ok_or(AppError::field(
        ErrorCode::InvalidFormat,
        "allocationPercent",
    ))?;
    Ok([parts.business, parts.private])
}

/// 1 件を確定する（呼び出し側の DB トランザクションの中で）。
fn confirm_in(conn: &Connection, id: i64, input: &ConfirmInput) -> AppResult<Transaction> {
    let item = get(conn, id)?;
    if item.status == InboxStatus::Posted {
        return Err(AppError::new(ErrorCode::AlreadyRecorded));
    }
    let saved = match &input.deposit {
        Some(target) => {
            // 入金（明細では出ていったお金がマイナス）だけを、請求書・定期売上に結び付けられる
            if item.spend >= 0 {
                return Err(AppError::field(ErrorCode::InvalidFormat, "deposit"));
            }
            let memo = master::optional(&input.memo, MEMO_MAX, "memo")?;
            deposits::post_in(
                conn,
                &deposits::DepositInput {
                    target: target.clone(),
                    date: input.date.clone().unwrap_or_else(|| item.date.clone()),
                    amount: -item.spend,
                    account_id: item.payment_account_id,
                    sub_account_id: item.payment_sub_account_id,
                    memo,
                },
                match item.source {
                    InboxSource::Statement => EntryMode::Card,
                    InboxSource::Receipt => EntryMode::Receipt,
                },
            )?
        }
        None => {
            let (year, transaction, _) = to_transaction(conn, &item, input)?;
            transactions::insert_kind(conn, year, &transaction, TransactionKind::Normal)?
        }
    };
    conn.execute(
        "UPDATE inbox_items SET transaction_id = ?2, ignored = 0, linked = 0 WHERE id = ?1",
        params![id, saved.id],
    )?;
    if input.save_rule && input.deposit.is_none() && !item.merchant.trim().is_empty() {
        rules::learn(
            conn,
            &item.merchant,
            &RuleResult {
                account_id: Some(input.account_id),
                sub_account_id: input.sub_account_id,
                partner_id: input.partner_id,
                memo: input.memo.clone(),
                tax_category: input.tax_category,
                allocation_percent: input.allocation_percent,
                ignore: false,
            },
        )?;
    }
    Ok(saved)
}

/// 新しい取引を作らず、既存の取引に紐付ける（同じ買い物のレシートと明細、手で入力した取引）。
/// 取引には、候補と同じ口座・同じ金額・同じ向きの行がなければならない。日付は前後 7 日まで。
pub fn link(db: &Database, id: i64, transaction_id: i64) -> AppResult<InboxItem> {
    db.transaction(|tx| {
        let item = get(tx, id)?;
        if item.status == InboxStatus::Posted {
            return Err(AppError::new(ErrorCode::AlreadyRecorded));
        }
        let side = if item.spend > 0 {
            Side::Credit
        } else {
            Side::Debit
        };
        let fits: bool = tx.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM transactions t JOIN journal_lines l ON l.transaction_id = t.id
                 WHERE t.id = ?1 AND l.account_id = ?2 AND l.amount = ?3 AND l.side = ?4
                   AND abs(julianday(t.date) - julianday(?5)) <= 7
                   AND (?6 OR l.sub_account_id IS ?7))",
            params![
                transaction_id,
                item.payment_account_id,
                item.spend.abs(),
                side,
                item.date,
                item.source == InboxSource::Receipt,
                item.payment_sub_account_id
            ],
            |r| r.get(0),
        )?;
        if !fits {
            return Err(AppError::field(ErrorCode::OutOfRange, "transactionId"));
        }
        // 同じもと（明細どうし・レシートどうし）は 1 つの取引に 2 つ紐付けない
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM inbox_items WHERE transaction_id = ?1 AND source = ?2)",
            params![transaction_id, item.source],
            |r| r.get(0),
        )?;
        if taken {
            return Err(AppError::new(ErrorCode::AlreadyRecorded));
        }
        tx.execute(
            "UPDATE inbox_items SET transaction_id = ?2, ignored = 0, linked = 1 WHERE id = ?1",
            params![id, transaction_id],
        )?;
        get(tx, id)
    })
}

/// 紐付けを外して、確認待ちに戻す（紐付けたものだけ。取引は消さない）。
pub fn unlink(conn: &Connection, id: i64) -> AppResult<InboxItem> {
    let item = get(conn, id)?;
    if !item.linked || item.transaction_id.is_none() {
        return Err(AppError::new(ErrorCode::NotFound));
    }
    conn.execute(
        "UPDATE inbox_items SET transaction_id = NULL, linked = 0 WHERE id = ?1",
        [id],
    )?;
    get(conn, id)
}

/// レシートとカード明細の突合の状況（年度の中）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reconciliation {
    /// レシートと明細の両方がある取引の数
    pub paired: usize,
    pub mismatches: Vec<InboxItem>,
    /// 明細から記帳したが、レシートがない
    pub statement_only: Vec<InboxItem>,
    /// カード・電子マネーで払ったレシートから記帳したが、明細にまだ出ていない
    pub receipt_only: Vec<InboxItem>,
}

/// 突合の状況。現金払いのレシートは対象外（明細に出ないため）。
/// 「カード払い」は、取込形式の取込先になっている口座で払ったもの。
pub fn reconciliation(conn: &Connection, year: i64) -> AppResult<Reconciliation> {
    let filter = "WHERE i.transaction_id IS NOT NULL
          AND i.transaction_id IN (SELECT id FROM transactions WHERE fiscal_year = ?1)
        ORDER BY i.date, i.id";
    let posted = read_items(conn, filter, [year])?;
    let card_accounts: Vec<i64> = {
        let mut stmt = conn.prepare("SELECT DISTINCT payment_account_id FROM import_formats")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut result = Reconciliation {
        paired: 0,
        mismatches: Vec::new(),
        statement_only: Vec::new(),
        receipt_only: Vec::new(),
    };
    for item in posted {
        if item.pair_mismatch {
            result.mismatches.push(item);
            continue;
        }
        match (item.source, item.paired) {
            (InboxSource::Statement, true) => result.paired += 1,
            (InboxSource::Statement, false) => result.statement_only.push(item),
            (InboxSource::Receipt, false) if card_accounts.contains(&item.payment_account_id) => {
                result.receipt_only.push(item)
            }
            _ => {}
        }
    }
    Ok(result)
}

/// 候補を確認して確定する。
pub fn confirm(db: &Database, id: i64, input: &ConfirmInput) -> AppResult<Transaction> {
    db.transaction(|tx| confirm_in(tx, id, input))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkResult {
    pub posted: usize,
    pub ignored: usize,
    /// 候補がない・年度がないなどで、そのまま残した数
    pub skipped: usize,
}

/// まとめて確定する。`input` がなければ、それぞれの候補（ルール・前の取引）どおりにする
/// （ルールが「対象外」なら対象外にする）。確定できない候補は残す。
pub fn confirm_many(
    db: &Database,
    ids: &[i64],
    input: Option<&ConfirmInput>,
) -> AppResult<BulkResult> {
    db.transaction(|tx| {
        let pending: HashMap<i64, InboxItem> = list(tx, Some(InboxStatus::Pending))?
            .into_iter()
            .map(|i| (i.id, i))
            .collect();
        let mut result = BulkResult::default();
        for id in ids {
            let Some(item) = pending.get(id) else {
                result.skipped += 1;
                continue;
            };
            if item.similar_statement {
                result.skipped += 1;
                continue;
            }
            let chosen = match (input, &item.suggestion) {
                (Some(input), _) => Some(input.clone()),
                (None, Some(s)) if s.result.ignore => {
                    set_ignored(tx, &[*id], true)?;
                    result.ignored += 1;
                    continue;
                }
                (None, Some(s)) => ConfirmInput::from_result(&s.result),
                (None, None) => None,
            };
            let Some(chosen) = chosen else {
                result.skipped += 1;
                continue;
            };
            // 1 件ずつ区切り、確定できないものは取り消して残す
            tx.execute_batch("SAVEPOINT inbox_item")?;
            match confirm_in(
                tx,
                *id,
                &ConfirmInput {
                    save_rule: false,
                    ..chosen
                },
            ) {
                Ok(_) => {
                    tx.execute_batch("RELEASE inbox_item")?;
                    result.posted += 1;
                }
                Err(_) => {
                    tx.execute_batch("ROLLBACK TO inbox_item; RELEASE inbox_item")?;
                    result.skipped += 1;
                }
            }
        }
        Ok(result)
    })
}

/// 対象外にする（`ignored` が false なら確認待ちに戻す）。確定済みの候補は変えない。
pub fn set_ignored(conn: &Connection, ids: &[i64], ignored: bool) -> AppResult<usize> {
    let mut stmt = conn
        .prepare("UPDATE inbox_items SET ignored = ?2 WHERE id = ?1 AND transaction_id IS NULL")?;
    let mut changed = 0;
    for id in ids {
        changed += stmt.execute(params![id, ignored])?;
    }
    Ok(changed)
}

/// 確認待ち・対象外の候補を消す（取り込み直したいとき）。確定済みは消さない。
pub fn delete(conn: &Connection, ids: &[i64]) -> AppResult<usize> {
    let mut stmt =
        conn.prepare("DELETE FROM inbox_items WHERE id = ?1 AND transaction_id IS NULL")?;
    let mut changed = 0;
    for id in ids {
        changed += stmt.execute([id])?;
    }
    Ok(changed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::formats::tests::card_format;
    use crate::test_support::set_up_db;
    use crate::test_support::{account, entry};
    use chobiyori_core::rules::MatchKind;

    pub(crate) fn row(date: &str, spend: i64, merchant: &str) -> StatementRow {
        StatementRow {
            row: 2,
            date: date.into(),
            spend,
            merchant: merchant.into(),
            memo: String::new(),
        }
    }

    pub(crate) fn input(account_id: i64) -> ConfirmInput {
        ConfirmInput {
            account_id,
            sub_account_id: None,
            partner_id: None,
            tax_category: None,
            memo: String::new(),
            allocation_percent: None,
            date: None,
            save_rule: false,
            deposit: None,
        }
    }

    #[test]
    fn a_bank_deposit_can_be_confirmed_as_a_recurring_payment() {
        let db = set_up_db();
        let (bank_format, partner, plan) = {
            let conn = db.conn();
            let format = crate::test_support::bank_format(&conn);
            let partner = crate::deposits::tests::partner(&conn, "1", "山田 太郎", "やまだ たろう");
            let plan = crate::recurring::create(
                &conn,
                &crate::recurring::PlanInput {
                    partner_id: partner,
                    name: "月謝".into(),
                    amount: 8_000,
                    revenue_account_id: account(&conn, "401"),
                    start_month: "2026-01".into(),
                    end_month: None,
                    memo: String::new(),
                },
            )
            .unwrap()
            .id;
            add_statement(
                &conn,
                &format,
                "10月.csv",
                "10月.csv",
                &[
                    row("2026-10-05", -8_000, "ﾌﾘｺﾐ ﾔﾏﾀﾞ ﾀﾛｳ"),
                    row("2026-10-06", 1_000, "店"),
                ],
            )
            .unwrap();
            (format, partner, plan)
        };
        let items = list(&db.conn(), None).unwrap();
        let deposit = items.iter().find(|i| i.spend < 0).unwrap();
        let spend = items.iter().find(|i| i.spend > 0).unwrap();
        let target = crate::deposits::DepositTarget::Plan {
            plan_id: plan,
            month: "2026-10".into(),
        };
        // 出ていったお金の行は、入金として結び付けられない
        assert_eq!(
            confirm(
                &db,
                spend.id,
                &ConfirmInput {
                    deposit: Some(target.clone()),
                    ..input(0)
                }
            )
            .unwrap_err(),
            AppError::field(ErrorCode::InvalidFormat, "deposit")
        );
        let t = confirm(
            &db,
            deposit.id,
            &ConfirmInput {
                deposit: Some(target),
                ..input(0)
            },
        )
        .unwrap();
        assert_eq!(t.entry_mode, EntryMode::Card);
        assert!(t.lines.iter().all(|l| l.partner_id == Some(partner)));
        assert_eq!(
            t.lines
                .iter()
                .find(|l| l.side == Side::Debit)
                .unwrap()
                .account_id,
            bank_format.payment_account_id.unwrap()
        );
        let conn = db.conn();
        assert_eq!(get(&conn, deposit.id).unwrap().status, InboxStatus::Posted);
        let october = crate::recurring::monthly(&conn, 2026, 10).unwrap();
        assert_eq!(
            october.rows[0].cell.status,
            chobiyori_core::recurring::PaymentStatus::Paid
        );
    }

    #[test]
    fn repeated_statements_are_deduped_and_uncertain_matches_require_review() {
        let db = set_up_db();
        let conn = db.conn();
        let format = card_format(&conn);
        let mut first = row("2026-10-01", 500, "カフェ");
        first.memo = "取引100".into();
        let mut second = row("2026-10-01", 500, "ｶﾌｪ");
        second.memo = "取引101".into();

        for (name, line) in [("10月.csv", &first), ("11月.csv", &second)] {
            let rows = std::slice::from_ref(line);
            assert_eq!(
                add_statement(&conn, &format, name, name, rows)
                    .unwrap()
                    .added,
                1
            );
            let again = add_statement(&conn, &format, "別の名前.csv", name, rows).unwrap();
            assert_eq!((again.added, again.duplicates), (0, 1));
        }
        let items = list(&conn, None).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.similar_statement));
        let supplies = account(&conn, "610");
        drop(conn);

        let ids: Vec<_> = items.iter().map(|item| item.id).collect();
        let bulk = confirm_many(&db, &ids, Some(&input(supplies))).unwrap();
        assert_eq!((bulk.posted, bulk.skipped), (0, 2));
        for id in ids {
            confirm(&db, id, &input(supplies)).unwrap();
        }
        assert_eq!(pending_count(&db.conn()).unwrap(), 0);
    }

    #[test]
    fn reimport_restores_only_ignored_rows() {
        let db = set_up_db();
        let rows = [
            row("2026-10-01", 500, "カフェ"),
            row("2026-10-02", 800, "書店"),
            row("2026-10-03", 100, "店"),
        ];
        let (format, ids, supplies) = {
            let conn = db.conn();
            let format = card_format(&conn);
            add_statement(&conn, &format, "first.csv", "same digest", &rows).unwrap();
            let ids: Vec<_> = list(&conn, None)
                .unwrap()
                .into_iter()
                .map(|item| item.id)
                .collect();
            set_ignored(&conn, &[ids[0]], true).unwrap();
            (format, ids, account(&conn, "610"))
        };
        let posted = confirm(&db, ids[1], &input(supplies)).unwrap();
        let conn = db.conn();
        let result = add_statement(&conn, &format, "second.csv", "same digest", &rows).unwrap();
        assert_eq!(
            result,
            AddResult {
                added: 0,
                restored: 1,
                duplicates: 2
            }
        );
        assert_eq!(list(&conn, None).unwrap().len(), 3);
        assert_eq!(get(&conn, ids[0]).unwrap().status, InboxStatus::Pending);
        assert_eq!(get(&conn, ids[1]).unwrap().transaction_id, Some(posted.id));
        assert_eq!(get(&conn, ids[2]).unwrap().status, InboxStatus::Pending);
    }

    #[test]
    fn confirming_makes_the_journal_entry_and_deleting_it_brings_the_item_back() {
        let db = set_up_db();
        let (format, supplies, card) = {
            let conn = db.conn();
            (
                card_format(&conn),
                account(&conn, "610"),
                account(&conn, "204"),
            )
        };
        add_statement(
            &db.conn(),
            &format,
            "a.csv",
            "a.csv",
            &[
                row("2026-10-01", 1080, "文具店"),
                row("2026-10-05", -1080, "文具店"),
            ],
        )
        .unwrap();
        let items = list(&db.conn(), None).unwrap();
        // 利用: 消耗品費 / 未払金
        let t = confirm(&db, items[0].id, &input(supplies)).unwrap();
        assert_eq!(t.entry_mode, EntryMode::Card);
        assert_eq!(t.memo, "文具店");
        assert_eq!(
            t.lines
                .iter()
                .map(|l| (l.side, l.account_id, l.amount))
                .collect::<Vec<_>>(),
            [(Side::Debit, supplies, 1080), (Side::Credit, card, 1080)]
        );
        // 返金: 未払金 / 消耗品費
        let refund = confirm(&db, items[1].id, &input(supplies)).unwrap();
        assert_eq!(
            (refund.lines[0].side, refund.lines[0].account_id),
            (Side::Debit, card)
        );
        assert_eq!(
            confirm(&db, items[0].id, &input(supplies)).unwrap_err(),
            AppError::new(ErrorCode::AlreadyRecorded)
        );
        assert_eq!(
            get(&db.conn(), items[0].id).unwrap().status,
            InboxStatus::Posted
        );
        transactions::delete(&db, t.id).unwrap();
        assert_eq!(
            get(&db.conn(), items[0].id).unwrap().status,
            InboxStatus::Pending
        );
    }

    #[test]
    fn allocation_and_learning_from_confirmations() {
        let db = set_up_db();
        let (format, communication, drawings) = {
            let conn = db.conn();
            (
                card_format(&conn),
                account(&conn, "605"),
                account(&conn, "199"),
            )
        };
        add_statement(
            &db.conn(),
            &format,
            "a.csv",
            "a.csv",
            &[
                row("2026-10-01", 9_000, "ケータイ会社"),
                row("2026-11-01", 9_000, "ｹｰﾀｲ会社"),
            ],
        )
        .unwrap();
        let items = list(&db.conn(), None).unwrap();
        assert!(items.iter().all(|i| i.suggestion.is_none()));
        let t = confirm(
            &db,
            items[0].id,
            &ConfirmInput {
                allocation_percent: Some(60),
                ..input(communication)
            },
        )
        .unwrap();
        assert_eq!(
            t.lines
                .iter()
                .map(|l| (l.account_id, l.amount))
                .collect::<Vec<_>>()[..2],
            [(communication, 5_400), (drawings, 3_600)]
        );
        // 同じ店の次の月は、前の取引から候補が出る
        let next = &list(&db.conn(), Some(InboxStatus::Pending)).unwrap()[0];
        let s = next.suggestion.as_ref().unwrap();
        assert_eq!(
            (s.source, s.result.account_id),
            (SuggestionSource::History, Some(communication))
        );
    }

    #[test]
    fn rules_drive_bulk_confirmation_and_ignoring() {
        let db = set_up_db();
        let (format, supplies) = {
            let conn = db.conn();
            let format = card_format(&conn);
            let supplies = account(&conn, "610");
            rules::create(
                &conn,
                &rules::RuleInput {
                    pattern: "文具".into(),
                    match_kind: MatchKind::Contains,
                    min_amount: None,
                    max_amount: None,
                    format_id: None,
                    result: RuleResult {
                        account_id: Some(supplies),
                        ..Default::default()
                    },
                    is_active: true,
                },
            )
            .unwrap();
            rules::create(
                &conn,
                &rules::RuleInput {
                    pattern: "スーパー".into(),
                    match_kind: MatchKind::Contains,
                    min_amount: None,
                    max_amount: None,
                    format_id: None,
                    result: RuleResult {
                        ignore: true,
                        ..Default::default()
                    },
                    is_active: true,
                },
            )
            .unwrap();
            (format, supplies)
        };
        add_statement(
            &db.conn(),
            &format,
            "a.csv",
            "a.csv",
            &[
                row("2026-10-01", 500, "文具店"),
                row("2026-10-02", 3_000, "スーパー"),
                row("2026-10-03", 800, "謎の店"),
                row("2014-01-01", 10, "文具店"),
            ],
        )
        .unwrap();
        let ids: Vec<i64> = list(&db.conn(), None)
            .unwrap()
            .iter()
            .map(|i| i.id)
            .collect();
        let result = confirm_many(&db, &ids, None).unwrap();
        // 2014 年度はないので残す
        assert_eq!(
            result,
            BulkResult {
                posted: 1,
                ignored: 1,
                skipped: 2
            }
        );
        let conn = db.conn();
        let pending = list(&conn, Some(InboxStatus::Pending)).unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|i| i.merchant.as_str())
                .collect::<Vec<_>>(),
            ["文具店", "謎の店"]
        );
        let posted = list(&conn, Some(InboxStatus::Posted)).unwrap();
        assert_eq!(
            transactions::get(&conn, posted[0].transaction_id.unwrap())
                .unwrap()
                .lines[0]
                .account_id,
            supplies
        );
        assert_eq!(
            list(&conn, Some(InboxStatus::Ignored)).unwrap()[0].merchant,
            "スーパー"
        );
        assert_eq!(
            set_ignored(
                &conn,
                &[list(&conn, Some(InboxStatus::Ignored)).unwrap()[0].id],
                false
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn hand_entered_transactions_are_flagged_as_possible_duplicates() {
        let db = set_up_db();
        let (format, supplies, card) = {
            let conn = db.conn();
            (
                card_format(&conn),
                account(&conn, "610"),
                account(&conn, "204"),
            )
        };
        let manual =
            transactions::create(&db, 2026, &entry("2026-10-02", supplies, card, 1080)).unwrap();
        add_statement(
            &db.conn(),
            &format,
            "a.csv",
            "a.csv",
            &[
                row("2026-10-01", 1080, "文具店"),
                row("2026-10-20", 1080, "文具店"),
            ],
        )
        .unwrap();
        let items = list(&db.conn(), None).unwrap();
        assert_eq!(items[0].possible_duplicate_id, Some(manual.id));
        assert_eq!(items[1].possible_duplicate_id, None);
    }

    #[test]
    fn points_paid_on_a_receipt_are_booked_as_expense_with_their_own_credit() {
        use crate::receipts::{self, tests::add_one};
        // ポイント 300 円で払ったレシート。税率ごとの対象額はポイントを引く前（1,100 + 216）
        const WITH_POINTS: &str = r#"{"date": "2026-11-10", "total": "1,016",
            "merchant": "ドラッグストア", "payment": "card", "points": "300",
            "taxParts": [
                {"rate": 10, "amount": "1,100", "tax": "100"},
                {"rate": 8, "amount": "216", "tax": "16"}
            ]}"#;
        let db = set_up_db();
        let (supplies, card, contributions, misc_income) = {
            let conn = db.conn();
            conn.execute("UPDATE fiscal_years SET tax_status = 'standard'", [])
                .unwrap();
            let owner = transactions::owner_accounts(&conn).unwrap();
            (
                account(&conn, "610"),
                account(&conn, "204"),
                owner.contributions,
                account(&conn, "403"),
            )
        };
        let read = |n: u8| {
            let conn = db.conn();
            let id = add_one(&conn, n);
            let r = receipts::record_reading(&conn, id, WITH_POINTS, "2026-11-19").unwrap();
            assert!(r.checks.is_empty());
            assert_eq!((r.points, r.reduced_amount), (300, 216));
            r
        };
        let lines = |t: &Transaction| {
            t.lines
                .iter()
                .map(|l| (l.side, l.account_id, l.amount, l.tax_category))
                .collect::<Vec<_>>()
        };

        // 既定: ポイントの分は事業主借。口座の行は払った額のまま（カードの明細と突き合わせられる）
        let r = read(1);
        let item = get(&db.conn(), r.inbox_item_id.unwrap()).unwrap();
        assert_eq!(item.spend, 1016);
        let saved = confirm(&db, item.id, &input(supplies)).unwrap();
        assert_eq!(
            lines(&saved),
            [
                (
                    Side::Debit,
                    supplies,
                    1100,
                    Some(TaxCategory::TaxablePurchase10)
                ),
                (
                    Side::Debit,
                    supplies,
                    216,
                    Some(TaxCategory::TaxablePurchase8)
                ),
                (Side::Credit, card, 1016, Some(TaxCategory::OutOfScope)),
                (
                    Side::Credit,
                    contributions,
                    300,
                    Some(TaxCategory::OutOfScope)
                ),
            ]
        );

        // 事業で貯めたポイントなら雑収入（不課税）
        let r = read(2);
        let fields = receipts::ReceiptFields {
            date: "2026-11-10".into(),
            total: 1016,
            merchant: "ドラッグストア".into(),
            payment_account_id: card,
            reduced_amount: 216,
            invoice_no: None,
            points: 300,
            points_as: PointsAs::Income,
        };
        receipts::save_fields(&db.conn(), r.id, &fields).unwrap();
        let saved = confirm(&db, r.inbox_item_id.unwrap(), &input(supplies)).unwrap();
        assert_eq!(
            lines(&saved)[3],
            (
                Side::Credit,
                misc_income,
                300,
                Some(TaxCategory::OutOfScope)
            )
        );

        // ポイントを含む税率別の経費を、それぞれ切り捨ててから合計する。
        let r = read(3);
        let item_id = r.inbox_item_id.unwrap();
        receipts::save_fields(
            &db.conn(),
            r.id,
            &receipts::ReceiptFields {
                reduced_amount: 217,
                points_as: PointsAs::Owner,
                ..fields
            },
        )
        .unwrap();
        let allocation_input = ConfirmInput {
            allocation_percent: Some(50),
            ..input(supplies)
        };
        let preview = preview_allocation(&db.conn(), item_id, &allocation_input).unwrap();
        assert_eq!(preview, [657, 659]); // 1,099 円と 217 円をそれぞれ按分する
        assert_eq!(
            get(&db.conn(), item_id).unwrap().status,
            InboxStatus::Pending
        );
        let saved = confirm(&db, item_id, &allocation_input).unwrap();
        let business: i64 = saved
            .lines
            .iter()
            .filter(|l| l.side == Side::Debit && l.account_id == supplies)
            .map(|l| l.amount)
            .sum();
        assert_eq!(business, preview[0]);
        let debit: i64 = saved
            .lines
            .iter()
            .filter(|l| l.side == Side::Debit)
            .map(|l| l.amount)
            .sum();
        assert_eq!(debit, 1316);
        assert!(saved
            .lines
            .iter()
            .any(|l| l.side == Side::Credit && l.account_id == contributions && l.amount == 300));
    }

    #[test]
    fn receipt_and_card_statement_of_the_same_purchase_become_one_transaction() {
        use crate::receipts::{self, tests::add_one};
        use crate::test_support::READING;
        let db = set_up_db();
        let (receipt_id, supplies, card) = {
            let conn = db.conn();
            // 課税事業者の年度（免税の年度は税区分を「対象外」にするため）
            conn.execute("UPDATE fiscal_years SET tax_status = 'standard'", [])
                .unwrap();
            let id = add_one(&conn, 1);
            receipts::record_reading(&conn, id, READING, "2026-11-16").unwrap();
            (id, account(&conn, "610"), account(&conn, "204"))
        };
        let item_id = receipts::get(&db.conn(), receipt_id)
            .unwrap()
            .inbox_item_id
            .unwrap();
        let saved = confirm(&db, item_id, &input(supplies)).unwrap();
        // 8% と 10% に分け、登録番号があるのでインボイスの印を付ける
        let expense: Vec<_> = saved
            .lines
            .iter()
            .filter(|l| l.account_id == supplies)
            .collect();
        assert_eq!(
            expense
                .iter()
                .map(|l| (l.amount, l.tax_category))
                .collect::<Vec<_>>(),
            [
                (2160, Some(TaxCategory::TaxablePurchase10)),
                (1080, Some(TaxCategory::TaxablePurchase8))
            ]
        );
        assert!(expense.iter().all(|l| l.is_qualified_invoice));
        assert_eq!(saved.entry_mode, EntryMode::Receipt);
        // 画像は証憑として取引に付く
        let files = crate::attachments::list_for_transaction(&db.conn(), saved.id).unwrap();
        assert_eq!(files.len(), 1);

        // 同じ買い物がカードの明細に出る（2 日後の利用日）
        let statement_id = {
            let conn = db.conn();
            let format = card_format(&conn);
            add_statement(
                &conn,
                &format,
                "card.csv",
                "card.csv",
                &[row("2026-03-07", 3240, "ﾃｽﾄｼｮｳﾃﾝ")],
            )
            .unwrap();
            let items = list(&conn, Some(InboxStatus::Pending)).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].possible_duplicate_id, Some(saved.id));
            // 突合: レシートだけがある
            let r = reconciliation(&conn, 2026).unwrap();
            assert_eq!(
                (r.paired, r.receipt_only.len(), r.statement_only.len()),
                (0, 1, 0)
            );
            items[0].id
        };
        // 新しい取引を作らず、レシートの取引に紐付ける（経費が二重にならない）
        let linked = link(&db, statement_id, saved.id).unwrap();
        assert!(linked.linked && linked.paired);
        let conn = db.conn();
        assert_eq!(transactions::list(&conn, 2026, None).unwrap().len(), 1);
        let r = reconciliation(&conn, 2026).unwrap();
        assert_eq!(
            (r.paired, r.receipt_only.len(), r.statement_only.len()),
            (1, 0, 0)
        );
        drop(conn);
        transactions::update(&db, saved.id, &entry("2026-03-07", supplies, card, 3600)).unwrap();
        {
            let conn = db.conn();
            let mismatch = reconciliation(&conn, 2026).unwrap();
            assert_eq!(mismatch.paired, 0);
            assert!(mismatch.mismatches.iter().any(|item| {
                item.id == statement_id && item.spend == 3240 && item.pair_mismatch
            }));
        }
        transactions::update(&db, saved.id, &entry("2026-03-07", supplies, card, 3240)).unwrap();
        let conn = db.conn();
        assert_eq!(reconciliation(&conn, 2026).unwrap().paired, 1);
        // 外すと確認待ちに戻り、取引は残る
        let back = unlink(&conn, statement_id).unwrap();
        assert_eq!(back.status, InboxStatus::Pending);
        assert_eq!(transactions::list(&conn, 2026, None).unwrap().len(), 1);
        drop(conn);
        // 金額が違う取引には紐付けられない
        let other =
            crate::transactions::create(&db, 2026, &entry("2026-03-07", supplies, card, 999))
                .unwrap();
        assert_eq!(
            link(&db, statement_id, other.id).unwrap_err(),
            AppError::field(ErrorCode::OutOfRange, "transactionId")
        );
        link(&db, statement_id, saved.id).unwrap();
        crate::locks::set_month(&db, 2026, 3, true).unwrap();
        assert_eq!(
            transactions::delete(&db, saved.id).unwrap_err().code,
            ErrorCode::MonthLocked
        );
        assert_eq!(
            get(&db.conn(), item_id).unwrap().status,
            InboxStatus::Posted
        );
        crate::locks::set_month(&db, 2026, 3, false).unwrap();

        // 取引を削除すると両方が確認待ちに戻り、レシート画像は残る。
        transactions::delete(&db, saved.id).unwrap();
        let conn = db.conn();
        assert!(transactions::get(&conn, saved.id).is_err());
        for id in [item_id, statement_id] {
            let back = get(&conn, id).unwrap();
            assert_eq!(back.status, InboxStatus::Pending);
            assert_eq!(back.transaction_id, None);
            assert!(!back.linked && !back.paired);
        }
        let receipt = receipts::get(&conn, receipt_id).unwrap();
        assert_eq!(receipt.inbox_status, Some(InboxStatus::Pending));
        assert!(crate::attachments::content(&conn, receipt.attachment.id).is_ok());
    }
}
