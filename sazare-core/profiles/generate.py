#!/usr/bin/env python3
"""The built-in US Core profiles, from the published package's snapshots.

  python3 sazare-core/profiles/generate.py <hl7.fhir.us.core package dir>

For each profile already under profiles/us-core/, writes its snapshot from
the package (package/StructureDefinition-<id>.json), keeping what profile
validation reads and dropping the rest (definitions, comments, mappings,
constraints' text): the size of the binary.

A snapshot, not the differential: a profile built on another profile (the
vital signs on us-core-vital-signs, the lab Observation on
us-core-observation-clinical-result) states in its differential only what it
changes, and what it inherits — Observation.subject required, say — would go
unchecked. (It did, until 0.22.)
"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "us-core")

ROOT_KEYS = ["resourceType", "id", "url", "version", "name", "status", "kind", "abstract", "type",
             "baseDefinition", "derivation", "fhirVersion"]
ELEMENT_KEYS = ["id", "path", "sliceName", "min", "max", "type", "binding", "mustSupport", "slicing"]
# What validation doesn't read, each dropped knowingly. A key in neither list
# stops the generation: a new kind of constraint (minValue, maxLength...) must
# be decided, not dropped unseen.
DROPPED = {
    # text for people
    "short", "definition", "comment", "requirements", "alias", "meaningWhenMissing", "orderMeaning", "example",
    "mapping", "extension",
    # what the base definition says, already applied in the snapshot
    "base", "isModifier", "isModifierReason", "isSummary", "representation", "contentReference",
    # FHIRPath invariants (us-core-6...): sazare doesn't evaluate FHIRPath
    # invariants (README, Limitations); `condition` names them
    "constraint", "condition",
}


def trim_element(e):
    unknown = [k for k in e if k not in ELEMENT_KEYS and k not in DROPPED and not k.startswith(("fixed", "pattern"))]
    if unknown:
        sys.exit(f"{e.get('id')}: {unknown}: neither kept nor dropped knowingly — decide (generate.py)")
    out = {k: e[k] for k in ELEMENT_KEYS if k in e}
    for k, v in e.items():
        if k.startswith(("fixed", "pattern")):
            out[k] = v
    if "binding" in out:
        out["binding"] = {k: out["binding"][k] for k in ("strength", "valueSet") if k in out["binding"]}
    if "type" in out:
        out["type"] = [{k: t[k] for k in ("code", "profile", "targetProfile") if k in t} for t in out["type"]]
    return out


def main(package):
    names = sorted(f for f in os.listdir(OUT) if f.endswith(".json"))
    for name in names:
        src = os.path.join(package, f"StructureDefinition-{name}")
        sd = json.load(open(src))
        out = {k: sd[k] for k in ROOT_KEYS if k in sd}
        out["snapshot"] = {"element": [trim_element(e) for e in sd["snapshot"]["element"]]}
        with open(os.path.join(OUT, name), "w") as f:
            json.dump(out, f, indent=1, ensure_ascii=False)
            f.write("\n")
    print(f"{len(names)} profiles written from {package}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
