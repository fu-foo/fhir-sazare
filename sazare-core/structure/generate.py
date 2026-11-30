#!/usr/bin/env python3
"""Generate r4.tsv: every element of the R4 resources and complex data types.

  curl -sfLO https://hl7.org/fhir/R4/profiles-resources.json
  curl -sfLO https://hl7.org/fhir/R4/profiles-types.json
  python3 sazare-core/structure/generate.py profiles-resources.json profiles-types.json > sazare-core/structure/r4.tsv

One line per element (from the snapshots, so inherited ones are there too):
path, max cardinality, its types (comma-separated) or `@path` for an element
defined as another's content (`Questionnaire.item.item` →
`@Questionnaire.item`), and min cardinality. The validator checks a
resource's elements against it: known names, JSON types, a list or a single
value, required elements.

With `--primitives`, the primitive types instead: name and the regex their
values match (from profiles-types.json), into r4-primitives.tsv:

  python3 sazare-core/structure/generate.py --primitives profiles-types.json > sazare-core/structure/r4-primitives.tsv

With `--bindings`, the required bindings and the codes they allow, from the
definitions (https://hl7.org/fhir/R4/definitions.json.zip), into r4-bindings.tsv:

  python3 sazare-core/structure/generate.py --bindings <definitions dir> > sazare-core/structure/r4-bindings.tsv

`bind <path> <value set>` for each element bound `required` (from the
snapshots, so a path is as r4.tsv names it); `ext <extension url> <value set>`
for each core extension whose value is bound `required`; `vs <value set> <system> <codes…>`
for each value set whose codes R4 itself enumerates; `cs <system> <codes…>` for
each complete code system those draw on (a profile's value set may include it
whole). A value set R4 can't enumerate — MIME types (BCP 13), UCUM, ISO 4217
currencies, a filter — has no `vs` line: its codes aren't checked (listed on
stderr), only that a code is given.

Source: HL7 FHIR R4 (4.0.1), CC0-1.0 (see NOTICE.md).
"""
import json
import sys

SYSTEM = {"http://hl7.org/fhirpath/System.String": "string"}
FHIR_TYPE = "http://hl7.org/fhir/StructureDefinition/structuredefinition-fhir-type"


def fhir_type(t):
    """An element's FHIR type. Resource.id, Element.id and Extension.url are
    typed `System.String` in FHIRPath terms, with the FHIR type (`id`, `uri`,
    `string`) in the structuredefinition-fhir-type extension: read as plain
    strings, a contained resource's id and an extension's url weren't
    checked as an id and a uri."""
    for x in t.get("extension", []):
        if x.get("url") == FHIR_TYPE:
            return x.get("valueUrl") or x.get("valueUri")
    return SYSTEM.get(t["code"], t["code"])


def main(*srcs):
    for src in srcs:
        for entry in json.load(open(src))["entry"]:
            sd = entry["resource"]
            if sd.get("resourceType") != "StructureDefinition":
                continue
            if sd["kind"] not in ("resource", "complex-type") or sd.get("derivation") == "constraint":
                continue
            for el in sd["snapshot"]["element"]:
                path = el["path"]
                if "." not in path:
                    continue
                if "contentReference" in el:
                    types = "@" + el["contentReference"].lstrip("#")
                elif sd["kind"] == "resource" and path == sd["type"] + ".id":
                    # A resource's id is an `id` (R4 Resource): the snapshot's
                    # fhir-type extension says `string` here, as for Element.id.
                    types = "id"
                else:
                    types = ",".join(fhir_type(t) for t in el.get("type", []))
                print(f"{path}\t{el.get('max', '*')}\t{types}\t{el.get('min', 0)}")


def primitives(src):
    for entry in json.load(open(src))["entry"]:
        sd = entry["resource"]
        if sd.get("resourceType") != "StructureDefinition" or sd.get("kind") != "primitive-type":
            continue
        for el in sd["snapshot"]["element"]:
            if not el["path"].endswith(".value"):
                continue
            for t in el.get("type", []):
                for x in t.get("extension", []):
                    if x["url"].endswith("/regex"):
                        print(f"{sd['id']}\t{x['valueString']}")


def bindings(d):
    cs, vs = {}, {}
    for f in ("valuesets.json", "v3-codesystems.json", "v2-tables.json"):
        for e in json.load(open(f"{d}/{f}"))["entry"]:
            r = e["resource"]
            {"CodeSystem": cs, "ValueSet": vs}.get(r["resourceType"], {})[r["url"]] = r

    def codes(c):
        out = []
        def walk(concepts):
            for x in concepts:
                out.append(x["code"])
                walk(x.get("concept", []))
        walk(c.get("concept", []))
        return out

    def expand(url, seen=()):
        """{system: [codes]}, or None with why when R4 doesn't enumerate it."""
        v = vs.get(url)
        if v is None or url in seen or "compose" not in v:
            return None, f"{url}: not in R4"
        out = {}
        for inc in v["compose"].get("include", []):
            if inc.get("filter") or inc.get("valueSet"):
                return None, f"{url}: a filter or an included value set"
            system = inc["system"]
            if "concept" in inc:
                part = [c["code"] for c in inc["concept"]]
            elif cs.get(system, {}).get("content") == "complete":
                part = codes(cs[system])
            else:
                return None, f"{url}: {system} isn't enumerated in R4"
            out.setdefault(system, []).extend(c for c in part if c not in out.get(system, []))
        for exc in v["compose"].get("exclude", []):
            if "concept" not in exc:
                return None, f"{url}: an exclude by filter"
            drop = {c["code"] for c in exc["concept"]}
            out[exc["system"]] = [c for c in out.get(exc["system"], []) if c not in drop]
        return out, None

    binds, sets, unchecked = [], {}, {}
    for f in ("profiles-types.json", "profiles-resources.json"):
        for e in json.load(open(f"{d}/{f}"))["entry"]:
            sd = e["resource"]
            if sd.get("resourceType") != "StructureDefinition" or sd["kind"] not in ("resource", "complex-type") \
                    or sd.get("derivation") == "constraint":
                continue
            for el in sd["snapshot"]["element"]:
                b = el.get("binding", {})
                if b.get("strength") != "required" or "valueSet" not in b or "." not in el["path"]:
                    continue
                url = b["valueSet"].split("|")[0]
                binds.append((el["path"], url))
                expanded, why = expand(url)
                if expanded is None:
                    unchecked.setdefault(why, []).append(el["path"])
                    continue
                sets[url] = expanded
    # Extensions: a simple one's value bound `required` (data-absent-reason's
    # valueCode), by the extension's url. One whose binding is on a part of a
    # complex extension isn't checked (listed).
    exts = []
    for e in json.load(open(f"{d}/extension-definitions.json"))["entry"]:
        sd = e["resource"]
        if sd.get("resourceType") != "StructureDefinition":
            continue
        for el in sd["snapshot"]["element"]:
            b = el.get("binding", {})
            if b.get("strength") != "required" or "value[x]" not in el["path"] or "valueSet" not in b:
                continue
            url = b["valueSet"].split("|")[0]
            if el["id"] != "Extension.value[x]":
                unchecked.setdefault("a part of a complex extension", []).append(f"{sd['url']} {el['id']}")
                continue
            exts.append((sd["url"], url))
            expanded, why = expand(url)
            if expanded is None:
                unchecked.setdefault(why, []).append(sd["url"])
                continue
            sets[url] = expanded
    for path, url in binds:
        print(f"bind\t{path}\t{url}")
    for ext, url in exts:
        print(f"ext\t{ext}\t{url}")
    for url in sorted(sets):
        for system, cs_codes in sets[url].items():
            print("\t".join(["vs", url, system] + cs_codes))
    for system in sorted({s for e in sets.values() for s in e}):
        if cs.get(system, {}).get("content") == "complete":
            print("\t".join(["cs", system] + codes(cs[system])))
    for why, paths in sorted(unchecked.items()):
        print(f"codes not checked ({len(paths)}): {why}: {', '.join(paths)}", file=sys.stderr)


if sys.argv[1] == "--bindings":
    bindings(sys.argv[2])
elif sys.argv[1] == "--primitives":
    primitives(sys.argv[2])
else:
    main(*sys.argv[1:])
