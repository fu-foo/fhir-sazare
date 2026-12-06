"""Send the 8合目 first-scope requests to a FHIR server and record what it answers.

  python3 ci/http_probe.py BASE_URL OUT.json
  python3 ci/http_probe.py table A.json B.json

Each case sets up what it needs under ids unique to this run, sends one request, and
records the status, Location, ETag, Content-Type, and the OperationOutcome's issue codes
(or the Bundle's type and its entries' statuses). Nothing is judged here: the expected
answers come from http.html, written apart.
"""
import http.client
import json
import sys
import time
import urllib.parse

if sys.argv[1] == "table":
    # python3 http_probe.py table A.json B.json: the two servers' answers side by side
    a, b = (json.load(open(p)) for p in sys.argv[2:4])
    bres = {r["case"]: r for r in b["results"]}

    def short(r):
        s = str(r.get("status", r.get("error")))
        if r.get("issues"):
            s += " " + ",".join(r["issues"])
        if r.get("type"):
            s += f' {r["type"]} {r.get("entries")}'
        if "after" in r:
            s += f' after={r["after"]}'
        return s

    print(f'| case | {a["base"]} | {b["base"]} |\n|---|---|---|')
    for r in a["results"]:
        o = bres.get(r["case"], {})
        mark = "" if r.get("status") == o.get("status") else " **≠**"
        print(f'| {r["case"]}{mark} | {short(r)} | {short(o)} |')
    sys.exit(0)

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
