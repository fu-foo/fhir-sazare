#!/usr/bin/env python3
"""The boundary corpus (design/search-compare.md, §3.2, milestone 2): values at
the edges of the range rules, on parameters whose paths are plain, and searches
at, before and after them, each answered by the reference
(ci/search_reference.py) from values it extracts itself.

  python3 ci/search_corpus.py list
      the corpus's resources and searches, and how many of each kind.
  python3 ci/search_corpus.py check <sazare base | -> [<hapi base>] [baseline.json]
      PUT the corpus into each server (ids `bc-…`), send every search, follow
      every page, and compare the corpus ids found with the reference's answer.
      `-` leaves sazare out (until the reference is reviewed, §7, CI runs it on
      HAPI alone: the harness runs, and sazare's answers aren't seen).
      Exit 1 when sazare differs from the reference anywhere, or checks fewer
      searches than the baseline. HAPI's differences are reported, by prefix and
      type, not failed on (§5: the specification decides; HAPI's readings are
      listed once seen).

Other resources on the servers (the R4 examples) don't count: only ids
starting `bc-` are compared.
"""
import collections
import json
import os
import re
import sys
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import search_reference as ref  # noqa: E402
from search_compare import request, why  # noqa: E402

PREFIXES = ref.PREFIXES
UCUM = "http://unitsofmeasure.org"


# --- the resources ----------------------------------------------------------

def _patient(n, birth=None, family=None):
    r = {"resourceType": "Patient", "id": f"bc-pat-{n}"}
    if birth:
        r["birthDate"] = birth
    if family:
        r["name"] = [{"family": family}]
    return r


def _obs(n, **effective_or_value):
    r = {"resourceType": "Observation", "id": f"bc-obs-{n}", "status": "final", "code": {"text": "bc"}}
    r.update(effective_or_value)
    return r


# Dates at every precision, with offsets, across midnight and a year's end
# (`2012-12-31T23:30:00-05:00` is 2013 in UTC; `2026-01-01T08:00:00+09:00`
# 2025 in UTC).
BIRTH_DATES = ["2000", "2000-04", "2000-12", "2000-12-31", "2001-01-01", "2013-01-14", "2013-01-15",
               "2013-03-13", "2013-03-14", "2013-03-15", "1931-01-01"]
DATE_TIMES = ["2013-01-14T00:00:00Z", "2013-01-14T10:00:00Z", "2013-01-14T09:59:59Z", "2013-01-14T10:00:00.5Z",
              "2013-01-14T10:00:00.55Z", "2013-01-14T10:00:00.123Z", "2013-01-15T00:00:00Z",
              "2012-12-31T23:30:00-05:00", "2026-01-01T08:00:00+09:00", "2025-12-31T23:59:59Z",
              "2013-01-14T23:30:00-05:00", "2013-01-14", "2013-01", "2013"]
INSTANTS = ["2013-01-14T10:00:00Z", "2013-01-14T10:00:00.5Z", "2013-01-14T09:59:59.999Z"]
PERIODS = [("2013-01-21", None), (None, "2013-01-21"), ("2013-03-15", None), ("2013-01-31", "2013-03-24"),
           ("2013-03-13T20:00:00Z", "2013-03-14T02:00:00Z"), ("2013-03-14T00:00:00Z", "2013-03-14T23:59:59Z"),
           ("2013-01-14T10:00:00Z", "2013-01-14T10:00:00Z"), ("2025-12-31T20:00:00-05:00", None),
           # In order in time (23:00Z, 04:30Z), out of order as written: the span of both.
           ("2022-01-01T08:00:00+09:00", "2021-12-31T23:30:00-05:00")]
# Numbers with different precisions, negative, zero.
PROBABILITIES = ["0.8", "0.81", "0.795", "0.805", "0.8049", "0.75", "0.85", "1", "0", "0.000168", "0.80"]
QUANTITIES = [("100", UCUM, "mm[Hg]", "mmHg"), ("100.0", UCUM, "mm[Hg]", "mmHg"), ("99.95", UCUM, "mm[Hg]", "mmHg"),
              ("99.5", UCUM, "mm[Hg]", "mmHg"), ("100.5", UCUM, "mm[Hg]", "mmHg"), ("99.4999", UCUM, "mm[Hg]", "mmHg"),
              ("-1", UCUM, "Cel", "°C"), ("0", UCUM, "Cel", "°C"), ("5.4", UCUM, "mg", "mg"),
              ("5.4", None, None, "mg"), ("5.4", UCUM, "kg", "kg"), ("5.35", UCUM, "mg", "mg"),
              ("5.45", UCUM, "mg", "mg"), ("5.9", UCUM, "mg", "mg"), ("110", UCUM, "mm[Hg]", "mmHg"),
              # A system with a bar: searched escaped ('\\|').
              ("5.4", "urn:a|b", "mg", "mg")]
# Several values in one resource: a blood pressure's two components in one
# unit, a care plan's activities on several dates — ne and the others by any
# value (READINGS['ne-several']).
BLOOD_PRESSURES = [(120, 80), (130, 85), (120, 120), (80,)]
CARE_PLAN_ACTIVITIES = [[("2013-01-14", "2013-01-20"), ("2013-03-01", "2013-03-10")],
                        [("2013-01-14", "2013-01-14")], [("2013-02-01", None)]]
# Integers (MolecularSequence.variant.start): 'sa and eb are not used with
# integer values' (READINGS['sa-eb-integers']).
VARIANT_STARTS = [[99], [100], [101], [100, 250]]
# Timings: 'only the outer limits matter' — events, bounds, both, open.
TIMINGS = [{"event": ["2013-01-31", "2013-03-24"]},
           {"repeat": {"boundsPeriod": {"start": "2013-01-31", "end": "2013-03-24"}, "frequency": 1, "period": 2, "periodUnit": "d"}},
           {"event": ["2012-12-01T10:00:00Z"], "repeat": {"boundsPeriod": {"start": "2013-01-31"}}},
           {"repeat": {"boundsPeriod": {"end": "2013-01-21"}}},
           {"event": ["2022-01-01T08:00:00+09:00", "2021-12-31T23:30:00-05:00"]}]
FAMILIES = ["Müller", "Muller", "MÜLLER", "Mueller", "Straße", "Strasse", "O'Brien", "OBrien", "van der Berg",
            "Van  der Berg", "Carreno Quinones", "Quiñones", "山田", "山田川", "Ève", "Evelyn", "Severine",
            "Smith-Jones", "Smith Jones", "Ǆemal", "ﬁsher", "Smith,Jr"]


def resources():
    """The corpus's resources, as sent (numbers as written)."""
    out = []
    for i, d in enumerate(BIRTH_DATES):
        out.append(_patient(f"b{i}", birth=d))
    for i, f in enumerate(FAMILIES):
        out.append(_patient(f"f{i}", family=f))
    for i, d in enumerate(DATE_TIMES):
        out.append(_obs(f"dt{i}", effectiveDateTime=d))
    for i, d in enumerate(INSTANTS):
        out.append(_obs(f"in{i}", effectiveInstant=d))
    for i, (s, e) in enumerate(PERIODS):
        out.append(_obs(f"pe{i}", effectivePeriod={k: v for k, v in (("start", s), ("end", e)) if v}))
    for i, t in enumerate(TIMINGS):
        out.append(_obs(f"ti{i}", effectiveTiming=t))
    for i, values in enumerate(BLOOD_PRESSURES):
        out.append(_obs(f"bp{i}", component=[{"code": {"text": f"bp-{j}"}, "valueQuantity": {"value": str(v), "system": UCUM,
                                                 "code": "mm[Hg]", "unit": "mmHg"}} for j, v in enumerate(values)]))
    for i, acts in enumerate(CARE_PLAN_ACTIVITIES):
        out.append({"resourceType": "CarePlan", "id": f"bc-cp-{i}", "status": "active", "intent": "plan",
                    "subject": {"reference": "Patient/bc-pat-b0"},
                    "activity": [{"detail": {"status": "scheduled", "scheduledPeriod": {k: v for k, v in (("start", a), ("end", b)) if v}}}
                                 for a, b in acts]})
    for i, starts in enumerate(VARIANT_STARTS):
        out.append({"resourceType": "MolecularSequence", "id": f"bc-ms-{i}", "coordinateSystem": 0,
                    "variant": [{"start": n} for n in starts]})
    for i, (v, system, code, unit) in enumerate(QUANTITIES):
        q = {"value": v, "unit": unit}
        if system:
            q.update(system=system, code=code)
        out.append(_obs(f"q{i}", valueQuantity=q))
    for i, (s, e) in enumerate(PERIODS):
        out.append({"resourceType": "Encounter", "id": f"bc-enc-{i}", "status": "finished", "class": {"code": "AMB"},
                    "period": {k: v for k, v in (("start", s), ("end", e)) if v}})
    for i, p in enumerate(PROBABILITIES):
        out.append({"resourceType": "RiskAssessment", "id": f"bc-ra-{i}", "status": "final",
                    "subject": {"reference": "Patient/bc-pat-b0"}, "prediction": [{"probabilityDecimal": p}]})
    # Several values in one element: ne must leave out a resource with one equal.
    out.append({"resourceType": "RiskAssessment", "id": "bc-ra-two", "status": "final",
                "subject": {"reference": "Patient/bc-pat-b0"},
                "prediction": [{"probabilityDecimal": "0.8"}, {"probabilityDecimal": "0.3"}]})
    return out


def as_json(r):
    """Numbers as written: the corpus holds them as strings until sent."""
    text = json.dumps(r, ensure_ascii=False)
    return re.sub(r'"(value|probabilityDecimal)": "(-?[0-9.]+)"', r'"\1": \2', text)


# --- what the reference reads from them -------------------------------------

def targets(rt, param, r):
    """The values a parameter takes from a resource, read here — a few lines
    per parameter, the paths plain on purpose (design/search-compare.md, §7)."""
    if (rt, param) == ("Patient", "birthdate"):
        return [("date", r["birthDate"])] if "birthDate" in r else []
    if (rt, param) == ("Patient", "family"):
        return [n["family"] for n in r.get("name", []) if "family" in n]
    if (rt, param) == ("Observation", "date"):
        if "effectiveDateTime" in r:
            v = r["effectiveDateTime"]
            return [("date" if "T" not in v else "dateTime", v)]
        if "effectiveInstant" in r:
            return [("instant", r["effectiveInstant"])]
        if "effectivePeriod" in r:
            p = r["effectivePeriod"]
            return [("Period", p.get("start"), p.get("end"))]
        if "effectiveTiming" in r:
            t = ref.timing_period(r["effectiveTiming"])
            return [t] if t else []
        return []
    if (rt, param) == ("Encounter", "date"):
        p = r.get("period")
        return [("Period", p.get("start"), p.get("end"))] if p else []
    if (rt, param) == ("Observation", "value-quantity"):
        q = r.get("valueQuantity")
        return [{"value": q["value"], "system": q.get("system"), "code": q.get("code"), "unit": q.get("unit")}] if q else []
    if (rt, param) == ("Observation", "component-value-quantity"):
        return [{"value": c["valueQuantity"]["value"], "system": c["valueQuantity"].get("system"),
                 "code": c["valueQuantity"].get("code"), "unit": c["valueQuantity"].get("unit")}
                for c in r.get("component", []) if "valueQuantity" in c]
    if (rt, param) == ("CarePlan", "activity-date"):
        return [("Period", a["detail"]["scheduledPeriod"].get("start"), a["detail"]["scheduledPeriod"].get("end"))
                for a in r.get("activity", []) if "scheduledPeriod" in a.get("detail", {})]
    if (rt, param) == ("MolecularSequence", "variant-start"):
        return [str(v["start"]) for v in r.get("variant", []) if "start" in v]
    if (rt, param) == ("RiskAssessment", "probability"):
        return [p["probabilityDecimal"] for p in r.get("prediction", []) if "probabilityDecimal" in p]
    raise KeyError((rt, param))


# --- the searches -----------------------------------------------------------

DATE_SEARCH_VALUES = [
    # Each precision, around the boundaries the data has.
    "2000", "2001", "2013", "2012", "2000-04", "2000-12", "2013-01", "2013-03",
    "2000-12-31", "2001-01-01", "2013-01-14", "2013-01-15", "2013-01-21", "2013-03-14", "2013-03-15",
    "2025-12-31", "2026-01-01", "2012-12-31", "1931-01-01",
    # Times: without a zone (as written), with Z, with an offset.
    "2013-01-14T10:00", "2013-01-14T10:00:00", "2013-01-14T10:00Z", "2013-01-14T10:00:00Z",
    "2013-01-14T09:59:59Z", "2013-01-14T10:00:01Z", "2013-01-14T10:00:00.5Z", "2013-01-14T10:00:00.55Z",
    "2013-01-14T19:00:00+09:00", "2013-01-15T04:30:00Z", "2013-01-14T23:30:00", "2026-01-01T08:00:00",
    "2025-12-31T23:00:00Z", "2026-01-01T08:00:00+09:00", "2013-03-14T00:00:00Z",
    # The day after an end: a Period ending 2013-01-21 ends where this starts (eb).
    "2013-01-22", "2013-02-01", "2013-03-24", "2013-03-25",
    # Around the Period and Timing in two zones.
    "2021-12-31", "2022-01-01", "2022", "2021-12-31T23:00:00Z",
]
NUMBER_SEARCH_VALUES = ["0.8", "0.80", "8e-1", "0.81", "0.805", "1", "1.0", "0", "0.000168", "1.68e-4", "0.75"]
QUANTITY_SEARCH_VALUES = ["100", "100.0", "100.00", "1e2", "99.95", "-1", "0", "5.4", "5.40e0", "110"]
QUANTITY_UNITS = ["", f"|{UCUM}|mm[Hg]", f"|{UCUM}|mg", "||mg", "||mmHg", f"|{UCUM}|", "|urn:a\\|b|mg"]
INTEGER_SEARCH_VALUES = ["100", "100.0", "1e2", "99", "101", "250"]
STRING_SEARCH_VALUES = ["muller", "Müller", "MÜLLER", "mül", "strasse", "Straße", "STRASSE", "obrien", "O'Brien",
                        "van der berg", "van  der", "quinones", "Quiñones", "山田", "山", "eve", "Eve", "ève",
                        "severine", "smith jones", "smith-jones", "dzemal", "fisher", "ﬁ",
                        # Alternatives, and an escaped comma (search.html, Escaping).
                        "smith,jones", "Smith\\,Jr", "smith\\,jr", "muller,quinones"]


def searches():
    """(rt, param, kind, modifier, value) for each search of the corpus."""
    out = []
    for rt, param in (("Patient", "birthdate"), ("Observation", "date"), ("Encounter", "date")):
        for v in DATE_SEARCH_VALUES:
            for p in PREFIXES:
                out.append((rt, param, "date", None, p + v))
    for v in NUMBER_SEARCH_VALUES:
        for p in PREFIXES:
            out.append(("RiskAssessment", "probability", "number", None, p + v))
    for v in INTEGER_SEARCH_VALUES:
        for p in PREFIXES:
            out.append(("MolecularSequence", "variant-start", "number", None, p + v))
    for v in ("120", "80", "100"):
        for unit in ("", f"|{UCUM}|mm[Hg]", "||mmHg", f"|{UCUM}|mg"):
            for p in PREFIXES:
                out.append(("Observation", "component-value-quantity", "quantity", None, p + v + unit))
    for v in ("2013-01-14", "2013-01", "2013-03-05", "2013-02-15", "2013"):
        for p in PREFIXES:
            out.append(("CarePlan", "activity-date", "date", None, p + v))
    for v in QUANTITY_SEARCH_VALUES:
        for unit in QUANTITY_UNITS:
            for p in PREFIXES:
                out.append(("Observation", "value-quantity", "quantity", None, p + v + unit))
    for v in STRING_SEARCH_VALUES:
        for m in (None, "contains", "exact"):
            out.append(("Patient", "family", "string", m, v))
    return out


def expected(corpus, rt, param, kind, modifier, value):
    ids = set()
    for r in corpus:
        if r["resourceType"] != rt:
            continue
        ts = targets(rt, param, r)
        if not ts:
            continue
        hit = ref.resource_matches(kind, value, ts, modifier)
        if hit:
            ids.add(r["id"])
    return ids


# --- running it -------------------------------------------------------------

def load(base, corpus):
    refused = []
    for r in corpus:
        s, b = request("PUT", f"{base}/{r['resourceType']}/{r['id']}", as_json(r))
        if s >= 300:
            refused.append((f"{r['resourceType']}/{r['id']}", why(s, b)))
    return refused


def found(base, rt, query):
    """The corpus ids among the matches over every page, or an error."""
    url = f"{base}/{rt}?{query}&_count=100"
    ids = set()
    while url:
        s, b = request("GET", url)
        if s != 200 or not isinstance(b, dict) or b.get("resourceType") != "Bundle":
            return None, why(s, b)
        for e in b.get("entry", []):
            if e.get("search", {}).get("mode", "match") == "match" and e["resource"]["id"].startswith("bc-"):
                ids.add(e["resource"]["id"])
        url = next((link["url"] for link in b.get("link", []) if link["relation"] == "next"), None)
    return ids, None


def check(sazare, hapi=None, baseline=None):
    corpus = resources()
    failed = False
    servers = ([("sazare", sazare)] if sazare else []) + ([("HAPI", hapi)] if hapi else [])
    left_out = set()
    for name, base in servers:
        refused = load(base, corpus)
        for rid, reason in refused:
            print(f"{name} refused {rid}: {reason}")
            left_out.add(rid.split("/")[1])
        if refused and name == "sazare":
            failed = True  # the corpus is valid R4: sazare must take it all
    if hapi:
        from search_compare import reindex
        reindex(hapi)
    corpus = [r for r in corpus if r["id"] not in left_out]
    rows = collections.defaultdict(collections.Counter)
    diffs = collections.defaultdict(list)
    for rt, param, kind, modifier, value in searches():
        want = expected(corpus, rt, param, kind, modifier, value)
        name = f"{param}:{modifier}" if modifier else param
        query = urllib.parse.urlencode({name: value})
        prefix = ref.prefixed(value)[0] if kind != "string" else (modifier or "default")
        row = rows[(kind, prefix)]
        row["searches"] += 1
        row["the reference finds some"] += bool(want)
        for who, base in servers:
            got, err = found(base, rt, query)
            if err is None and got == want:
                row[f"{who} agrees"] += 1
                continue
            row[f"{who} differs"] += 1
            diffs[who].append({"search": f"{rt}?{name}={value}", "error": err,
                               "only server": sorted((got or set()) - want), "only reference": sorted(want - (got or set()))})
    cols = ["searches", "the reference finds some"] + [f"{w} {x}" for w, _ in servers for x in ("agrees", "differs")]
    print("| type | prefix | " + " | ".join(cols) + " |")
    print("|---|---|" + "---:|" * len(cols))
    for (kind, prefix), row in sorted(rows.items()):
        print(f"| {kind} | {prefix} | " + " | ".join(str(row[c]) for c in cols) + " |")
    for who, ds in diffs.items():
        print(f"\n{who}: {len(ds)} searches differ from the reference")
        for d in ds:
            print("-", json.dumps(d, ensure_ascii=False))
    # For the conformance page on sazare.dev (ci/conformance_page.py).
    if os.environ.get("CORPUS_SUMMARY"):
        json.dump({"searches": sum(r["searches"] for r in rows.values()),
                   "rows": {f"{k} {p}": dict(r) for (k, p), r in sorted(rows.items())},
                   "sazare_differs": len(diffs.get("sazare", [])), "hapi_differs": len(diffs.get("HAPI", []))},
                  open(os.environ["CORPUS_SUMMARY"], "w"), indent=1)
    if diffs.get("sazare"):
        failed = True
    if baseline:
        base = json.load(open(baseline))
        for key, n in base.items():
            kind, prefix = key.split(" ")
            have = rows[(kind, prefix)]["sazare agrees"]
            if have < n:
                failed = True
                print(f"\nFewer {key} searches agree with the reference: {have} (baseline {n})")
            elif have > n:
                print(f"\n{key}: {have} agree, more than the baseline {n}: raise it")
    return 1 if failed else 0


def listing():
    corpus = resources()
    print(f"{len(corpus)} resources")
    counts = collections.Counter((s[2], s[3] or "") for s in searches())
    for k, n in sorted(counts.items()):
        print(f"  {k[0]} {k[1]}: {n} searches")
    empty = sum(1 for s in searches() if not expected(corpus, *s))
    print(f"{len(searches())} searches; the reference finds nothing for {empty}")


if __name__ == "__main__":
    args = sys.argv[1:]
    if args == ["list"]:
        listing()
    elif args and args[0] == "check" and 2 <= len(args) <= 4:
        hapi = args[2] if len(args) > 2 and not args[2].endswith(".json") else None
        baseline = next((a for a in args[2:] if a.endswith(".json")), None)
        sys.exit(check(None if args[1] == "-" else args[1], hapi, baseline))
    else:
        print(__doc__)
        sys.exit(2)
