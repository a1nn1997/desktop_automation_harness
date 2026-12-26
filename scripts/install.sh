#!/usr/bin/env bash
# Build Harness and install it as a local Linux app for the current user.
#
#   scripts/install.sh              build release with the desktop UI (default) and install
#   scripts/install.sh --no-ui      build only the CLI + MCP gateway (no X11/Wayland/GL needed)
#   scripts/install.sh --terminal   force the launcher to open the interactive CLI in a terminal
#   scripts/install.sh --debug      use a debug build (faster compile)
#   scripts/install.sh --no-build   reuse the existing build artifact
set -euo pipefail

cd "$(dirname "$0")/.."

UI=1
TERMINAL=0
PROFILE="release"
BUILD=1

for arg in "$@"; do
  case "$arg" in
    --ui) UI=1 ;;
    --no-ui) UI=0 ;;
    --terminal) TERMINAL=1 ;;
    --debug) PROFILE="debug" ;;
    --no-build) BUILD=0 ;;
    -h|--help)
      sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

if [[ "$BUILD" == 1 ]]; then
  echo "==> Building harness ($PROFILE$([[ "$UI" == 1 ]] && echo ', desktop UI' || echo ', headless'))"
  if [[ "$PROFILE" == "release" ]]; then
    if [[ "$UI" == 1 ]]; then
      cargo build --release
    else
      cargo build --release --no-default-features
    fi
  else
    if [[ "$UI" == 1 ]]; then
      cargo build
    else
      cargo build --no-default-features
    fi
  fi
fi

BIN="target/$PROFILE/harness"
if [[ ! -x "$BIN" ]]; then
  echo "error: $BIN not found; run without --no-build" >&2
  exit 1
fi

INSTALL_ARGS=(install)
if [[ "$TERMINAL" == 1 ]]; then
  INSTALL_ARGS+=(--terminal)
fi

echo "==> Installing Harness into ~/.local (binaries, application launcher, icon)"
"$BIN" "${INSTALL_ARGS[@]}"

if [[ "$UI" == 1 && "$TERMINAL" == 0 ]]; then
  echo "The launcher opens the Ann Harness desktop window; run 'harness-ui' (or 'harness ui') to start it from a terminal."
else
  echo "The launcher opens the interactive Ann Harness CLI in your terminal."
fi
echo "Tip: make sure ~/.local/bin is on your PATH to run 'harness' or 'harness-ui' from a terminal."
