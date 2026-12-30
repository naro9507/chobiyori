# Agents.md

## プロジェクト概要

個人事業主向けの確定申告用会計ソフト（Tauri アプリ）

仕様は [docs/SPEC.md](./docs/SPEC.md)、開発の手順は [docs/DEVELOPMENT.md](./docs/DEVELOPMENT.md) を参照してください。

技術選定の基準は「軽くて速い」「メモリを使わない」「モダンで、作っていて楽しい」の 3 つです。製品の画面は、シンプルでわかりやすく目に優しいことを優先し、装飾や演出は入れません。

## 技術スタック

- **Node.js**: 22.12+（`.node-version` は 24 系）
- **パッケージマネージャー**: pnpm v10.0.0+
- **フレームワーク**: Tauri v2（バックエンドは Rust）+ React 19 (Vite, TypeScript)
- **UI**: Tailwind CSS v4 + shadcn/ui（React Admin と MUI は使わない）
- **ルーティング・データ取得・表**: TanStack Router / Query / Table / Virtual
- **状態管理**: Zustand
- **データベース**: SQLite + SQLCipher（`rusqlite`。Rust 側からだけアクセスする）
- **テスト**: Vitest（画面）、cargo test（Rust）
- **リント・整形**: Biome（画面）、Clippy・rustfmt（Rust）

## プロジェクト構造

```
chobiyori/
├── src/                        # 画面（React + Vite）
│   ├── app/                    # ルーティング、Provider、メニュー定義
│   ├── components/
│   │   ├── layout/             # サイドメニューと画面の枠
│   │   └── ui/                 # shadcn/ui の部品
│   ├── features/               # 機能ごとの Rust 呼び出しとフック
│   ├── i18n/                   # 日本語・英語の文言
│   ├── lib/                    # 共通の関数（Tauri 呼び出しなど）
│   ├── mock/                   # モックの環境（pnpm dev:mock）の偽の帳簿
│   ├── pages/                  # 画面
│   ├── stores/                 # 画面の状態（Zustand）
│   └── styles/                 # 配色とフォント
├── public/                     # そのまま配信するファイル
├── index.html・vite.config.ts  # 画面の入口とビルドの設定
├── src-tauri/                  # バックエンド（Rust + Tauri）
│   ├── src/commands/           # 画面から呼ぶコマンド
│   ├── src/export/             # 帳簿の CSV・PDF 出力
│   ├── src/import/             # 仕訳 CSV・Excel 帳簿・カードや口座の明細の取込
│   ├── src/receipt/            # レシートの読み取り（Gemini API）と API キーの保管
│   ├── crates/core/            # 会計の決まりごと（区分・検証・按分・標準科目・計算）とエラー。画面・DB・通信に依存しない
│   ├── crates/storage/         # スキーマ（migrations/）、マスタと仕訳の読み書き、暗号化、バックアップ。core だけに依存する
│   ├── capabilities/           # 画面に許可する操作
│   └── tauri.conf.json
└── docs/                       # 仕様と開発資料
```

## 方針

- DB アクセス・会計の計算・取込や出力は Rust 側に置く。画面は入力と表示だけを担う。
- 会計の計算は `crates/core`（`chobiyori-core`）に置き、`cargo test` で検証する。`core` は `tauri`・`rusqlite`・`reqwest` などに依存させない（`rusqlite` は SQLite との橋渡しの feature だけ）。
- 依存の向きは `commands → storage・import・export・receipt → core`。`core` は `storage` を、`storage` は `export`・`import`・`receipt` を呼べない（crate が分かれているのでコンパイルで止まる）。複数の層をまたぐテストは `src-tauri/src/tests/` に置き、`storage` のテスト用ヘルパーは `test-support` feature の `test_support` から使う。
- 文言は `i18n/messages/ja.json` と `en.json` に同じキーで置く。画面に文言を直接書かない。
- 色は `styles/globals.css` の CSS 変数で定義し、画面ではトークン名（`bg-card` など）を使う。
- 依存や GitHub Actions を足すときは、`docs/DEVELOPMENT.md` の「依存の安全」に従う（公開から 7 日待つ、Actions はコミットハッシュで指定する）。

## 開発の進め方

- 作業には [pstack](https://github.com/cursor/plugins/tree/main/pstack) を使う。入口は `poteto-mode`（Claude Code では `/pstack:poteto-mode`）。Claude Code での入れ方は [CLAUDE.md](./CLAUDE.md) と `scripts/setup-pstack.sh` を参照。

## PR のスクリーンショットと動画

PR には必ず、スクリーンショットと動作説明動画（変更が動いている様子を撮った短い動画）をつける。画面が変わらない PR でも、変更が効いていることがわかるもの（端末での実行の様子など）を撮る。

- 画面は `pnpm dev:mock`（偽の帳簿）で開いて撮る。実際の帳簿・個人情報・API キーを写さない。
- PR には `gh` の `--attach` で直接添付する（gh 2.99 以降）。例: `gh pr edit <番号> --attach ./画面.png --attach ./操作.mp4`。本文の「画面で見る変更」に `![説明](./画面.png)` と書いておくと、その場所に入る。ブラウザで本文に貼ってもよい。
- クラウドのセッションからは添付できない（ファイルの送信が止められている）。撮ったファイルと実行するコマンドを依頼者に渡し、PR の本文に「添付待ち」と書く。
- 画像や動画はリポジトリにコミットしない（履歴が増えるため）。
- 動画は 1 分以内、GIF は 5 MB 以内を目安にする。何を操作しているかを本文に 1〜2 文で添える。

## 注意事項

- 税法に関する正確性は税理士に確認
- 個人情報の取り扱いに注意
- インターネット接続を前提とする（レシートの読み取りに Gemini API を使う）
- 帳簿のデータは PC 内に保存し、外部に送らない
