#!/usr/bin/env python3
"""Synthea's FHIR output as NDJSON to PUT, ids kept (design/search-compare.md,
§3.3, decision 4).

  python3 ci/synthea_ndjson.py <synthea output fhir dir> > synthea.ndjson

Synthea writes a transaction Bundle per patient whose entries are POSTs with
`urn:uuid:` fullUrls, and two Bundles (hospitals, practitioners) the patients
refer to by conditional references (`Practitioner?identifier=system|value`).
POSTed into two servers, each would give its own ids, and their answers
couldn't be compared by id. So every resource keeps its id (the uuid), and
every reference becomes `Type/id`: a `urn:uuid:` one by the Bundle's
fullUrls, a conditional one by the identifier it names. A contained one
(`#coverage`) stays as written. The hospitals and practitioners come first,
so each reference points at a resource already loaded.
"""
import json
import os
import sys


def main(directory):
    files = sorted(os.listdir(directory))
    shared = [f for f in files if f.startswith(("hospitalInformation", "practitionerInformation"))]
    patients = [f for f in files if f.endswith(".json") and f not in shared]
    bundles = [json.load(open(os.path.join(directory, f))) for f in shared + patients]
    by_url, by_identifier = {}, {}
    for b in bundles:
        for e in b.get("entry", []):
            r = e["resource"]
            local = f"{r['resourceType']}/{r['id']}"
            if e.get("fullUrl"):
                by_url[e["fullUrl"]] = local
            for i in r.get("identifier", []):
                if i.get("system") and i.get("value"):
                    by_identifier[f"{r['resourceType']}?identifier={i['system']}|{i['value']}"] = local
    unresolved = set()

    def rewrite(node):
        if isinstance(node, dict):
            ref = node.get("reference")
            if isinstance(ref, str) and not ref.startswith("#"):
                local = by_url.get(ref) or by_identifier.get(ref)
                if local:
                    node["reference"] = local
                else:
                    unresolved.add(ref.split("|")[0])
            for v in node.values():
                rewrite(v)
        elif isinstance(node, list):
            for v in node:
                rewrite(v)

    for b in bundles:
        for e in b.get("entry", []):
            r = e["resource"]
            rewrite(r)
            print(json.dumps(r, ensure_ascii=False))
    if unresolved:
        print(f"unresolved references: {sorted(unresolved)[:10]}", file=sys.stderr)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
