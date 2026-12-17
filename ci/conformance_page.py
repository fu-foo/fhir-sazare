#!/usr/bin/env python3
"""The conformance page of sazare.dev, from CI's results.

  ci/conformance_page.py RUNS_JSON ARTIFACTS_DIR OUT_HTML

RUNS_JSON describes the runs the results come from:
  {"ci": {"url", "sha", "date", "version"}, "inferno": {...}, "smart": {...}}
ARTIFACTS_DIR holds what they uploaded (`gh run download -p 'conformance-*'`):
  conformance-validator-<version>/validator-compare.json (ci/validator_compare.py)
  conformance-inferno-<label>/inferno-<label>.json       (ci/inferno_summary.py)
  conformance-smart/smart-groups.json, smart-requirements.json
                                                         (ci/inferno_tokens.py, ci/smart_requirements.py)
  conformance-upgrade/upgrade.ndjson                     (ci/upgrade_check.py)
  conformance-search-<hapi>/search-r4.json, search-synthea.json, search-corpus.json
                                                         (ci/search_compare.py, ci/search_corpus.py)

Nothing on the page is written by hand: a number that isn't in a result
isn't on the page. A result missing is an error, not a page without it.
"""
import glob
import html
import json
import os
import sys

REPO = "https://github.com/fu-foo/fhir-sazare"


def one(pattern):
    found = glob.glob(pattern)
    if len(found) != 1:
        sys.exit(f"expected one {pattern}, found {found}")
    return found[0]


def e(x):
    return html.escape(str(x))


def run_line(run):
    return (f'sazare {e(run["version"])} at <a href="{REPO}/commit/{e(run["sha"])}"><code>{e(run["sha"][:7])}</code></a>, '
            f'<a href="{e(run["url"])}">CI run</a> of {e(run["date"][:10])}')


def validator_section(art, run):
    path = one(os.path.join(art, "conformance-validator-*", "validator-compare.json"))
    v = json.load(open(path))
    first = ["example", "element controls", "element pairs"]
    rows = sorted(v["rows"], key=lambda r: (first.index(r["kind"]) if r["kind"] in first else len(first), r["kind"]))
    total = lambda key: sum(r[key] for r in rows)
    out = [f'<h2 id="validator">Writes and the HL7 FHIR validator</h2>',
           f'<p class="run">HL7 validator {e(v["validator"])}; {run_line(run)}.</p>',
           "<p>The R4 examples, copies of them broken on purpose, and every pair of narrative elements, each checked by "
           f"the validator and sent to sazare by each of {len(v['write_paths'])} write paths "
           f"({', '.join(e(p) for p in v['write_paths'])}). "
           + ("They agreed on every file." if v["disagree"] == 0 else f"They disagreed on {v['disagree']} files.")
           + "</p>",
           '<div class="scroll"><table><thead><tr><th>kind</th><th>both accept</th><th>both refuse</th>'
           "<th>only sazare refuses</th><th>only the validator refuses</th></tr></thead><tbody>"]
    for r in rows:
        out.append(f'<tr><td>{e(r["kind"])}</td><td>{r["both_accept"]}</td><td>{r["both_refuse"]}</td>'
                   f'<td>{r["only_sazare_refuses"]}</td><td>{r["only_validator_refuses"]}</td></tr>')
    out.append(f'<tr class="total"><td>all</td><td>{total("both_accept")}</td><td>{total("both_refuse")}</td>'
               f'<td>{total("only_sazare_refuses")}</td><td>{total("only_validator_refuses")}</td></tr>')
    out.append("</tbody></table></div>")
    out.append(f'<p>sazare refuses what the validator accepts: {v["sazare_only"]}. A broken copy or pair the validator '
               f'refuses that sazare accepts: {v["missed"]}. Write paths that disagree: {v["disagree"]}.</p>')
    n = v["only_validator_examples"]
    messages = v["only_validator_by_message"]
    out.append(f"<p>The validator alone refuses {n} of the examples: what sazare doesn't check. CI fails if that "
               f"number grows. Its messages about them, {len(messages)} kinds"
               + (f", the {25} most frequent" if len(messages) > 25 else "")
               + ", each with how many examples it is in and one of its texts:</p>")
    out.append('<ul class="messages">' + "".join(
        f"<li>{m['examples']} × {e(m['message'])}" + (f" <code>{e(m['id'])}</code>" if m["id"] else "") + "</li>"
        for m in messages[:25]) + "</ul>")
    out.append(f'<p>How: <a href="{REPO}/blob/main/ci/validator_compare.py"><code>ci/validator_compare.py</code></a>.</p>')
    return "\n".join(out)


def inferno_section(art, run):
    out = ['<h2 id="us-core">US Core (Inferno)</h2>', f'<p class="run">{run_line(run)}.</p>',
           "<p>The US Core FHIR API group of the Inferno US Core Test Kit, against sazare loaded with the "
           "US Core examples, with no credentials asked. The same group with a token, and the SMART App Launch "
           'groups, are <a href="#smart">below</a>.</p>',
           '<div class="scroll"><table><thead><tr><th>suite</th><th>test kit</th><th>tests</th><th>passed</th>'
           "<th>not passed</th></tr></thead><tbody>"]
    notes = []
    paths = sorted(glob.glob(os.path.join(art, "conformance-inferno-*", "inferno-*.json")), reverse=True)
    if not paths:
        sys.exit("no Inferno results")
    for path in paths:
        s = json.load(open(path))
        tests = sum(s["tests"].values())
        passed = s["tests"].get("pass", 0)
        out.append(f'<tr><td><code>{e(s["suite"])}</code></td><td>{e(s["kit_version"])}</td><td>{tests}</td>'
                   f"<td>{passed}</td><td>{tests - passed}</td></tr>")
        for t in s["not_passed"]:
            why = f' — {e(t["why"])}' if t.get("why") else ""
            notes.append(f'<li><code>{e(s["suite"])}</code> {e(t["id"])} {e(t["title"])}: {e(t["result"])}{why}</li>')
    out.append("</tbody></table></div>")
    if notes:
        out.append("<p>Not passed, each with its cause. CI fails on a test not passed that isn't listed with one, "
                   f'and on one listed that now passes (<a href="{REPO}/blob/main/ci/inferno_summary.py">'
                   "<code>ci/inferno_summary.py</code></a>, <code>KNOWN</code>):</p><ul>" + "".join(notes) + "</ul>")
    out.append(f'<p>How: <a href="{REPO}/blob/main/.github/workflows/inferno.yml"><code>inferno.yml</code></a>.</p>')
    return "\n".join(out)


def smart_section(art, run):
    """SMART App Launch: Inferno's groups against sazare's own authorization
    server, and how the requirements are answered."""
    groups_path = os.path.join(art, "conformance-smart", "smart-groups.json")
    rows_path = os.path.join(art, "conformance-smart", "smart-requirements.json")
    if not (os.path.exists(groups_path) and os.path.exists(rows_path)):
        sys.exit("no SMART App Launch results")
    groups, rows = json.load(open(groups_path)), json.load(open(rows_path))
    if not groups:
        sys.exit("SMART App Launch results with no group in them")
    out = ['<h2 id="smart">SMART App Launch (Inferno)</h2>', f'<p class="run">{run_line(run)}.</p>',
           "<p>Inferno's SMART App Launch Test Kit and US Core Test Kit against sazare's built-in authorization "
           "server, over TLS. Inferno is the app; the person at the browser (login, consent, the launch page) is a "
           f'script that makes the browser\'s requests (<a href="{REPO}/blob/main/ci/inferno_launch.py">'
           "<code>ci/inferno_launch.py</code></a>). The pages themselves are walked through in Firefox and Chrome "
           f'by another job (<a href="{REPO}/blob/main/ci/authorization_walk.py"><code>ci/authorization_walk.py</code></a>).</p>',
           '<div class="scroll"><table><thead><tr><th>kit</th><th>group</th><th>tests</th><th>passed</th>'
           "<th>skipped</th><th>not passed</th></tr></thead><tbody>"]
    notes = []
    for g in groups:
        tests = sum(g["tests"].values())
        passed, skipped = g["tests"].get("pass", 0), g["tests"].get("skip", 0)
        out.append(f'<tr><td>{e(g["kit"])}</td><td>{e(g["group"])}</td><td>{tests}</td><td>{passed}</td>'
                   f"<td>{skipped}</td><td>{tests - passed - skipped}</td></tr>")
        for t in g["not_passing"]:
            why = f' — {e(t["why"])}' if t.get("why") else ""
            notes.append(f'<li>{e(g["kit"])}, {e(g["group"])}: <code>{e(t["test"])}</code>: {e(t["result"])}{why}</li>')
    out.append("</tbody></table></div>")
    if notes:
        out.append("<p>Not passed or skipped, each with its cause. CI fails on a test that ends otherwise than listed, "
                   f'one listed that now passes among them (<a href="{REPO}/blob/main/ci/inferno_tokens.py">'
                   "<code>ci/inferno_tokens.py</code></a>):</p><ul>" + "".join(notes) + "</ul>")
    answers = rows["answers"]
    names = {"test": "met by a test of sazare's that names the row", "inferno": "met by a test of Inferno's",
             "n/a": "not applicable, with the capability or field it would go with",
             "operator": "asked of whoever runs the server, and said in the README", "planned": "not met yet"}
    unknown = sorted(set(answers) - set(names))
    if unknown:
        sys.exit(f"SMART requirements answered in a way this page has no words for: {unknown}")
    out.append(f'<p>The requirements SMART App Launch 2.2 and US Core 8 make of a server that authorizes, row by row '
               f'(<a href="{REPO}/blob/main/ci/smart_requirements.tsv"><code>ci/smart_requirements.tsv</code></a>, from the '
               f"lists Inferno's kits are built from): {rows['rows']} rows.</p><ul>"
               + "".join(f"<li>{answers[k]} {e(names[k])}</li>" for k in names if answers.get(k)) + "</ul>")
    out.append(f'<p>How: <a href="{REPO}/blob/main/.github/workflows/inferno-tokens.yml"><code>inferno-tokens.yml</code></a>, '
               f'<a href="{REPO}/blob/main/design/smart-authorization.md">the design</a>.</p>')
    return "\n".join(out)


LIST_NAMES = {"KNOWN_HAPI_DIFFS": "HAPI's", "KNOWN_SPEC_READINGS": "a reading of search.html",
              "KNOWN_SAZARE_DEFECTS": "sazare's defects"}
SEARCH_COLUMNS = [("searches", "searches"), ("checked: same as HAPI", "same as HAPI"),
                  ("checked: known answer", "the known answer"), ("same, none", "both none"),
                  ("listed: HAPI's", "listed"), ("listed: sazare defect", "sazare's defect"),
                  ("not listed", "not listed")]


def search_table(summary):
    out = ['<div class="scroll"><table><thead><tr><th>form</th>'
           + "".join(f"<th>{e(label)}</th>" for _, label in SEARCH_COLUMNS) + "</tr></thead><tbody>"]
    types = ["string", "token", "reference", "date", "number", "quantity", "uri"]
    order = lambda k: (types.index(k.split()[0]) if k.split()[0] in types else len(types), k.split()[0], len(k.split()) > 1, k)  # noqa: E731
    for kind, row in sorted(summary["rows"].items(), key=lambda kv: order(kv[0])):
        out.append(f"<tr><td>{e(kind)}</td>" + "".join(f"<td>{row.get(k, 0)}</td>" for k, _ in SEARCH_COLUMNS) + "</tr>")
    total = {k: sum(r.get(k, 0) for r in summary["rows"].values()) for k, _ in SEARCH_COLUMNS}
    out.append('<tr class="total"><td>all</td>' + "".join(f"<td>{total[k]}</td>" for k, _ in SEARCH_COLUMNS) + "</tr>")
    out.append("</tbody></table></div>")
    return out, total


def search_section(art, run):
    r4 = json.load(open(one(os.path.join(art, "conformance-search-*", "search-r4.json"))))
    synthea = json.load(open(one(os.path.join(art, "conformance-search-*", "search-synthea.json"))))
    corpus = json.load(open(one(os.path.join(art, "conformance-search-*", "search-corpus.json"))))
    out = ['<h2 id="search">Search, against HAPI FHIR and search.html</h2>', f'<p class="run">HAPI FHIR '
           f'{e(r4["hapi"])}; {run_line(run)}.</p>',
           "<p>The R4 examples loaded into sazare and into HAPI FHIR; a search for every parameter both list, with "
           "values found in the data, as written and in their other forms (modifiers, a token's code or system "
           "alone), chains, <code>_has</code>, includes and sorts; the ids of the matches compared over every page. "
           "Where the answer follows from the data (a reference as written, <code>:missing</code>, an include, a "
           "sort's order, a prefix's range rule), both servers are checked against it. A difference is listed "
           "with why: HAPI's, or a reading where search.html says two things.</p>"]
    table, total = search_table(r4)
    out += table
    checked = total["checked: same as HAPI"] + total["checked: known answer"]
    out.append(f"<p>Checked: {checked} of {total['searches']}. Differences: {r4['differences']}, "
               f"{r4['differences'] - r4['not_listed']} of them listed"
               + "".join(f"; {LIST_NAMES.get(k, e(k))} {n}" for k, n in sorted(r4["listed"].items()))
               + f". Listed as sazare's defects: {total['listed: sazare defect']}. Not listed: {r4['not_listed']}.</p>")
    table, total = search_table(synthea)
    out.append(f"<p>Synthea's patients (a pinned release, seed and date): per patient, their resources over every "
               f"page, <code>_revinclude</code>, a chain, <code>_has</code> and a sort. Differences: "
               f"{synthea['differences']}, not listed: {synthea['not_listed']}.</p>")
    out += table
    sazare_agrees = sum(r.get("sazare agrees", 0) for r in corpus["rows"].values())
    out.append(f"<p>The range rules apart, against a reference written from search.html (its examples its first "
               f"tests; where search.html says two things, the reading taken is listed): a boundary corpus of "
               f"{corpus['searches']} searches — dates at every precision with offsets, instants, Periods and Timings, "
               f"numbers and quantities at their implied ranges, strings with case, accents and punctuation — with "
               f"every prefix and string modifier. sazare answers {sazare_agrees} of them as the reference does "
               f"(differing: {corpus['sazare_differs']}; CI fails on any). HAPI FHIR, loaded the same, answers "
               f"{corpus['hapi_differs']} otherwise: its readings and its limits (it keeps a number to two decimal "
               f"places, has no <code>ap</code> on dates), reported, not failed on.</p>")
    out.append(f'<p>How: <a href="{REPO}/blob/main/ci/search_compare.py"><code>ci/search_compare.py</code></a>, '
               f'<a href="{REPO}/blob/main/ci/search_reference.py"><code>ci/search_reference.py</code></a> (the readings '
               f'in <code>READINGS</code>), <a href="{REPO}/blob/main/ci/search_corpus.py"><code>ci/search_corpus.py</code></a>, '
               f'<a href="{REPO}/blob/main/design/search-compare.md">the design</a>.</p>')
    return "\n".join(out)


def upgrade_section(art, run):
    path = one(os.path.join(art, "conformance-upgrade", "upgrade.ndjson"))
    done = [json.loads(line) for line in open(path) if line.strip()]
    if not done or any(not d["from"] for d in done):
        sys.exit(f"upgrade results without versions: {done}")
    versions = sorted({d["from"] for d in done}, key=lambda v: [int(x) for x in v.split(".")])
    return "\n".join([
        '<h2 id="upgrades">Upgrades</h2>', f'<p class="run">{run_line(run)}.</p>',
        f"<p>Data written by each of these releases, opened by this one: {', '.join(e(v) for v in versions)}. "
        "Each time, the stored resources, their history and the answers to a set of searches are compared "
        "before and after, and the old release's store is checked read-only first.</p>",
        f'<p>How: <a href="{REPO}/blob/main/ci/upgrade_check.py"><code>ci/upgrade_check.py</code></a>.</p>'])


def page(runs, art):
    body = "\n\n".join([validator_section(art, runs["ci"]), search_section(art, runs["ci"]),
                        inferno_section(art, runs["inferno"]), smart_section(art, runs["smart"]),
                        upgrade_section(art, runs["ci"])])
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Conformance — sazare</title>
<meta name="description" content="What CI shows about sazare: its write checks against the HL7 FHIR validator, its search against HAPI FHIR and a reference from search.html, the Inferno US Core and SMART App Launch results, the upgrades tested.">
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<link rel="stylesheet" href="/style.css">
</head>
<body>
<main>
<header>
  <a href="/"><img src="/favicon.svg" alt=""></a>
  <div>
    <h1><a href="/">sazare</a></h1>
    <p class="tagline">Conformance: what CI shows.</p>
  </div>
</header>

<p>Each number here comes from the last successful CI run on main, generated from its results when it finishes;
none is written by hand.</p>

{body}

<footer>
  <a href="/">sazare.dev</a> · <a href="{REPO}">github.com/fu-foo/fhir-sazare</a>
</footer>
</main>
</body>
</html>
"""


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    runs = json.load(open(sys.argv[1]))
    out = page(runs, sys.argv[2])
    os.makedirs(os.path.dirname(sys.argv[3]), exist_ok=True)
    open(sys.argv[3], "w").write(out)
