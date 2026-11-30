# Security checks and the pull request score

Every pull request gets a security review before it is opened, and its result goes in the
pull request description. The review has two parts:

1. **`/security-review` in Claude Code.** A model-based review of the branch's changes for
   exploitable bugs: injection, path traversal, unsafe deserialisation, secrets in code,
   weak cryptography and the like. It runs in the Claude Code session that wrote the
   change, so it costs nothing beyond that session. It does not report memory-safety
   problems in Rust, which is why the `unsafe` check below exists.
2. **`scripts/security-check.sh`.** Deterministic tools, run locally:
   - [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) with [deny.toml](../deny.toml):
     RustSec advisories (vulnerabilities, unsound and unmaintained crates), yanked crates,
     licences outside the allowed list, and dependencies from anywhere but crates.io.
   - [gitleaks](https://github.com/gitleaks/gitleaks): possible secrets in the branch's
     commits and uncommitted changes.
   - `unsafe` code the branch adds without a `// SAFETY:` comment (or `# Safety` doc
     section) in the three lines above it.

All of it is free and open source and runs on the developer's machine; nothing here bills
per run (see "CI and secret scanning" in [CLAUDE.md](../CLAUDE.md)).

## Install

```bash
cargo install --locked cargo-deny
```

```bash
brew install gitleaks
```

On Linux and Windows, take gitleaks from its [releases page](https://github.com/gitleaks/gitleaks/releases).
The script also needs `python3`.

## Compared with the base, not with zero

The script checks both the branch and the commit it branched from (the merge base with
`origin/main`), using the branch's `deny.toml` for both. A finding on both is *existing*:
it is listed but neither fails the check nor lowers the score, because the branch did not
cause it. A finding only on the branch is *new*. A finding only on the base is *resolved*.
The check fails (exit 1) when the branch adds any finding, a possible secret, undocumented
`unsafe`, or leaves a high-severity `/security-review` finding open.

If a branch changes `deny.toml`, `.gitleaks.toml` or `.gitleaksignore`, the report says so:
loosening a rule or allowlisting a leak can hide a finding, so a rule change is reviewed by
hand.

## The score

Each pull request is scored out of 10. It starts at 10 and loses points for what the
branch adds, never for what was already there. It cannot go below 0.

| Added by the branch | Points |
| --- | --- |
| Possible secret (gitleaks) | −5 |
| Vulnerability advisory | −3 |
| `/security-review` high-severity finding left open | −3 |
| Unsound advisory | −2 |
| Licence, source or ban error | −2 |
| Unmaintained crate, other informational advisory or yanked crate | −1 |
| `unsafe` without a SAFETY comment | −1 |
| `/security-review` medium-severity finding left open | −1 |

Next to the score the report gives the number of open dependency findings in the
repository before and after the change, for example "10 on the base, 8 with this change
(−2)". That number is how a change that *improves* security shows up: a pull request that
upgrades a vulnerable crate scores 10/10 and moves the repository total down.

What the score does not measure: anything the tools and the review cannot see, such as
design flaws, logic errors outside the changed code, or vulnerabilities not yet published
as advisories. A 10/10 means the checks found nothing new, not that the change is secure.
A score without a recorded `/security-review` result is marked provisional.

The weights live in `WEIGHTS` in [scripts/security/summarise.py](../scripts/security/summarise.py);
change them there and in this table together. Its tests run with
`python3 -m unittest discover -s scripts/security`.
