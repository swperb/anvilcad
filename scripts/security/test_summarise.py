"""Tests for summarise.py. Run with: python3 -m unittest discover -s scripts/security"""

import json
import os
import tempfile
import unittest
from pathlib import Path

import summarise


def diagnostic(code, crate, version, advisory=None, message=""):
    fields = {
        "severity": "error",
        "code": code,
        "message": message,
        "graphs": [{"Krate": {"name": crate, "version": version}}],
    }
    if advisory:
        fields["advisory"] = advisory
    return json.dumps({"type": "diagnostic", "fields": fields})


SUMMARY = json.dumps({"type": "summary", "fields": {}})


class DenyFindings(unittest.TestCase):
    def write(self, lines):
        handle = tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False)
        handle.write("\n".join(lines))
        handle.close()
        self.addCleanup(os.unlink, handle.name)
        return Path(handle.name)

    def test_advisory_matches_across_versions_of_the_same_crate(self):
        vuln = {"id": "RUSTSEC-2026-0001", "title": "bad", "informational": None}
        base = summarise.deny_findings(self.write([diagnostic("vulnerability", "foo", "1.0.0", vuln), SUMMARY]))
        head = summarise.deny_findings(self.write([diagnostic("vulnerability", "foo", "1.0.1", vuln), SUMMARY]))
        self.assertEqual(set(base), set(head))
        self.assertEqual(list(head.values())[0]["kind"], "vulnerability")

    def test_yanked_version_change_is_a_new_finding(self):
        base = summarise.deny_findings(self.write([diagnostic("yanked", "foo", "1.0.0"), SUMMARY]))
        head = summarise.deny_findings(self.write([diagnostic("yanked", "foo", "1.0.1"), SUMMARY]))
        self.assertNotEqual(set(base), set(head))

    def test_informational_advisories_get_their_own_kind(self):
        unsound = {"id": "RUSTSEC-2026-0002", "title": "x", "informational": "unsound"}
        unmaintained = {"id": "RUSTSEC-2026-0003", "title": "y", "informational": "unmaintained"}
        found = summarise.deny_findings(self.write([
            diagnostic("unsound", "a", "1.0.0", unsound),
            diagnostic("unmaintained", "b", "1.0.0", unmaintained),
            SUMMARY,
        ]))
        self.assertEqual(sorted(v["kind"] for v in found.values()), ["unmaintained", "unsound"])

    def test_run_without_a_summary_is_an_error_not_an_empty_baseline(self):
        with self.assertRaises(SystemExit):
            summarise.deny_findings(self.write(["error: unexpected argument '--config' found"]))


class UnsafeAdded(unittest.TestCase):
    def test_only_undocumented_unsafe_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            cwd = os.getcwd()
            os.chdir(tmp)
            self.addCleanup(os.chdir, cwd)
            source = [
                "fn a(p: *const u8) -> u8 {",
                "    unsafe { *p }",
                "}",
                "fn b(p: *const u8) -> u8 {",
                "    // SAFETY: p is valid for reads.",
                "    unsafe { *p }",
                "}",
                "#![forbid(unsafe_code)]",
                "// an unsafe word in a comment",
            ]
            Path("lib.rs").write_text("\n".join(source) + "\n")
            diff = ["+++ b/lib.rs", "@@ -0,0 +1,9 @@"] + ["+" + line for line in source]
            Path("rust.diff").write_text("\n".join(diff) + "\n")
            found = summarise.unsafe_added(Path("rust.diff"))
        self.assertEqual(found, ["lib.rs:2: unsafe { *p }"])


if __name__ == "__main__":
    unittest.main()
