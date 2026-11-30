#!/usr/bin/env bash
# Security checks for a branch, compared with the branch it will merge into.
#
# Usage: scripts/security-check.sh [--base REF] [--review HIGH,MEDIUM]
#   scripts/security-check.sh                     # compare with the merge base of origin/main
#   scripts/security-check.sh --base origin/main  # same, explicitly
#   scripts/security-check.sh --review 0,1        # record the /security-review result: 0 high, 1 medium left open
#
# Runs, on the working tree (committed and uncommitted changes) and on the base:
#   cargo-deny  RustSec advisories, licences, banned crates and sources (deny.toml)
#   gitleaks    possible secrets in the branch's commits and in uncommitted changes
#   unsafe      `unsafe` code the branch adds without a SAFETY comment
# Untracked files are not scanned: `git add` them (or `git add -N`) first.
# Findings already on the base are reported as existing and do not fail the check; only
# findings the branch adds do. The report, with the branch's score out of 10 and how the
# repository's open findings change, is written to target/security/report.md. CLAUDE.md
# ("Security review before every pull request") says how it is used, and
# docs/SECURITY_CHECKS.md explains the score.
#
# Needs cargo-deny (`cargo install --locked cargo-deny`), gitleaks (`brew install gitleaks`,
# or https://github.com/gitleaks/gitleaks/releases) and python3. Exits 0 when the branch
# adds nothing, 1 when it adds findings, 2 when a tool is missing or a step fails.
set -euo pipefail

cd "$(dirname "$0")/.."

base_ref=origin/main
review=""
while [ $# -gt 0 ]; do
  case "$1" in
    --base) base_ref="$2"; shift 2 ;;
    --review) review="$2"; shift 2 ;;
    -h|--help) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "security-check: unknown argument '$1' (see --help)" >&2; exit 2 ;;
  esac
done

missing=()
command -v cargo-deny >/dev/null 2>&1 || missing+=("cargo-deny: cargo install --locked cargo-deny")
command -v gitleaks >/dev/null 2>&1 || missing+=("gitleaks: brew install gitleaks (or https://github.com/gitleaks/gitleaks/releases)")
command -v python3 >/dev/null 2>&1 || missing+=("python3: https://www.python.org/downloads/")
if [ ${#missing[@]} -gt 0 ]; then
  echo "security-check: these tools are not installed:" >&2
  printf '  %s\n' "${missing[@]}" >&2
  exit 2
fi

if ! base=$(git merge-base HEAD "$base_ref" 2>/dev/null); then
  echo "security-check: cannot find the merge base with '$base_ref'; run 'git fetch origin' or pass --base" >&2
  exit 2
fi

out=target/security
rm -rf "$out/head"
mkdir -p "$out/head"

# The base tree is exported once per commit and reused. It is checked with this branch's
# deny.toml, so the two runs differ only in the code, never in the rules.
base_dir="$out/base-$base"
if [ ! -d "$base_dir" ]; then
  rm -rf "$out"/base-*
  mkdir -p "$base_dir.tmp"
  git archive "$base" | tar -x -C "$base_dir.tmp"
  mv "$base_dir.tmp" "$base_dir"
fi

echo "security-check: cargo-deny on this branch" >&2
cargo deny --format json check >/dev/null 2>"$out/head/deny.jsonl" || true
echo "security-check: cargo-deny on the base ($(git rev-parse --short "$base"))" >&2
cargo deny --format json --manifest-path "$base_dir/Cargo.toml" --config deny.toml check \
  >/dev/null 2>"$out/base-deny.jsonl" || true

echo "security-check: gitleaks on the branch's commits and uncommitted changes" >&2
gitleaks git --no-banner --redact --exit-code 0 --log-opts="$base..HEAD" \
  --report-format json --report-path "$out/head/gitleaks-commits.json" . 2>/dev/null
git diff HEAD | gitleaks stdin --no-banner --redact --exit-code 0 \
  --report-format json --report-path "$out/head/gitleaks-uncommitted.json" 2>/dev/null

git diff --unified=0 "$base" -- '*.rs' >"$out/head/rust.diff"
git diff --name-only "$base" >"$out/head/changed-files.txt"

python3 -I scripts/security/summarise.py \
  --out "$out" --base "$base" --head "$(git rev-parse HEAD)" --review "$review"
