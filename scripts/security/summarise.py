"""Turns the raw output of scripts/security-check.sh into a scored report.

Reads cargo-deny's JSON diagnostics for the branch and its base, gitleaks' JSON reports
and the branch's Rust diff, works out which findings the branch adds and which it
resolves, and writes target/security/report.md. The scoring rules are in
docs/SECURITY_CHECKS.md; keep the two in step. Standard library only.
"""

import argparse
import json
import re
import sys
from pathlib import Path

# Deductions from 10 for each finding the branch adds. See docs/SECURITY_CHECKS.md.
WEIGHTS = {
    "secret": 5,
    "vulnerability": 3,
    "review-high": 3,
    "unsound": 2,
    "licence": 2,
    "source": 2,
    "ban": 2,
    "unmaintained": 1,
    "yanked": 1,
    "notice": 1,
    "unsafe": 1,
    "review-medium": 1,
}

LICENCE_CODES = {"rejected", "unlicensed", "no-license-field", "parse-error", "missing-clarification"}
SOURCE_CODES = {"source-not-allowed", "git-source-underspecified", "allowed-source", "unmatched-source"}


def deny_findings(path):
    """Error-level cargo-deny diagnostics, keyed so the same problem matches across runs.

    Advisories are keyed by advisory ID and crate name, not version, so moving to another
    version that is still affected counts as the same finding. Duplicate-version warnings
    are left out: they are reported by cargo-deny itself and are not a security finding.
    """
    found = {}
    text = path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""
    entries = []
    for line in text.splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if isinstance(entry, dict):
            entries.append(entry)
    if not any(entry.get("type") == "summary" for entry in entries):
        # cargo-deny exits non-zero both for findings and for failures, so a run counts as
        # complete only when it printed its summary. Show what it said instead.
        sys.exit("security-check: cargo-deny did not finish ({}):\n{}".format(
            path, "\n".join(text.splitlines()[-15:])))
    for entry in entries:
        if entry.get("type") != "diagnostic":
            continue
        fields = entry.get("fields", {})
        if fields.get("severity") != "error":
            continue
        code = fields.get("code") or "error"
        crates = sorted(
            "{}@{}".format(g["Krate"]["name"], g["Krate"].get("version", "?"))
            for g in fields.get("graphs", [])
            if g.get("Krate")
        )
        names = sorted({c.split("@")[0] for c in crates})
        advisory = fields.get("advisory") or {}
        if advisory:
            key = "advisory:{}:{}".format(advisory.get("id"), ",".join(names))
            title = "{} {}: {}".format(advisory.get("id"), ",".join(crates), advisory.get("title", ""))
        else:
            key = "{}:{}:{}".format(code, ",".join(crates if code == "yanked" else names),
                                    fields.get("message", ""))
            title = "{}: {}".format(",".join(crates) or "workspace", fields.get("message", code))
        found[key] = {"kind": kind_of(code, advisory), "title": title}
    return found


def kind_of(code, advisory):
    if advisory:
        info = advisory.get("informational")
        if code == "vulnerability" or not info:
            return "vulnerability"
        return info if info in ("unsound", "unmaintained") else "notice"
    if code == "yanked":
        return "yanked"
    if code in LICENCE_CODES:
        return "licence"
    if code in SOURCE_CODES:
        return "source"
    return "ban"


def gitleaks_findings(paths):
    found = []
    for path in paths:
        if not path.exists() or not path.read_text().strip():
            continue
        for leak in json.loads(path.read_text()):
            where = leak.get("File") or "uncommitted change"
            commit = (leak.get("Commit") or "")[:9]
            found.append("{} in {}:{}{} ({})".format(
                leak.get("RuleID", "secret"), where, leak.get("StartLine", "?"),
                " at " + commit if commit else "", leak.get("Description", "")))
    return found


UNSAFE = re.compile(r"\bunsafe\b")
SAFETY = re.compile(r"SAFETY:|#\s*Safety", re.IGNORECASE)
HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")


def unsafe_added(diff_path):
    """`unsafe` lines the branch adds with no SAFETY comment in the three lines above."""
    found = []
    path, line_no = None, 0
    for line in diff_path.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
            continue
        match = HUNK.match(line)
        if match:
            line_no = int(match.group(1))
            continue
        if not line.startswith("+") or path is None:
            continue
        code = line[1:].split("//", 1)[0]
        if UNSAFE.search(code):
            lines = Path(path).read_text(encoding="utf-8", errors="replace").splitlines()
            above = lines[max(0, line_no - 4):line_no]
            if not any(SAFETY.search(text) for text in above):
                found.append("{}:{}: {}".format(path, line_no, line[1:].strip()))
        line_no += 1
    return found


def parse_review(text):
    if not text:
        return None
    try:
        high, medium = (int(part) for part in text.split(","))
    except ValueError:
        sys.exit("security-check: --review takes HIGH,MEDIUM counts, for example --review 0,1")
    return high, medium


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--base", required=True)
    parser.add_argument("--head", required=True)
    parser.add_argument("--review", default="")
    args = parser.parse_args()
    out = args.out

    head = deny_findings(out / "head" / "deny.jsonl")
    base = deny_findings(out / "base-deny.jsonl")
    added = {k: v for k, v in head.items() if k not in base}
    resolved = {k: v for k, v in base.items() if k not in head}
    existing = {k: v for k, v in head.items() if k in base}

    secrets = gitleaks_findings([out / "head" / "gitleaks-commits.json",
                                 out / "head" / "gitleaks-uncommitted.json"])
    unsafe = unsafe_added(out / "head" / "rust.diff")
    review = parse_review(args.review)
    changed = (out / "head" / "changed-files.txt").read_text().split()

    deductions = []
    for item in added.values():
        deductions.append((item["kind"], item["title"]))
    deductions += [("secret", s) for s in secrets]
    deductions += [("unsafe", u) for u in unsafe]
    if review:
        deductions += [("review-high", "/security-review high-severity finding left open")] * review[0]
        deductions += [("review-medium", "/security-review medium-severity finding left open")] * review[1]
    score = max(0, 10 - sum(WEIGHTS[kind] for kind, _ in deductions))

    lines = ["## Security review", ""]
    lines.append("**Score: {}/10**{}  ".format(
        score, "" if review else " (provisional: no /security-review result recorded)"))
    lines.append("Open dependency findings in the repository: {} on the base, {} with this change ({:+d}).".format(
        len(base), len(head), len(head) - len(base)))
    lines.append("")
    lines.append("Compared with `{}`. Scoring rules: [docs/SECURITY_CHECKS.md](docs/SECURITY_CHECKS.md).".format(
        args.base[:12]))
    lines.append("")
    lines.append("| Check | Result |")
    lines.append("| --- | --- |")
    if review is None:
        lines.append("| `/security-review` | not recorded |")
    else:
        lines.append("| `/security-review` | {} high, {} medium left open |".format(*review))
    lines.append("| cargo-deny (advisories, licences, bans, sources) | {} new, {} resolved, {} existing |".format(
        len(added), len(resolved), len(existing)))
    lines.append("| gitleaks (secrets) | {} |".format(
        "{} possible secret(s)".format(len(secrets)) if secrets else "none found"))
    lines.append("| `unsafe` added without a SAFETY comment | {} |".format(len(unsafe) or "none"))
    # A branch can loosen the rules that judge it; flag any change to them for a person.
    for rules in ("deny.toml", ".gitleaks.toml", ".gitleaksignore"):
        if rules in changed:
            lines.append("| {} | **changed in this branch: review the rule change by hand** |".format(rules))
    lines.append("")

    def section(title, items):
        if items:
            lines.append("**{}**".format(title))
            lines.append("")
            lines.extend("- {}".format(item) for item in items)
            lines.append("")

    section("Score deductions", ["-{} {}: {}".format(WEIGHTS[k], k, t) for k, t in deductions])
    section("Resolved by this change", sorted(v["title"] for v in resolved.values()))
    section("Existing on the base (not counted against this change)",
            sorted(v["title"] for v in existing.values()))

    report = "\n".join(lines)
    (out / "report.md").write_text(report + "\n", encoding="utf-8")
    print(report)
    print("security-check: report written to {}".format(out / "report.md"), file=sys.stderr)
    fails = added or secrets or unsafe or (review and review[0])
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
