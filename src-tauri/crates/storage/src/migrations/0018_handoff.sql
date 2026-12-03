-- 引き継ぎ用の写しを作ったときの帳簿の内容。両方で変更したときの上書きを防ぐ。
CREATE TABLE handoff_history (
    id INTEGER PRIMARY KEY,
    revision BLOB NOT NULL UNIQUE CHECK (length(revision) = 32)
);
