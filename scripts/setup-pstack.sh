#!/usr/bin/env bash
# pstack（https://github.com/cursor/plugins/tree/main/pstack）を Claude Code に入れる。
# 何度実行してもよい。最後の行に、pstack の置き場所（skills/ と docs/ がある場所）を出す。
#
# 版はコミットハッシュで固定している（docs/DEVELOPMENT.md の「依存の安全」と同じ考え方）。
# 上げるときは、下の PSTACK_REF と .claude/settings.json の ref を同じハッシュに書き換える。
set -euo pipefail

PSTACK_REF="af458a9b16b38f5777f6961c27cd628910380dfa" # pstack 0.15.51

if ! command -v claude >/dev/null 2>&1; then
  echo "claude コマンドが見つかりません。Claude Code を入れてから実行してください。" >&2
  exit 1
fi

if ! claude plugin marketplace list 2>/dev/null | grep -q "cursor-plugins"; then
  claude plugin marketplace add "cursor/plugins#${PSTACK_REF}" >&2
fi

if ! claude plugin list 2>/dev/null | grep -q "pstack@cursor-plugins"; then
  claude plugin install pstack@cursor-plugins >&2
fi

config_dir="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
install_path="$(ls -d "${config_dir}"/plugins/cache/cursor-plugins/pstack/*/ 2>/dev/null | sort -V | tail -n 1)"
if [ -z "${install_path}" ] || [ ! -f "${install_path}skills/poteto-mode/SKILL.md" ]; then
  echo "pstack を入れましたが、置き場所が見つかりません: ${config_dir}/plugins/cache/cursor-plugins/pstack/" >&2
  exit 1
fi

echo "${install_path%/}"
