#!/usr/bin/env bash
# End-to-end smoke test: runs tdpd unprivileged against tests/fake-ryzenadj in
# a temp dir, drives it with tdpctl and checks the logged ryzenadj calls.
#
# Usage: cargo build && tests/smoke.sh   (BIN_DIR defaults to target/debug)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
bin=${BIN_DIR:-$root/target/debug}
work=$(mktemp -d)
pid=
cleanup() {
  if [[ -n $pid ]]; then
    kill "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

export FAKE_RYZENADJ_LOG=$work/ryzenadj.log
export FAKE_RYZENADJ_INFO_LOG=$work/ryzenadj-info.log
touch "$FAKE_RYZENADJ_LOG" "$FAKE_RYZENADJ_INFO_LOG"
sock=$work/tdpd.sock
mkdir -p "$work/power/AC" "$work/root/proc"
echo Mains >"$work/power/AC/type"
echo 1 >"$work/power/AC/online"
echo "quiet iomem=relaxed" >"$work/root/proc/cmdline"
# CI machines are not mobile Ryzens, so force the U-class envelope.
sed 's/^force = false/force = true/' "$root/packaging/config.toml" >"$work/config.toml"

BALANCED="--stapm-limit=15000 --fast-limit=20000 --slow-limit=15000 --tctl-temp=90"
SILENT="--stapm-limit=8000 --fast-limit=10000 --slow-limit=8000 --tctl-temp=80"
TURBO="--stapm-limit=25000 --fast-limit=30000 --slow-limit=25000 --tctl-temp=90"

fail() {
  echo "FAIL: $*" >&2
  echo "--- ryzenadj log ---" >&2
  cat "$FAKE_RYZENADJ_LOG" >&2
  exit 1
}
ctl() { "$bin/tdpctl" --socket "$sock" "$@"; }
last_call() { tail -n1 "$FAKE_RYZENADJ_LOG"; }
# Waits up to 6 s for the last call to match (the daemon ticks every 2 s).
wait_last() {
  for _ in $(seq 60); do
    [[ $(last_call) == "$1" ]] && return 0
    sleep 0.1
  done
  fail "timed out waiting for '$1'"
}
start_daemon() {
  "$bin/tdpd" --foreground --config "$work/config.toml" --socket "$sock" \
    --state-dir "$work/state" --ryzenadj "$root/tests/fake-ryzenadj" \
    --power-supply-dir "$work/power" --sys-root "$work/root" 2>>"$work/tdpd.log" &
  pid=$!
  for _ in $(seq 50); do
    [[ -S $sock ]] && return 0
    sleep 0.1
  done
  cat "$work/tdpd.log" >&2
  fail "tdpd did not start"
}
stop_daemon() {
  kill "$pid"
  wait "$pid" 2>/dev/null || true
  pid=
}

echo "== config check and detect work without the daemon"
ctl check-config "$work/config.toml" >/dev/null || fail "check-config"
sed 's/^stapm_w = 25/stapm_w = 40/' "$work/config.toml" >"$work/bad.toml"
out=$(ctl check-config "$work/bad.toml" 2>&1) && fail "bad config accepted"
grep -q "profile 'turbo': stapm_w" <<<"$out" || fail "error does not name profile/field: $out"
ctl detect --config "$work/config.toml" >/dev/null || fail "detect"
out=$(ctl status 2>&1) && fail "status without daemon succeeded"
grep -q "daemon not running" <<<"$out" || fail "unclear error: $out"

echo "== a bad config exits with the code tdpd.service does not restart on"
code=0
"$bin/tdpd" --config "$work/bad.toml" --socket "$sock" --state-dir "$work/state" \
  --sys-root "$work/root" 2>/dev/null || code=$?
grep -qx "RestartPreventExitStatus=$code" "$root/packaging/tdpd.service" || fail "bad config exit code: $code"

echo "== startup applies the AC profile"
start_daemon
wait_last "$BALANCED"

echo "== idle daemon runs zero periodic --info calls"
# The first apply reads the chip family once, just after the limits call.
for _ in $(seq 50); do
  (($(wc -l <"$FAKE_RYZENADJ_INFO_LOG") >= 1)) && break
  sleep 0.1
done
info_after_start=$(wc -l <"$FAKE_RYZENADJ_INFO_LOG")
((info_after_start == 1)) || fail "expected one --info call (chip family) on startup, got $info_after_start"
sleep 6
info_after_idle=$(wc -l <"$FAKE_RYZENADJ_INFO_LOG")
((info_after_idle == info_after_start)) || fail "idle daemon spawned ryzenadj --info ($info_after_start -> $info_after_idle)"

echo "== set pins a profile"
ctl set turbo >/dev/null
wait_last "$TURBO"
grep -q '"mode": "manual"' <<<"$(ctl --json status)" || fail "mode not manual"
grep -q "STAPM LIMIT" <<<"$(ctl status)" || fail "status lacks live values"
grep -q '^\* turbo' <<<"$(ctl list)" || fail "list does not mark turbo"

echo "== unknown profiles are rejected"
calls=$(wc -l <"$FAKE_RYZENADJ_LOG")
ctl set ludicrous 2>/dev/null && fail "unknown profile accepted"
[[ $(wc -l <"$FAKE_RYZENADJ_LOG") == "$calls" ]] || fail "unknown profile applied"

echo "== manual mode survives a restart"
calls=$(wc -l <"$FAKE_RYZENADJ_LOG")
stop_daemon
start_daemon
for _ in $(seq 50); do
  (($(wc -l <"$FAKE_RYZENADJ_LOG") > calls)) && break
  sleep 0.1
done
(($(wc -l <"$FAKE_RYZENADJ_LOG") > calls)) || fail "no apply after restart"
wait_last "$TURBO"

echo "== auto follows AC unplug and replug"
ctl auto >/dev/null
wait_last "$BALANCED"
echo 0 >"$work/power/AC/online"
wait_last "$SILENT"
echo 1 >"$work/power/AC/online"
wait_last "$BALANCED"

echo "== invalid reload keeps the old config"
cp "$work/config.toml" "$work/good.toml"
cp "$work/bad.toml" "$work/config.toml"
ctl reload 2>/dev/null && fail "bad reload accepted"
cp "$work/good.toml" "$work/config.toml"
calls=$(wc -l <"$FAKE_RYZENADJ_LOG")
ctl reload >/dev/null
ctl reapply >/dev/null
for _ in $(seq 50); do
  (($(wc -l <"$FAKE_RYZENADJ_LOG") > calls)) && break
  sleep 0.1
done
(($(wc -l <"$FAKE_RYZENADJ_LOG") > calls)) || fail "reload/reapply did not apply"
wait_last "$BALANCED"

echo "== a failed apply makes tdpctl exit non-zero"
# A set within 2 s of the last apply is deferred and reports success. Wait
# until no apply is pending, then past the 2 s gap, so the set runs at once.
for _ in $(seq 50); do
  grep -q '"apply_pending": false' <<<"$(ctl --json status)" && break
  sleep 0.1
done
sleep 2.1
touch "$FAKE_RYZENADJ_LOG.fail"
out=$(ctl set turbo 2>&1) && fail "failed apply reported success"
grep -q "applying the profile failed" <<<"$out" || fail "unclear error: $out"
rm "$FAKE_RYZENADJ_LOG.fail"

echo "== no SoC flags were ever sent"
grep -q vrmsoc "$FAKE_RYZENADJ_LOG" && fail "SoC flags sent"

echo "== apply-config refuses to run without root"
if [[ $EUID -ne 0 ]]; then
  set +e
  out=$(ctl apply-config </dev/null 2>&1)
  code=$?
  set -e
  [[ $code -eq 4 && $out == *"must run as root"* ]] || fail "apply-config as non-root: $code $out"
fi

echo "== installer skips starting tdpd on unsupported CPUs"
(
  # shellcheck source=install.sh
  source "$root/install.sh"
  log=$work/install-calls.log
  sudo() { echo "$*" >>"$log"; }
  tdpctl() {
    if [[ $1 == check-config ]]; then
      return 1
    fi
    return 0
  }
  out=$(start_service_if_supported 2>&1)
  grep -q 'force = true' <<<"$out" || fail "missing force = true warning: $out"
  [[ ! -s $log ]] || fail "systemctl was called on unsupported CPU: $(cat "$log")"
  tdpctl() { return 0; }
  start_service_if_supported >/dev/null 2>&1
  grep -qx 'systemctl enable tdpd.service' "$log" || fail "systemctl enable not called"
  grep -qx 'systemctl restart tdpd.service' "$log" || fail "systemctl restart not called"
  grep -qx 'tdpctl repair' "$log" || fail "tdpctl repair not called"
)

echo "PASS ($(wc -l <"$FAKE_RYZENADJ_LOG") ryzenadj calls)"
