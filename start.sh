#!/usr/bin/env bash
# 本地启动 Symedia：监听 0.0.0.0，局域网可直接访问
# 用法: ./start.sh   (端口用 PORT 环境变量覆盖，默认 18095)
set -euo pipefail

cd "$(dirname "$0")"
export SYMEDIA_HOME="$PWD"
export PORT="${PORT:-18095}"

if [ ! -x target/release/symedia ]; then
  echo "未找到二进制，先构建：cargo build --release"
  exit 1
fi

echo "Symedia 启动中 → http://$(hostname -I 2>/dev/null | awk '{print $1}' | cut -d' ' -f1):${PORT}/  (账号 admin/admin)"
exec ./target/release/symedia --serve
