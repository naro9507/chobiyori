//! 複数の層（db・export・import）をまたぐテスト。
//!
//! `db` は `export` や `import` に依存しないので、両方を使うテストはここに置く。

mod audit;
mod receipt_folder;
mod regression;
mod white_return;
