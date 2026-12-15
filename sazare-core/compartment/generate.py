#!/usr/bin/env python3
"""Generate patient.tsv: R4's Patient compartment, type by type.

  curl -sfLO https://hl7.org/fhir/R4/definitions.json.zip && unzip definitions.json.zip
  python3 sazare-core/compartment/generate.py profiles-resources.json search-parameters.json \
      > sazare-core/compartment/patient.tsv

One line per resource type the CompartmentDefinition `patient` gives a
parameter: the type, the parameters (comma-separated), and the elements
those parameters read on the type (comma-separated paths, `a.b` through each
`a` to its `b`), taken from the search parameters' expressions. A resource
is in a patient's compartment when one of those elements references the
Patient.

A type in this file is never outside the compartment: one sazare's own list
(src/compartment.rs) doesn't name gets its elements from here. (Six types
were missing from that list, and a patient's token read every patient's
Appointments.)

An expression this can't reduce to element paths fails the generator.

Source: HL7 FHIR R4 (4.0.1), CC0-1.0 (see NOTICE.md).
"""
import json
import re
import sys


def paths(expression, resource_type):
    """The element paths `expression` reads on `resource_type`."""
    out = []
    for part in expression.split("|"):
        part = part.strip()
        # `(X.y as Reference)`, `X.y.where(resolve() is Patient)`, `X.y.as(Reference)`
        part = re.sub(r"^\((.*) as [A-Za-z]+\)$", r"\1", part)
        part = re.sub(r"\.where\(resolve\(\) is [A-Za-z]+\)$", "", part)
        part = re.sub(r"\.as\([A-Za-z]+\)$", "", part)
        if not part.startswith(resource_type + "."):
            continue
        path = part[len(resource_type) + 1:]
        if not re.fullmatch(r"[A-Za-z]+(\.[A-Za-z]+)*", path):
            sys.exit(f"{resource_type}: can't read '{part}' as an element path")
        if path not in out:
            out.append(path)
    return out


def main(resources, search_parameters):
    compartment = next(
        e["resource"] for e in json.load(open(resources))["entry"]
        if e["resource"]["resourceType"] == "CompartmentDefinition" and e["resource"]["code"] == "Patient"
    )
    expressions = {}
    for e in json.load(open(search_parameters))["entry"]:
        sp = e["resource"]
        for base in sp.get("base", []):
            if sp.get("expression"):
                expressions[(base, sp["code"])] = sp["expression"]
    for r in sorted(compartment["resource"], key=lambda r: r["code"]):
        params = r.get("param", [])
        if not params:
            continue
        rt = r["code"]
        elements = []
        for p in params:
            expression = expressions.get((rt, p))
            if expression is None:
                sys.exit(f"{rt}: no search parameter '{p}'")
            found = paths(expression, rt)
            if not found:
                sys.exit(f"{rt}: '{p}' reads no element of the type ({expression})")
            elements += [x for x in found if x not in elements]
        print(f"{rt}\t{','.join(params)}\t{','.join(elements)}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
