#!/usr/bin/env python3
"""sazare's REST answers against the specification and HAPI FHIR (design/http-compare.md).

  python3 ci/http_compare.py run <base url> <out.json>
      send every case to one server and record what it answers.
  python3 ci/http_compare.py judge <sazare.json> <hapi.json> [baseline.json]
      judge both servers' answers against ci/http_reference.py (the
      specification's allowed answers), sazare's also against its recorded ones
      (ci/http_sazare.json: status and issue code), HAPI's differences against
      KNOWN_HAPI_DIFFS; print the table. Exit 1 on a sazare answer the reference
      doesn't allow or that differs from its record, a HAPI difference not listed,
      a listed one that no longer occurs, or fewer cases judged than the baseline
      (a ratchet).
  python3 ci/http_compare.py record <sazare.json>
      write ci/http_sazare.json from a run (when sazare's answer is meant to change:
      the diff of that file is the change, reviewed as such).

Each case sets up what it needs under ids unique to the run, sends one request,
and records the status, Location, ETag, Content-Type, the OperationOutcome's
issue codes (or the Bundle's type and its entries' statuses), and where a status
alone doesn't show it, what the case left behind (`after`).
"""
import http.client
import json
import os
import sys
import time
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import http_reference  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
RECORDED = os.path.join(HERE, "http_sazare.json")

# HAPI FHIR (ci/hapi/application.yaml) answering outside what the reference
# allows, each with the sentence it departs from. One that no longer occurs fails.
KNOWN_HAPI_DIFFS = {
    "create-unknown-element": "HAPI here validates nothing (ci/hapi: no request validation); what a write may "
                              "hold is the HL7 validator's to judge (ci/validator_compare.py)",
    "create-missing-required": "as create-unknown-element: no validation in this configuration",
    "update-if-match-stale": "409 for a stale If-Match; http.html: 'the server returns a 412 Precondition Failed'",
    "patch-if-match-stale": "409, as for update; http.html: PATCH's If-Match 'works exactly the same as specified "
                            "for update' (412)",
    "patch-changes-id": "200 with the id change dropped (the resource as it was); the patched result is "
                        "'processed as an Update', whose body id must be the URL's",
    "cond-update-one-id-differs": "200, the body's id ignored (http.html's 'SHALL ignore it'); the reference takes "
                                  "the list's 400 (READINGS: cond-update-id-differs)",
    "cond-delete-count-only": "a query of result parameters only matches every resource (412 for several; one "
                              "would be deleted), where HAPI refuses it for update, patch and create ('URL has no "
                              "search parameters')",
    "search-post-json-body": "200, the JSON body's criteria dropped (READINGS: json-search-body)",
    "accept-unsupported": "200 in JSON for Accept: image/png; http.html: '406 Not Acceptable is the appropriate "
                          "response when the Accept header requests a format that the server does not support'",
    "post-text-plain": "400 for Content-Type: text/plain; http.html: '415 Unsupported Media Type when the client "
                       "posts a format that is not supported'",
    "transaction-two-cond-creates-fullurl": "with a fullUrl each, the two merged: one Patient created, 200, and one "
                                            "response entry for the two; http.html: the response 'contains one entry "
                                            "for each entry in the request, in the same order' (READINGS: "
                                            "cond-create-twice; without a fullUrl HAPI refuses the pair)",
    "head-search": "400 for HEAD on a search; http.html: 'Servers that do not support HEAD MUST respond in accordance "
                   "with the HTTP specification, for example using a 405 (\"method not allowed\") or a 501'",
    "capability:updateCreate": "HAPI creates on a PUT to an id with nothing stored (update-as-create, 201) but its "
                               "CapabilityStatement doesn't say updateCreate",
    "capability:conditionalDelete": "HAPI says conditionalDelete: multiple, but with allow_multiple_delete: false "
                                    "(ci/hapi, pinned) answers several matches with 412: the statement doesn't follow "
                                    "the setting",
    "capability:conditionalRead": "HAPI answers If-None-Match with 304 (read-if-none-match) but its CapabilityStatement "
                                  "says no conditionalRead",
    "transaction-cond-create-match-and-put": "both done (READINGS: cond-create-match-overlap)",
    "transaction-put-then-delete": "a PUT and a DELETE of one resource both done; http.html: 'If any resource "
                                   "identities … overlap in steps 1-3, then the transaction SHALL fail' (HAPI "
                                   "refuses two PUTs of one id)",
    "batch-one-fails": "the whole batch a 400 (the invalid entry refused as the Bundle is read), the valid entry "
                       "not written; http.html: '200 Ok if the batch was processed correctly, regardless of the "
                       "success of the operations within'",
}


def issue(answer):
    """The first issue's code, or None."""
    issues = answer.get("issues") or []
    return issues[0].split("/", 1)[1] if issues else None


def recorded_of(answer):
    out = {"status": answer.get("status"), "issue": issue(answer)}
    if "after" in answer:
        out["after"] = answer["after"]
    return out


def ok(results, case, *statuses):
    return results.get(case, {}).get("status") in statuses


# What the CapabilityStatement says, against what the cases answered (design §8):
# a claim the behaviour doesn't keep, or a behaviour it doesn't claim.
def capability_problems(results):
    cap = (results.get("capability") or {}).get("after") or {}
    if not cap:
        return ["capability: no CapabilityStatement read"]
    checks = [
        ("updateCreate", (cap.get("updateCreate") is True) == ok(results, "update-as-create", 201),
         "updateCreate vs a PUT to a new id"),
        ("conditionalCreate", (cap.get("conditionalCreate") is True) == (ok(results, "cond-create-none", 201)
                                                                       and ok(results, "cond-create-one", 200)),
         "conditionalCreate vs If-None-Exist"),
        ("conditionalUpdate", (cap.get("conditionalUpdate") is True) == ok(results, "cond-update-one", 200),
         "conditionalUpdate vs PUT ?criteria"),
        ("conditionalDelete", {"single": ok(results, "cond-delete-many", 412) and ok(results, "cond-delete-one", 200, 204),
                               "multiple": ok(results, "cond-delete-many", 200, 204),
                               "not-supported": not ok(results, "cond-delete-one", 200, 204, 202)}
         .get(cap.get("conditionalDelete"), False), "conditionalDelete vs DELETE ?criteria"),
        ("conditionalRead", (cap.get("conditionalRead") in (None, "not-supported")) == ok(results, "read-if-none-match", 200),
         "conditionalRead vs If-None-Match"),
        ("patch", ("patch" in cap.get("interaction", [])) == ok(results, "patch", 200), "interaction patch vs PATCH"),
        ("history-instance", ("history-instance" in cap.get("interaction", [])) == ok(results, "history-instance", 200),
         "interaction history-instance vs _history"),
        ("history-type", ("history-type" in cap.get("interaction", [])) == ok(results, "history-type", 200),
         "interaction history-type vs /Patient/_history"),
        ("transaction", ("transaction" in cap.get("system", [])) == ok(results, "transaction", 200),
         "system interaction transaction"),
        # Only a 200 shows a batch processed (a 400 may be a refusal of batch, or of
        # the Bundle as read).
        ("batch", ("batch" in cap.get("system", [])) == ok(results, "batch-one-fails", 200),
         "system interaction batch"),
    ]
    return [f"capability:{name}: {what} disagree ({cap.get(name, cap.get('interaction'))})"
            for name, agrees, what in checks if not agrees]


def judge(sazare_path, hapi_path, baseline_path=None):
    s = {r["case"]: r for r in json.load(open(sazare_path))["results"]}
    h = {r["case"]: r for r in json.load(open(hapi_path))["results"]}
    recorded = json.load(open(RECORDED))
    wrong, rows, agree, allowed_differs = [], [], 0, 0
    for case, rule in http_reference.RULES.items():
        a, b = s.get(case), h.get(case)
        if a is None or b is None:
            wrong.append(f"{case}: not run on {'sazare' if a is None else 'HAPI'}")
            continue
        if "error" in a or "error" in b:
            wrong.append(f"{case}: could not be sent: {a.get('error') or b.get('error')}")
            continue
        sw = rule.judge(a)
        if case not in recorded:
            sw.append("no recorded answer (ci/http_sazare.json)")
        elif recorded_of(a) != recorded[case]:
            sw.append(f"answered {recorded_of(a)}, recorded {recorded[case]}")
        hw = rule.judge(b)
        known = KNOWN_HAPI_DIFFS.get(case)
        if hw and not known:
            wrong.append(f"{case}: HAPI {'; '.join(hw)} (not in KNOWN_HAPI_DIFFS)")
        if known and not hw:
            wrong.append(f"{case}: listed in KNOWN_HAPI_DIFFS, but HAPI answers as the reference allows now ({b.get('status')})")
        for w in sw:
            wrong.append(f"{case}: sazare {w}")
        same = a.get("status") == b.get("status")
        agree += same
        allowed_differs += (not same and not hw)
        rows.append((case, a, b, "" if same else ("HAPI listed" if hw else "both allowed")))
    # The CapabilityStatement against the answers: sazare's must agree; HAPI's
    # disagreements are listed (KNOWN_HAPI_DIFFS, "capability:<element>").
    for w in capability_problems(s):
        wrong.append(f"sazare {w}")
    hapi_cap = {w.split(":")[0] + ":" + w.split(":")[1] for w in capability_problems(h)}
    for key in sorted(hapi_cap - set(KNOWN_HAPI_DIFFS)):
        wrong.append(f"HAPI {key}: the CapabilityStatement and the answers disagree (not in KNOWN_HAPI_DIFFS)")
    for key in sorted(k for k in KNOWN_HAPI_DIFFS if k.startswith("capability:") and k not in hapi_cap):
        wrong.append(f"{key}: listed in KNOWN_HAPI_DIFFS, but HAPI's CapabilityStatement agrees now")
    stale = sorted(k for k in set(KNOWN_HAPI_DIFFS) - set(http_reference.RULES) if not k.startswith("capability:"))
    wrong += [f"{c}: in KNOWN_HAPI_DIFFS, no such case" for c in stale]
    stale = sorted(set(recorded) - set(http_reference.RULES))
    wrong += [f"{c}: in ci/http_sazare.json, no such case" for c in stale]

    def short(r):
        x = str(r.get("status"))
        if issue(r):
            x += f" {issue(r)}"
        if "after" in r:
            x += f" → {r['after']}"
        return x

    print(f"REST answers: {len(rows)} cases judged against the reference (ci/http_reference.py), "
          f"{len(http_reference.READINGS)} readings")
    print(f"- sazare: every answer as the reference allows and as recorded, or below: "
          f"{sum(1 for w in wrong if ': sazare ' in w or w.startswith('sazare capability'))} not")
    listed_cases = [k for k in KNOWN_HAPI_DIFFS if not k.startswith("capability:")]
    listed_cap = len(KNOWN_HAPI_DIFFS) - len(listed_cases)
    print(f"- HAPI FHIR: {len(rows) - len(listed_cases)} as the reference allows, {len(listed_cases)} listed "
          f"differences, and {listed_cap} where its CapabilityStatement and its answers disagree (KNOWN_HAPI_DIFFS)")
    print(f"- the same status on both: {agree}; different, both allowed: {allowed_differs}\n")
    print("| case | sazare | HAPI | |\n|---|---|---|---|")
    for case, a, b, note in rows:
        print(f"| {case} | {short(a)} | {short(b)} | {note} |")
    if baseline_path:
        base = json.load(open(baseline_path))["cases"]
        if len(rows) < base:
            wrong.append(f"{len(rows)} cases judged, fewer than the baseline's {base} ({baseline_path})")
        elif len(rows) > base:
            print(f"\n{len(rows)} cases judged, more than the baseline's {base}: raise it in {baseline_path}")
    if wrong:
        print("\nNot as the reference, the record or the lists say:")
        for w in wrong:
            print(f"  {w}")
        return 1
    return 0


def record(sazare_path):
    s = {r["case"]: recorded_of(r) for r in json.load(open(sazare_path))["results"]}
    with open(RECORDED, "w") as f:
        json.dump({c: s[c] for c in http_reference.RULES if c in s}, f, indent=1)
        f.write("\n")
    print(f"{len(s)} answers → {RECORDED}")


if sys.argv[1:2] == ["judge"] and len(sys.argv) in (4, 5):
    sys.exit(judge(*sys.argv[2:]))
if sys.argv[1:2] == ["record"] and len(sys.argv) == 3:
    record(sys.argv[2])
    sys.exit(0)
if sys.argv[1:2] != ["run"] or len(sys.argv) != 4:
    sys.exit(__doc__)
del sys.argv[1]
BASE = sys.argv[1].rstrip("/")
RUN = "p" + str(int(time.time()))
SYS = f"urn:probe:{RUN}"
FHIR = "application/fhir+json"


def send(method, path, body=None, headers=None, ctype=FHIR, raw=None):
    h = {"Accept": FHIR}
    if headers:
        h.update(headers)
    data = None
    if raw is not None:
        data = raw if isinstance(raw, bytes) else raw.encode()
    elif body is not None:
        data = json.dumps(body).encode()
    if data is not None and ctype:
        h["Content-Type"] = ctype
    # http.client, not urllib: urllib adds a form Content-Type to any body sent without one.
    u = urllib.parse.urlsplit(BASE + path)
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=60)
    conn.request(method, u.path + ("?" + u.query if u.query else ""), body=data, headers=h)
    r = conn.getresponse()
    status, hdrs = r.status, r.headers
    text = b"" if method == "HEAD" else r.read()
    conn.close()
    out = {"status": status}
    for k in ("Location", "Content-Location", "ETag", "Content-Type", "Last-Modified"):
        if hdrs.get(k):
            out[k] = hdrs.get(k)
    if text:
        try:
            j = json.loads(text)
        except ValueError:
            out["body"] = text[:80].decode(errors="replace")
        else:
            rt = j.get("resourceType")
            out["resourceType"] = rt
            if rt == "OperationOutcome":
                out["issues"] = [f'{i.get("severity")}/{i.get("code")}' for i in j.get("issue", [])]
                out["diag"] = [(i.get("diagnostics") or "")[:120] for i in j.get("issue", [])]
            elif rt == "Bundle":
                out["type"] = j.get("type")
                out["total"] = j.get("total")
                out["entries"] = [
                    (e.get("response") or {}).get("status") or (e.get("resource") or {}).get("id")
                    for e in j.get("entry", [])
                ]
                locs = [(e.get("response") or {}).get("location") for e in j.get("entry", [])]
                if any(locs):
                    out["locations"] = locs
                if j.get("type") == "history":
                    # Each entry: its request's method, whether it holds a
                    # resource, and its version (from the ETag).
                    out["history"] = [
                        [(e.get("request") or {}).get("method"), "resource" in e,
                         ((e.get("response") or {}).get("etag") or "").strip('W/"')]
                        for e in j.get("entry", [])
                    ]
                    out["links"] = sorted(l.get("relation") for l in j.get("link", []))
            elif rt == "CapabilityStatement":
                # What it says of Patient (every type is declared alike).
                rest = (j.get("rest") or [{}])[0]
                pt = next((r for r in rest.get("resource", []) if r.get("type") == "Patient"), {})
                out["capability"] = {
                    k: pt.get(k) for k in ("versioning", "readHistory", "updateCreate", "conditionalCreate",
                                           "conditionalRead", "conditionalUpdate", "conditionalDelete")
                }
                out["capability"]["interaction"] = sorted(i.get("code") for i in pt.get("interaction", []))
                out["capability"]["system"] = sorted(i.get("code") for i in rest.get("interaction", []))
            else:
                out["id"] = j.get("id")
                out["versionId"] = (j.get("meta") or {}).get("versionId")
    else:
        out["body"] = ""
    return out


def pat(pid=None, ident=None, family="Probe"):
    r = {"resourceType": "Patient", "name": [{"family": family}]}
    if pid:
        r["id"] = pid
    if ident:
        r["identifier"] = [{"system": SYS, "value": ident}]
    return r


def put(pid, **kw):
    return send("PUT", f"/Patient/{pid}", pat(pid, **kw))


def nid(name):
    return f"{RUN}-{name}"


CASES = []


def case(cid, area):
    def wrap(f):
        CASES.append((cid, area, f))
        return f
    return wrap


# ---- create ----
@case("create", "create")
def _():
    return send("POST", "/Patient", pat())

@case("create-with-id", "create")
def _():
    return send("POST", "/Patient", pat("client-chosen-" + RUN))

@case("create-unknown-type", "create")
def _():
    return send("POST", "/NoSuchType", {"resourceType": "NoSuchType"})

@case("create-not-json", "create")
def _():
    return send("POST", "/Patient", raw="{not json")

@case("create-type-mismatch", "create")
def _():
    return send("POST", "/Patient", {"resourceType": "Observation", "status": "final", "code": {"text": "x"}})

@case("create-unknown-element", "create")
def _():
    r = pat(); r["noSuchElement"] = 1
    return send("POST", "/Patient", r)

@case("create-bad-code", "create")
def _():
    r = pat(); r["gender"] = "not-a-gender"
    return send("POST", "/Patient", r)

@case("create-missing-required", "create")
def _():
    return send("POST", "/Observation", {"resourceType": "Observation", "code": {"text": "x"}})

# ---- read / vread / HEAD ----
@case("read", "read")
def _():
    put(nid("read"))
    return send("GET", f"/Patient/{nid('read')}")

@case("read-unknown", "read")
def _():
    return send("GET", f"/Patient/{nid('never')}")

@case("read-deleted", "read")
def _():
    put(nid("rdel")); send("DELETE", f"/Patient/{nid('rdel')}")
    return send("GET", f"/Patient/{nid('rdel')}")

@case("read-unknown-type", "read")
def _():
    return send("GET", "/NoSuchType/1")

@case("read-if-none-match", "read")
def _():
    put(nid("inm"))
    etag = send("GET", f"/Patient/{nid('inm')}").get("ETag", 'W/"1"')
    return send("GET", f"/Patient/{nid('inm')}", headers={"If-None-Match": etag})

@case("head-read", "read")
def _():
    put(nid("head"))
    return send("HEAD", f"/Patient/{nid('head')}")

@case("vread", "vread")
def _():
    put(nid("vr")); put(nid("vr"), family="Two")
    return send("GET", f"/Patient/{nid('vr')}/_history/1")

@case("vread-unknown-version", "vread")
def _():
    put(nid("vru"))
    return send("GET", f"/Patient/{nid('vru')}/_history/99")

@case("vread-deleted-version", "vread")
def _():
    put(nid("vrd")); send("DELETE", f"/Patient/{nid('vrd')}")
    return send("GET", f"/Patient/{nid('vrd')}/_history/2")

# ---- update ----
@case("update", "update")
def _():
    put(nid("up"))
    return put(nid("up"), family="Changed")

@case("update-as-create", "update")
def _():
    return put(nid("uac"))

@case("update-no-id", "update")
def _():
    return send("PUT", f"/Patient/{nid('upn')}", pat())

@case("update-id-mismatch", "update")
def _():
    return send("PUT", f"/Patient/{nid('upm')}", pat(nid("other")))

@case("update-deleted", "update")
def _():
    put(nid("upd")); send("DELETE", f"/Patient/{nid('upd')}")
    return put(nid("upd"))

@case("update-if-match-ok", "update")
def _():
    put(nid("im"))
    return send("PUT", f"/Patient/{nid('im')}", pat(nid("im")), headers={"If-Match": 'W/"1"'})

@case("update-if-match-stale", "update")
def _():
    # The second PUT changes the content: a server may keep the version for an identical one.
    put(nid("ims")); put(nid("ims"), family="Two")
    return send("PUT", f"/Patient/{nid('ims')}", pat(nid("ims")), headers={"If-Match": 'W/"1"'})

@case("update-invalid", "update")
def _():
    r = pat(nid("upi")); r["gender"] = "not-a-gender"
    return send("PUT", f"/Patient/{nid('upi')}", r)

# ---- patch ----
PATCH = [{"op": "replace", "path": "/name/0/family", "value": "Patched"}]

@case("patch", "patch")
def _():
    put(nid("pa"))
    return send("PATCH", f"/Patient/{nid('pa')}", PATCH, ctype="application/json-patch+json")

@case("patch-unknown", "patch")
def _():
    return send("PATCH", f"/Patient/{nid('pau')}", PATCH, ctype="application/json-patch+json")

@case("patch-if-match-stale", "patch")
def _():
    put(nid("pas")); put(nid("pas"), family="Two")
    return send("PATCH", f"/Patient/{nid('pas')}", PATCH, ctype="application/json-patch+json",
                headers={"If-Match": 'W/"1"'})

@case("patch-fails-to-apply", "patch")
def _():
    put(nid("paf"))
    return send("PATCH", f"/Patient/{nid('paf')}", [{"op": "replace", "path": "/nope/0/x", "value": 1}],
                ctype="application/json-patch+json")

@case("patch-makes-invalid", "patch")
def _():
    put(nid("pai"))
    return send("PATCH", f"/Patient/{nid('pai')}", [{"op": "add", "path": "/gender", "value": "not-a-gender"}],
                ctype="application/json-patch+json")

@case("patch-changes-id", "patch")
def _():
    put(nid("pid"))
    r = send("PATCH", f"/Patient/{nid('pid')}", [{"op": "replace", "path": "/id", "value": "other"}],
             ctype="application/json-patch+json")
    r["after"] = [send("GET", f"/Patient/{nid('pid')}").get("versionId"), send("GET", "/Patient/other")["status"]]
    return r

# ---- delete ----
@case("delete", "delete")
def _():
    put(nid("de"))
    return send("DELETE", f"/Patient/{nid('de')}")

@case("delete-again", "delete")
def _():
    put(nid("de2")); send("DELETE", f"/Patient/{nid('de2')}")
    return send("DELETE", f"/Patient/{nid('de2')}")

@case("delete-unknown", "delete")
def _():
    return send("DELETE", f"/Patient/{nid('deu')}")

@case("delete-referenced", "delete")
def _():
    put(nid("der"))
    send("PUT", f"/Observation/{nid('der-o')}", {"resourceType": "Observation", "id": nid("der-o"), "status": "final",
         "code": {"text": "x"}, "subject": {"reference": f"Patient/{nid('der')}"}})
    return send("DELETE", f"/Patient/{nid('der')}")

# ---- conditional create ----
def cc(ident):
    return send("POST", "/Patient", pat(ident=ident), headers={"If-None-Exist": f"identifier={SYS}|{ident}"})

@case("cond-create-none", "conditional create")
def _():
    return cc(nid("cc0"))

@case("cond-create-one", "conditional create")
def _():
    put(nid("cc1"), ident=nid("cc1"))
    return cc(nid("cc1"))

@case("cond-create-many", "conditional create")
def _():
    put(nid("cc2a"), ident=nid("cc2")); put(nid("cc2b"), ident=nid("cc2"))
    return cc(nid("cc2"))

# ---- conditional update ----
def cu(ident, body):
    return send("PUT", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + ident)}", body)

@case("cond-update-none-no-id", "conditional update")
def _():
    return cu(nid("cu0"), pat(ident=nid("cu0")))

@case("cond-update-none-with-id", "conditional update")
def _():
    return cu(nid("cu0i"), pat(nid("cu0i"), ident=nid("cu0i")))

@case("cond-update-one", "conditional update")
def _():
    put(nid("cu1"), ident=nid("cu1"))
    return cu(nid("cu1"), pat(ident=nid("cu1"), family="Changed"))

@case("cond-update-one-id-matches", "conditional update")
def _():
    put(nid("cu1m"), ident=nid("cu1m"))
    return cu(nid("cu1m"), pat(nid("cu1m"), ident=nid("cu1m"), family="Changed"))

@case("cond-update-one-id-differs", "conditional update")
def _():
    put(nid("cu1d"), ident=nid("cu1d"))
    r = cu(nid("cu1d"), pat(nid("other-cu1d"), ident=nid("cu1d")))
    r["after"] = [send("GET", f"/Patient/{nid('cu1d')}").get("versionId"), send("GET", f"/Patient/{nid('other-cu1d')}")["status"]]
    return r

@case("cond-update-many", "conditional update")
def _():
    put(nid("cu2a"), ident=nid("cu2")); put(nid("cu2b"), ident=nid("cu2"))
    return cu(nid("cu2"), pat(ident=nid("cu2")))

# ---- conditional delete ----
def cd(ident):
    return send("DELETE", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + ident)}")

@case("cond-delete-none", "conditional delete")
def _():
    return cd(nid("cd0"))

@case("cond-delete-one", "conditional delete")
def _():
    put(nid("cd1"), ident=nid("cd1"))
    return cd(nid("cd1"))

@case("cond-delete-many", "conditional delete")
def _():
    put(nid("cd2a"), ident=nid("cd2")); put(nid("cd2b"), ident=nid("cd2"))
    r = cd(nid("cd2"))
    r["after"] = [send("GET", f"/Patient/{nid('cd2a')}")["status"], send("GET", f"/Patient/{nid('cd2b')}")["status"]]
    return r

# ---- conditional patch ----
def cp(ident):
    return send("PATCH", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + ident)}", PATCH,
                ctype="application/json-patch+json")

@case("cond-patch-none", "conditional patch")
def _():
    return cp(nid("cp0"))

@case("cond-patch-one", "conditional patch")
def _():
    put(nid("cp1"), ident=nid("cp1"))
    return cp(nid("cp1"))

@case("cond-patch-many", "conditional patch")
def _():
    put(nid("cp2a"), ident=nid("cp2")); put(nid("cp2b"), ident=nid("cp2"))
    return cp(nid("cp2"))

# ---- conditional, with result parameters only (no criterion) ----
@case("cond-delete-count-only", "conditional delete")
def _():
    put(nid("cdc"))
    return send("DELETE", "/Patient?_count=1")

@case("cond-patch-format-only", "conditional patch")
def _():
    return send("PATCH", "/Patient?_format=json", PATCH, ctype="application/json-patch+json")

@case("cond-update-sort-only", "conditional update")
def _():
    return send("PUT", "/Patient?_sort=family", pat())

@case("cond-create-count-only", "conditional create")
def _():
    return send("POST", "/Patient", pat(), headers={"If-None-Exist": "_count=1"})

# ---- history (milestone 2) ----
def made_four(pid):
    """Create, update, delete and create again: four versions, one a delete."""
    put(pid)
    put(pid, family="Two")
    send("DELETE", f"/Patient/{pid}")
    put(pid, family="Three")

@case("history-instance", "history")
def _():
    made_four(nid("hi"))
    r = send("GET", f"/Patient/{nid('hi')}/_history")
    r["after"] = r.get("history")
    return r

@case("history-unknown", "history")
def _():
    return send("GET", f"/Patient/{nid('hnone')}/_history")

@case("history-count", "history")
def _():
    made_four(nid("hc"))
    r = send("GET", f"/Patient/{nid('hc')}/_history?_count=1")
    r["after"] = [len(r.get("history") or []), "next" in (r.get("links") or [])]
    return r

@case("history-since", "history")
def _():
    put(nid("hs"))
    time.sleep(1.1)
    since = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    time.sleep(1.1)
    put(nid("hs"), family="Later")
    r = send("GET", f"/Patient/{nid('hs')}/_history?_since={since}")
    r["after"] = [v for _, _, v in (r.get("history") or [])]
    return r

@case("history-param-twice", "history")
def _():
    put(nid("h2"))
    return send("GET", f"/Patient/{nid('h2')}/_history?_count=1&_count=2")

@case("history-unknown-param", "history")
def _():
    put(nid("hu"))
    return send("GET", f"/Patient/{nid('hu')}/_history?_bogus=1")

@case("history-type", "history")
def _():
    return send("GET", "/Patient/_history")

@case("history-bundle-to-base", "bundle")
def _():
    hb = nid("hb")
    return tx([{"fullUrl": f"{BASE}/Patient/{hb}", "resource": pat(hb),
                "request": {"method": "PUT", "url": f"Patient/{hb}"}, "response": {"status": "201"}}], "history")

# ---- Prefer, HEAD, conditional read of a version, the CapabilityStatement ----
def prefer(value):
    r = send("POST", "/Patient", pat(), headers={"Prefer": f"return={value}"})
    r["after"] = r.get("resourceType") or "no body"
    return r

@case("prefer-minimal", "create")
def _():
    return prefer("minimal")

@case("prefer-representation", "create")
def _():
    return prefer("representation")

@case("prefer-operationoutcome", "create")
def _():
    return prefer("OperationOutcome")

@case("head-search", "search")
def _():
    put(nid("hd"), ident=nid("hd"))
    r = send("HEAD", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + nid('hd'))}")
    r["after"] = r.get("body")
    return r

@case("vread-if-none-match", "vread")
def _():
    put(nid("vinm"))
    return send("GET", f"/Patient/{nid('vinm')}/_history/1", headers={"If-None-Match": 'W/"1"'})

@case("capability", "capability")
def _():
    r = send("GET", "/metadata")
    r["after"] = r.get("capability")
    return r

# ---- search ----
@case("search-get", "search")
def _():
    put(nid("s1"), ident=nid("s"))
    return send("GET", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + nid('s'))}")

@case("search-post-form", "search")
def _():
    put(nid("s2"), ident=nid("sp"))
    return send("POST", "/Patient/_search", raw=urllib.parse.urlencode({"identifier": f"{SYS}|{nid('sp')}"}),
                ctype="application/x-www-form-urlencoded")

@case("search-post-form-and-url", "search")
def _():
    put(nid("s3"), ident=nid("spu"), family="Both")
    return send("POST", f"/Patient/_search?family=Both",
                raw=urllib.parse.urlencode({"identifier": f"{SYS}|{nid('spu')}"}),
                ctype="application/x-www-form-urlencoded")

@case("search-empty-value", "search")
def _():
    # search.html: "Empty parameters are not an error - they are just ignored".
    put(nid("sev"), ident=nid("sev"))
    r = send("GET", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + nid('sev'))}&family=")
    r["after"] = r.get("total")
    return r

@case("search-name-no-value", "search")
def _():
    put(nid("snv"), ident=nid("snv"))
    return send("GET", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + nid('snv'))}&family")

@case("search-post-json-body", "search")
def _():
    return send("POST", "/Patient/_search", {"resourceType": "Parameters"})

@case("search-unknown-param", "search")
def _():
    return send("GET", "/Patient?noSuchParam=1")

@case("search-unknown-type", "search")
def _():
    return send("GET", "/NoSuchType?name=x")

# ---- content negotiation ----
@case("accept-xml", "content")
def _():
    put(nid("cx"))
    return send("GET", f"/Patient/{nid('cx')}", headers={"Accept": "application/fhir+xml"})

@case("format-xml", "content")
def _():
    put(nid("fx"))
    return send("GET", f"/Patient/{nid('fx')}?_format=xml")

@case("accept-json-generic", "content")
def _():
    put(nid("cj"))
    return send("GET", f"/Patient/{nid('cj')}", headers={"Accept": "application/json"})

@case("accept-any", "content")
def _():
    put(nid("ca"))
    return send("GET", f"/Patient/{nid('ca')}", headers={"Accept": "*/*"})

@case("accept-unsupported", "content")
def _():
    put(nid("cu"))
    return send("GET", f"/Patient/{nid('cu')}", headers={"Accept": "image/png"})

@case("post-xml", "content")
def _():
    return send("POST", "/Patient", raw='<Patient xmlns="http://hl7.org/fhir"/>', ctype="application/fhir+xml")

@case("post-text-plain", "content")
def _():
    return send("POST", "/Patient", pat(), ctype="text/plain")

@case("post-json-generic", "content")
def _():
    return send("POST", "/Patient", pat(), ctype="application/json")

@case("post-no-content-type", "content")
def _():
    return send("POST", "/Patient", pat(), ctype=None)

# ---- Bundle ----
def tx(entries, btype="transaction"):
    return send("POST", "", {"resourceType": "Bundle", "type": btype, "entry": entries})

@case("transaction", "bundle")
def _():
    u = "urn:uuid:" + "0" * 8 + "-0000-4000-8000-" + RUN[-12:].rjust(12, "0")
    r = tx([
        {"fullUrl": u, "resource": pat(), "request": {"method": "POST", "url": "Patient"}},
        {"resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                      "subject": {"reference": u}}, "request": {"method": "POST", "url": "Observation"}},
        {"resource": pat(nid("tx-put")), "request": {"method": "PUT", "url": f"Patient/{nid('tx-put')}"}},
    ])
    return r

@case("transaction-one-fails", "bundle")
def _():
    bad = pat(nid("txf-bad")); bad["gender"] = "nope"
    r = tx([
        {"resource": pat(nid("txf-ok")), "request": {"method": "PUT", "url": f"Patient/{nid('txf-ok')}"}},
        {"resource": bad, "request": {"method": "PUT", "url": f"Patient/{nid('txf-bad')}"}},
    ])
    r["after"] = send("GET", f"/Patient/{nid('txf-ok')}")["status"]
    return r

@case("transaction-same-identity-twice", "bundle")
def _():
    return tx([
        {"resource": pat(nid("txd")), "request": {"method": "PUT", "url": f"Patient/{nid('txd')}"}},
        {"resource": pat(nid("txd"), family="B"), "request": {"method": "PUT", "url": f"Patient/{nid('txd')}"}},
    ])

@case("transaction-cond-ref-none", "bundle")
def _():
    return tx([{"resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                             "subject": {"reference": f"Patient?identifier={SYS}|{nid('nobody')}"}},
                "request": {"method": "POST", "url": "Observation"}}])

@case("transaction-cond-ref-one", "bundle")
def _():
    put(nid("txr"), ident=nid("txr"))
    return tx([{"resource": {"resourceType": "Observation", "status": "final", "code": {"text": "x"},
                             "subject": {"reference": f"Patient?identifier={SYS}|{nid('txr')}"}},
                "request": {"method": "POST", "url": "Observation"}}])

def ccx(ident):
    return {"resource": pat(ident=ident), "request": {"method": "POST", "url": "Patient",
            "ifNoneExist": f"identifier={SYS}|{ident}"}}

def count_ident(ident):
    return send("GET", f"/Patient?identifier={urllib.parse.quote(SYS + '|' + ident)}").get("total")

@case("transaction-two-cond-creates-no-match", "bundle")
def _():
    r = tx([ccx(nid("tcc0")), ccx(nid("tcc0"))])
    r["after"] = count_ident(nid("tcc0"))
    return r

@case("transaction-two-cond-creates-one-match", "bundle")
def _():
    put(nid("tcc1"), ident=nid("tcc1"))
    r = tx([ccx(nid("tcc1")), ccx(nid("tcc1"))])
    r["after"] = count_ident(nid("tcc1"))
    return r

@case("transaction-two-cond-creates-fullurl", "bundle")
def _():
    # As two-cond-creates-no-match, each entry with its own fullUrl (HAPI refuses
    # the pair without one as "anonymous entries": does it with them?).
    entries = []
    for n in (1, 2):
        e = ccx(nid("tccf"))
        e["fullUrl"] = f"urn:uuid:00000000-0000-4000-8000-{RUN[-11:].rjust(11, '0')}{n}"
        entries.append(e)
    r = tx(entries)
    r["after"] = count_ident(nid("tccf"))
    return r

@case("transaction-cond-create-match-and-put", "bundle")
def _():
    put(nid("tcc2"), ident=nid("tcc2"))
    return tx([ccx(nid("tcc2")), {"resource": pat(nid("tcc2"), ident=nid("tcc2"), family="X"),
                                   "request": {"method": "PUT", "url": f"Patient/{nid('tcc2')}"}}])

@case("transaction-put-then-delete", "bundle")
def _():
    return tx([{"resource": pat(nid("tpd")), "request": {"method": "PUT", "url": f"Patient/{nid('tpd')}"}},
               {"request": {"method": "DELETE", "url": f"Patient/{nid('tpd')}"}}])

@case("transaction-empty", "bundle")
def _():
    return tx([])

@case("transaction-get-entry", "bundle")
def _():
    put(nid("txg"))
    return tx([{"request": {"method": "GET", "url": f"Patient/{nid('txg')}"}}])

@case("transaction-relative-fullurl", "bundle")
def _():
    return tx([{"fullUrl": f"Patient/{nid('txrel')}", "resource": pat(nid("txrel")),
                "request": {"method": "PUT", "url": f"Patient/{nid('txrel')}"}}])

@case("batch-one-fails", "bundle")
def _():
    bad = pat(nid("bf-bad")); bad["gender"] = "nope"
    r = tx([
        {"resource": pat(nid("bf-ok")), "request": {"method": "PUT", "url": f"Patient/{nid('bf-ok')}"}},
        {"resource": bad, "request": {"method": "PUT", "url": f"Patient/{nid('bf-bad')}"}},
        {"request": {"method": "GET", "url": f"Patient/{nid('never')}"}},
    ], "batch")
    r["after"] = send("GET", f"/Patient/{nid('bf-ok')}")["status"]
    return r

@case("bundle-collection-to-base", "bundle")
def _():
    return tx([{"resource": pat(nid("col"))}], "collection")

@case("bundle-entry-no-request", "bundle")
def _():
    return tx([{"resource": pat(nid("nreq"))}])


results = []
for cid, area, f in CASES:
    try:
        r = f()
    except Exception as e:  # a case that cannot be sent is recorded, not skipped
        r = {"error": repr(e)}
    results.append({"case": cid, "area": area, **r})
json.dump({"base": BASE, "run": RUN, "results": results}, open(sys.argv[2], "w"), indent=1)
print(f"{len(results)} cases → {sys.argv[2]}")
