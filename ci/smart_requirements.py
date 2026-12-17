#!/usr/bin/env python3
"""What SMART App Launch and US Core require of a server that authorizes, row by
row, and how sazare meets each: ci/smart_requirements.tsv
(design/smart-authorization.md, section 3).

  ci/smart_requirements.py generate SMART_CSV US_CORE_CSV
  ci/smart_requirements.py check [--well-known FILE] [--tests FILE] [--inferno FILE]... [--page FILE]

The rows are the Inferno kits' own requirement lists (the URLs and the pinned
releases are in ci/regenerate.sh), which `generate` reads:

  - SMART App Launch 2.2.0: every server SHALL and SHALL NOT;
  - US Core 8.0.0: the server SHALL and SHALL NOT of scopes.html and
    security.html (the rest of its list, profiles, search and must-support, is
    not this table's: the design says why).

A row's id is its page and the kit's number (`app-launch-31`); `us-core-` comes
first for US Core's. The columns are the kit's, but the last: `answer`, written
by hand, which `generate` keeps as it finds it in the file. A row the kit adds
comes with no answer, and `check` fails until it has one; a row the kit drops
while it has an answer stops `generate`, rather than the answer going with it.

An answer is one of

  planned <milestone>           not met yet; the design's milestone that meets it
  n/a field <name>: <why>       asked only of a server whose well-known document
  n/a capability <name>: <why>  has this field, or lists this capability
  operator <README heading>     asked of whoever runs the server (an organization's
                                duty, a machine's clock), under that README heading
  inferno <test id>             an Inferno test holds it: the test's whole id
                                (`smart_stu2_2-smart_backend_services-...`), as
                                in a run's results
  test <name>                   a sazare test holds it: the name of a test
                                function, the only one of that name in the
                                workspace, whose doc comment says so
                                (`/// requirement: <id>[, <id>...]`)

`check`:

  - every row has an answer of one of these forms, and a `planned` names a
    milestone of the design that isn't done (DONE): a row left `planned` for a
    milestone that has ended fails;
  - an `n/a` names what its own row depends on, not any name that happens to
    be absent from the document: the capability the row's text names
    ("Servers listing the `x` capability"), or what NA_OF lists for the row or
    its page. A name misspelt, or put on a row it has nothing to do with,
    fails;
  - an `operator` answer names a heading of README.md, which is where the
    operator is told (the check sees the heading is there, not what it says);
  - a row met stays met: the rows answered otherwise than `planned` are listed
    in ci/smart_requirements_baseline.json, and the table and the list must
    agree (a row leaving `planned` is added to the list in the same change; one
    going back fails here);
  - with `--well-known FILE` (a running server's
    /.well-known/smart-configuration): no `n/a` row names a field the document
    has or a capability it lists. Without it, `n/a` rows are checked for form
    alone, and the output says so;
  - a `test` answer names a test that says it holds the row, and the other
    way round: every row a test's doc comment names is answered by that test
    (a comment left behind when the answer changed fails). A test holds a few
    rows (MOST_ROWS at most), not dozens. With `--tests FILE` (what `cargo test
    --all` printed), the test ran and passed there: one that is ignored, or
    that a feature leaves out, or that is no test at all (a function without
    `#[test]`) meets nothing. Without it the answers are checked against the
    source alone, and the output says so;
  - an `inferno` answer names a test by its id. With `--inferno FILE` (the
    results `inferno execute_script` writes; several files, one for each
    session) the test is in them once and passed. Without it the answer is
    checked for form alone, and the output says so. A pass is what the kit
    says, and the kit passes some tests on nothing (ci/inferno_tokens.py,
    ON_NOTHING): an answer is given only where the test was read and does
    compare what the row asks.
"""
import collections
import csv
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TABLE = os.path.join(HERE, "smart_requirements.tsv")
BASELINE = os.path.join(HERE, "smart_requirements_baseline.json")
COLUMNS = ["id", "conformance", "inferno", "url", "requirement", "answer"]
MILESTONES = ["G1", "G2", "A1", "A2", "A3", "A4", "A5", "A6", "A7"]
# The milestones that have ended: none of their rows is `planned` any more.
DONE = ["G1", "G2", "A1", "A2", "A3", "A4", "A5", "A6", "A7"]
# What a row may be `n/a` for, where its text doesn't name a capability
# ("listing the `x` capability"): by page (the id without its number), or by id.
NA_OF = {
    # brands.html is asked of who publishes User-access Brands, which a server
    # says with this field of its well-known document (conformance.html).
    "brands": ("field", "user_access_brand_bundle"),
    # The token response's parameters that go with a capability.
    "scopes-and-launch-context-173": ("capability", "context-banner"),  # need_patient_banner
    "scopes-and-launch-context-175": ("capability", "context-style"),  # smart_style_url
    # "This profile is not intended for SMART Backend Services clients": of
    # a server that has the profile (a client secret) at all.
    "client-confidential-symmetric-344": ("capability", "client-confidential-symmetric"),
}
LISTING = re.compile(r"\[Servers listing the\] `([a-z0-9-]+)` \[capability")
README = os.path.join(os.path.dirname(HERE), "README.md")
SMART_SET, US_CORE_SET = "hl7.fhir.uv.smart-app-launch_2.2.0", "hl7.fhir.us.core_8.0.0"
US_CORE_PAGES = {"scopes", "security"}
NA = re.compile(r"n/a (field|capability) ([A-Za-z0-9_-]+): \S.*")
ROOT = os.path.dirname(HERE)
# The most rows one test may hold.
MOST_ROWS = 6
TEST_FN = re.compile(r"\s*(?:pub )?(?:async )?fn ([a-z0-9_]+)\s*\(")
DECLARED = re.compile(r"\s*/// requirement: (.+)")
RESULT = re.compile(r"test (\S+) \.\.\. (\S+)")


def one_line(text):
    return re.sub(r"\s+", " ", text).strip()


def kit_rows(path, req_set, prefix, pages=None):
    rows = list(csv.DictReader(open(path, encoding="utf-8-sig", newline="")))
    short = [c for c in rows[0] if c.endswith("Short ID(s)")]
    if len(short) != 1 or {r["Req Set"] for r in rows} != {req_set}:
        sys.exit(f"{path}: not the requirements of {req_set} with one suite's tests")
    out = []
    for r in rows:
        if r["Conformance"] not in ("SHALL", "SHALL NOT") or "Server" not in r["Actors"]:
            continue
        page = r["URL"].split("/")[-1].split("#")[0].removesuffix(".html")
        if not page:
            sys.exit(f"{path}: requirement {r['ID']} has no page in its URL ({r['URL']})")
        if pages is not None and page not in pages:
            continue
        out.append({
            "id": f"{prefix}{page}-{r['ID']}",
            "conformance": r["Conformance"],
            "inferno": one_line(r[short[0]]) or "-",
            "url": r["URL"].strip(),
            "requirement": one_line(r["Requirement"]),
        })
    return out


def read_table():
    with open(TABLE, encoding="utf-8", newline="") as f:
        lines = f.read().split("\n")
    if lines[0].split("\t") != COLUMNS or lines[-1] != "":
        sys.exit(f"{TABLE}: the columns are not {COLUMNS}, or the file doesn't end with a newline")
    rows = []
    for n, line in enumerate(lines[1:-1], 2):
        cells = line.split("\t")
        if len(cells) != len(COLUMNS):
            sys.exit(f"{TABLE}:{n}: {len(cells)} columns, not {len(COLUMNS)}")
        rows.append(dict(zip(COLUMNS, cells)))
    ids = collections.Counter(r["id"] for r in rows)
    twice = [i for i, c in ids.items() if c > 1]
    if twice:
        sys.exit(f"{TABLE}: ids more than once: {twice}")
    return rows


def generate(smart_csv, us_core_csv):
    rows = kit_rows(smart_csv, SMART_SET, "") + kit_rows(us_core_csv, US_CORE_SET, "us-core-", US_CORE_PAGES)
    answers = {r["id"]: r["answer"] for r in read_table()} if os.path.exists(TABLE) else {}
    ids = {r["id"] for r in rows}
    gone = sorted(i for i, a in answers.items() if i not in ids and a)
    if gone:
        sys.exit(f"rows with an answer that the kits' lists no longer have: {gone}. "
                 "Remove them from the table by hand, saying where their requirement went.")
    with open(TABLE, "w", encoding="utf-8", newline="") as f:
        f.write("\t".join(COLUMNS) + "\n")
        for r in rows:
            cells = [r[c] for c in COLUMNS[:-1]] + [answers.get(r["id"], "")]
            if any("\t" in c or "\n" in c for c in cells):
                sys.exit(f"{r['id']}: a tab or a newline in a cell")
            f.write("\t".join(cells) + "\n")
    print(f"{len(rows)} rows ({sum(1 for r in rows if not answers.get(r['id']))} without an answer)")


def na_of(row):
    """What this row may be n/a for: (field or capability, name), or None."""
    named = LISTING.match(row["requirement"])
    if named:
        return ("capability", named.group(1))
    return NA_OF.get(row["id"]) or NA_OF.get(row["id"].rsplit("-", 1)[0])


def declared_tests():
    """Each test function whose doc comment names rows: name -> (where, ids).
    And every function's places by name, to tell a name used twice."""
    declared, places = {}, collections.defaultdict(list)
    for crate in sorted(os.listdir(ROOT)):
        for sub in ("src", "tests"):
            for folder, _, files in os.walk(os.path.join(ROOT, crate, sub)):
                for name in sorted(files):
                    if not name.endswith(".rs"):
                        continue
                    path = os.path.join(folder, name)
                    where = os.path.relpath(path, ROOT)
                    ids = []  # of the comment and attributes above the next fn
                    for n, line in enumerate(open(path, encoding="utf-8"), 1):
                        fn = TEST_FN.match(line)
                        said = DECLARED.match(line)
                        if said:
                            ids += [i.strip() for i in said.group(1).split(",")]
                        elif fn:
                            places[fn.group(1)].append(f"{where}:{n}")
                            if ids:
                                declared[fn.group(1)] = (f"{where}:{n}", ids)
                            ids = []
                        elif not line.lstrip().startswith(("///", "#[")):
                            if ids:
                                sys.exit(f"{where}:{n}: `requirement:` in a comment that isn't a function's")
    return declared, places


def test_results(path):
    """name (the last segment of what cargo prints) -> the results it had."""
    results = collections.defaultdict(list)
    for line in open(path, encoding="utf-8", errors="replace"):
        m = RESULT.match(line)
        if m:
            results[m.group(1).split("::")[-1]].append(m.group(2))
    if not results:
        sys.exit(f"{path}: no test results in it (what `cargo test --all` prints)")
    return results


def inferno_results(paths):
    """test id -> the results it had, over the files."""
    results = collections.defaultdict(list)
    for path in paths:
        found = [r for r in json.load(open(path)) if r.get("test_id")]
        if not found:
            sys.exit(f"{path}: no test results in it (what `inferno execute_script` writes)")
        for r in found:
            results[r["test_id"]].append(r["result"])
    return results


def check(well_known, tests, inferno, page=None):
    rows = read_table()
    ran = inferno_results(inferno) if inferno else None
    declared, places = declared_tests()
    results = test_results(tests) if tests else None
    by_test = collections.defaultdict(list)
    headings = {line.lstrip("#").strip() for line in open(README, encoding="utf-8") if line.startswith("#")}
    document = json.load(open(well_known)) if well_known else None
    wrong, met, kinds = [], [], collections.Counter()
    for r in rows:
        i, answer = r["id"], r["answer"]
        kind = answer.split(" ")[0] if answer else ""
        kinds[kind or "(none)"] += 1
        if not answer:
            wrong.append(f"{i}: no answer")
        elif kind == "planned":
            if answer.split(" ")[1:] not in [[m] for m in MILESTONES]:
                wrong.append(f"{i}: '{answer}' names no milestone ({' '.join(MILESTONES)})")
            elif answer.split(" ")[1] in DONE:
                wrong.append(f"{i}: '{answer}', and that milestone is done")
        elif kind == "n/a":
            met.append(i)
            m = NA.fullmatch(answer)
            if not m:
                wrong.append(f"{i}: '{answer}' is not 'n/a field <name>: <why>' or 'n/a capability <name>: <why>'")
            elif m.groups() != na_of(r):
                may = na_of(r)
                wrong.append(f"{i}: n/a for {' '.join(m.groups())}, which is not what this row depends on "
                             + (f"({' '.join(may)})" if may else "(nothing is listed for it: NA_OF)"))
            elif document is not None:
                what, name = m.groups()
                if what == "field" and name in document:
                    wrong.append(f"{i}: n/a for no '{name}', which the well-known document has")
                if what == "capability" and name in (document.get("capabilities") or []):
                    wrong.append(f"{i}: n/a for no '{name}', which the well-known document lists")
        elif kind == "operator":
            met.append(i)
            heading = answer[len("operator "):].strip()
            if heading not in headings:
                wrong.append(f"{i}: '{answer}': README.md has no heading '{heading}'")
        elif kind == "test":
            met.append(i)
            name = answer[len("test "):]
            by_test[name].append(i)
            if not re.fullmatch(r"[a-z0-9_]+", name):
                wrong.append(f"{i}: '{answer}' is not 'test <the name of a test function>'")
            elif len(places[name]) != 1:
                wrong.append(f"{i}: '{answer}': {len(places[name])} functions of that name "
                             f"({', '.join(places[name]) or 'none'}), not one")
            elif i not in declared.get(name, ("", []))[1]:
                wrong.append(f"{i}: '{answer}': the test's doc comment ({places[name][0]}) "
                             f"has no `requirement: {i}`")
            elif results is not None and (results.get(name) or ["not run"]) != ["ok"]:
                wrong.append(f"{i}: '{answer}': in {tests} the test is "
                             f"{', '.join(results.get(name) or ['not run'])}, not ok once")
        elif kind == "inferno":
            met.append(i)
            test = answer[len("inferno "):]
            if not re.fullmatch(r"[a-z0-9_]+(-[A-Za-z0-9_]+){2,}", test):
                wrong.append(f"{i}: '{answer}' is not 'inferno <a test's whole id, suite-group-...-test>'")
            elif ran is not None and (ran.get(test) or ["not run"]) != ["pass"]:
                wrong.append(f"{i}: '{answer}': in {', '.join(inferno)} the test is "
                             f"{', '.join(ran.get(test) or ['not run'])}, not pass once")
        else:
            wrong.append(f"{i}: '{answer}' is not an answer (planned, n/a, operator, test, inferno)")
    if document is not None and not isinstance(document.get("capabilities"), list):
        wrong.append(f"{well_known}: no list of capabilities: not a well-known SMART configuration")
    for name, (where, ids) in sorted(declared.items()):
        for i in ids:
            if i not in by_test.get(name, []):
                wrong.append(f"{where}: {name} says `requirement: {i}`, and that row isn't answered 'test {name}'")
        if len(ids) > MOST_ROWS or len(ids) != len(set(ids)):
            wrong.append(f"{where}: {name} names {len(ids)} rows: at most {MOST_ROWS}, each once")
    listed = json.load(open(BASELINE))["answered"]
    if listed != sorted(set(listed)):
        wrong.append(f"{BASELINE}: not sorted, or an id twice")
    for i in sorted(set(listed) - set(met)):
        wrong.append(f"{i}: listed as answered ({os.path.basename(BASELINE)}), and now planned, unanswered or gone")
    for i in sorted(set(met) - set(listed)):
        wrong.append(f"{i}: answered, and not in {os.path.basename(BASELINE)} (add it in the same change)")
    for w in wrong:
        print(w)
    counts = ", ".join(f"{c} {k}" for k, c in sorted(kinds.items()))
    how = f"compared with {well_known}" if well_known else "form only, no well-known document given"
    passed = f"each ran and passed in {tests}" if tests else "against the source only, no test results given"
    by_kit = f"each passed in {', '.join(inferno)}" if inferno else "form only, no Inferno results given"
    print(f"{len(rows)} rows: {counts}. n/a rows: {how}. test rows: {passed}. inferno rows: {by_kit}.")
    if wrong:
        sys.exit(f"{len(wrong)} wrong")
    # For the conformance page of sazare.dev: how the rows are answered,
    # written only by a check that found nothing wrong.
    if page:
        with open(page, "w") as f:
            json.dump({"rows": len(rows), "answers": dict(sorted(kinds.items()))}, f, indent=1)


if __name__ == "__main__":
    args = sys.argv[1:]
    if len(args) == 3 and args[0] == "generate":
        generate(args[1], args[2])
    elif args[:1] == ["check"] and len(args) % 2 == 1:
        given = collections.defaultdict(list)
        for option, value in zip(args[1::2], args[2::2]):
            given[option].append(value)
        if set(given) - {"--well-known", "--tests", "--inferno", "--page"} or any(len(given[o]) > 1 for o in ("--well-known", "--tests", "--page")):
            sys.exit(__doc__)
        check((given["--well-known"] or [None])[0], (given["--tests"] or [None])[0], given["--inferno"], (given["--page"] or [None])[0])
    else:
        sys.exit(__doc__)
