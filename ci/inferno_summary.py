#!/usr/bin/env python3
"""An Inferno run's results: checked against the tests listed as not passing, and
as JSON for the conformance page on sazare.dev.

  ci/inferno_summary.py check INFERNO_OUTPUT SUITE
  ci/inferno_summary.py INFERNO_OUTPUT SUITE KIT_VERSION > summary.json

`check`: every test the run doesn't pass must be in KNOWN for the suite, with the
result listed; and every test listed must be in the run, with that result: one
that passes now, or is gone, is a stale entry and fails too, so an entry leaves the
list when its cause does. Exit 0 when all is as listed; 2 when the only tests
not as listed are errors (the HL7 validator sometimes errs while it is still
loading packages; the workflow runs the kit once more); 1 otherwise.

INFERNO_OUTPUT is what `inferno execute` printed: a line per group and test,
`4.1.02 Title: ✓ pass`. Tests (the ids nothing is listed under) are counted by
result; the groups are listed, and the tests not passed are named. A line that
starts like a result but doesn't read as one is an error: a change in the
format must not quietly drop tests from the count.
"""
import collections
import json
import re
import sys

LINE = re.compile(r"^(\d+(?:\.\d+)*) (.*): \S+ (pass|fail|skip|omit|error|cancel|wait)$")
ID = re.compile(r"^\d+(?:\.\d+)+ ")

V7, V8 = "us_core_v700", "us_core_v800"
RXNORM = ("tx.fhir.org, which the kit's validator asks, holds RxNorm 2026-11-24 only, and US Core's "
          "Medication Clinical Drug value set names version 05052025: the RxNorm codes in the seed's "
          "medications can't be validated (issue #136; the same answers passed before 2026-12-01)")
# The tests a run doesn't pass, by title (the same in v7 and v8; ids differ):
# {title: (result, {suite, ...}, reason)}. Not a place to hide a sazare defect:
# each entry is an outside cause, named, and goes when it does.
KNOWN = {
    "FHIR server secured by transport layer security":
        ("omit", {V7, V8}, "needs an HTTPS deployment; CI serves plain HTTP (INFERNO_DISABLE_TLS_TEST)"),
    "MedicationDispense resources returned during previous tests conform to the US Core MedicationDispense Profile":
        ("fail", {V7, V8}, RXNORM),
    "MedicationRequest resources returned during previous tests conform to the US Core MedicationRequest Profile":
        ("fail", {V7, V8}, RXNORM),
    "Medication resources returned during previous tests conform to the US Core Medication Profile":
        ("fail", {V7, V8}, RXNORM),
    "MustSupport references within MedicationDispense resources are valid":
        ("skip", {V7, V8}, "the kit counts a reference as resolved only when what it points to is valid against "
                           "the target profile, and the Medication isn't, for the reason above (#136)"),
}


def tests_of(path):
    """{id: (title, result)} for each test (an id nothing is listed under)."""
    seen = {}
    for line in open(path, encoding="utf-8", errors="replace"):
        line = line.rstrip("\n")
        m = LINE.match(line)
        if m:
            seen[m.group(1)] = (m.group(2), m.group(3))
        elif ID.match(line):
            sys.exit(f"a result line that doesn't read as one: {line!r}")
    tests = {i: v for i, v in seen.items() if not any(j.startswith(i + ".") for j in seen)}
    if not tests:
        sys.exit(f"no test results in {path}")
    return seen, tests


def check(path, suite):
    if suite not in (V7, V8):
        sys.exit(f"{suite}: no list of tests for this suite (KNOWN names {V7} and {V8})")
    _, tests = tests_of(path)
    listed = {t: r for t, (r, suites, _) in KNOWN.items() if suite in suites}
    wrong, errors_only = [], True
    for i, (title, result) in sorted(tests.items()):
        want = listed.get(title, "pass")
        if result != want:
            wrong.append(f"{i} {title}: {result}" + (f" (listed: {want})" if want != "pass" else " (not listed)"))
            errors_only &= result == "error"
    for title, want in sorted(listed.items()):
        if title not in {t for t, _ in tests.values()}:
            wrong.append(f"{title}: not in the run (listed: {want}; stale entry?)")
            errors_only = False
    if not wrong:
        print(f"{suite}: {len(tests)} tests, each passed or as listed ({len(listed)} listed).")
        return 0
    print(f"{suite}: tests not as listed in ci/inferno_summary.py KNOWN:")
    for w in wrong:
        print(f"  {w}")
    return 2 if errors_only else 1


def summary(path, suite, kit_version):
    seen, tests = tests_of(path)
    listed = {t: reason for t, (_, suites, reason) in KNOWN.items() if suite in suites}
    return {
        "suite": suite,
        "kit_version": kit_version,
        "tests": dict(collections.Counter(r for _, r in tests.values())),
        "groups": [{"id": i, "title": t, "result": r} for i, (t, r) in sorted(seen.items(), key=lambda kv: [int(x) for x in kv[0].split(".")]) if i.count(".") == 1 and i not in tests],
        "not_passed": [{"id": i, "title": t, "result": r, "why": listed.get(t)}
                       for i, (t, r) in sorted(tests.items()) if r != "pass"],
    }


if __name__ == "__main__":
    if sys.argv[1:2] == ["check"] and len(sys.argv) == 4:
        sys.exit(check(*sys.argv[2:]))
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    json.dump(summary(*sys.argv[1:]), sys.stdout, indent=1, ensure_ascii=False)
