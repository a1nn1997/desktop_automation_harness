#!/usr/bin/env bash
# Back up, install and roll back the Harness binaries of the current user.
#
#   scripts/release.sh check               compare installed and candidate (changes nothing)
#   scripts/release.sh install             verify, back up, install, smoke test
#   scripts/release.sh rollback [BACKUP]   restore the latest (or the given) backup
#
# DEST overrides ~/.local/bin, BACKUPS overrides ~/.local/share/harness-backups.
# Sessions and settings are never touched.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
DEST=${DEST:-$HOME/.local/bin}
BACKUPS=${BACKUPS:-$HOME/.local/share/harness-backups}
SUMS=$ROOT/docs/evidence/sha256.txt
BINS=(harness harness-ui)

sum() { sha256sum "$1" | cut -d' ' -f1; }
# Copy next to the target and rename, so a running program keeps its old file.
put() { install -m 755 "$1" "$2.new" && mv -f "$2.new" "$2"; }

verify() {
  local want b
  for b in "${BINS[@]}"; do
    want=$(awk -v f="target/release/$b" '$2 == f {print $1}' "$SUMS")
    [ -n "$want" ] && [ "$(sum "$ROOT/target/release/$b")" = "$want" ] ||
      { echo "error: target/release/$b does not match the tested hash in $SUMS" >&2; exit 1; }
  done
}

restore() {
  local b
  [ ! -s "$1/SHA256SUMS" ] || (cd "$1" && sha256sum --quiet -c SHA256SUMS)
  for b in "${BINS[@]}"; do
    if [ -f "$1/$b" ]; then put "$1/$b" "$DEST/$b"; else rm -f "$DEST/$b"; fi
  done
}

case ${1:-check} in
check)
  verify
  echo "candidate matches the tested hashes"
  for b in "${BINS[@]}"; do
    if [ ! -f "$DEST/$b" ]; then echo "$b: not installed"
    elif [ "$(sum "$DEST/$b")" = "$(sum "$ROOT/target/release/$b")" ]; then echo "$b: already up to date"
    else echo "$b: would be replaced"; fi
  done ;;
install)
  verify
  dir=$BACKUPS/$(date +%Y%m%d-%H%M%S); mkdir -p "$DEST" "$dir"
  : >"$dir/SHA256SUMS"
  for b in "${BINS[@]}"; do
    [ ! -f "$DEST/$b" ] || { cp -p "$DEST/$b" "$dir/$b"; (cd "$dir" && sha256sum "$b" >>SHA256SUMS); }
  done
  echo "backup: $dir"
  for b in "${BINS[@]}"; do put "$ROOT/target/release/$b" "$DEST/$b"; done
  if ! "$DEST/harness" --version || ! "$DEST/harness-ui" --help >/dev/null; then
    echo "error: smoke test failed, restoring the backup" >&2; restore "$dir"; exit 1
  fi
  echo "installed in $DEST; undo with: $0 rollback" ;;
rollback)
  dir=${2:-$(ls -d "$BACKUPS"/*/ 2>/dev/null | tail -1)}
  [ -n "$dir" ] && [ -f "$dir/SHA256SUMS" ] || { echo "error: no backup found in $BACKUPS" >&2; exit 1; }
  restore "${dir%/}"; echo "restored ${dir%/}" ;;
*) sed -n '2,9p' "$0"; exit 2 ;;
esac
