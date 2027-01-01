# CLAUDE.md

プロジェクトの概要・技術スタック・方針は [AGENTS.md](./AGENTS.md) にあります。作業の前に読んでください。

@AGENTS.md

## pstack を使う

このリポジトリの作業では [pstack](https://github.com/cursor/plugins/tree/main/pstack) を使います。入口は `poteto-mode` です。

1. スキルの一覧に `pstack:poteto-mode` があれば、それを使う。
2. なければ（クラウドのセッションは、リポジトリの `.claude/settings.json` のプラグインを読み込まない）、リポジトリの直下で `scripts/setup-pstack.sh` を実行する。最後の行に pstack の置き場所が出る。
3. `<置き場所>/docs/harness/claude-code.md`（Cursor の名前を Claude Code に読み替える表）と `<置き場所>/skills/poteto-mode/SKILL.md` を読み、その手順に従う。ほかの pstack のスキルも、同じく `<置き場所>/skills/<名前>/SKILL.md` を読んで使う。

版は `scripts/setup-pstack.sh` と `.claude/settings.json` でコミットハッシュに固定しています。

## PR

PR には必ずスクリーンショットと動作説明動画をつけます。手順は AGENTS.md の「PR のスクリーンショットと動画」を参照してください。
