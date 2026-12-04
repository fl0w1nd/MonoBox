#!/bin/bash
# Prints the GitHub release body of a version: its CHANGELOG.md section, then the first-install
# notes for an unsigned app. The update manifest carries the section alone.
#
#   scripts/release/release-notes.sh <X.Y.Z[-pre] | vX.Y.Z[-pre]> [changelog]
set -euo pipefail

[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: $0 VERSION [CHANGELOG]" >&2; exit 2; }
section="$("$(dirname "$0")/extract-changelog.sh" "$@")"
cat <<MD
$section

---

### 首次安装

安装包未经代码签名。

- macOS：将 \`gpui-box.app\` 拖入「应用程序」后，在终端执行 \`xattr -dr com.apple.quarantine /Applications/gpui-box.app\`，再打开。
- Windows：SmartScreen 拦截时，点击「更多信息」，再点击「仍要运行」。
- 校验：下载 \`SHA256SUMS\` 与安装包到同一目录，执行 \`shasum -a 256 -c SHA256SUMS --ignore-missing\`（Windows：\`Get-FileHash <文件>\`，与 \`SHA256SUMS\` 中的值比较）。
MD
