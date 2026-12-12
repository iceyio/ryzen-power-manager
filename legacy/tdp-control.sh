#!/usr/bin/env bash
# =============================================================================
# tdp-control.sh — TDP Manager for Ryzen 5 3500U / Vega 8
#
# LEGACY: kept for reference only. Replaced by tdpd/tdpctl. Known problems:
#   - applies CPU core current limits to the SoC rail
#   - "balanced" (12 W) is below the 3500U's 15 W stock TDP
#   - custom input has no range check and breaks on leading zeros (octal)
#   - limits are lost on resume, AC changes and firmware resets
#   - `--info` parsing is case-sensitive ("Socket Power" never matches)
#
# Requires: ryzenadj (AUR), sudo/root
# Usage:
#   ./tdp-control.sh [profile]
#   Profiles: silent | balanced | performance | turbo | custom
# =============================================================================

set -euo pipefail

# ── Colors ────────────────────────────────────────────────────────────────────
RED='\033[0;31m'
YELLOW='\033[1;33m'
GREEN='\033[0;32m'
CYAN='\033[0;36m'
BOLD='\033[1m'
RESET='\033[0m'

# ── Dependency check ──────────────────────────────────────────────────────────
if ! command -v ryzenadj &>/dev/null; then
  echo -e "${RED}[ERROR]${RESET} ryzenadj not found."
  echo -e "Install it from AUR:  ${CYAN}yay -S ryzenadj${RESET}"
  exit 1
fi

if [[ $EUID -ne 0 ]]; then
  echo -e "${YELLOW}[WARN]${RESET} Restarting with sudo..."
  exec sudo "$0" "$@"
fi

# ── TDP Profiles (all values in milliwatts) ───────────────────────────────────
#
#  STAPM  = Skin Temperature Aware Power Management (sustained TDP)
#  PPT    = Package Power Tracking (peak burst limit)
#  TDC    = Thermal Design Current (VRM current limit, mA)
#  EDC    = Electrical Design Current (peak current, mA)
#
#  Ryzen 5 3500U rated TDP: 15W (up to 25W configurable)
#
declare -A PROFILE_STAPM PROFILE_PPT PROFILE_TDC PROFILE_EDC PROFILE_DESC

PROFILE_STAPM[silent]=6000
PROFILE_PPT[silent]=8000
PROFILE_TDC[silent]=30000
PROFILE_EDC[silent]=35000
PROFILE_DESC[silent]="🤫  Silent — fanless/whisper, battery saver"

PROFILE_STAPM[balanced]=12000
PROFILE_PPT[balanced]=15000
PROFILE_TDC[balanced]=42000
PROFILE_EDC[balanced]=50000
PROFILE_DESC[balanced]="⚖️   Balanced — stock AMD spec (12W/15W)"

PROFILE_STAPM[performance]=18000
PROFILE_PPT[performance]=22000
PROFILE_TDC[performance]=60000
PROFILE_EDC[performance]=70000
PROFILE_DESC[performance]="🚀  Performance — boosted sustained (18W)"

PROFILE_STAPM[turbo]=25000
PROFILE_PPT[turbo]=25000
PROFILE_TDC[turbo]=80000
PROFILE_EDC[turbo]=90000
PROFILE_DESC[turbo]="🔥  Turbo — max power, watch thermals! (25W)"

# ── Helper: print current power state ─────────────────────────────────────────
show_current() {
  echo -e "\n${BOLD}${CYAN}── Current ryzenadj info ──────────────────────${RESET}"
  ryzenadj --info 2>/dev/null | grep -E \
    "STAPM LIMIT|PPT LIMIT FAST|PPT LIMIT SLOW|TDC LIMIT|EDC LIMIT|STAPM VALUE|Socket Power" ||
    echo "(ryzenadj --info not supported on this kernel/platform)"
  echo
}

# ── Helper: apply a profile ────────────────────────────────────────────────────
apply_profile() {
  local profile="$1"
  local stapm=${PROFILE_STAPM[$profile]}
  local ppt=${PROFILE_PPT[$profile]}
  local tdc=${PROFILE_TDC[$profile]}
  local edc=${PROFILE_EDC[$profile]}

  echo -e "\n${BOLD}Applying profile: ${GREEN}${profile}${RESET}"
  echo -e "  STAPM : $((stapm / 1000)) W"
  echo -e "  PPT   : $((ppt / 1000)) W"
  echo -e "  TDC   : $((tdc / 1000)) A"
  echo -e "  EDC   : $((edc / 1000)) A"
  echo

  ryzenadj \
    --stapm-limit="$stapm" \
    --fast-limit="$ppt" \
    --slow-limit="$stapm" \
    --tctl-temp=90 \
    --vrm-current="$tdc" \
    --vrmmax-current="$edc" \
    --vrmsoc-current="$tdc" \
    --vrmsocmax-current="$edc"

  echo -e "${GREEN}[OK]${RESET} Profile '${BOLD}${profile}${RESET}' applied."
}

# ── Helper: custom profile via prompts ────────────────────────────────────────
apply_custom() {
  echo -e "\n${BOLD}Custom TDP Setup${RESET} (Ryzen 5 3500U — safe range: 6–25 W)\n"

  read -rp "  STAPM / sustained TDP (W, e.g. 15): " stapm_w
  read -rp "  Peak / fast burst TDP  (W, e.g. 20): " ppt_w
  read -rp "  TDC current limit      (A, e.g. 60): " tdc_a
  read -rp "  EDC current limit      (A, e.g. 70): " edc_a

  # Validate numeric input
  for val in "$stapm_w" "$ppt_w" "$tdc_a" "$edc_a"; do
    if ! [[ "$val" =~ ^[0-9]+$ ]]; then
      echo -e "${RED}[ERROR]${RESET} Non-numeric input: '$val'" && exit 1
    fi
  done

  PROFILE_STAPM[custom]=$((stapm_w * 1000))
  PROFILE_PPT[custom]=$((ppt_w * 1000))
  PROFILE_TDC[custom]=$((tdc_a * 1000))
  PROFILE_EDC[custom]=$((edc_a * 1000))

  apply_profile custom
}

# ── Interactive menu (no args) ─────────────────────────────────────────────────
interactive_menu() {
  echo -e "\n${BOLD}${CYAN}╔══════════════════════════════════════════╗"
  echo -e "║   TDP Control — Ryzen 5 3500U / Vega 8  ║"
  echo -e "╚══════════════════════════════════════════╝${RESET}\n"

  show_current

  echo -e "${BOLD}Select a power profile:${RESET}\n"
  local i=1
  for p in silent balanced performance turbo custom; do
    if [[ "$p" == "custom" ]]; then
      echo -e "  ${BOLD}[$i]${RESET} 🛠️   Custom — enter your own values"
    else
      echo -e "  ${BOLD}[$i]${RESET} ${PROFILE_DESC[$p]}"
    fi
    ((i++))
  done
  echo

  read -rp "Choice [1-5]: " choice
  case "$choice" in
  1) apply_profile silent ;;
  2) apply_profile balanced ;;
  3) apply_profile performance ;;
  4) apply_profile turbo ;;
  5) apply_custom ;;
  *)
    echo -e "${RED}Invalid choice.${RESET}"
    exit 1
    ;;
  esac
}

# ── Entrypoint ─────────────────────────────────────────────────────────────────
case "${1:-}" in
silent | balanced | performance | turbo)
  apply_profile "$1"
  ;;
custom)
  apply_custom
  ;;
info)
  show_current
  ;;
"")
  interactive_menu
  ;;
*)
  echo -e "Usage: $0 [silent|balanced|performance|turbo|custom|info]"
  exit 1
  ;;
esac

# ── Optional: show updated state ───────────────────────────────────────────────
echo
show_current
