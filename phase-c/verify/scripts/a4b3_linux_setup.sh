#!/usr/bin/env bash
# A4b-3 privileged Linux scenarios: setup, run and cleanup in one script. Run as root.
#
#   sudo verify/scripts/a4b3_linux_setup.sh [mode ...]
#
# Creates a 4 MiB tmpfs (the staging disk) and, per detach mode, a fresh 64 MiB ext4 image on a
# loop device (the source volume). Runs the ignored tests of crates/elora-core/tests/privileged.rs:
#   - the real-ENOSPC test once;
#   - the detach test once per mode (default: umount-lazy umount-force truncate).
# Prints every A4B3-RESULT line, keeps the full log, cleans everything up, and exits non-zero if
# any test failed. A mode whose detach command fails is a failure ("nothing was proven"), never a skip.
#
# Modes:
#   umount-lazy   umount -l: new path lookups see the empty mount-point directory
#   umount-force  umount -f: a plain unmount that may refuse if the device is busy
#   truncate      truncate the backing image to 0 bytes: the loop device answers with zeros / errors
# Every detach mode runs twice: with the guard an application would give (mount) and with no guard
# (unchecked), which records what the scanner alone does.
# Environment: ELORA_A4B3_BASE (default /tmp/elora-a4b3), ELORA_A4B3_TRIGGER_READ (default 100),
#   CARGO (default cargo), ELORA_A4B3_LOG (default verify/a4b3_linux_run.txt).
set -uo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "Run as root: sudo $0" >&2
  exit 2
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BASE="${ELORA_A4B3_BASE:-/tmp/elora-a4b3}"
CARGO="${CARGO:-cargo}"
LOG="${ELORA_A4B3_LOG:-$ROOT/verify/a4b3_linux_run.txt}"
STAGING_MOUNT="$BASE/staging"
DEVICE_MOUNT="$BASE/device"
IMAGE="$BASE/device.img"
MODES=("$@")
[[ ${#MODES[@]} -eq 0 ]] && MODES=(umount-lazy umount-force truncate)

LOOP=""
cleanup_device() {
  mountpoint -q "$DEVICE_MOUNT" && umount -l "$DEVICE_MOUNT"
  [[ -n "$LOOP" ]] && losetup -d "$LOOP" 2>/dev/null
  LOOP=""
  rm -f "$IMAGE"
}
cleanup_all() {
  set +e
  cleanup_device
  mountpoint -q "$STAGING_MOUNT" && umount -l "$STAGING_MOUNT"
  rmdir "$STAGING_MOUNT" "$DEVICE_MOUNT" "$BASE" 2>/dev/null
}
trap cleanup_all EXIT

mkdir -p "$STAGING_MOUNT" "$DEVICE_MOUNT"
: > "$LOG"
FAILED=0

run_test() { # name, filter, env assignments...
  local name="$1" filter="$2"; shift 2
  echo "=== $name ===" | tee -a "$LOG"
  ( cd "$ROOT" && env ELORA_A4B3_PRIVILEGED=1 "$@" \
      "$CARGO" test -p elora-core --locked --test privileged -- --ignored --nocapture --test-threads=1 "$filter" ) 2>&1 | tee -a "$LOG"
  local status=${PIPESTATUS[0]}
  if [[ $status -ne 0 ]]; then FAILED=1; echo "RESULT $name: FAILED (exit $status)" | tee -a "$LOG"
  else echo "RESULT $name: passed" | tee -a "$LOG"; fi
}

# ---- 1. real ENOSPC on the staging disk ----
mount -t tmpfs -o size=4m,mode=700 tmpfs "$STAGING_MOUNT" || { echo "cannot mount tmpfs" >&2; exit 2; }
{ echo "staging tmpfs:"; df -h "$STAGING_MOUNT"; } | tee -a "$LOG"
run_test "enospc" a_really_full_staging_filesystem \
  ELORA_A4B3_STAGING_DIR="$STAGING_MOUNT"
umount "$STAGING_MOUNT"

# ---- 2. detach, one fresh device per mode and guard ----
new_device() {
  truncate -s 64M "$IMAGE"
  LOOP="$(losetup --find --show "$IMAGE")" || return 1
  mkfs.ext4 -q -F "$LOOP" && mount "$LOOP" "$DEVICE_MOUNT"
}

for mode in "${MODES[@]}"; do
  for guard in mount unchecked; do
    if ! new_device; then
      echo "RESULT detach-$mode-$guard: FAILED (no loop device or ext4 mount)" | tee -a "$LOG"
      FAILED=1; cleanup_device; continue
    fi
    DROP='echo 3 > /proc/sys/vm/drop_caches 2>/dev/null; true'
    REATTACH=""
    case "$mode" in
      umount-lazy)  DETACH="umount -l '$DEVICE_MOUNT' && { $DROP; }"; REATTACH="mount '$LOOP' '$DEVICE_MOUNT'" ;;
      umount-force) DETACH="umount -f '$DEVICE_MOUNT' && { $DROP; }"; REATTACH="mount '$LOOP' '$DEVICE_MOUNT'" ;;
      truncate)     DETACH="truncate -s 0 '$IMAGE' && { $DROP; }" ;;
      *) echo "unknown mode $mode" >&2; FAILED=1; cleanup_device; continue 2 ;;
    esac
    { echo "kernel: $(uname -sr)"; echo "device: $LOOP mounted at $DEVICE_MOUNT"; df -hT "$DEVICE_MOUNT"; } | tee -a "$LOG"
    run_test "detach-$mode-$guard" detaching_the_source_device \
      ELORA_A4B3_SOURCE_MOUNT="$DEVICE_MOUNT" ELORA_A4B3_DETACH_CMD="$DETACH" \
      ${REATTACH:+ELORA_A4B3_REATTACH_CMD="$REATTACH"} ELORA_A4B3_MODE="$mode" \
      ELORA_A4B3_GUARD="$guard" ELORA_A4B3_TRIGGER_READ="${ELORA_A4B3_TRIGGER_READ:-100}"
    cleanup_device
  done
done

echo | tee -a "$LOG"
echo "---- A4B3-RESULT lines ----" | tee -a "$LOG"
grep -h "A4B3-RESULT\|^RESULT " "$LOG" | awk '!seen[$0]++'

# ---- cleanup, then proof of it ----
cleanup_all
LEFT=()
mountpoint -q "$STAGING_MOUNT" 2>/dev/null && LEFT+=("tmpfs still mounted at $STAGING_MOUNT")
mountpoint -q "$DEVICE_MOUNT" 2>/dev/null && LEFT+=("device still mounted at $DEVICE_MOUNT")
losetup -j "$IMAGE" 2>/dev/null | grep -q . && LEFT+=("loop device still attached to $IMAGE")
[[ -e "$IMAGE" ]] && LEFT+=("image file $IMAGE still exists")
[[ -e "$BASE" ]] && LEFT+=("directory $BASE still exists")
if [[ ${#LEFT[@]} -eq 0 ]]; then
  echo "CLEANUP verified: no mounts, loop devices, image or directory left under $BASE" | tee -a "$LOG"
else
  FAILED=1
  printf 'CLEANUP FAILED: %s\n' "${LEFT[@]}" | tee -a "$LOG"
fi
echo "log: $LOG"
exit "$FAILED"
