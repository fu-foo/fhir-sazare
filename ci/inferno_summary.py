#!/usr/bin/env python3
"""An Inferno run's results as JSON, for the conformance page on sazare.dev.

  ci/inferno_summary.py INFERNO_OUTPUT SUITE KIT_VERSION > summary.json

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


def summary(path, suite, kit_version):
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
    return {
        "suite": suite,
        "kit_version": kit_version,
        "tests": dict(collections.Counter(r for _, r in tests.values())),
        "groups": [{"id": i, "title": t, "result": r} for i, (t, r) in sorted(seen.items(), key=lambda kv: [int(x) for x in kv[0].split(".")]) if i.count(".") == 1 and i not in tests],
        "not_passed": [{"id": i, "title": t, "result": r} for i, (t, r) in sorted(tests.items()) if r != "pass"],
    }


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    json.dump(summary(*sys.argv[1:]), sys.stdout, indent=1, ensure_ascii=False)
