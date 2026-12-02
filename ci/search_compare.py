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

  python3 ci/search_compare.py synthea-load <synthea.ndjson> <sazare base> <hapi base> <out dir>
  python3 ci/search_compare.py synthea <search-parameters.json> <sazare base> <hapi base> <out dir> [baseline.json]
      the same for Synthea's patients (ci/synthea_ndjson.py): searches per
      patient — their resources, includes, a chain, a _has, a sort — for
      volume and real links (design §3.3).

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
TYPES = ("token", "string", "reference", "date", "number", "quantity", "uri")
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
    # A rule: :missing on a parameter read from meta (_id, _tag, _profile,
    # _security) has an answer known from the data — whether the resource has
    # an id (always), a meta.tag, a meta.profile, a meta.security. HAPI keeps
    # meta apart from its search index and doesn't answer it: _id:missing=false
    # finds nothing, _tag:missing=true finds resources with tags,
    # _profile:missing finds everything either way.
    "meta-missing": "HAPI's :missing on _id, _tag, _profile and _security doesn't follow meta",
    # A rule: a date, number or quantity with a prefix, answered by the
    # reference (ci/search_reference.py, written from search.html; its readings
    # the maintainer's, design decision 5). sazare is checked against it; where
    # HAPI reads the range rules otherwise (the boundary corpus shows where:
    # ap on dates refused, sa/eb on numbers, a value inside the range not ge, …),
    # its answer is HAPI's.
    "prefix-by-reference": "HAPI reads a prefix's range rule otherwise than the reference",
    # A rule: _tag=system| and _security=system| ("[parameter]=[system]|: any
    # ... where the value of system matches", search.html, token) are refused
    # by HAPI (HAPI-1218: "must supply a value/code and not just a system").
    # Their answer is known from the data: the resources with a tag of that system.
    "meta-system-only": "HAPI refuses _tag and _security with a system alone",
    # A rule: :missing on a reference parameter. A reference to a contained
    # resource (#careteam) or to one not loaded is a value ("resources that do
    # not have a value" are missing); HAPI indexes neither (no placeholders,
    # contained resources not indexed: ci/hapi/application.yaml) and takes the
    # resource as missing it. The answer is known from the data.
    "reference-missing": "HAPI doesn't count a contained reference or one to a resource not loaded for :missing",
    # HAPI's paging of a :missing search: in pages of 7 it gives fewer than at once.
    # Questionnaire.subjectType is a code bound required to resource-types:
    # its system is http://hl7.org/fhir/resource-types (search.html, token:
    # "the system is defined in the value set"), so it has one and |Patient
    # ("has no system property") doesn't find it. HAPI gives other codes the
    # system of their value set (Account?status=|active finds nothing on it
    # either), but not this one.
    "Questionnaire?subject-type=|Patient": "HAPI gives Questionnaire.subjectType no system, unlike its other codes",
    "Practitioner?identifier:missing=false&_count=7": "HAPI pages a :missing search short: 7 ids in pages of 7, 13 at once",
    "RiskAssessment?probability=0.000168": "0.000168 has three significant figures: "
        "search.html, number: \"[parameter]=100 ... searching for values in the range [99.5 ... 100.5)\"; "
        "RiskAssessment/genetic holds 0.000168, which HAPI doesn't find: it keeps a number to two "
        "decimal places (HFJ_SPIDX_NUMBER.SP_VALUE, precision 19, scale 2), 0.000168 as 0.00",
    "RiskAssessment?probability=0.001089": "as 0.000168: RiskAssessment/genetic holds 0.001089",
    r"Patient?family=Zzsc\\Slash": r"HAPI finds nothing for an escaped backslash in a string (search.html, "
                                    r"Escaping: '\\' is a backslash); in a token (identifier=...|a\\b) it does",
}

# Where search.html says two things or leaves the choice to the system: the
# reading sazare takes (design/search-compare.md, §1), each checked on a
# search of the comparison's own resources whose answer follows the reading.
KNOWN_SPEC_READINGS = {
    # A rule: an untyped chain whose reference may point at several types that
    # each have the chained parameter. search.html, Chained parameters:
    # "Because the Diagnostic Report subject can be one of a set of different
    # resources, it's necessary to limit the search to a particular type"
    # (subject:Patient.name), and "Servers SHOULD reject a search where the
    # logical id refers to more than one matching resource across different
    # types". sazare refuses it (400, "name the type", rule 5); HAPI searches
    # every target type.
    "untyped-chain-ambiguous": "sazare refuses an untyped chain that may reach several types; HAPI takes them all",
    "Patient?birthdate=lt1931-01-01T08:00:00+09:00": "A date-only value compared with a time that has a zone: "
        "the date is read as a UTC day (the design, decision 3). search.html: \"Where both search parameters and "
        "resource element date times do not have time zones, the servers local time zone should be assumed\" — "
        "here only one has a zone, and some zone must be given to the date: UTC, whatever the host, so "
        "1931-01-01 starts at 00:00Z, after 1930-12-31T23:00Z.",
    "Observation?date=1931-01-01T23:30:00": "A time without a zone against one with a zone: compared with the "
        "time as written (decided: the design, decision 3), so it finds 1931-01-01T23:30-05:00. HAPI reads the "
        "search value in the server's zone (UTC here, \"the servers local time zone should be assumed\") and "
        "finds nothing; search.html speaks only of both without a zone.",
    "Observation?date=1931-01-02T04:30:00": "As above: HAPI finds 1931-01-01T23:30-05:00 (04:30Z) by the UTC "
        "time; read as written, nothing is at 04:30 on the 2nd.",
    "MedicationAdministration?effective-time=ge2015-01-15T14:30:00+01:00": "A date's ge by the prefix table "
        "(design, decision 5; ci/search_reference.py, by_prefix, the table's sentence): 'the range above the search value "
        "intersects ... or the range of the search value fully contains the range of the target value'. A Period "
        "ending at 14:30:00 (its end spans that second) neither reaches past the search value's second nor lies "
        "inside it: medadmin0302-0308 (04:30 to 14:30) aren't ge. HAPI takes any period ending at or after it.",
}
# sazare's defects, found by this comparison: to be fixed, not to stay.
KNOWN_SAZARE_DEFECTS = {
}

# Resources of the comparison's own: values with the characters search escapes
# (search.html, "Escaping Search Parameters"), and a control without them.
OWN = [
    # Values search escapes (search.html, "Escaping Search Parameters"); the
    # family names share a prefix nothing else has, so `family=Zzsc` has a
    # known answer too (a string matches from its start).
    {"resourceType": "Patient", "id": "sc-plain", "name": [{"family": "Zzsc"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a"}]},
    {"resourceType": "Patient", "id": "sc-comma", "name": [{"family": "Zzsc,Jr"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a,b"}]},
    {"resourceType": "Patient", "id": "sc-bar", "name": [{"family": "Zzsc|Pipe"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a|b"}]},
    {"resourceType": "Patient", "id": "sc-dollar", "name": [{"family": "Zzsc$Sign"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a$b"}]},
    {"resourceType": "Patient", "id": "sc-backslash", "name": [{"family": "Zzsc\\Slash"}],
     "identifier": [{"system": "urn:sazare:search", "value": "a\\b"}]},
    # A profile declared with its version (not loaded: stored with a warning).
    {"resourceType": "Patient", "id": "sc-profile",
     "meta": {"profile": ["http://example.org/StructureDefinition/sc-p|1.0"]}},
    # A time written with an offset: on 1931-01-01 as written (04:30Z on the
    # 2nd), compared by the date and time it is written with (decision 3).
    {"resourceType": "Observation", "id": "sc-utc", "status": "final", "code": {"text": "sc-utc"},
     "effectiveDateTime": "1931-01-01T23:30:00-05:00"},
    # A date-only value against a time with a zone: the date is a UTC day
    # (KNOWN_SPEC_READINGS).
    {"resourceType": "Patient", "id": "sc-birth", "birthDate": "1931-01-01"},
]

# Searches of the comparison's own resources, each with the answer search.html
# (or, for KNOWN_SPEC_READINGS, sazare's stated reading) gives.
OWN_SEARCHES = [
    ("Patient", "family", "string", "Zzsc", {"sc-plain", "sc-comma", "sc-bar", "sc-dollar", "sc-backslash"}),
    ("Patient", "family", "string", r"Zzsc\,Jr", {"sc-comma"}),
    ("Patient", "family", "string", r"Zzsc\|Pipe", {"sc-bar"}),
    ("Patient", "family", "string", r"Zzsc\$Sign", {"sc-dollar"}),
    ("Patient", "family", "string", r"Zzsc\\Slash", {"sc-backslash"}),
    ("Patient", "identifier", "token", "urn:sazare:search|a", {"sc-plain"}),
    ("Patient", "identifier", "token", r"urn:sazare:search|a\,b", {"sc-comma"}),
    ("Patient", "identifier", "token", r"urn:sazare:search|a\|b", {"sc-bar"}),
    ("Patient", "identifier", "token", r"urn:sazare:search|a\$b", {"sc-dollar"}),
    ("Patient", "identifier", "token", r"urn:sazare:search|a\\b", {"sc-backslash"}),
    ("Patient", "_profile", "uri", "http://example.org/StructureDefinition/sc-p|1.0", {"sc-profile"}),
    ("Observation", "date", "date", "1931-01-01", {"sc-utc"}),
    ("Observation", "date", "date", "1931-01-02", set()),
    ("Observation", "date", "date", "1931-01-01T23:30:00", {"sc-utc"}),
    ("Observation", "date", "date", "1931-01-02T04:30:00", set()),
    ("Patient", "birthdate", "date", "lt1931-01-01T08:00:00+09:00", set()),
    ("Patient", "birthdate", "date", "lt1931-01-01T10:00:00+09:00", {"sc-birth"}),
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

def load(ndjson, sazare, hapi, out, own=True):
    os.makedirs(out, exist_ok=True)
    loaded, refused = [], {"sazare": [], "hapi": []}
    # Sent as written, so a number keeps its precision (5.40 is not 5.4).
    lines = [line.strip() for line in open(ndjson)] + ([json.dumps(r) for r in OWN] if own else [])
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


# "Date parameters may be used with the following data types: date, dateTime,
# instant, Period, Timing" (search.html, date): a choice reached without its
# type is read as a date only in these.
DATE_CHOICES = ("Date", "DateTime", "Instant", "Period", "Timing")


def walk(node, segs, ty, choices=None):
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
        elif not keys:  # a choice reached without `as`: every type of it (of `choices`)
            keys = [k for k in item if k.startswith(seg) and k[len(seg):][:1].isupper()
                    and (choices is None or k[len(seg):] in choices)]
        for k in keys:
            v = item[k]
            for x in v if isinstance(v, list) else [v]:
                yield from walk(x, rest, ty, choices)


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


def refs_as_written(r, p, rt, kind):
    """Every reference a resource holds for parameter `p`, versioned ones too."""
    if kind != "reference" or not p or not p.get("expression"):
        return []
    out = []
    for segs, ty, target in parts(p["expression"], rt):
        for v in walk(r, segs, ty):
            ref = v.get("reference") if isinstance(v, dict) else None
            if isinstance(ref, str) and (not target or ref.startswith(target + "/")):
                out.append(ref)
    return out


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
    # (type, parameter) -> {id: the values searched for it}: for chains and _has.
    values_by = collections.defaultdict(dict)
    # A reference or a profile is matched as written: the resources holding
    # it are the answer, known from the data.
    holders = collections.defaultdict(set)
    for rt in sorted(by_type):
        names = set(caps[0].get(rt, {})) & set(caps[1].get(rt, {}))
        for name in sorted(names | set(COMMON)):
            kind = caps[0].get(rt, {}).get(name) or COMMON.get(name)
            if kind not in TYPES:
                continue
            found = []
            for r in by_type[rt]:
                vals = param_values(r, rt, name, kind, sp)
                values_by[(rt, name)][r["id"]] = vals
                found += [v for v in vals if v not in found]
                if kind == "reference" or name == "_profile":
                    # A versioned reference (Patient/x/_history/1) is
                    # found by its unversioned form too, by both servers.
                    for v in vals + [x.split("/_history/")[0] for x in refs_as_written(r, sp.get((rt, name)), rt, kind)]:
                        holders[(rt, name, v)].add(r["id"])
            if not found:
                empty[f"{rt}?{name}"] = kind
                continue
            pick = sorted(found)
            chosen = [pick[0], pick[len(pick) // 2], pick[-1]][:PER_PARAM]
            # The first value with each prefix, answered by the reference
            # (search.html's range rules, design §7) from the values it reads
            # itself — where it can read every one of this type's.
            if kind in ("date", "number", "quantity") and not chosen[0][:2].isalpha():
                import search_reference as ref
                targets = {r["id"]: reference_targets(r, rt, name, kind, sp) for r in by_type[rt]}
                unread = [i for i, t in targets.items() if t is None]
                if unread:
                    # Said, not dropped: the values the reference can't read.
                    PREFIXES_NOT_SEARCHED[f"{rt}?{name}"] = f"{len(unread)} unread, e.g. {rt}/{unread[0]}"
                else:
                    for prefix in PREFIX_FORMS:
                        want = {i for i, t in targets.items() if ref.resource_matches(kind, prefix + chosen[0], t)}
                        searches.append((rt, name, f"{kind} {prefix}", prefix + chosen[0], want))
            for v in dict.fromkeys(chosen):
                searches.append((rt, name, kind, v, holders.get((rt, name, v))))
                for form, n, value, expected in variants(rt, name, kind, v, holders):
                    if form == "system|" and name in ("_tag", "_security"):
                        system = re.sub(r"\\(.)", r"\1", value[:-1])
                        expected = {r["id"] for r in by_type[rt] if any(c.get("system") == system for c in r.get("meta", {}).get(name[1:], []))}
                    searches.append((rt, n, f"{kind} {form}", value, expected))
            # :missing, once a parameter (search.html, "Handling Missing Data");
            # from meta, or a reference held as a Reference, its answer is
            # known from the data: the resources with a value for it.
            has = META_HAS.get(name)
            with_it = {r["id"] for r in by_type[rt] if has(r)} if has else None
            if kind == "reference" and sp.get((rt, name), {}).get("expression"):
                paths = parts(sp[(rt, name)]["expression"], rt)
                nodes = [v for r in by_type[rt] for segs, ty, _ in paths for v in walk(r, segs, ty)]
                # Not where a target type narrows it (an absolute URL's type is
                # a reading) or a value isn't a Reference (a canonical).
                if all(isinstance(v, dict) for v in nodes) and not any(t for _, _, t in paths):
                    with_it = {r["id"] for r in by_type[rt] if refs_as_written(r, sp[(rt, name)], rt, kind)}
            for flag in ("true", "false"):
                known = None if with_it is None else ({r["id"] for r in by_type[rt]} - with_it if flag == "true" else with_it)
                searches.append((rt, f"{name}:missing", f"{kind} :missing", flag, known))
    searches += chains(by_type, values_by, caps)
    return searches, empty, includes(by_type, values_by, caps, holders) + sorts(values_by, caps)


def sort_key(kind, value):
    """A searched value's sort key, from the data: a date's start (UTC), a
    number or quantity's value, a token's code; None where not checked."""
    import search_reference as ref
    try:
        if kind == "date":
            return ref.date_range(value[2:] if value.startswith("ge") else value)[0]
        if kind == "number":
            return decimal.Decimal(value)
        if kind == "quantity":
            return decimal.Decimal(re.split(r"(?<!\\)\|", value)[0])
        if kind == "token":
            return re.sub(r"\\(.)", r"\1", re.split(r"(?<!\\)\|", value)[-1])
    except (ValueError, decimal.InvalidOperation):
        return None
    return None


def sorts(values_by, caps):
    """_sort on each sortable parameter both list, ascending and descending
    (design §5): the set compared with HAPI; the order checked against the
    keys known from the data, "the item in the set of multiple parameters that
    comes earliest in the specified sort order" (search.html, Sorting) —
    the least ascending, the greatest descending — among the resources with
    a value (where those without one go is not said). Strings: the set only.
    (type, query, form, keys by id or None, None)."""
    out = []
    for (rt, name), by_id in sorted(values_by.items()):
        kind = caps[0].get(rt, {}).get(name)
        if kind not in ("date", "number", "quantity", "token", "string") or name not in caps[1].get(rt, {}):
            continue
        if sum(1 for v in by_id.values() if v) < 2:
            continue
        for desc in (False, True):
            keys = None
            if kind != "string":
                keys = {}
                for rid, vals in by_id.items():
                    ks = [sort_key(kind, v) for v in vals]
                    if vals and all(k is not None for k in ks):
                        keys[rid] = max(ks) if desc else min(ks)
                    elif vals:
                        keys = None  # a value the key can't be read from: the set only
                        break
            q = urllib.parse.urlencode([("_sort", ("-" if desc else "") + name)])
            out.append((rt, q, "_sort desc" if desc else "_sort", keys, None))
    return out


def ordered_ids(base, rt, query):
    """The ids of the matches in the order given, over every page."""
    url, ids = f"{base}/{rt}?{query}", []
    while url:
        s, b = request("GET", url)
        if s != 200 or not isinstance(b, dict) or b.get("resourceType") != "Bundle":
            return None, why(s, b)
        ids += [e["resource"]["id"] for e in b.get("entry", []) if e.get("search", {}).get("mode", "match") == "match"]
        url = next((link["url"] for link in b.get("link", []) if link["relation"] == "next"), None)
    return ids, None


def includes(by_type, values_by, caps, holders):
    """_include and _revinclude from the references in the data (design §4),
    each with its answer known from the data: for a reference parameter, the
    first resource referring to a loaded one —
    `Observation?_id=o1&_include=Observation:subject` matches o1 and includes
    what o1's subject points at (loaded); `Patient?_id=p1&_revinclude=
    Observation:subject` matches p1 and includes every Observation whose
    subject is Patient/p1. (type, query, form, matches, included)."""
    loaded = {f"{rt}/{r['id']}" for rt, rs in by_type.items() for r in rs}
    out = []
    for (rt, name), by_id in sorted(values_by.items()):
        if caps[0].get(rt, {}).get(name) != "reference" or caps[1].get(rt, {}).get(name) != "reference":
            continue
        for rid, refs in sorted(by_id.items()):
            targets = sorted({ref for ref in refs if ref in loaded and ref != f"{rt}/{rid}"})
            if not targets:
                continue
            q = urllib.parse.urlencode([("_id", rid), ("_include", f"{rt}:{name}")])
            out.append((rt, q, "_include", {rid}, set(targets)))
            ty, _, tid = targets[0].partition("/")
            referring = {f"{rt}/{x}" for x in holders.get((rt, name, targets[0]), ())} - {targets[0]}
            q = urllib.parse.urlencode([("_id", tid), ("_revinclude", f"{rt}:{name}")])
            out.append((ty, q, "_revinclude", {tid}, referring))
            break
    return out


def included(base, rt, query):
    """The included resources (search.mode = include) over every page, as
    Type/id, or an error: one twice on a page."""
    url, out = f"{base}/{rt}?{query}", set()
    while url:
        s, b = request("GET", url)
        if s != 200 or not isinstance(b, dict) or b.get("resourceType") != "Bundle":
            return None, why(s, b)
        page = [f"{e['resource']['resourceType']}/{e['resource']['id']}" for e in b.get("entry", [])]
        dup = [k for k, n in collections.Counter(page).items() if n > 1]
        if dup:
            return None, f"twice on a page: {dup[:5]}"
        out |= {f"{e['resource']['resourceType']}/{e['resource']['id']}" for e in b.get("entry", [])
                if e.get("search", {}).get("mode") == "include"}
        url = next((link["url"] for link in b.get("link", []) if link["relation"] == "next"), None)
    return out, None


def chains(by_type, values_by, caps):
    """Chains and _has from the references in the data (design §4): for a
    reference parameter, the first resource whose reference points at a
    loaded resource holding a token or string value, searched as a typed
    chain (`subject:Patient.family=X`), an untyped one (`subject.family=X`),
    and from the other side (`Patient?_has:Observation:subject:code=Y`, Y a
    value of the referring resource). Compared with HAPI."""
    ids = {rt: {r["id"] for r in rs} for rt, rs in by_type.items()}

    def simple(rt, n):
        both = n in caps[0].get(rt, {}) and n in caps[1].get(rt, {})
        return both and caps[0][rt][n] in ("token", "string") and not n.startswith("_")

    def first_value(rt, rid):
        for (t, n), vals in sorted(values_by.items()):
            if t == rt and simple(rt, n) and vals.get(rid):
                return n, vals[rid][0]
        return None

    out = []
    for (rt, name), by_id in sorted(values_by.items()):
        if caps[0].get(rt, {}).get(name) != "reference":
            continue
        for rid, refs in sorted(by_id.items()):
            hit = None
            for ref in refs:
                ty, _, tid = ref.partition("/")
                if tid in ids.get(ty, ()) and (target := first_value(ty, tid)) and (mine := first_value(rt, rid)):
                    hit = (ty, target, mine)
                    break
            if hit:
                ty, target, mine = hit
                out.append((rt, f"{name}:{ty}.{target[0]}", "chain", target[1], None))
                out.append((rt, f"{name}.{target[0]}", "chain untyped", target[1], None))
                out.append((ty, f"_has:{rt}:{name}:{mine[0]}", "_has", mine[1], None))
                break
    return out


def param_values(r, rt, name, kind, sp):
    """The values a resource holds for a parameter, as they are searched."""
    if name == "_id":
        return [r["id"]]
    if name == "_profile":
        return [p for p in r.get("meta", {}).get("profile", []) if "," not in p]
    if name in ("_tag", "_security"):
        return [x for c in r.get("meta", {}).get(name[1:], []) for x in search_values("token", c, None)]
    if (rt, name) in sp and sp[(rt, name)].get("expression"):
        vals = []
        for segs, ty, target in parts(sp[(rt, name)]["expression"], rt):
            for v in walk(r, segs, ty, DATE_CHOICES if kind == "date" else None):
                if target and kind == "reference":
                    ref = v.get("reference", "") if isinstance(v, dict) else ""
                    if not ref.startswith(target + "/"):
                        continue
                vals += search_values(kind, v, target)
        return vals
    return []


# The parameters read from meta, and whether a resource has a value for each.
META_HAS = {
    "_id": lambda r: bool(r.get("id")),
    "_tag": lambda r: bool(r.get("meta", {}).get("tag")),
    "_profile": lambda r: bool(r.get("meta", {}).get("profile")),
    "_security": lambda r: bool(r.get("meta", {}).get("security")),
}


def variants(rt, name, kind, v, holders):
    """The other forms a value is searched in (design/search-compare.md, §4):
    (form, parameter name, value, the answer known from the data or None)."""
    out = []
    if kind == "string" and "\\" not in v:
        out.append((":exact", f"{name}:exact", v, None))
        if len(v) >= 4:
            out.append((":contains", f"{name}:contains", v[1:-1], None))
    if kind == "token":
        parts = re.split(r"(?<!\\)\|", v)
        if len(parts) == 2:
            system, code = parts
            out.append(("code", name, code, None))
            out.append(("system|", name, f"{system}|", None))
        out.append((":not", f"{name}:not", v, None))
        if len(parts) == 1:
            # A code with no system: |code (search.html, token).
            out.append(("|code", name, f"|{v}", None))
    if kind == "reference":
        ty, _, ident = v.partition("/")
        if ident and "/" not in ident:
            out.append((":Type", f"{name}:{ty}", ident, holders.get((rt, name, v))))
    return out


# --- prefixes, answered by the reference -----------------------------------

R4_ELEMENTS = {}
for _line in open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "sazare-core", "structure", "r4.tsv")):
    _cols = _line.rstrip("\n").split("\t")
    if len(_cols) >= 3:
        R4_ELEMENTS[_cols[0]] = _cols[2]


def element_type(rt, keys):
    """The R4 type of the element reached by JSON `keys` from a `rt`
    (sazare's structure::element_type, by the same r4.tsv): a choice by the
    type in its key (`effectiveInstant` → instant); None where the
    definitions don't say one type."""
    base, ty = rt, None
    for key in keys:
        path = f"{base}.{key}"
        types = R4_ELEMENTS.get(path)
        if types is None:
            for i in range(1, len(key)):
                if key[i].isupper() and (choice := R4_ELEMENTS.get(f"{base}.{key[:i]}[x]")):
                    ty_name = key[i:]
                    found = [t for t in choice.split(",") if t[:1].upper() + t[1:] == ty_name]
                    types, path = (found[0] if found else None), f"{base}.{key[:i]}[x]"
                    break
        if types is None:
            return None
        if types.startswith("@"):
            path, types = types[1:], "BackboneElement"
        if "," in types:
            return None
        ty = types
        base = path if ty in ("BackboneElement", "Element") else ty
    return ty


def walk_keyed(node, segs, ty, choices=None, keys=()):
    """walk, each value with the JSON keys it was reached by."""
    if not segs:
        yield keys, node
        return
    for item in node if isinstance(node, list) else [node]:
        if not isinstance(item, dict):
            continue
        seg, rest = segs[0], segs[1:]
        ks = [seg] if seg in item else []
        if not rest and ty:
            ks = [seg + ty[0].upper() + ty[1:]] if seg + ty[0].upper() + ty[1:] in item else []
        elif not ks:
            ks = [k for k in item if k.startswith(seg) and k[len(seg):][:1].isupper()
                  and (choices is None or k[len(seg):] in choices)]
        for k in ks:
            v = item[k]
            for x in v if isinstance(v, list) else [v]:
                yield from walk_keyed(x, rest, ty, choices, keys + (k,))


def reference_targets(r, rt, name, kind, sp):
    """A resource's values for a date, number or quantity parameter, as the
    reference reads them (ci/search_reference.py); None where it can't say
    (a Timing, an element of no single type, a value of a shape it doesn't
    read)."""
    p = sp.get((rt, name))
    if not p or not p.get("expression"):
        return None
    out = []
    for segs, ty, _ in parts(p["expression"], rt):
        for keys, v in walk_keyed(r, segs, ty, DATE_CHOICES if kind == "date" else None):
            et = element_type(rt, keys)
            if kind == "date":
                if et in ("date", "dateTime", "instant") and isinstance(v, str):
                    out.append((et, v))
                elif et == "Period" and isinstance(v, dict):
                    out.append(("Period", v.get("start"), v.get("end")))
                elif et == "Timing" and isinstance(v, dict):
                    import search_reference as ref
                    t = ref.timing_period(v)
                    if t is None:
                        return None  # no outer limits (bounds a Duration or Range only): said, unread
                    out.append(t)
                else:
                    return None
            elif kind == "number":
                if not isinstance(v, (int, decimal.Decimal)) or isinstance(v, bool):
                    return None
                out.append(str(v))
            elif kind == "quantity":
                if not isinstance(v, dict) or not isinstance(v.get("value"), (int, decimal.Decimal)):
                    return None
                out.append({"value": str(v["value"]), "system": v.get("system"), "code": v.get("code"), "unit": v.get("unit")})
    return out


PREFIX_FORMS = ("gt", "lt", "ge", "le", "ne", "sa", "eb")
# Parameters whose prefixes aren't searched, and why (reported).
PREFIXES_NOT_SEARCHED = {}


# --- Synthea -----------------------------------------------------------------

SYNTHEA_PATIENTS = 5


def build_synthea(defs, loaded):
    """Searches over Synthea's patients (design §3.3: volume and real links for
    chains, _has, includes and paging): for each of the first few patients and
    each type with a `patient` parameter they have resources of —
    `T?patient=Patient/x` (the answer known from the data; hundreds, so pages
    of 7 too), `Patient?_id=x&_revinclude=T:patient` (known), a chain on the
    patient's family name and a _has on one of their codes (with HAPI), and
    `T?patient=Patient/x&_sort=date` both ways (the set with HAPI, the order
    against the data)."""
    by_type = collections.defaultdict(list)
    for r in loaded:
        by_type[r["resourceType"]].append(r)
    sp = {}
    for e in json.load(open(defs))["entry"]:
        p = e["resource"]
        for b in p.get("base", []):
            sp[(b, p["code"])] = p
    values = lambda r, name, kind: param_values(r, r["resourceType"], name, kind, sp)  # noqa: E731
    searches, incs = [], []
    for pr in sorted(by_type["Patient"], key=lambda r: r["id"])[:SYNTHEA_PATIENTS]:
        pid = pr["id"]
        family = next((n["family"] for n in pr.get("name", []) if n.get("family")), None)
        for rt in sorted(by_type):
            if (rt, "patient") not in sp:
                continue
            mine = [r for r in by_type[rt] if f"Patient/{pid}" in values(r, "patient", "reference")]
            if not mine:
                continue
            ids = {r["id"] for r in mine}
            searches.append((rt, "patient", "patient", f"Patient/{pid}", ids))
            incs.append(("Patient", urllib.parse.urlencode([("_id", pid), ("_revinclude", f"{rt}:patient")]),
                         "_revinclude", {pid}, {f"{rt}/{i}" for i in ids}))
            if family:
                searches.append((rt, "patient.family", "chain", escape(family), None))
            code = next((v for r in mine for v in values(r, "code", "token")), None) if (rt, "code") in sp else None
            if code:
                searches.append(("Patient", f"_has:{rt}:patient:code", "_has", code, None))
            if (rt, "date") in sp:
                for desc in (False, True):
                    keys = {}
                    for r in mine:
                        ks = [sort_key("date", v) for v in values(r, "date", "date")]
                        if ks and all(k is not None for k in ks):
                            keys[r["id"]] = max(ks) if desc else min(ks)
                    q = urllib.parse.urlencode([("patient", f"Patient/{pid}"), ("_sort", ("-" if desc else "") + "date")])
                    incs.append((rt, q, "_sort desc" if desc else "_sort", keys, None))
    return searches, {}, incs


# --- compare ------------------------------------------------------------------

PAGE = 100  # both servers' default page size (ci/hapi/application.yaml)
SMALL_PAGE = 7  # an answer longer than this is fetched again in pages of 7


def all_ids(base, rt, query, page=PAGE):
    """The ids of the matches over every page, or an error: an id twice
    across pages, or a page before the last without `page` matches (includes
    don't count)."""
    url = f"{base}/{rt}?{query}" + (f"&_count={page}" if page != PAGE else "")
    ids, pages = [], 0
    while url:
        s, b = request("GET", url)
        if s != 200 or not isinstance(b, dict) or b.get("resourceType") != "Bundle":
            return None, why(s, b)
        got = [e["resource"]["id"] for e in b.get("entry", []) if e.get("search", {}).get("mode", "match") == "match"]
        ids += got
        url = next((l["url"] for l in b.get("link", []) if l["relation"] == "next"), None)
        if url and len(got) != page:
            return None, f"a page with {len(got)} matches before the last (_count {page})"
        pages += 1
        if pages > 200:
            return None, "more than 200 pages"
    dup = [i for i, n in collections.Counter(ids).items() if n > 1]
    if dup:
        return None, f"ids twice across pages: {dup[:5]}"
    return set(ids), None


def explain(p, loaded):
    """Which listed difference explains problem `p`: (list name, key), or None."""
    search, who = p["search"], p["who"]
    value = search.split("=", 1)[1]
    if who == "HAPI":
        for name, known in (("KNOWN_HAPI_DIFFS", KNOWN_HAPI_DIFFS), ("KNOWN_SPEC_READINGS", KNOWN_SPEC_READINGS)):
            if search in known:
                return name, search
        if p["kind"] == "reference" and value not in loaded:
            return "KNOWN_HAPI_DIFFS", "dangling-reference"
        if re.search(r"\?(_id|_tag|_profile|_security):missing=", search):
            return "KNOWN_HAPI_DIFFS", "meta-missing"
        if re.fullmatch(r"(date|number|quantity) (gt|lt|ge|le|ne|sa|eb)", p["kind"]):
            return "KNOWN_HAPI_DIFFS", "prefix-by-reference"
        if re.search(r"\?(_tag|_security)=[^|]*\|$", search) and str(p.get("HAPI", "")).startswith("400 HAPI-1218"):
            return "KNOWN_HAPI_DIFFS", "meta-system-only"
        if p["kind"] == "reference :missing":
            return "KNOWN_HAPI_DIFFS", "reference-missing"
        if p["kind"] == "reference :Type":
            name = search.split("?", 1)[1].split("=", 1)[0]
            if f"{name.split(':')[1]}/{value}" not in loaded:
                return "KNOWN_HAPI_DIFFS", "dangling-reference"
        return None
    if search in KNOWN_SAZARE_DEFECTS:
        return "KNOWN_SAZARE_DEFECTS", search
    if who == "sazare" and p["kind"] == "chain untyped" and "is ambiguous" in str(p.get("sazare", "")):
        return "KNOWN_SPEC_READINGS", "untyped-chain-ambiguous"
    if who == "both":
        for name, known in (("KNOWN_HAPI_DIFFS", KNOWN_HAPI_DIFFS), ("KNOWN_SPEC_READINGS", KNOWN_SPEC_READINGS)):
            if search in known:
                return name, search
    return None


def compare(defs, sazare, hapi, out, baseline=None, synthea=False):
    lines = [json.loads(line, parse_float=decimal.Decimal) for line in open(os.path.join(out, "loaded.ndjson"))]
    loaded = {f"{r['resourceType']}/{r['id']}" for r in lines}
    if synthea:
        searches, empty, incs = build_synthea(defs, lines)
    else:
        searches, empty, incs = build(defs, lines, sazare, hapi)
        # The comparison's own searches first; a generated one that repeats one is dropped.
        seen = set()
        searches = [s for s in OWN_SEARCHES + searches if (s[0], s[1], s[3]) not in seen and not seen.add((s[0], s[1], s[3]))]
    rows = collections.defaultdict(collections.Counter)
    problems = []  # each: search, kind, who (sazare | HAPI | both: they differ, no known answer)
    readings = set()
    for rt, name, kind, value, expected in searches:
        search = f"{rt}?{name}={value}"
        q = urllib.parse.urlencode({name: value})
        a, ea = all_ids(sazare, rt, q)
        b, eb = all_ids(hapi, rt, q)
        row = rows[kind]
        row["searches"] += 1
        if ea:
            problems.append({"search": search, "kind": kind, "who": "sazare", "sazare": ea, "HAPI": eb or sorted(b)[:10]})
            continue
        if eb:
            problems.append({"search": search, "kind": kind, "who": "HAPI", "HAPI": eb, "sazare": sorted(a)[:10]})
            # With a known answer, sazare is checked against it all the same.
            if expected is not None:
                if a == expected:
                    row["checked: known answer"] += 1
                else:
                    problems.append({"search": search, "kind": kind, "who": "sazare", "expected": sorted(expected)[:10],
                                     "sazare": sorted(a)[:10]})
            continue
        if expected is not None:
            # A known answer: sazare is checked against it, HAPI too.
            if a == expected:
                row["checked: known answer"] += 1
                if search in KNOWN_SPEC_READINGS:
                    readings.add(search)
            else:
                problems.append({"search": search, "kind": kind, "who": "sazare", "expected": sorted(expected)[:10],
                                 "sazare": sorted(a)[:10]})
            if b != expected:
                problems.append({"search": search, "kind": kind, "who": "HAPI", "expected": sorted(expected)[:10],
                                 "HAPI": sorted(b)[:10]})
        elif a == b:
            row["checked: same as HAPI" if a else "same, none"] += 1
        else:
            problems.append({"search": search, "kind": kind, "who": "both", "only sazare": sorted(a - b)[:10],
                             "only HAPI": sorted(b - a)[:10], "both": len(a & b)})
            continue
        # Pages: a longer answer again in pages of 7, the same ids.
        for who, base, got in (("sazare", sazare, a), ("HAPI", hapi, b)):
            # More than a hundred pages of 7: already paged at 100, not again.
            if SMALL_PAGE < len(got) <= SMALL_PAGE * 100:
                paged, err = all_ids(base, rt, q, SMALL_PAGE)
                if err or paged != got:
                    problems.append({"search": search + f"&_count={SMALL_PAGE}", "kind": kind, "who": who,
                                     "paging": err or f"{len(paged)} ids in pages, {len(got)} at once"})
                else:
                    row[f"paged ({who})"] += 1

    # Includes: the matches and the included resources, each server against
    # the answer known from the data.
    for rt, q, kind, want, want_inc in incs:
        search = f"{rt}?{q}"
        if kind.startswith("_sort"):
            row = rows[kind]
            row["searches"] += 1
            a, ea = ordered_ids(sazare, rt, q)
            b, eb = ordered_ids(hapi, rt, q)
            if ea or eb or set(a) != set(b):
                problems.append({"search": search, "kind": kind, "who": "sazare" if ea else "HAPI" if eb else "both",
                                 "sazare": ea or sorted(set(a) - set(b or []))[:10],
                                 "HAPI": eb or sorted(set(b) - set(a or []))[:10]})
                continue
            if want is not None:
                seq = [want[i] for i in a if i in want]
                desc = kind.endswith("desc")
                bad = next((j for j in range(1, len(seq)) if (seq[j] > seq[j - 1] if desc else seq[j] < seq[j - 1])), None)
                if bad is not None:
                    problems.append({"search": search, "kind": kind, "who": "sazare",
                                     "order": f"{[i for i in a if i in want][bad - 1:bad + 1]} out of order"})
                    continue
            row["checked: same as HAPI"] += 1
            continue
        row = rows[kind]
        row["searches"] += 1
        ok = True
        for who, base in (("sazare", sazare), ("HAPI", hapi)):
            got, err = all_ids(base, rt, q)
            inc, err2 = included(base, rt, q)
            err = err or err2
            if err or got != want or inc != want_inc:
                ok &= who != "sazare"
                problems.append({"search": search, "kind": kind, "who": who, "error": err,
                                 "matches": sorted(got or [])[:10], "expected matches": sorted(want)[:10],
                                 "only server": sorted((inc or set()) - want_inc)[:10],
                                 "only expected": sorted(want_inc - (inc or set()))[:10]})
        if ok:
            row["checked: known answer"] += 1

    used = collections.Counter()
    unexplained = []
    for p in problems:
        e = explain(p, loaded)
        if e:
            used[e] += 1
            rows[p["kind"]]["listed: " + ("sazare defect" if e[0] == "KNOWN_SAZARE_DEFECTS" else "HAPI's")] += 1
        else:
            unexplained.append(p)
            rows[p["kind"]]["not listed"] += 1
    cols = ["searches", "checked: same as HAPI", "checked: known answer", "same, none", "paged (sazare)",
            "paged (HAPI)", "listed: HAPI's", "listed: sazare defect", "not listed"]
    print("| type | " + " | ".join(cols) + " |")
    print("|---|" + "---:|" * len(cols))
    # Each type as written, then the other forms of each.
    for kind in list(TYPES) + sorted(k for k in rows if k not in TYPES):
        if kind in rows:
            print(f"| {kind} | " + " | ".join(str(rows[kind][c]) for c in cols) + " |")
    print("\nchecked: sazare's answer is HAPI's, both with matches, or the answer known from the data "
          "(a reference or profile as written; the comparison's own resources). A listed difference is "
          "not counted as checked. Pages: an answer of more than 7 fetched again with _count=7.")
    print("\nEach value found in the data is searched as written and in its other forms: a string's :exact "
          "and :contains, a token's code, |code, system| and :not, a reference's type, :missing; chains, "
          "_has, includes and sorts from the references in the data; every prefix on the first date, "
          "number and quantity value, answered by the reference (ci/search_reference.py).")
    if PREFIXES_NOT_SEARCHED:
        print(f"\nPrefixes not searched ({len(PREFIXES_NOT_SEARCHED)}: a value the reference doesn't read — "
              "an element of more than one type, a shape it doesn't know): "
              + "; ".join(f"{k} ({v})" for k, v in sorted(PREFIXES_NOT_SEARCHED.items())))
    print(f"\nParameters with nothing found to search ({len(empty)}), by type: "
          + ", ".join(f"{k} {n}" for k, n in sorted(collections.Counter(empty.values()).items())))
    json.dump({"rows": rows, "problems": problems, "nothing_found": empty},
              open(os.path.join(out, "compare.json"), "w"), indent=1, ensure_ascii=False, default=str)
    # For the conformance page on sazare.dev (ci/conformance_page.py): the
    # table's numbers, and the differences by the list that explains each.
    by_list = collections.Counter(name for name, _ in used.elements())
    json.dump({"hapi": os.environ.get("HAPI_VERSION", ""), "data": "Synthea" if synthea else "R4 examples",
               "rows": {k: dict(v) for k, v in rows.items()}, "differences": len(problems),
               "listed": dict(by_list), "not_listed": len(unexplained)},
              open(os.path.join(out, "summary.json"), "w"), indent=1)

    failed = False
    print(f"\n{len(problems)} differences, {len(problems) - len(unexplained)} of them listed:")
    for (name, key), n in sorted(used.items()):
        print(f"- {name} {key}: {n}")
    for key in sorted(readings):
        print(f"- KNOWN_SPEC_READINGS {key}: sazare follows its reading")
    if unexplained:
        failed = True
        print(f"\nDifferences not listed ({len(unexplained)}):")
        for p in unexplained:
            print("-", json.dumps(p, ensure_ascii=False, default=str))
    # The lists are the R4 examples': on Synthea, an entry unused is no news.
    stale = [] if synthea else [(name, k) for name, known in (("KNOWN_HAPI_DIFFS", KNOWN_HAPI_DIFFS),
                                           ("KNOWN_SAZARE_DEFECTS", KNOWN_SAZARE_DEFECTS))
             for k in known if (name, k) not in used]
    stale += [] if synthea else [("KNOWN_SPEC_READINGS", k) for k in KNOWN_SPEC_READINGS if k not in readings
                                 and ("KNOWN_SPEC_READINGS", k) not in used]
    if stale:
        failed = True
        print("\nListed, no longer differing or not followed (remove, or look):")
        for name, k in stale:
            print(f"- {name} {k}")
    if baseline:
        base = json.load(open(baseline))
        for kind, n in base.items():
            have = rows[kind]["checked: same as HAPI"] + rows[kind]["checked: known answer"]
            if have < n:
                failed = True
                print(f"\nFewer {kind} searches checked: {have} (baseline {n})")
            elif have > n:
                print(f"\n{kind}: {have} searches checked, more than the baseline {n}: raise it")
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) == 6 and sys.argv[1] == "load":
        load(*sys.argv[2:])
    elif len(sys.argv) in (6, 7) and sys.argv[1] == "compare":
        sys.exit(compare(*sys.argv[2:]))
    elif len(sys.argv) == 6 and sys.argv[1] == "synthea-load":
        load(*sys.argv[2:], own=False)
    elif len(sys.argv) in (6, 7) and sys.argv[1] == "synthea":
        sys.exit(compare(*sys.argv[2:], synthea=True))
    else:
        sys.exit(__doc__)
