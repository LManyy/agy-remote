#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="${SCRIPT_DIR}"
SKIP_BUILD=false
OFFLINE_ARGS=()

for arg in "$@"; do
  case "${arg}" in
    --skip-build) SKIP_BUILD=true ;;
    --offline) OFFLINE_ARGS=(--offline) ;;
    --help|-h)
      echo "用法：./install.sh [--skip-build] [--offline]"
      exit 0
      ;;
    *) echo "[ERROR] 未知参数：${arg}" >&2; exit 1 ;;
  esac
done

if [[ "${SKIP_BUILD}" == false ]]; then
  cargo build --manifest-path "${PROJECT_ROOT}/backend/Cargo.toml" --release "${OFFLINE_ARGS[@]}"
  npm --prefix "${PROJECT_ROOT}/frontend" run build
fi

BINARY="${PROJECT_ROOT}/backend/target/release/remote-server"
QA_CLI="${PROJECT_ROOT}/scripts/qa"
STATIC_SOURCE="${PROJECT_ROOT}/frontend/dist"
DATA_DIR="${HOME}/.local/share/agy-remote"
STATIC_DEST="${DATA_DIR}/frontend/dist"

# 先验证全部产物，再更新已安装文件。
[[ -x "${BINARY}" ]] || { echo "[ERROR] 缺少后端 release 产物：${BINARY}" >&2; exit 1; }
[[ -f "${QA_CLI}" ]] || { echo "[ERROR] 缺少 QA CLI 脚本：${QA_CLI}" >&2; exit 1; }
[[ -f "${STATIC_SOURCE}/index.html" ]] || { echo "[ERROR] 缺少前端构建产物：${STATIC_SOURCE}" >&2; exit 1; }
[[ -f "${PROJECT_ROOT}/systemd/agy-remote.service" ]] || { echo "[ERROR] 缺少 systemd 单元文件" >&2; exit 1; }

install -Dm755 "${BINARY}" "${HOME}/.local/bin/agy-remote"
install -Dm755 "${QA_CLI}" "${HOME}/.local/bin/qa"
if [[ -e "${STATIC_DEST}" || -L "${STATIC_DEST}" ]]; then
  rm -rf -- "${STATIC_DEST}"
fi
while IFS= read -r -d '' source; do
  relative="${source#"${STATIC_SOURCE}/"}"
  install -Dm644 "${source}" "${STATIC_DEST}/${relative}"
done < <(find "${STATIC_SOURCE}" -type f -print0)
install -Dm644 "${PROJECT_ROOT}/systemd/agy-remote.service" "${HOME}/.config/systemd/user/agy-remote.service"

if [[ ! -e "${DATA_DIR}/config.json" ]]; then
  # noclobber 防止并发安装覆盖已经创建的用户配置。
  (
    set -o noclobber
    cat > "${DATA_DIR}/config.json" <<'CONFIG'
{
  "host": "0.0.0.0",
  "port": 18765,
  "allowed_ips": ["127.0.0.1/32", "192.168.0.0/16", "10.0.0.0/8", "172.16.0.0/12"],
  "tts_url": "http://192.168.240.2:35555",
  "tts_engine": "com.google.android.tts",
  "translate_url": "http://127.0.0.1:8787"
}
CONFIG
  )
fi

cat <<'INFO'
[INFO] 安装完成（未自动启动服务）。
[INFO] 如需加载并启动用户级服务，请手动执行：
  systemctl --user daemon-reload
  systemctl --user enable --now agy-remote.service
[INFO] 如需重启已运行服务：
  systemctl --user restart agy-remote.service
INFO
