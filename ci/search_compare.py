#!/usr/bin/env python3
"""Compare sazare's search with HAPI FHIR's (design/search-compare.md, milestone 1).

  python3 ci/search_compare.py load <r4-examples.ndjson> <sazare base> <hapi base> <out dir>
      PUT each example into sazare, then into HAPI (conformance resources and
      Subscriptions left out); what either refuses is left out of both and
      listed. Also loads a few resources of its own (values search escapes).
  python3 ci/search_compare.py compare <search-parameters.json> <sazare base> <hapi base> <out dir> [baseline.json]
      build searches from the loaded data — every parameter both servers list,
      for each resource type, with values found in the data — send each to both,
      follow every page, and compare the ids of the matches; report. Exit 1 on a
      difference not listed below, a listed one that no longer occurs, a page
      check that fails, or fewer searches compared than the baseline (a ratchet).

What is compared is the set of `search.mode = match` ids over all pages, never
totals. The values searched are found with a small reading of each
parameter's expression (paths, `as`/`ofType`, `where(resolve() is T)`); it only
chooses what to search — the verdict is the two servers' answers — and a
parameter it finds nothing for is reported with zero searches, not dropped.
"""
import collections
import decimal
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import validator_compare as vc  # noqa: E402  (CONFORMANCE: the types left out)

# Not loaded: conformance resources (HAPI activates a SearchParameter it
# stores, which would change what it searches), Subscriptions (both servers
# would start delivering to the examples' endpoints).
LEFT_OUT = vc.CONFORMANCE | {"Subscription"}
TYPES = ("token", "string", "reference", "date", "number", "quantity")
COMMON = {"_id": "token", "_tag": "token", "_security": "token", "_profile": "uri"}
PER_PARAM = 3  # values searched per (resource type, parameter)

# Differences explained, each with why. A difference matching none fails; an
# entry matching nothing fails too (the list is kept current).
#
# HAPI's: where the specification says one thing and HAPI does another, or a
# consequence of how HAPI is configured here (ci/hapi/application.yaml).
KNOWN_HAPI_DIFFS = {
    # A rule, not a search: HAPI indexes a reference only to a resource it
    # holds (no placeholders, §6 of the design), so a search for a reference
    # to one not loaded finds nothing on HAPI. sazare matches the reference
    # as written, which is what search.html asks ("[parameter]=[type]/[id]
    # the logical [id] of a resource of a specified type").
    "dangling-reference": "a reference to a resource not loaded: HAPI doesn't index it",
    "RiskAssessment?probability=0.000168": "0.000168 has three significant figures: "
        "search.html, number: \"[parameter]=100 ... searching for values in the range [99.5 ... 100.5)\"; "
        "RiskAssessment/genetic holds 0.000168, which HAPI doesn't find",
    "RiskAssessment?probability=0.001089": "as 0.000168: RiskAssessment/genetic holds 0.001089",
}
# HAPI against the known answer of the comparison's own resources.
KNOWN_HAPI_EXPECTED = {
    r"Patient?family=Back\\Slash": r"HAPI finds nothing for an escaped backslash in a string (search.html, "
                                    r"Escaping: '\\' is a backslash); in a token (identifier=...|a\\b) it does",
}
KNOWN_HAPI_DIFFS.update(KNOWN_HAPI_EXPECTED)

# Where search.html says two things or leaves the choice to the system: the
# reading sazare takes (design/search-compare.md, §1). None differs from HAPI
# yet: dates without a zone are read as UTC on both sides here (HAPI runs with
# TZ=UTC; the design, §10.3); milestone 2's reference checks the readings.
KNOWN_SPEC_READINGS = {}
# sazare's defects, found by this comparison: to be fixed, not to stay.
KNOWN_SAZARE_DEFECTS = {
    # A rule: a value with \, or \| (search.html, "Escaping Search
    # Parameters") is split on every comma and bar (index_v2.rs).
    "escape": "escapes not honoured",
    # Hand-written definitions (search_param_registry.rs) take precedence over
    # the R4 expressions and leave parts of them out.
    "DocumentReference?identifier=urn:ietf:rfc:3986|urn:oid:1.3.6.1.4.1.21367.2005.3.7":
        "DocumentReference.masterIdentifier left out (hand-written definition)",
    "Observation?combo-code=urn:oid:2.16.840.1.113883.6.24|131389":
        "Observation.component.code left out (hand-written definition)",
    "Organization?name=ABC Insurance": "Organization.alias left out (hand-written definition)",
    "Procedure?date=ge2013-03-24T09:30:10+01:00": "Procedure.performedPeriod left out (hand-written definition)",
    # A Period with an end and no start ("Implicitly, a missing lower
    # boundary is 'less than' any actual date") is found by no date search.
    "CarePlan?date=ge2011-06-26": "a Period with only an end (CarePlan/example) isn't found",
    "CarePlan?date=ge2013-01-01T10:30:00+00:00": "a Period with only an end (CarePlan/example) isn't found; "
        "CarePlan/f002 likewise",
    "CarePlan?date=ge2013-04-14": "a Period with only an end isn't found (CarePlan/example, f002, gpvisit, preg)",
    # Timing: "only the outer limits matter" — its boundsPeriod isn't indexed.
    "CarePlan?activity-date=ge2012-07-23": "a Timing's bounds aren't indexed (CarePlan/preg)",
    "CarePlan?activity-date=ge2013-01-01T10:38:00+00:00": "a Timing's bounds aren't indexed (CarePlan/preg)",
    # "Date parameters may be used with ... date, dateTime, instant, Period,
    # Timing": scheduledString is none of them, but is indexed as a date.
    "CarePlan?activity-date=2011-06-27T09:30:10+01:00": "a string (scheduledString) indexed as a date",
}

# Resources of the comparison's own: values with the characters search escapes
# (search.html, "Escaping Search Parameters"), and a control without them.
OWN = [
    {"resourceType": "Patient", "id": "sc-plain", "name": [{"family": "Smith"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a"}]},
    {"resourceType": "Patient", "id": "sc-comma", "name": [{"family": "Smith,Jr"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a,b"}]},
    {"resourceType": "Patient", "id": "sc-bar", "name": [{"family": "Bar|Pipe"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a|b"}]},
    {"resourceType": "Patient", "id": "sc-dollar", "name": [{"family": "Dollar$Sign"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a$b"}]},
    {"resourceType": "Patient", "id": "sc-backslash", "name": [{"family": "Back\\Slash"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a\\b"}]},
]


def request(method, url, body=None):
    data = None if body is None else (body if isinstance(body, str) else json.dumps(body)).encode()
    req = urllib.request.Request(url, data=data, method=method, headers={
        "Accept": "application/fhir+json", "Content-Type": "application/fhir+json"})
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            raw = r.read()
            return r.status, json.loads(raw, parse_float=decimal.Decimal) if raw else None
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            return e.code, json.loads(raw)
        except ValueError:
            return e.code, None


def why(status, body):
    if isinstance(body, dict) and body.get("resourceType") == "OperationOutcome":
        return f"{status} " + "; ".join(i.get("diagnostics", "") for i in body.get("issue", []))[:300]
    return str(status)


# --- load ---------------------------------------------------------------------

def load(ndjson, sazare, hapi, out):
    os.makedirs(out, exist_ok=True)
    loaded, refused = [], {"sazare": [], "hapi": []}
    # Sent as written, so a number keeps its precision (5.40 is not 5.4).
    lines = [line.strip() for line in open(ndjson)] + [json.dumps(r) for r in OWN]
    for line in lines:
        r = json.loads(line)
        rt, rid = r.get("resourceType"), r.get("id")
        if rt in LEFT_OUT or not rid:
            continue
        s, b = request("PUT", f"{sazare}/{rt}/{rid}", line)
        if s >= 300:
            refused["sazare"].append((f"{rt}/{rid}", why(s, b)))
            continue
        s, b = request("PUT", f"{hapi}/{rt}/{rid}", line)
        if s >= 300:
            refused["hapi"].append((f"{rt}/{rid}", why(s, b)))
            request("DELETE", f"{sazare}/{rt}/{rid}")
            continue
        loaded.append(line)
    reindex(hapi)
    with open(os.path.join(out, "loaded.ndjson"), "w") as f:
        for line in loaded:
            f.write(line + "\n")
    json.dump(refused, open(os.path.join(out, "refused.json"), "w"), indent=1, ensure_ascii=False)
    print(f"{len(loaded)} loaded into both; refused by sazare {len(refused['sazare'])}, by HAPI {len(refused['hapi'])} "
          f"(left out of both: {out}/refused.json)")


def reindex(hapi):
    """HAPI indexes a reference only to a resource it holds when the reference is
    written (no placeholders, §6): one to an example loaded later isn't searchable
    until reindexed. sazare indexes the reference as written."""
    s, b = request("POST", f"{hapi}/$reindex", {"resourceType": "Parameters"})
    m = re.search(r"_jobId=([\w-]+)", json.dumps(b))
    if s >= 300 or not m:
        sys.exit(f"HAPI $reindex: {why(s, b)}")
    for _ in range(600):
        s, b = request("GET", f"{hapi}/$hapi.fhir.reindex-status?_jobId={m.group(1)}")
        text = json.dumps(b)
        if "Total Resources Changed" in text:
            return
        if "FAILED" in text or "ERRORED" in text:
            sys.exit(f"HAPI $reindex failed: {text[:500]}")
        import time
        time.sleep(1)
    sys.exit("HAPI $reindex didn't finish in 10 minutes")


# --- values -------------------------------------------------------------------

def parts(expression, rt):
    """The paths of an expression that start at `rt`: [(segments, type, target)]."""
    out = []
    for part in split_top(expression, "|"):
        p = part.strip()
        while p.startswith("(") and p.endswith(")") and balanced(p[1:-1]):
            p = p[1:-1].strip()
        target = None
        m = re.search(r"\.where\(resolve\(\) is (\w+)\)", p)
        if m:
            target, p = m.group(1), p.replace(m.group(0), "")
        ty = None
        m = re.fullmatch(r"(.+?)\s+as\s+(\w+)", p) or re.fullmatch(r"(.+?)\.as\((\w+)\)", p) \
            or re.fullmatch(r"(.+?)\.ofType\((\w+)\)", p)
        if m:
            p, ty = m.group(1).strip(), m.group(2)
        if not re.fullmatch(r"[A-Za-z]+(\.[A-Za-z]+)*", p):
            continue  # a function this reading doesn't follow: nothing found by it
        segs = p.split(".")
        if segs[0] != rt:
            continue
        out.append((segs[1:], ty, target))
    return out


def split_top(s, sep):
    out, depth, cur = [], 0, ""
    for c in s:
        depth += c == "("
        depth -= c == ")"
        if c == sep and depth == 0:
            out.append(cur)
            cur = ""
        else:
            cur += c
    return out + [cur]


def balanced(s):
    d = 0
    for c in s:
        d += (c == "(") - (c == ")")
        if d < 0:
            return False
    return d == 0


def walk(node, segs, ty):
    if not segs:
        yield node
        return
    for item in node if isinstance(node, list) else [node]:
        if not isinstance(item, dict):
            continue
        seg, rest = segs[0], segs[1:]
        keys = [seg] if seg in item else []
        if not rest and ty:
            keys = [seg + ty[0].upper() + ty[1:]] if seg + ty[0].upper() + ty[1:] in item else []
        elif not keys:  # a choice reached without `as`: every type of it
            keys = [k for k in item if k.startswith(seg) and k[len(seg):][:1].isupper()]
        for k in keys:
            v = item[k]
            for x in v if isinstance(v, list) else [v]:
                yield from walk(x, rest, ty)


def escape(v):
    return v.replace("\\", "\\\\").replace(",", "\\,").replace("|", "\\|").replace("$", "\\$")


def search_values(kind, v, target):
    """What to search for a value found by a parameter of `kind`."""
    if kind == "token":
        if isinstance(v, bool):
            return ["true" if v else "false"]
        if isinstance(v, str):
            return [escape(v)]
        if isinstance(v, dict):
            codings = v.get("coding", [v] if "code" in v else [])
            if codings:
                return [f"{escape(c['system'])}|{escape(c['code'])}" if c.get("system") else escape(c["code"])
                        for c in codings if isinstance(c.get("code"), str)]
            if isinstance(v.get("value"), str):
                if v.get("system") in ("phone", "fax", "email", "pager", "url", "sms", "other"):
                    return [escape(v["value"])]  # a ContactPoint: by its value
                return [f"{escape(v['system'])}|{escape(v['value'])}" if v.get("system") else escape(v["value"])]
        return []
    if kind == "string":
        if isinstance(v, str):
            return [escape(v)]
        if isinstance(v, dict):
            out = []
            for k in ("family", "text", "city", "state", "postalCode", "country"):
                if isinstance(v.get(k), str):
                    out.append(escape(v[k]))
            for k in ("given", "line"):
                if isinstance(v.get(k), list) and v[k] and isinstance(v[k][0], str):
                    out.append(escape(v[k][0]))
            return out[:1]
        return []
    if kind == "reference":
        ref = v.get("reference") if isinstance(v, dict) else None
        if isinstance(ref, str) and re.fullmatch(r"[A-Z][A-Za-z]+/[A-Za-z0-9\-.]{1,64}", ref):
            return [ref]
        return []
    if kind == "date":
        if isinstance(v, str) and re.match(r"\d{4}", v):
            return [v]
        if isinstance(v, dict) and isinstance(v.get("start"), str):
            return ["ge" + v["start"]]
        return []
    if kind == "number":
        if isinstance(v, (int, decimal.Decimal)) and not isinstance(v, bool):
            return [str(v)]
        return []
    if kind == "quantity":
        if isinstance(v, dict) and isinstance(v.get("value"), (int, decimal.Decimal)):
            n = str(v["value"])
            if v.get("system") and v.get("code"):
                return [f"{n}|{escape(v['system'])}|{escape(v['code'])}"]
            return [n]
        return []
    return []


def capability(base):
    s, cs = request("GET", f"{base}/metadata")
    out = {}
    for r in cs["rest"][0]["resource"]:
        out[r["type"]] = {p["name"]: p["type"] for p in r.get("searchParam", [])}
    return out


def build(defs, loaded, sazare, hapi):
    """Searches: [(rt, name, kind, value)] and, per (rt, name), why none."""
    by_type = collections.defaultdict(list)
    for r in loaded:
        by_type[r["resourceType"]].append(r)
    sp = {}
    for e in json.load(open(defs))["entry"]:
        p = e["resource"]
        for b in p.get("base", []):
            sp[(b, p["code"])] = p
    caps = capability(sazare), capability(hapi)
    searches, empty = [], {}
    for rt in sorted(by_type):
        names = set(caps[0].get(rt, {})) & set(caps[1].get(rt, {}))
        for name in sorted(names | set(COMMON)):
            kind = caps[0].get(rt, {}).get(name) or COMMON.get(name)
            if kind not in TYPES:
                continue
            found = []
            for r in by_type[rt]:
                if name == "_id":
                    vals = [r["id"]]
                elif name in ("_tag", "_security"):
                    vals = [x for c in r.get("meta", {}).get(name[1:], []) for x in search_values("token", c, None)]
                elif (rt, name) in sp and sp[(rt, name)].get("expression"):
                    vals = []
                    for segs, ty, target in parts(sp[(rt, name)]["expression"], rt):
                        for v in walk(r, segs, ty):
                            if target and kind == "reference":
                                ref = v.get("reference", "") if isinstance(v, dict) else ""
                                if not ref.startswith(target + "/"):
                                    continue
                            vals += search_values(kind, v, target)
                else:
                    vals = []
                found += [v for v in vals if v not in found]
            if not found:
                empty[f"{rt}?{name}"] = kind
                continue
            pick = sorted(found)
            chosen = [pick[0], pick[len(pick) // 2], pick[-1]][:PER_PARAM]
            for v in dict.fromkeys(chosen):
                searches.append((rt, name, kind, v))
    return searches, empty


def own_searches():
    """The comparison's own resources, always searched, each with the answer
    search.html gives: an escaped value finds the resource holding it
    ("\\," is a comma, "\\\\" a backslash...); `family=Smith` finds Smith and
    Smith,Jr (a string matches from its start)."""
    out = []
    for r in OWN:
        family = r["name"][0]["family"]
        expected = {x["id"] for x in OWN if x["name"][0]["family"].lower().startswith(family.lower())}
        out.append(("Patient", "family", "string", escape(family), expected))
        i = r["identifier"][0]
        out.append(("Patient", "identifier", "token", f"{i['system']}|{escape(i['value'])}", {r["id"]}))
    return out


# --- compare ------------------------------------------------------------------

PAGE = 100  # both servers' default page size (ci/hapi/application.yaml)


def all_ids(base, rt, query):
    """The ids of the matches over every page, or an error. Every page but
    the last holds a full page of matches (includes don't count)."""
    url = f"{base}/{rt}?{query}"
    ids, seen_pages = [], 0
    while url:
        s, b = request("GET", url)
        if s != 200 or not isinstance(b, dict) or b.get("resourceType") != "Bundle":
            return None, why(s, b)
        page = [e["resource"]["id"] for e in b.get("entry", []) if e.get("search", {}).get("mode", "match") == "match"]
        ids += page
        url = next((l["url"] for l in b.get("link", []) if l["relation"] == "next"), None)
        if url and len(page) != PAGE:
            return None, f"a page with {len(page)} matches before the last (a full page is {PAGE})"
        seen_pages += 1
        if seen_pages > 200:
            return None, "more than 200 pages"
    dup = [i for i, n in collections.Counter(ids).items() if n > 1]
    if dup:
        return None, f"ids twice across pages: {dup[:5]}"
    return set(ids), None


def explain(d, loaded):
    """Which listed difference explains `d`: (list name, key), or None."""
    search = d["search"]
    value = search.split("=", 1)[1]
    if d.get("wrong") == "HAPI":
        return ("KNOWN_HAPI_DIFFS", search) if search in KNOWN_HAPI_EXPECTED else None
    if d.get("wrong") == "sazare":
        return ("KNOWN_SAZARE_DEFECTS", "escape") if re.search(r"\\[,|$\\]", value) else None
    for name, known in (("KNOWN_HAPI_DIFFS", KNOWN_HAPI_DIFFS), ("KNOWN_SPEC_READINGS", KNOWN_SPEC_READINGS),
                        ("KNOWN_SAZARE_DEFECTS", KNOWN_SAZARE_DEFECTS)):
        if search in known:
            return name, search
    if d["kind"] == "reference" and value not in loaded and d.get("only HAPI") == []:
        return "KNOWN_HAPI_DIFFS", "dangling-reference"
    if re.search(r"\\[,|$\\]", value) and d.get("only sazare") == []:
        return "KNOWN_SAZARE_DEFECTS", "escape"
    return None


def compare(defs, sazare, hapi, out, baseline=None):
    lines = [json.loads(line, parse_float=decimal.Decimal) for line in open(os.path.join(out, "loaded.ndjson"))]
    loaded = {f"{r['resourceType']}/{r['id']}" for r in lines}
    searches, empty = build(defs, lines, sazare, hapi)
    searches = [s + (None,) for s in searches] + own_searches()
    rows = collections.defaultdict(collections.Counter)
    diffs = []
    for rt, name, kind, value, expected in searches:
        q = urllib.parse.urlencode({name: value})
        a, ea = all_ids(sazare, rt, q)
        b, eb = all_ids(hapi, rt, q)
        row = rows[kind]
        row["searches"] += 1
        if ea or eb:
            if ea and eb:
                row["both refuse"] += 1
            else:
                row["sazare refuses" if ea else "HAPI refuses"] += 1
                diffs.append({"search": f"{rt}?{name}={value}", "kind": kind,
                              "sazare": ea or sorted(a)[:10], "hapi": eb or sorted(b)[:10]})
            continue
        if expected is not None:
            # Known answer: each server against it, not only one another.
            for who, got in (("sazare", a), ("HAPI", b)):
                if got != expected:
                    diffs.append({"search": f"{rt}?{name}={value}", "kind": kind, "expected": sorted(expected),
                                  who: sorted(got), "wrong": who})
        if a == b:
            row["same, none" if not a else "same"] += 1
        else:
            row["differ"] += 1
            diffs.append({"search": f"{rt}?{name}={value}", "kind": kind,
                          "only sazare": sorted(a - b)[:10], "only HAPI": sorted(b - a)[:10],
                          "both": len(a & b)})
    cols = ["searches", "same", "same, none", "differ", "sazare refuses", "HAPI refuses", "both refuse"]
    print("| type | " + " | ".join(cols) + " |")
    print("|---|" + "---:|" * len(cols))
    for kind in TYPES:
        if kind in rows:
            print(f"| {kind} | " + " | ".join(str(rows[kind][c]) for c in cols) + " |")
    print(f"\nParameters with nothing found to search ({len(empty)}), by type: "
          + ", ".join(f"{k} {n}" for k, n in sorted(collections.Counter(empty.values()).items())))
    json.dump({"rows": rows, "differences": diffs, "nothing_found": empty},
              open(os.path.join(out, "compare.json"), "w"), indent=1, ensure_ascii=False, default=str)

    failed = False
    used = collections.Counter()
    unexplained = []
    for d in diffs:
        e = explain(d, loaded)
        if e:
            used[e] += 1
        else:
            unexplained.append(d)
    print(f"\n{len(diffs)} differences, {len(diffs) - len(unexplained)} of them listed:")
    for (name, key), n in sorted(used.items()):
        print(f"- {name} {key}: {n}")
    if unexplained:
        failed = True
        print(f"\nDifferences not listed ({len(unexplained)}):")
        for d in unexplained:
            print("-", json.dumps(d, ensure_ascii=False, default=str))
    stale = [(name, k) for name, known in (("KNOWN_HAPI_DIFFS", KNOWN_HAPI_DIFFS),
                                           ("KNOWN_SPEC_READINGS", KNOWN_SPEC_READINGS),
                                           ("KNOWN_SAZARE_DEFECTS", KNOWN_SAZARE_DEFECTS))
             for k in known if (name, k) not in used]
    if stale:
        failed = True
        print("\nListed, no longer differing (remove from the list):")
        for name, k in stale:
            print(f"- {name} {k}")
    if baseline:
        base = json.load(open(baseline))
        for kind, n in base.items():
            have = rows[kind]["same"] + rows[kind]["differ"]
            if have < n:
                failed = True
                print(f"\nFewer {kind} searches with matches compared: {have} (baseline {n})")
            elif have > n:
                print(f"\n{kind}: {have} searches with matches compared, more than the baseline {n}: raise it")
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) == 6 and sys.argv[1] == "load":
        load(*sys.argv[2:])
    elif len(sys.argv) in (6, 7) and sys.argv[1] == "compare":
        sys.exit(compare(*sys.argv[2:]))
    else:
        sys.exit(__doc__)
