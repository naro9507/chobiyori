//! 帳簿を通しで動かして確かめるテスト。
//!
//! 画面ごとの数字が同じ仕訳から出ているか（損益計算書・月別の金額・帳簿・消費税）と、
//! 1 年分をつけて決算し、翌年へ繰り越すまでの流れを、手で計算した値と突き合わせる。

use crate::export::{
    self, csv, labels::Locale, report::Names, ExportFormat, ExportRequest, ExportTarget,
};
use crate::import::journal_csv;
use chobiyori_core::closing::OpeningRow;
use chobiyori_core::depreciation::{self, Asset, Method};
use chobiyori_core::document::{DocumentKind, LineInput};
use chobiyori_core::error::ErrorCode;
use chobiyori_core::filing::{consumption_tax, Rate, SalesAmount};
use chobiyori_core::journal::{SimpleInput, SimpleKind};
use chobiyori_core::master::{AccountCategory, FilingType, TaxCategory, TaxStatus};
use chobiyori_core::recurring::PaymentStatus;
use chobiyori_core::statement::{parse_amount, parse_date};
use chobiyori_storage::test_support::{account, entry, pc, set_up_db};
use chobiyori_storage::{
    accounts, books, closing, documents, filing, fixed_assets, locks, recurring, reports, setup,
    transactions, Database,
};

fn opening(account_id: i64, amount: i64) -> OpeningRow {
    OpeningRow { account_id, amount }
}

fn pair(db: &Database, left: &str, right: &str) -> (i64, i64) {
    let conn = db.conn();
    (account(&conn, left), account(&conn, right))
}

/// 課税事業者（本則課税）の年度にする。
fn make_taxable(db: &Database) {
    db.conn()
        .execute("UPDATE fiscal_years SET tax_status = 'standard'", [])
        .unwrap();
}

fn issued_invoice(db: &Database, unit_price: i64) -> documents::Document {
    let draft = documents::create(
        db,
        &documents::DocumentInput {
            kind: DocumentKind::Invoice,
            partner_id: None,
            recipient_name: "Test Client".into(),
            recipient_address: String::new(),
            recipient_email: String::new(),
            issue_date: "2026-04-01".into(),
            due_date: None,
            title: "Audit".into(),
            notes: String::new(),
            lines: vec![LineInput {
                name: "Item".into(),
                quantity: 100,
                unit: String::new(),
                unit_price,
                tax_rate: 10,
            }],
        },
    )
    .unwrap();
    documents::issue(db, draft.id, &|_, _| Ok(b"%PDF-fake".to_vec())).unwrap()
}

#[test]
fn accounts_added_by_the_user_count_in_monthly_totals_the_sales_book_and_inventory() {
    let db = set_up_db();
    let (cash, sales) = pair(&db, "101", "401");
    let (goods, materials) = {
        let conn = db.conn();
        let add = |code: &str, name: &str, category| {
            accounts::create(
                &conn,
                &accounts::AccountInput {
                    code: code.into(),
                    name_ja: name.into(),
                    name_en: String::new(),
                    kana: String::new(),
                    category,
                    default_tax_category: None,
                    default_allocation_rule_id: None,
                    is_payment_account: false,
                    statement_line: None,
                },
            )
            .unwrap()
            .id
        };
        (
            add("450", "物販売上", AccountCategory::Revenue),
            add("550", "材料仕入", AccountCategory::Cogs),
        )
    };
    transactions::create(&db, 2026, &entry("2026-04-10", cash, sales, 100_000)).unwrap();
    transactions::create(&db, 2026, &entry("2026-04-20", cash, goods, 30_000)).unwrap();
    transactions::create(&db, 2026, &entry("2026-05-02", materials, cash, 12_000)).unwrap();

    let conn = db.conn();
    let amounts = closing::statement(&conn, 2026).unwrap();
    let line = |key: &str| {
        amounts
            .statement
            .pl
            .iter()
            .find(|l| l.key == key)
            .unwrap()
            .amount
    };
    // 損益計算書は、足した科目を売上・仕入の行に入れる
    assert_eq!((line("sales"), line("purchases")), (130_000, 12_000));
    // 月別の売上・仕入、棚卸の「年間の仕入」、売上帳も同じ額になる
    assert_eq!(
        amounts.monthly.iter().map(|m| m.sales).sum::<i64>(),
        130_000
    );
    assert_eq!(
        amounts.monthly.iter().map(|m| m.purchases).sum::<i64>(),
        12_000
    );
    assert_eq!(closing::inventory(&conn, 2026).unwrap().purchases, 12_000);
    assert_eq!(
        books::sales_book(&conn, 2026, 1, 12)
            .unwrap()
            .iter()
            .map(|l| l.total_credit)
            .sum::<i64>(),
        130_000
    );
}

#[test]
fn a_fully_paid_recurring_invoice_marks_the_month_as_paid() {
    let db = set_up_db();
    make_taxable(&db);
    let (cash, sales) = pair(&db, "101", "401");
    {
        let conn = db.conn();
        conn.execute(
            "INSERT INTO partners (id, code, name_ja, is_customer) VALUES (1, '1', 'Client', 1)",
            [],
        )
        .unwrap();
        recurring::create(
            &conn,
            &recurring::PlanInput {
                partner_id: 1,
                name: "Monthly".into(),
                amount: 12_000,
                revenue_account_id: sales,
                start_month: "2026-04".into(),
                end_month: None,
                memo: String::new(),
            },
        )
        .unwrap();
    }
    let id = recurring::draft_invoices(&db, 2026, 4).unwrap().documents[0].id;
    let issued = documents::issue(&db, id, &|_, _| Ok(b"%PDF-fake".to_vec())).unwrap();
    // 12,000 円は税抜きの単価で表せない（10,909 + 1,090 = 11,999）
    assert_eq!(issued.totals.total, 11_999);
    documents::post_sale(&db, id).unwrap();
    documents::record_payment(
        &db,
        id,
        &documents::PaymentInput {
            date: "2026-04-02".into(),
            amount: 11_999,
            account_id: cash,
            sub_account_id: None,
        },
    )
    .unwrap();
    // 請求書を全額受け取ったら、その月は入金済み
    let april = recurring::monthly(&db.conn(), 2026, 4).unwrap();
    assert_eq!(april.rows[0].cell.status, PaymentStatus::Paid);
    assert_eq!(april.unpaid_count, 0);
}

#[test]
fn buying_a_fixed_asset_counts_as_a_taxable_purchase() {
    let db = set_up_db();
    make_taxable(&db);
    let (tools, cash) = pair(&db, "115", "101");
    fixed_assets::create_with_purchase(&db, &pc(tools), Some(cash)).unwrap();
    let report = filing::consumption(&db.conn(), 2026).unwrap();
    assert_eq!(
        report
            .standard
            .groups
            .iter()
            .map(|g| g.tax_included)
            .sum::<i64>(),
        240_000
    );
}

#[test]
fn consumption_tax_matches_a_hand_calculation() {
    let db = set_up_db();
    make_taxable(&db);
    let (cash, sales) = pair(&db, "101", "401");
    let (supplies, _) = pair(&db, "610", "101");
    let post = |input| transactions::create(&db, 2026, &input).unwrap();
    // 売上: 10% が 1,100,000 − 返品 110,000、軽減 8% が 540,000
    post(entry("2026-03-10", cash, sales, 1_100_000));
    post(entry("2026-03-20", sales, cash, 110_000));
    let mut reduced = entry("2026-05-10", cash, sales, 540_000);
    reduced.lines[1].tax_category = Some(TaxCategory::TaxableSales8);
    post(reduced);
    // 仕入れ: インボイスあり 220,000、なし 330,000（80%）、なし 110,000（10 月から 70%）
    let mut qualified = entry("2026-04-05", supplies, cash, 220_000);
    qualified.lines[0].is_qualified_invoice = true;
    post(qualified);
    post(entry("2026-04-06", supplies, cash, 330_000));
    post(entry("2026-10-15", supplies, cash, 110_000));

    let report = filing::consumption(&db.conn(), 2026).unwrap();
    // 990,000 → 税抜 900,000 × 7.8% = 70,200。540,000 → 税抜 500,000 × 6.24% = 31,200
    assert_eq!(report.tax.national_tax, 101_400);
    // 2 割特例: 101,400 − 81,120 = 20,280 → 20,200。地方 20,200 × 22/78 → 5,600
    assert_eq!(report.tax.special20.as_ref().map(|p| p.total), Some(25_800));
    // 本則: 15,600 + 23,400 × 80% + 7,800 × 70% = 39,780 を引く
    assert_eq!(report.standard.payable.deductible, 39_780);
    // 101,400 − 39,780 = 61,620 → 61,600。地方 61,600 × 22/78 → 17,300
    assert_eq!(report.standard.payable.total, 78_900);
    assert_eq!(report.tax_review_lines, 0);
}

#[test]
fn a_full_year_closes_and_carries_forward_without_issues() {
    let db = set_up_db();
    let (cash, capital) = pair(&db, "101", "302");
    let (sales, purchases) = pair(&db, "401", "502");
    let (tools, stock) = pair(&db, "115", "108");
    let (rent, drawings) = pair(&db, "616", "199");
    closing::save_opening(
        &db,
        2026,
        &[
            opening(cash, 500_000),
            opening(stock, 50_000),
            opening(capital, 550_000),
        ],
    )
    .unwrap();
    closing::confirm_opening(&db, 2026, true).unwrap();
    let post = |input| transactions::create(&db, 2026, &input).unwrap();
    post(entry("2026-02-10", cash, sales, 900_000));
    post(entry("2026-03-01", purchases, cash, 300_000));
    post(entry("2026-06-30", rent, cash, 120_000));
    post(entry("2026-07-15", drawings, cash, 200_000));
    // 240,000 円のパソコン（4 月取得・4 年・事業 60%）: 償却 45,000 = 経費 27,000 + 事業主貸 18,000
    let asset = fixed_assets::create_with_purchase(&db, &pc(tools), Some(cash)).unwrap();
    assert_eq!(fixed_assets::record(&db, 2026, &[asset.id]).unwrap(), 1);
    closing::record_inventory(&db, 2026, 80_000).unwrap();
    {
        let conn = db.conn();
        let amounts = closing::statement(&conn, 2026).unwrap();
        let st = &amounts.statement;
        assert!(st.issues.is_empty(), "{:?}", st.issues);
        // 売上 900,000 −（期首 50,000 + 仕入 300,000 − 期末 80,000）− 家賃 120,000 − 償却 27,000
        assert_eq!(st.income_before_deduction, 483_000);
        assert_eq!((st.deduction, st.income), (483_000, 0));
        // 現金 540,000 + 棚卸 80,000 + 備品 195,000 + 事業主貸 218,000
        assert_eq!(st.asset_total.closing, 1_033_000);
        assert_eq!(st.liability_total.closing, 1_033_000);
        assert_eq!(
            amounts.monthly.iter().map(|m| m.sales).sum::<i64>(),
            900_000
        );
    }

    // 翌期首の元入金 = 550,000 + 483,000 − 事業主貸 218,000
    let carried = closing::carry_forward(&db, 2026, false).unwrap();
    assert_eq!((carried.next_year, carried.capital), (2027, 815_000));
    {
        let conn = db.conn();
        let next = closing::opening(&conn, 2027).unwrap();
        assert!(next.confirmed && next.totals.balanced && !next.previous_closing_mismatch);
        assert_eq!(next.totals.assets, 815_000);
    }

    // 翌年: 償却 60,000 = 経費 36,000 + 事業主貸 24,000。期首の棚卸 80,000 を原価へ振り替える
    assert_eq!(fixed_assets::record(&db, 2027, &[asset.id]).unwrap(), 1);
    closing::record_inventory(&db, 2027, 0).unwrap();
    let conn = db.conn();
    let st = closing::statement(&conn, 2027).unwrap().statement;
    assert!(st.issues.is_empty(), "{:?}", st.issues);
    assert_eq!(st.income_before_deduction, -116_000);
    assert_eq!((st.deduction, st.income), (0, -116_000));
    assert_eq!(st.asset_total.opening, 815_000);
    assert_eq!(st.asset_total.closing, st.liability_total.closing);
}

#[test]
fn a_locked_month_blocks_every_way_of_writing_ordinary_entries() {
    let db = set_up_db();
    let (cash, supplies) = pair(&db, "101", "610");
    let (tools, sales) = pair(&db, "115", "401");
    let kept = transactions::create(&db, 2026, &entry("2026-04-05", supplies, cash, 500)).unwrap();
    let later = transactions::create(&db, 2026, &entry("2026-05-05", supplies, cash, 500)).unwrap();
    let invoice = issued_invoice(&db, 10_000);
    documents::post_sale(&db, invoice.id).unwrap();
    locks::set_month(&db, 2026, 4, true).unwrap();

    let locked = |code: ErrorCode| assert_eq!(code, ErrorCode::MonthLocked);
    let new_entry = entry("2026-04-06", supplies, cash, 1);
    locked(
        transactions::create(&db, 2026, &new_entry)
            .unwrap_err()
            .code,
    );
    let changed = entry("2026-04-05", supplies, cash, 600);
    locked(
        transactions::update(&db, kept.id, &changed)
            .unwrap_err()
            .code,
    );
    // 締めていない月の取引を、締めた月へ動かすこともできない
    let moved = entry("2026-04-30", supplies, cash, 500);
    locked(
        transactions::update(&db, later.id, &moved)
            .unwrap_err()
            .code,
    );
    locked(transactions::delete(&db, kept.id).unwrap_err().code);
    let simple = SimpleInput {
        kind: SimpleKind::Income,
        date: "2026-03-31".into(),
        amount: 1_000,
        account_id: Some(sales),
        payment_account_id: cash,
        partner_id: None,
        memo: String::new(),
        allocation_percent: None,
    };
    locked(
        transactions::create_simple(&db, 2026, &simple)
            .unwrap_err()
            .code,
    );
    let payment = documents::PaymentInput {
        date: "2026-04-10".into(),
        amount: 10_000,
        account_id: cash,
        sub_account_id: None,
    };
    locked(
        documents::record_payment(&db, invoice.id, &payment)
            .unwrap_err()
            .code,
    );
    locked(documents::cancel(&db, invoice.id).unwrap_err().code);
    // 取得の仕訳を書けなければ、資産も登録しない
    locked(
        fixed_assets::create_with_purchase(&db, &pc(tools), Some(cash))
            .unwrap_err()
            .code,
    );
    let conn = db.conn();
    assert!(fixed_assets::for_year(&conn, 2026)
        .unwrap()
        .assets
        .is_empty());
    assert_eq!(transactions::list(&conn, 2026, None).unwrap().len(), 3);
}

#[test]
fn a_closed_year_blocks_entries_and_closing_work() {
    let db = set_up_db();
    let (cash, supplies) = pair(&db, "101", "610");
    let kept = transactions::create(&db, 2026, &entry("2026-04-05", supplies, cash, 500)).unwrap();
    locks::set_year_closed(&db, 2026, true).unwrap();

    let closed = |code: ErrorCode| assert_eq!(code, ErrorCode::YearClosed);
    let other = entry("2026-06-01", supplies, cash, 1);
    closed(transactions::create(&db, 2026, &other).unwrap_err().code);
    closed(transactions::update(&db, kept.id, &other).unwrap_err().code);
    closed(transactions::delete(&db, kept.id).unwrap_err().code);
    closed(closing::save_opening(&db, 2026, &[]).unwrap_err().code);
    closed(closing::confirm_opening(&db, 2026, true).unwrap_err().code);
    closed(closing::record_inventory(&db, 2026, 0).unwrap_err().code);
    closed(
        filing::set_tax_status(&db, 2026, TaxStatus::Standard)
            .unwrap_err()
            .code,
    );
    closed(
        setup::set_filing_type(&db, 2026, FilingType::White)
            .unwrap_err()
            .code,
    );
    closed(locks::set_month(&db, 2026, 3, true).unwrap_err().code);
}

#[test]
fn every_depreciation_schedule_ends_at_the_memo_value_without_overshooting() {
    for method in [Method::StraightLine, Method::DecliningBalance] {
        for life in 2..=50u32 {
            for month in [1u32, 4, 12] {
                for cost in [100_001i64, 240_000, 1_234_567, 30_000_000] {
                    let asset = Asset {
                        cost,
                        acquired: (2020, month),
                        method,
                        useful_life: life,
                        business_percent: 37,
                        book_value_year: 2020,
                        book_value: cost,
                        disposed: None,
                    };
                    if depreciation::validate(&asset).is_err() {
                        continue;
                    }
                    let context = format!("{method:?} {life} 年 {month} 月取得 {cost} 円");
                    let years = depreciation::schedule(&asset, 2020 + i64::from(life) + 3);
                    // 備忘価額の 1 円を残して、耐用年数（と月割の 1 年）で償却し終える
                    let total: i64 = years.iter().map(|y| y.depreciation).sum();
                    assert_eq!(total, cost - 1, "{context}");
                    let mut book = cost;
                    for y in &years {
                        assert_eq!(y.opening_book_value, book, "{context}");
                        assert!(y.depreciation > 0, "{context}");
                        assert_eq!(y.business + y.private, y.depreciation, "{context}");
                        book = y.closing_book_value;
                    }
                    // 途中の年から帳簿をつけ始めても、同じ償却になる
                    for (index, from) in years.iter().enumerate().skip(1) {
                        let joined = Asset {
                            book_value_year: from.year,
                            book_value: from.opening_book_value,
                            ..asset.clone()
                        };
                        assert_eq!(
                            depreciation::schedule(&joined, 2020 + i64::from(life) + 3),
                            years[index..],
                            "{context}（{} 年から）",
                            from.year
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn journal_csv_round_trips_text_that_spreadsheets_treat_specially() {
    let db = set_up_db();
    let (cash, sales) = pair(&db, "101", "401");
    let memos = [
        "=SUM(A1)",
        "+81-3",
        "-5",
        "-abc",
        "@home",
        "a,b",
        "say \"hi\"",
        "'quoted",
        "''twice",
        "全角　スペース",
        "1,200円（税込）",
    ];
    for (index, memo) in memos.iter().enumerate() {
        let mut input = entry("2026-04-01", cash, sales, 1_000 + index as i64);
        input.memo = (*memo).into();
        input.lines[0].memo = (*memo).into();
        transactions::create(&db, 2026, &input).unwrap();
    }
    let conn = db.conn();
    let names = Names::new(accounts::list(&conn).unwrap(), Vec::new(), Locale::Ja);
    let text = csv::journal(
        &books::journal(&conn, 2026, 1, 12).unwrap(),
        &names,
        Locale::Ja,
    )
    .unwrap();
    let parsed = journal_csv::parse(text.as_bytes()).unwrap();
    assert!(parsed.issues.is_empty());
    let read: Vec<(String, String, i64)> = parsed
        .drafts
        .iter()
        .map(|d| (d.memo.clone(), d.lines[0].memo.clone(), d.lines[0].amount))
        .collect();
    // 保存した内容（前後の空白などをそろえたあと）と同じものが読み戻せる
    let stored: Vec<(String, String, i64)> = transactions::list(&conn, 2026, None)
        .unwrap()
        .iter()
        .map(|t| (t.memo.clone(), t.lines[0].memo.clone(), t.lines[0].amount))
        .collect();
    assert_eq!(stored.len(), memos.len());
    assert_eq!(read, stored);
}

#[test]
fn statement_dates_and_amounts_are_read_in_the_common_japanese_forms() {
    for (text, expected) in [
        ("2026/1/5", Some("2026-01-05")),
        ("2026-01-05", Some("2026-01-05")),
        ("2026.01.05", Some("2026-01-05")),
        ("20260105", Some("2026-01-05")),
        ("2026年1月5日", Some("2026-01-05")),
        ("2026年 1月 5日", Some("2026-01-05")),
        ("２０２６／１／５", Some("2026-01-05")),
        ("2026/01/05 12:34", Some("2026-01-05")),
        ("令和8年1月5日", Some("2026-01-05")),
        ("令和元年5月1日", Some("2019-05-01")),
        ("R8.1.5", Some("2026-01-05")),
        ("H31.4.30", Some("2019-04-30")),
        ("2026/02/29", None),
        ("2026/13/01", None),
        ("合計", None),
    ] {
        assert_eq!(parse_date(text).as_deref(), expected, "{text}");
    }
    for (text, expected) in [
        ("1,234", Some(1_234)),
        ("１，２３４", Some(1_234)),
        ("¥1,234", Some(1_234)),
        ("￥1,234", Some(1_234)),
        ("1,234円", Some(1_234)),
        ("-1,234", Some(-1_234)),
        ("△1,234", Some(-1_234)),
        ("▲1,234", Some(-1_234)),
        ("(1,234)", Some(-1_234)),
        ("1234.00", Some(1_234)),
        ("1234.50", None),
        ("", None),
        ("-", None),
        ("abc", None),
    ] {
        assert_eq!(parse_amount(text), expected, "{text}");
    }
}

#[test]
fn lump_sum_assets_are_written_off_in_three_years_even_after_disposal() {
    for cost in [100_000i64, 100_001, 150_000, 199_999] {
        for disposed in [None, Some((2026, 9))] {
            let asset = Asset {
                cost,
                acquired: (2026, 7),
                method: Method::LumpSum,
                useful_life: 0,
                business_percent: 100,
                book_value_year: 2026,
                book_value: cost,
                disposed,
            };
            depreciation::validate(&asset).unwrap();
            let years = depreciation::schedule(&asset, 2035);
            assert_eq!(years.len(), 3, "{cost}");
            assert_eq!(
                years.iter().map(|y| y.depreciation).sum::<i64>(),
                cost,
                "{cost}"
            );
            assert_eq!(years[2].closing_book_value, 0, "{cost}");
        }
    }
}

#[test]
fn simplified_tax_with_two_business_categories_matches_a_hand_calculation() {
    // 第 5 種（みなし仕入率 50%）の 10% 売上と、第 2 種（80%）の軽減 8% 売上
    let sales = [
        SalesAmount {
            rate: Rate::Standard10,
            category: 5,
            tax_included: 3_300_000,
        },
        SalesAmount {
            rate: Rate::Reduced8,
            category: 2,
            tax_included: 1_080_000,
        },
    ];
    let tax = consumption_tax(2026, &sales);
    // 3,000,000 × 7.8% = 234,000。1,000,000 × 6.24% = 62,400
    assert_eq!(tax.national_tax, 296_400);
    // 234,000 × 50% + 62,400 × 80% = 166,920
    assert_eq!(tax.simplified.deductible, 166_920);
    // 129,480 → 129,400。地方 129,400 × 22/78 → 36,400
    assert_eq!(tax.simplified.total, 165_800);
}

#[test]
fn ledgers_the_trial_balance_and_partner_ledgers_agree_for_every_account_and_period() {
    let db = chobiyori_storage::test_support::books();
    let (cash, receivable) = pair(&db, "101", "106");
    let (sales, _) = pair(&db, "401", "101");
    db.conn()
        .execute(
            "INSERT INTO partners (id, code, name_ja, is_customer)
             VALUES (1, '1', 'Client A', 1), (2, '2', 'Client B', 1)",
            [],
        )
        .unwrap();
    let credit_sale = |date: &str, partner: i64, amount: i64| {
        let mut input = entry(date, receivable, sales, amount);
        for line in &mut input.lines {
            line.partner_id = Some(partner);
        }
        transactions::create(&db, 2026, &input).unwrap();
    };
    credit_sale("2026-01-20", 1, 30_000);
    credit_sale("2026-03-10", 2, 50_000);
    credit_sale("2026-04-02", 1, 20_000);
    let mut paid = entry("2026-04-25", cash, receivable, 30_000);
    paid.lines[1].partner_id = Some(1);
    transactions::create(&db, 2026, &paid).unwrap();

    let conn = db.conn();
    let all = accounts::list(&conn).unwrap();
    for (from, to) in [(1u32, 12u32), (1, 2), (3, 3), (2, 4), (5, 12)] {
        let tb = reports::trial_balance(&conn, 2026, from, to).unwrap();
        assert!(tb.balanced, "{from}-{to}");
        for a in &all {
            let ledger = books::ledger(&conn, 2026, from, to, a.id).unwrap();
            let row = tb.rows.iter().find(|r| r.account_id == a.id);
            assert_eq!(
                (ledger.brought_forward, ledger.closing_balance),
                row.map_or((0, 0), |r| (r.brought_forward, r.balance)),
                "{} {from}-{to}",
                a.code
            );
        }
        let by_partner: i64 = books::partner_ledgers(&conn, 2026, from, to, receivable)
            .unwrap()
            .iter()
            .map(|p| p.ledger.closing_balance)
            .sum();
        assert_eq!(
            by_partner,
            books::ledger(&conn, 2026, from, to, receivable)
                .unwrap()
                .closing_balance,
            "{from}-{to}"
        );
    }
}

#[test]
fn a_loss_year_with_a_loan_and_owner_money_carries_forward_in_balance() {
    let db = set_up_db();
    let (cash, capital) = pair(&db, "101", "302");
    let (loan, contributions) = pair(&db, "203", "301");
    let (supplies, _) = pair(&db, "610", "101");
    closing::save_opening(
        &db,
        2026,
        &[
            opening(cash, 100_000),
            opening(loan, 30_000),
            opening(capital, 70_000),
        ],
    )
    .unwrap();
    closing::confirm_opening(&db, 2026, true).unwrap();
    // 私用のお金で払った経費 150,000 と、借入金の返済 10,000
    transactions::create(
        &db,
        2026,
        &entry("2026-05-01", supplies, contributions, 150_000),
    )
    .unwrap();
    transactions::create(&db, 2026, &entry("2026-06-01", loan, cash, 10_000)).unwrap();
    {
        let conn = db.conn();
        let st = closing::statement(&conn, 2026).unwrap().statement;
        assert!(st.issues.is_empty(), "{:?}", st.issues);
        assert_eq!(
            (st.income_before_deduction, st.deduction, st.income),
            (-150_000, 0, -150_000)
        );
        assert_eq!(st.asset_total.closing, 90_000);
        assert_eq!(st.liability_total.closing, 90_000);
    }
    // 翌期首の元入金 = 70,000 − 150,000 + 事業主借 150,000
    let carried = closing::carry_forward(&db, 2026, false).unwrap();
    assert_eq!(carried.capital, 70_000);
    let conn = db.conn();
    let next = closing::opening(&conn, 2027).unwrap();
    assert!(next.totals.balanced && !next.previous_closing_mismatch);
    assert_eq!(
        (next.totals.assets, next.totals.liabilities_and_capital),
        (90_000, 90_000)
    );
}

#[test]
fn every_book_exports_as_csv_and_pdf_even_with_awkward_content() {
    let db = chobiyori_storage::test_support::books();
    let (cash, supplies) = pair(&db, "101", "610");
    let (sales, _) = pair(&db, "401", "101");
    // ページをまたぐ件数、長い摘要、フォントにない文字、桁の多い金額
    for day in 1..=28 {
        for n in 0..20 {
            let mut input = entry(&format!("2026-06-{day:02}"), supplies, cash, 100 + n);
            input.memo = format!("消耗品 {day}-{n}");
            transactions::create(&db, 2026, &input).unwrap();
        }
    }
    let mut long = entry("2026-07-01", supplies, cash, 1_200);
    long.memo = "長い摘要のテスト".repeat(10);
    transactions::create(&db, 2026, &long).unwrap();
    let mut emoji = entry("2026-07-02", supplies, cash, 980);
    emoji.memo = "🍣 寿司 ＆ café <b>".into();
    transactions::create(&db, 2026, &emoji).unwrap();
    transactions::create(
        &db,
        2026,
        &entry("2026-07-03", cash, sales, 999_999_999_999),
    )
    .unwrap();

    let conn = db.conn();
    let targets = [
        ExportTarget::Journal,
        ExportTarget::Ledger { account_id: cash },
        ExportTarget::AllLedgers,
        ExportTarget::BookHistory,
        ExportTarget::CashBook { account_id: cash },
        ExportTarget::ExpenseBook,
        ExportTarget::SalesBook,
        ExportTarget::TrialBalance,
        ExportTarget::Statement,
    ];
    for target in &targets {
        for locale in [Locale::Ja, Locale::En] {
            for (from_month, to_month) in [(1, 12), (6, 6), (12, 12)] {
                for format in [ExportFormat::Csv, ExportFormat::Pdf] {
                    let request = ExportRequest {
                        target: *target,
                        format,
                        encoding: csv::Encoding::Utf8,
                        locale,
                        fiscal_year: 2026,
                        from_month,
                        to_month,
                        search: None,
                    };
                    let context = format!("{request:?}");
                    let file = match export::build(&conn, &request) {
                        Ok(file) => file,
                        // 変更履歴は CSV だけ
                        Err(error) => {
                            assert!(
                                matches!(target, ExportTarget::BookHistory)
                                    && format == ExportFormat::Pdf,
                                "{context}: {error:?}"
                            );
                            continue;
                        }
                    };
                    assert!(!file.name.is_empty(), "{context}");
                    if format == ExportFormat::Pdf {
                        assert!(file.bytes.starts_with(b"%PDF"), "{context}");
                    } else {
                        assert!(file.bytes.starts_with(b"\xEF\xBB\xBF"), "{context}");
                    }
                }
            }
        }
    }
    // Shift_JIS にできない文字があれば、壊れたファイルを作らずに知らせる
    let request = ExportRequest {
        target: ExportTarget::Journal,
        format: ExportFormat::Csv,
        encoding: csv::Encoding::ShiftJis,
        locale: Locale::Ja,
        fiscal_year: 2026,
        from_month: 1,
        to_month: 12,
        search: None,
    };
    assert_eq!(
        export::build(&conn, &request).unwrap_err().code,
        ErrorCode::Unencodable
    );
}
