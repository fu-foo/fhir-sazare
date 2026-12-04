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

With `--code-systems`, every complete code system the HL7 validator CI pins
knows without a terminology server, and its codes, into code-systems.tsv:

  curl -sfL https://packages.fhir.org/hl7.terminology/7.5.0 | tar xz -C tho75
  curl -sfL https://packages.fhir.org/hl7.terminology.r4/6.2.0 | tar xz -C tho62
  curl -sfL https://packages.fhir.org/hl7.fhir.uv.extensions/5.4.1 | tar xz -C ext541
  curl -sfL https://packages.fhir.org/hl7.fhir.uv.extensions.r4/5.2.0 | tar xz -C ext520
  python3 sazare-core/structure/generate.py --code-systems <definitions dir> \
      tho75/package tho62/package ext541/package ext520/package > sazare-core/structure/code-systems.tsv

The packages are the ones validator 7.0.9 (as 7.0.8) loads with `-version 4.0.1 -tx n/a`
(ci/validator-packages.txt, which CI checks against the validator's log and
ci/regenerate.sh takes the versions from),
and where two define a system, the one it reads it from wins: R4's own copy of
any system it defines outside terminology.hl7.org (R4 is the validator's master
package there, even where HL7 Terminology has a newer copy: concept-properties);
otherwise, R4's copy left out where HL7 Terminology has one, the copy whose own
`version` is highest as the validator orders versions (compare_versions), a
complete one over a fragment at the same version. So an extension package's copy of a
terminology.hl7.org system wins over HL7 Terminology's when its version is
higher (artifact-version-policy-codes: 5.2.0 over 3.0.0). The validator
comparison asks it of every system defined more than once: an unknown code and
each code the complete copies disagree on (ci/validator_compare.py, code-copy).
`cs <system> <s|i> <codes…>` (`i`: the system says its codes aren't case
sensitive), `version <system> <versions…>` (the versions of every copy the
validator loads: a coding at an element R4 binds `required` naming another is
refused, the value set can't be checked), `supplement <system>` (a supplement
is no system a coding may name). A system whose content isn't complete (a fragment, an example) has no
line: the validator only warns about a code it doesn't find there. A coding of
a listed system whose code isn't listed is refused, whatever the element's
binding: the validator's "Unknown code".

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


def compare_versions(a, b):
    """<0, 0 or >0: how the validator orders two versions of a resource when it
    picks one of several copies (CanonicalResourceManager.compareByResourceVersion):
    none lowest; both semver (Semantic Versioning 2.0's grammar, patch optional,
    ASCII digits only: a leading zero or an empty part makes a version not
    semver), by major, minor, patch as integers (a missing patch lowest), then
    the release label, then the build (none highest; each as a string, or as
    integers where the second is an integer and the first isn't,
    VersionUtilities.compareVersionStrings); both integers
    (Utilities.isInteger), as integers; otherwise its natural order.
    Not a port of its semver parser: CI checks this against the validator's jar
    on every pair of versions the packages it loads give one code system, and
    on every pair of versions made in each shape the grammar tells apart and
    the fixed lists from reviews (ci/validator_pins.py version-order), and fails
    on a pair it orders otherwise."""
    import re
    import unicodedata
    if a is None or b is None:
        return (a is not None) - (b is not None)

    def sign(x):
        return (x > 0) - (x < 0)

    def java_order(x, y):  # String.compareTo: by UTF-16 code units
        return sign((x.encode("utf-16-be") > y.encode("utf-16-be")) - (x.encode("utf-16-be") < y.encode("utf-16-be")))

    def java_digit(c):  # Character.isDigit on a char (a UTF-16 code unit)
        return ord(c) <= 0xFFFF and unicodedata.category(c) == "Nd"

    def integer(v):  # Utilities.isInteger
        if v is None:
            return False
        digits = v[1:] if v.startswith("-") else v
        if not digits or not all(java_digit(c) for c in digits) or len(digits) > 10:
            return False
        if len(digits) == 10:  # its bound, compared as strings (never met by a "-")
            return java_order(v, "2147483648" if v.startswith("-") else "2147483647") <= 0
        return True

    def parse_int(v):  # Integer.parseInt; None where it throws
        if v is None or not re.fullmatch(r"[+-]?[^+-]+", v) or not all(java_digit(c) for c in v.lstrip("+-")):
            return None
        n = int(v)
        return n if -2**31 <= n < 2**31 else None

    def part(x, y):  # compareVersionStrings(x, y, false, true): a label or a build
        if x is None or y is None:
            return 0 if x == y else (1 if x is None else -1)
        if integer(y) and not integer(x):
            px, py = parse_int(x), parse_int(y)
            if px is not None and py is not None:
                return sign(px - py)
            # The validator throws (NumberFormatException): no order; CI skips such pairs.
        return java_order(x, y)

    # Semantic Versioning 2.0's grammar, the patch optional: no leading zero in
    # a number or a numeric label part, no empty part, ASCII digits only.
    n = r"(?:0|[1-9][0-9]*)"
    label = rf"(?:{n}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
    build = r"[0-9A-Za-z-]+"
    sem = re.compile(rf"({n})\.({n})(?:\.({n}))?(?:-({label}(?:\.{label})*))?(?:\+({build}(?:\.{build})*))?")
    ma, mb = sem.fullmatch(a), sem.fullmatch(b)
    if ma and mb and all(integer(m.group(i)) for m in (ma, mb) for i in (1, 2)) \
            and all(m.group(3) is None or integer(m.group(3)) for m in (ma, mb)):
        for i in (1, 2, 3):  # a missing part (only the patch can be) is lowest
            x, y = ma.group(i), mb.group(i)
            if x != y:
                if x is None or y is None:
                    return -1 if x is None else 1
                if int(x) != int(y):
                    return -1 if int(x) < int(y) else 1
        for i in (4, 5):  # release label, then build
            r = part(ma.group(i), mb.group(i))
            if r:
                return r
        return 0
    if integer(a) and integer(b):
        return sign(int(a) - int(b))
    return natural_order(a, b)


def natural_order(a, b):
    """The validator's NaturalOrderComparator (org.hl7.fhir.utilities): runs of
    digits compared as numbers, the longer run winning ('.' and ',' count as
    digits within a run), leading zeros and spaces skipped. Java walks a String
    by chars, UTF-16 code units: so does this, a character outside the BMP being
    two surrogates (neither a digit nor a space), compared by their values."""
    import unicodedata

    def units(s):
        b = s.encode("utf-16-be", "surrogatepass")
        return [chr(int.from_bytes(b[i:i + 2], "big")) for i in range(0, len(b), 2)]

    a, b = units(a), units(b)

    def at(s, i):
        return s[i] if i < len(s) else "\0"

    def number(c):  # Java's Character.isDigit
        return unicodedata.category(c) == "Nd"

    def space(c):  # Java's Character.isSpaceChar
        return unicodedata.category(c) in ("Zs", "Zl", "Zp")

    def digit(c):
        return number(c) or c in ".,"

    def right(a, b):
        bias, i = 0, 0
        while True:
            ca, cb = at(a, i), at(b, i)
            if not digit(ca) and not digit(cb):
                return bias
            if not digit(ca):
                return -1
            if not digit(cb):
                return 1
            if bias == 0 and ca != cb:
                bias = -1 if ca < cb else 1
            i += 1
    ia = ib = 0
    while True:
        nza = nzb = 0
        ca, cb = at(a, ia), at(b, ib)
        while ca == "0" or space(ca):
            nza = nza + 1 if ca == "0" else 0
            ia += 1
            ca = at(a, ia)
        while cb == "0" or space(cb):
            nzb = nzb + 1 if cb == "0" else 0
            ib += 1
            cb = at(b, ib)
        if number(ca) and number(cb):
            bias = right(a[ia:], b[ib:])
            if bias:
                return bias
        if ca == "\0" and cb == "\0":
            if nza != nzb:
                return nza - nzb
            if len(a) == len(b):
                return (a > b) - (a < b)
            return len(a) - len(b)
        if ca != cb:
            return -1 if ca < cb else 1
        ia += 1
        ib += 1


def code_systems(defs, tho_new, tho_old, ext_new, ext_old):
    import glob
    import os

    def package(d):
        out = {}
        for f in sorted(glob.glob(os.path.join(d, "CodeSystem-*.json"))):
            r = json.load(open(f))
            out.setdefault(r["url"], r)
        return out
    core = {}
    for f in ("valuesets.json", "v3-codesystems.json", "v2-tables.json"):
        for e in json.load(open(f"{defs}/{f}"))["entry"]:
            r = e["resource"]
            if r["resourceType"] == "CodeSystem":
                core.setdefault(r["url"], r)
    tho = (package(tho_new), package(tho_old))
    ext = (package(ext_new), package(ext_old))
    content_rank = {"not-present": 1, "example": 2, "fragment": 3, "supplement": 4, "complete": 5}

    def newer(a, b):
        """Is copy `a` the one the validator takes over `b` (a later one wins a tie)?"""
        c = compare_versions(a.get("version"), b.get("version"))
        if c == 0:
            c = content_rank.get(a.get("content"), 0) - content_rank.get(b.get("content"), 0)
        return c > 0
    chosen = {}
    for url in set(core) | {u for p in tho + ext for u in p}:
        in_tho = any(url in p for p in tho)
        if url in core and not url.startswith("http://terminology.hl7.org/"):
            chosen[url] = core[url]
            continue
        best = None
        for p in (*tho, *ext, () if in_tho else core):
            if url in p and (best is None or newer(p[url], best)):
                best = p[url]
        chosen[url] = best

    def codes(c):
        out = []

        def walk(concepts):
            for x in concepts:
                out.append(x["code"])
                walk(x.get("concept", []))
        walk(c.get("concept", []))
        return out
    for url in sorted(chosen):
        r = chosen[url]
        versions = sorted({p[url]["version"] for p in (*tho, core, *ext) if url in p and p[url].get("version")})
        if r.get("content") == "complete" and versions:
            print("\t".join(["version", url] + versions))
        if r.get("content") == "supplement":
            print(f"supplement\t{url}")
        elif r.get("content") == "complete" and "\t" not in url:
            cs = [c for c in codes(r) if c and "\t" not in c and "\n" not in c]
            print("\t".join(["cs", url, "i" if r.get("caseSensitive") is False else "s"] + cs))


if __name__ != "__main__":
    pass  # imported (ci/validator_pins.py checks compare_versions)
elif sys.argv[1] == "--code-systems":
    code_systems(*sys.argv[2:])
elif sys.argv[1] == "--bindings":
    bindings(sys.argv[2])
elif sys.argv[1] == "--primitives":
    primitives(sys.argv[2])
else:
    main(*sys.argv[1:])
