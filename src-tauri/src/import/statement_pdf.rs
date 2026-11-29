//! 山口銀行のテキスト PDF を、既存のプリセットで読める UTF-8 の CSV に変換する。
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use chobiyori_core::statement::{parse_amount, parse_date};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

const HEADER: [&str; 6] = ["取引日", "摘要", "出金額", "入金額", "残高", "備考"];
const TEXT_MAX: u64 = 16 * 1024 * 1024;

fn unreadable() -> AppError {
    AppError::new(ErrorCode::StatementPdfUnreadable)
}

pub fn read(path: &Path) -> AppResult<Vec<u8>> {
    let mut command = Command::new("pdftotext");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .args(["-tsv", "-enc", "UTF-8"])
        .arg(path)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AppError::new(ErrorCode::PdfToolMissing),
            _ => unreadable(),
        })?;
    let mut text = String::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(TEXT_MAX + 1)
        .read_to_string(&mut text);
    if result.is_err() || text.len() as u64 > TEXT_MAX {
        let _ = child.kill();
        let _ = child.wait();
        return Err(unreadable());
    }
    if !child.wait().map_err(|_| unreadable())?.success() {
        return Err(unreadable());
    }
    parse(&text)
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

// PDF の座標で行を組み立てる。テキストの格納順は画面の読み順と一致しない。
struct Word<'a> {
    left: f64,
    right: f64,
    top: f64,
    height: f64,
    text: &'a str,
}

fn parse(tsv: &str) -> AppResult<Vec<u8>> {
    let mut pages: Vec<Vec<Word<'_>>> = Vec::new();
    for line in tsv.lines().skip(1) {
        let fields: Vec<_> = line.splitn(12, '\t').collect();
        if fields.len() != 12 {
            return Err(unreadable());
        }
        match fields[0] {
            "1" => pages.push(Vec::new()),
            "5" => {
                let coordinate = |i: usize| {
                    fields[i]
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or_else(unreadable)
                };
                let left = coordinate(6)?;
                pages.last_mut().ok_or_else(unreadable)?.push(Word {
                    left,
                    right: left + coordinate(8)?,
                    top: coordinate(7)?,
                    height: coordinate(9)?,
                    text: fields[11],
                });
            }
            _ => {}
        }
    }
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(HEADER).map_err(|_| unreadable())?;
    let mut count = 0usize;
    let has_bank_name = pages
        .iter()
        .flatten()
        .any(|word| word.text.contains("山口銀行"));
    for (page_number, page) in pages.iter_mut().enumerate() {
        let has = |s: &str| page.iter().any(|w| w.text.contains(s));
        if page_number == 0 && !has("摘要") && (page.is_empty() || has("照会期間")) {
            continue;
        }
        if !has_bank_name && !(has("お取引明細") && has("お取引残高")) {
            return Err(unreadable());
        }
        page.sort_by(|a, b| a.top.total_cmp(&b.top));
        let mut columns = Vec::new();
        let mut page_rows = 0;
        let mut rest = page.as_mut_slice();
        while let Some(first) = rest.first() {
            let len = rest.partition_point(|w| w.top <= first.top + first.height * 0.4);
            let (line, following) = rest.split_at_mut(len.max(1));
            rest = following;
            line.sort_by(|a, b| a.left.total_cmp(&b.left));
            let mut cells: Vec<(f64, f64, String)> = Vec::new();
            for w in line.iter() {
                if let Some(cell) = cells.last_mut().filter(|c| w.left - c.1 < w.height * 0.45) {
                    if w.left - cell.1 > w.height * 0.12 {
                        cell.2.push(' ');
                    }
                    cell.1 = cell.1.max(w.right);
                    cell.2.push_str(w.text);
                } else {
                    cells.push((w.left, w.right, w.text.into()));
                }
            }
            let roles: Option<Vec<_>> = cells.iter().map(|c| role(&c.2)).collect();
            if let Some(roles) = roles {
                if (0..5).all(|r| roles.contains(&r)) {
                    if roles
                        .iter()
                        .enumerate()
                        .any(|(i, r)| roles[..i].contains(r))
                    {
                        return Err(unreadable());
                    }
                    columns = cells
                        .iter()
                        .zip(roles)
                        .map(|(cell, r)| (cell.0, cell.1, r))
                        .collect();
                    continue;
                }
            }
            if columns.is_empty() {
                continue;
            }
            let compact: String = cells.iter().flat_map(|c| c.2.split_whitespace()).collect();
            if compact
                .split_once('/')
                .is_some_and(|(n, t)| n.parse::<u32>().is_ok() && t.parse::<u32>().is_ok())
            {
                continue;
            }
            let mut row: [String; 6] = Default::default();
            for (left, right, value) in cells {
                let middle = (left + right) / 2.0;
                let index = columns
                    .windows(2)
                    .position(|pair| middle < (pair[0].1 + pair[1].0) / 2.0)
                    .unwrap_or(columns.len() - 1);
                // 数値の列は見出しと水平方向に重なる場合だけ採用。右寄せの小さい金額を隣の列に入れない。
                let (start, end, mut r) = columns[index];
                if (2..=4).contains(&r) && (right <= start || left >= end) {
                    // 残高の右側から始まるメモ（見出しは中央寄せ）。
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
                    if r != 1 && r != 5 {
                        return Err(unreadable());
                    }
                    row[r].push(' ');
                }
                row[r].push_str(&value);
            }
            if parse_date(&row[0]).is_none()
                || parse_amount(&row[4]).is_none()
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
    csv.into_inner().map_err(|_| unreadable())
}

#[cfg(test)]
mod tests {
    use super::*;
    // 公式の見本と同じ列の見出しで作った架空のPDFを pdftotext -tsv で抽出。
    const FIXTURE: &str = include_str!("fixtures/yamaguchi.tsv");
    #[test]
    fn reads_cover_multiple_pages_and_right_aligned_amounts() {
        let bytes = parse(FIXTURE).unwrap();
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
    fn rejects_partial_statements_and_images() {
        assert!(parse("").is_err());
        assert!(parse(&FIXTURE.replace("1,000", "不明")).is_err());
        assert!(parse(&FIXTURE.replace("お預かり金額(円)", "不明")).is_err());
    }
}
