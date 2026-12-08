#!/usr/bin/env python3
"""An Inferno run's results: checked against the tests listed as not passing, and
as JSON for the conformance page on sazare.dev.

  ci/inferno_summary.py check INFERNO_OUTPUT SUITE
  ci/inferno_summary.py lines INFERNO_OUTPUT
  ci/inferno_summary.py INFERNO_OUTPUT SUITE KIT_VERSION > summary.json

INFERNO_OUTPUT is what `inferno execute --verbose` printed: every result as JSON
(with its summary and messages), then a line per group and test,
`4.1.02 Title: ✓ pass`, in the same order. The two are read together, and must
agree result by result: a change in the format fails rather than drops tests.
Tests (the ids nothing is listed under) are counted by result.

`check`: every test the run doesn't pass must be in KNOWN for the suite, with the
result listed, and with nothing in it the listed cause doesn't explain: each of
its error messages (a fail) or its summary (a skip) must match the patterns
listed, so a new failure inside a listed test fails too. A listed title must
name exactly one test of the run, unless listed as `many` (one per profile of a
type): then each test of it passes or ends as listed, and at least one ends so. And every test listed must be in the run, so
ending: one that passes now, or is gone, is a stale entry and fails, so an entry
leaves the list when its cause does. Exit 0 when all is as listed; 2 when the
only tests not as listed are errors (the HL7 validator sometimes errs while it
is still loading packages; the workflow runs the kit once more); 1 otherwise.

`lines`: the result lines alone, for the log and the job summary.
"""
import collections
import json
import re
import sys

LINE = re.compile(r"^(\d+(?:\.\d+)*) (.*): \S+ (pass|fail|skip|omit|error|cancel|wait)$")
BAR = "=" * 80

V7, V8 = "us_core_v700", "us_core_v800"
# tx.fhir.org's two refusals (a request over 10 MB without a client-side cache,
# issue #136, from 2026-12-01; the CDC Race & Ethnicity code system sent as a
# tx-resource, from 2026-12-06) failed the medication and Patient profile tests
# and skipped the MustSupport reference tests that follow from them. Both ended
# by 2026-12-07T23:08Z (every one of those tests passed, in v7 and v8), and their
# entries went with them, as a stale entry fails.


class Known:
    """A test a run doesn't pass, for an outside cause, named, that goes when the
    cause does. Not a place to hide a sazare defect: `messages` (each error
    message of a fail) or `summary` (a skip's) must all be what the cause says,
    so anything else in the same test fails the check. What it can't see: an
    error the cause stands in for (what the validator would say of an element
    whose check erred, were the server to answer); that goes with the cause."""

    # `many`: the title names several tests of the run (one per profile of a
    # type); each either passes, untouched by the cause, or ends as listed and
    # as it says, and at least one must end so (else the entry is stale).
    def __init__(self, result, suites, why, messages=None, summary=None, many=False):
        self.result, self.suites, self.why, self.many = result, suites, why, many
        self.messages = [re.compile(m) for m in messages or []]
        self.summary = re.compile(summary) if summary else None

    def unexplained(self, test):
        """What in the test the listed cause doesn't explain."""
        out = []
        if self.result == "fail":
            errors = [m["message"] for m in test.get("messages") or [] if m.get("type") == "error"]
            if not errors:
                out.append("no error message to tell the cause by")
            out += [f"error: {m}" for m in errors if not any(p.fullmatch(m) for p in self.messages)]
        if self.summary and not self.summary.fullmatch(test.get("result_message") or ""):
            out.append(f"summary: {test.get('result_message')}")
        return out


# By title (the same in v7 and v8; the ids differ).
KNOWN = {
    "FHIR server secured by transport layer security":
        Known("omit", {V7, V8}, "needs an HTTPS deployment; CI serves plain HTTP (INFERNO_DISABLE_TLS_TEST)"),
}


def results_of(path):
    """[(id, title, result, the result's JSON)] in the run's order, groups too."""
    text = open(path, encoding="utf-8", errors="replace").read().split("\n")
    try:
        start = text.index("JSON Test Results:") + 1
    except ValueError:
        sys.exit(f"no 'JSON Test Results' in {path} (run with --verbose)")
    # The JSON starts at a line "[" (stderr, Ruby's warnings, is in the same
    # output) and ends at the bar after it.
    start = text.index("[", start)
    end = text.index(BAR, start)
    as_json = json.loads("\n".join(text[start:end]))
    lines = [LINE.match(line) for line in text[end:]]
    lines = [x.groups() for x in lines if x]
    if len(lines) != len(as_json) or any(r != j.get("result") for (_, _, r), j in zip(lines, as_json)):
        sys.exit(f"{path}: the result lines ({len(lines)}) and the JSON results ({len(as_json)}) don't agree")
    return [(i, t, r, j) for (i, t, r), j in zip(lines, as_json)]


def tests_of(path):
    results = results_of(path)
    ids = [i for i, _, _, _ in results]
    tests = [x for x in results if not any(j.startswith(x[0] + ".") for j in ids)]
    if not tests:
        sys.exit(f"no test results in {path}")
    return results, tests


def check(path, suite):
    if suite not in (V7, V8):
        sys.exit(f"{suite}: no list of tests for this suite (KNOWN names {V7} and {V8})")
    _, tests = tests_of(path)
    listed = {t: k for t, k in KNOWN.items() if suite in k.suites}
    count = collections.Counter(t for _, t, _, _ in tests)
    wrong, errors_only = [], True
    as_listed = collections.Counter()
    for i, title, result, test in tests:
        k = listed.get(title)
        want = k.result if k else "pass"
        if k and k.many and result == "pass":
            continue  # a title of many tests: those the cause doesn't reach pass
        if k and result == want:
            as_listed[title] += 1
        if result != want:
            wrong.append(f"{i} {title}: {result}" + (f" (listed: {want})" if k else " (not listed)"))
            errors_only &= result == "error"
        elif k:
            for u in k.unexplained(test):
                wrong.append(f"{i} {title}: {u[:400]} (not what the listed cause says)")
                errors_only = False
    for title, k in sorted(listed.items()):
        if k.many and not as_listed[title]:
            # Stale: none of them ends as the cause says any more.
            wrong.append(f"{title}: none of its {count[title]} tests in the run is {k.result} (listed: some)")
            errors_only = False
        elif not k.many and count[title] != 1:
            wrong.append(f"{title}: {count[title]} tests of this title in the run (listed: one, {k.result})")
            errors_only = False
    if not wrong:
        print(f"{suite}: {len(tests)} tests, each passed or as listed ({len(listed)} listed).")
        return 0
    print(f"{suite}: tests not as listed in ci/inferno_summary.py KNOWN:")
    for w in wrong:
        print(f"  {w}")
    return 2 if errors_only else 1


def summary(path, suite, kit_version):
    results, tests = tests_of(path)
    listed = {t: k.why for t, k in KNOWN.items() if suite in k.suites}
    key = lambda x: [int(n) for n in x[0].split(".")]  # noqa: E731
    test_ids = {i for i, _, _, _ in tests}
    return {
        "suite": suite,
        "kit_version": kit_version,
        "tests": dict(collections.Counter(r for _, _, r, _ in tests)),
        "groups": [{"id": i, "title": t, "result": r} for i, t, r, _ in sorted(results, key=key)
                   if i.count(".") == 1 and i not in test_ids],
        "not_passed": [{"id": i, "title": t, "result": r, "why": listed.get(t)}
                       for i, t, r, _ in sorted(tests, key=key) if r != "pass"],
    }


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["check"] and len(args) == 3:
        sys.exit(check(*args[1:]))
    if args[:1] == ["lines"] and len(args) == 2:
        for i, t, r, _ in results_of(args[1]):
            print(f"{i} {t}: {r}")
        sys.exit(0)
    if len(args) != 3:
        sys.exit(__doc__)
    json.dump(summary(*args), sys.stdout, indent=1, ensure_ascii=False)
