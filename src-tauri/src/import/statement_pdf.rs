//! 山口銀行のテキスト PDF を、既存のプリセットで読める UTF-8 の CSV に変換する。
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_core::statement::{parse_amount, parse_date};
use pdf_oxide::{extractors::SpanMergingConfig, PdfDocument};
use std::path::Path;

const HEADER: [&str; 6] = ["取引日", "摘要", "出金額", "入金額", "残高", "備考"];
const TEXT_MAX: usize = 16 * 1024 * 1024;

fn unreadable() -> AppError {
    AppError::new(ErrorCode::StatementPdfUnreadable)
}

pub struct PdfStatement {
    pub bytes: Vec<u8>,
    pub has_more: bool,
}

pub fn read(path: &Path) -> AppResult<PdfStatement> {
    let document = PdfDocument::open(path).map_err(|_| unreadable())?;
    parse(&document)
}

fn role(label: &str) -> Option<usize> {
    let compact: String = label.chars().filter(|c| !c.is_whitespace()).collect();
    let label = compact.trim_end_matches("(円)").trim_end_matches("（円）");
    match label {
        "取引日" | "お取引日" | "日付" | "年月日" | "取引年月日" | "お取引年月日" => {
            Some(0)
        }
        "摘要" | "お取引内容" | "お取扱内容" | "取引内容" | "内容" => Some(1),
        "出金額" | "出金金額" | "お引出し" | "お引出し額" | "お支払金額" | "お支払い金額" => {
            Some(2)
        }
        "入金額" | "入金金額" | "お預入れ" | "お預り金額" | "お預かり金額" | "お預入れ額" => {
            Some(3)
        }
        "残高" | "お取引残高" | "差引残高" | "お取引後残高" | "取引後残高" => {
            Some(4)
        }
        "備考" | "メモ" => Some(5),
        _ => None,
    }
}

type Column = (f32, f32, usize);

fn header_columns(cells: &[(f32, f32, &str)], height: f32) -> AppResult<Option<Vec<Column>>> {
    let mut labels: Vec<(f32, f32, String)> = Vec::new();
    // 一文字ずつ描く見出しだけを連結する。既に読める見出しは独立した列に保つ。
    for &(left, right, text) in cells {
        if let Some(last) = labels
            .last_mut()
            .filter(|c| role(&c.2).is_none() && left - c.1 < height * 0.45)
        {
            last.1 = last.1.max(right);
            last.2.push_str(text);
        } else {
            labels.push((left, right, text.to_owned()));
        }
    }
    let Some(roles) = labels
        .iter()
        .map(|c| role(&c.2))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    if !(0..5).all(|r| roles.contains(&r)) {
        return Ok(None);
    }
    if roles
        .iter()
        .enumerate()
        .any(|(i, r)| roles[..i].contains(r))
    {
        return Err(unreadable());
    }
    Ok(Some(
        labels
            .into_iter()
            .zip(roles)
            .map(|(c, r)| (c.0, c.1, r))
            .collect(),
    ))
}

// PDF の座標で行を組み立てる。テキストの格納順は画面の読み順と一致しない。
fn parse(document: &PdfDocument) -> AppResult<PdfStatement> {
    let page_count = document.page_count().map_err(|_| unreadable())?;
    if document.is_encrypted() || page_count > 4096 {
        return Err(unreadable());
    }
    let mut remaining = TEXT_MAX;
    let mut has_bank_name = false;
    let mut internet_banking = false;
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(HEADER).map_err(|_| unreadable())?;
    let mut count = 0usize;
    let mut has_more = false;
    // 表の隣り合うセルは別々の位置指定で描かれる。本文向けの単語結合で列をまたがないようにする。
    let layout = SpanMergingConfig {
        merge_tm_tj_runs: false,
        // セル境界での重なりを字詰めとして結合しない。
        severe_overlap_threshold_pt: f32::MAX,
        ..Default::default()
    };
    for page_number in 0..page_count {
        let mut page = document
            .extract_spans_with_config(page_number, layout.clone())
            .map_err(|_| unreadable())?;
        for span in &page {
            remaining = remaining
                .checked_sub(span.text.len() + std::mem::size_of_val(span))
                .ok_or_else(unreadable)?;
        }
        let page_text: String = page
            .iter()
            .flat_map(|span| span.text.split_whitespace())
            .collect();
        let has = |s: &str| page_text.contains(s);
        internet_banking |= has("やまぎんインターネットバンキング");
        has_bank_name |= has("山口銀行");
        if page_number == 0 && !has("摘要") && (page.is_empty() || has("照会期間")) {
            continue;
        }
        if !(has_bank_name || internet_banking || has("お取引明細") && has("お取引残高"))
        {
            return Err(unreadable());
        }
        page.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
        let mut columns = Vec::new();
        let mut page_rows = 0;
        let mut rest = page.as_mut_slice();
        while let Some(first) = rest.first() {
            let height = first.bbox.height;
            let len = rest.partition_point(|w| w.bbox.y >= first.bbox.y - height * 0.4);
            let (line, following) = rest.split_at_mut(len.max(1));
            rest = following;
            line.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
            let cells: Vec<_> = line
                .iter()
                .filter(|w| !w.text.trim().is_empty())
                .map(|w| (w.bbox.x, w.bbox.right(), w.text.as_str()))
                .collect();
            if columns.is_empty() || cells.iter().any(|c| role(c.2) == Some(0)) {
                if let Some(header) = header_columns(&cells, height)? {
                    columns = header;
                    continue;
                }
                if columns.is_empty() {
                    continue;
                }
            }
            let compact: String = cells.iter().flat_map(|c| c.2.split_whitespace()).collect();
            if internet_banking && compact == "明細の続きがあります。" {
                has_more = true;
                break;
            }
            if internet_banking && compact == "閉じる" {
                break;
            }
            if internet_banking
                && (compact.starts_with("https://") || compact.starts_with("http://"))
            {
                // ブラウザ印刷のページ末尾に付くURLとページ番号。
                continue;
            }
            if compact
                .split_once('/')
                .is_some_and(|(n, t)| n.parse::<u32>().is_ok() && t.parse::<u32>().is_ok())
            {
                continue;
            }
            let mut row: [String; 6] = Default::default();
            let mut ends = [0.0; 6];
            let mut starts = [f32::INFINITY; 6];
            for (left, right, value) in cells {
                let middle = (left + right) / 2.0;
                let index = columns
                    .windows(2)
                    .position(|pair| middle < (pair[0].1 + pair[1].0) / 2.0)
                    .unwrap_or(columns.len() - 1);
                let (start, end, mut r) = columns[index];
                if !internet_banking && (2..=4).contains(&r) && (right <= start || left >= end) {
                    // ポータルの通帳明細では金額が見出しに重なる。残高の右側はメモ欄。
                    if r == 4
                        && left >= end
                        && columns.get(index + 1).is_some_and(|c| c.2 == 5)
                        && !row[4].is_empty()
                    {
                        r = 5;
                    } else {
                        return Err(unreadable());
                    }
                }
                if !row[r].is_empty() {
                    if r == 1 || r == 5 {
                        row[r].push(' ');
                    } else if internet_banking
                        && r == 0
                        && left - ends[r] > height * 0.45
                        && parse_date(&row[0]).is_some()
                    {
                        // 年月日の右には取扱区分などの付記がある。日付とは空白で分ける。
                        row[r].push(' ');
                    } else if (left - ends[r]).abs() > height * 0.45 {
                        return Err(unreadable());
                    }
                }
                row[r].push_str(value);
                starts[r] = starts[r].min(left);
                ends[r] = right;
            }
            if internet_banking {
                // 金額は右寄せで、桁数によっては見出しと重ならない。列の境界で検証する。
                for (i, &(start, end, r)) in columns.iter().enumerate() {
                    if !(2..=4).contains(&r) || row[r].is_empty() {
                        continue;
                    }
                    let crosses_left = starts[r] < (columns[i - 1].1 + start) / 2.0;
                    let crosses_right = columns
                        .get(i + 1)
                        .is_some_and(|next| ends[r] > (end + next.0) / 2.0);
                    if crosses_left || crosses_right {
                        return Err(unreadable());
                    }
                }
            }
            let date = parse_date(&row[0]).ok_or_else(unreadable)?;
            if parse_amount(&row[4]).is_none()
                || !row[2..4]
                    .iter()
                    .all(|s| s.is_empty() || parse_amount(s).is_some_and(|n| n >= 0))
                || row[2..4]
                    .iter()
                    .filter(|s| parse_amount(s).is_some_and(|n| n > 0))
                    .count()
                    != 1
            {
                return Err(unreadable());
            }
            if internet_banking {
                row[0] = date;
            }
            csv.write_record(row).map_err(|_| unreadable())?;
            page_rows += 1;
            count += 1;
            if count >= 100_000 {
                return Err(AppError::new(ErrorCode::TooManyStatementRows));
            }
        }
        if page_rows == 0 {
            return Err(unreadable());
        }
    }
    if count == 0 {
        return Err(unreadable());
    }
    Ok(PdfStatement {
        bytes: csv.into_inner().map_err(|_| unreadable())?,
        has_more,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // 公式見本と同じ見出しで作った架空の通帳表紙と明細2ページ。
    const FIXTURE: &[u8] = include_bytes!("fixtures/yamaguchi.pdf");
    #[test]
    fn reads_cover_multiple_pages_and_right_aligned_amounts() {
        let doc = PdfDocument::from_bytes(FIXTURE.to_vec()).unwrap();
        let bytes = parse(&doc).unwrap().bytes;
        let mut reader = csv::Reader::from_reader(bytes.as_slice());
        let rows: Vec<_> = reader.records().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 4);
        assert_eq!((&rows[0][2], &rows[0][3]), ("1,000", ""));
        assert_eq!(
            (&rows[1][2], &rows[1][3], &rows[1][5]),
            ("", "2,000", "入金")
        );
    }

    #[test]
    fn reads_internet_banking_printout_and_flags_the_next_page() {
        let doc = PdfDocument::from_bytes(include_bytes!("fixtures/internet-banking.pdf").to_vec())
            .unwrap();
        let pdf = parse(&doc).unwrap();
        assert!(pdf.has_more);
        let mut reader = csv::Reader::from_reader(pdf.bytes.as_slice());
        let rows: Vec<_> = reader.records().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (
                &rows[0][0],
                &rows[0][1],
                &rows[0][2],
                &rows[0][3],
                &rows[0][4]
            ),
            ("2026-10-03", "テスト振替", "", "10,000", "25,000")
        );
        assert_eq!(
            (
                &rows[1][0],
                &rows[1][1],
                &rows[1][2],
                &rows[1][3],
                &rows[1][4]
            ),
            ("2026-10-01", "テスト支払", "1,234", "", "15,000")
        );
    }

    #[test]
    fn rejects_a_statement_with_an_unreadable_amount_on_the_last_page() {
        // テストPDF内の最終入金額の先頭を同じバイト数の文字に変え、PDFの位置情報を保つ。
        let mut data = FIXTURE.to_vec();
        let amount = br"\0002\000,\0000\0000\0000";
        let offset = data
            .windows(amount.len())
            .rposition(|w| w == amount)
            .unwrap();
        data[offset + 4] = b'X';
        let doc = PdfDocument::from_bytes(data).unwrap();
        assert!(parse(&doc).is_err());
    }

    #[test]
    fn rejects_pdf_without_a_statement() {
        let doc =
            PdfDocument::from_bytes(include_bytes!("fixtures/no-statement.pdf").to_vec()).unwrap();
        assert!(parse(&doc).is_err());
    }
}
