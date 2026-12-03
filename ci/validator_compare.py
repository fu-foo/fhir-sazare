#!/usr/bin/env python3
"""Compare sazare's write checks with the HL7 FHIR validator, accept or refuse,
on the R4 examples and on copies broken on purpose, through every write path.

  python3 ci/validator_compare.py corpus <r4-examples.ndjson> <profiles-resources.json> <profiles-types.json> <dir> \
      <packages dir>
      (extension-definitions.json is read from beside profiles-resources.json;
      <packages dir> holds <name>/package for each package the validator
      loads, ci/validator-packages.txt)
      write the corpus: every example once (definitional resources left out),
      and for every 2nd one up to 16 KB copies with one thing broken each; an
      unknown HL7 code beside a coding of each other code system — every
      one the examples name and every one HL7 Terminology's NamingSystems
      name — in six examples each; and where packages define a code system
      more than once, an unknown code and each code some complete copies have
      and others don't, in a meta.tag of its own: which copy the validator reads
  java -jar validator_cli.jar <dir> -version 4.0.1 -tx n/a -locale en -output validator.json
  python3 ci/validator_compare.py compare <dir> validator.json <sazare base URL> [baseline.json]
      send every file to sazare by all ten write paths — POST, PUT,
      conditional create and update, a transaction and a batch (a POST and a
      PUT entry each), PATCH, $import —; compare; print a report; exit 1 when

  - sazare refuses what the validator accepts (KNOWN_SAZARE_ONLY aside);
  - a broken copy is accepted by sazare though the validator refuses it: a
    rule sazare says it checks was missed;
  - the write paths disagree on a file (one stores what another refuses);
  - more examples than the baseline are refused by the validator alone (a
    ratchet: sazare checks less than it did). Fewer: the report says to lower
    the baseline.

Where to break and what type an element has come from the R4
StructureDefinitions, read here — not from sazare's own table, whose mistakes
would otherwise never be tried. The one judgment shared with sazare's
generator: a resource's `id` is an `id` (the R4 snapshots say `string`, the
spec says id).

What the validator can't judge is guarded by sazare's own tests instead:
conditional references (resolved on write; the validator sees one file) and
decimals kept as written (a round trip, not a verdict).
"""
import collections
import copy
import json
import os
import re
import sys
import urllib.error
import urllib.request

# Definitional resources are left out: the validator loads them from the
# directory it validates as definitions of its own (a second
# StructureDefinition for a type makes it stop), and clients don't write them.
CONFORMANCE = {"StructureDefinition", "CodeSystem", "ValueSet", "ConceptMap", "SearchParameter",
               "OperationDefinition", "CapabilityStatement", "ImplementationGuide", "NamingSystem",
               "CompartmentDefinition", "StructureMap", "GraphDefinition", "MessageDefinition",
               "TerminologyCapabilities", "ExampleScenario"}

# Not broken on purpose: a Parameters with a parameter left without its name
# makes the validator (7.0.8) stop on a NullPointerException, ending the run.
NOT_BROKEN = {"Parameters"}
# Likewise a Bundle entry's request.method given no value (a
# data-absent-reason instead): the validator stops (NullPointerException).
NOT_BROKEN_AT = {"Bundle.entry.request.method"}
# Broken copies are made of examples up to this size: the validator's time
# goes with the bytes (the large examples, broken 13 ways, took an hour).
BREAK_UP_TO = 16 * 1024

# Files sazare refuses and the validator accepts, on purpose: name → reason.
KNOWN_SAZARE_ONLY = {
    # The Subscription example's channel.payload (a MIME type, which R4 binds
    # but the validator can't enumerate) put outside: sazare sends
    # notifications as application/fhir+json only, and refuses a payload it
    # can't send rather than store a Subscription that would never notify as
    # asked (CLAUDE.md, rule 5).
    "Subscription.channel.payload": "a Subscription payload sazare can't send is refused, not stored unmet",
}


# Broken copies the validator refuses and sazare stores, on purpose: kind →
# (the start of the validator's message, or "" for any; reason). Each is
# counted; one that no longer differs fails as stale.
KNOWN_VALIDATOR_ONLY = {
    # The maintainer's decision (2026-12-03): a coding's display isn't compared.
    # The validator has an option making it a warning
    # (-display-issues-are-warnings); a display changes between releases of HL7
    # Terminology (6 between 6.2.0 and 7.5.0), and the validator compares it in
    # English only.
    "coding-wrong-display": ("", "a coding's display isn't compared with its code system's"),
    # A coding's version that the validator doesn't have, in meta.tag: it stops
    # on an internal error (7.0.8: "Unexpected internal condition - unsupported
    # code system could be supported?"), no rule; elsewhere outside a required
    # binding it warns, and sazare accepts.
    "coding-version-unknown": ("Unexpected internal condition", "the validator's internal error on a tag's version, no rule"),
    # An abated Condition's clinicalStatus coded in SNOMED CT alone: the
    # binding isn't checked (the validator's own reading), but con-4 — a
    # FHIRPath invariant, which sazare doesn't evaluate (README) — wants
    # inactive, resolved or remission.
    "binding-coding-snomed-only": ("Constraint failed: con-4", "con-4, an invariant sazare doesn't evaluate"),
}


def known_sazare_only(name, resource_type, refusal):
    """A listed difference: by the file's name, or by the element (`Type.path`)
    its refusal names — the copies' numbering moves as breakages are added."""
    if name in KNOWN_SAZARE_ONLY:
        return True
    for key in KNOWN_SAZARE_ONLY:
        rt, _, path = key.partition(".")
        if "~" not in key and rt == resource_type and refusal.startswith(f"400 {path} "):
            return True
    return False

FHIR_TYPE = "http://hl7.org/fhir/StructureDefinition/structuredefinition-fhir-type"
PRIMITIVE = {"boolean", "integer", "positiveInt", "unsignedInt", "decimal", "string", "code", "id", "uri", "url",
             "canonical", "oid", "uuid", "markdown", "base64Binary", "date", "dateTime", "instant", "time", "xhtml"}

T = {}  # path → (min, max, [types] or "@target")
REQUIRED_BINDING = set()  # paths R4 binds `required` (whatever the value set)
REQUIRED_EXTENSION = set()  # core extensions whose value R4 binds `required`
DEFINED = set()
HL7_SYSTEM = re.compile(r"http://(terminology\.)?hl7\.org/")


def beside_systems_path(dirname):
    """Each copy of the beside-a-system breakage and the system beside which
    its unknown code is put: written next to the corpus, not in it (the
    validator would read it as a resource)."""
    return dirname.rstrip("/") + "-beside-systems.json"


def load_definitions(*paths):
    """Every element of the R4 resources and data types, from the snapshots."""
    for p in paths:
        for entry in json.load(open(p))["entry"]:
            sd = entry["resource"]
            if sd.get("resourceType") != "StructureDefinition" or sd.get("derivation") == "constraint":
                continue
            if sd.get("kind") not in ("resource", "complex-type"):
                continue
            for el in sd["snapshot"]["element"]:
                path = el["path"]
                if "." not in path:
                    continue
                if "contentReference" in el:
                    types = "@" + el["contentReference"].lstrip("#")
                elif sd["kind"] == "resource" and path == sd["type"] + ".id":
                    types = ["id"]  # R4: a resource's id is an id
                else:
                    types = []
                    for t in el.get("type", []):
                        ext = next((x.get("valueUrl") for x in t.get("extension", []) if x.get("url") == FHIR_TYPE), None)
                        code = t["code"]
                        if code.startswith("http://hl7.org/fhirpath/System."):
                            code = code.rsplit(".", 1)[-1].lower()  # System.String → string
                        types.append(ext or code)
                T[path] = (int(el.get("min", 0)), el.get("max", "*"), types)
                if el.get("binding", {}).get("strength") == "required":
                    REQUIRED_BINDING.add(path)
    DEFINED.update(p.split(".")[0] for p in T)


def resolve(base, key):
    """(path, [types]) of element `key` under `base`."""
    path = f"{base}.{key}"
    if path in T:
        types = T[path][2]
        if isinstance(types, str):
            target = types[1:]
            return target, T[target][2]
        return path, types
    for i, c in enumerate(key):
        if i and c.isupper():
            stem, ty = key[:i], key[i:]
            choice = f"{base}.{stem}[x]"
            if choice in T:
                for t in T[choice][2]:
                    if t[:1].upper() + t[1:] == ty:
                        return choice, [t]
    return None


def walk(obj, base, root=True):
    """(holder, key, index, element path, type) for every value under `obj`
    (but the resource's own id, which the corpus sets)."""
    for key, value in list(obj.items()):
        if key == "resourceType" or key.startswith("_") or (root and key == "id"):
            continue
        r = resolve(base, key)
        if not r:
            continue
        path, types = r
        items = list(enumerate(value)) if isinstance(value, list) else [(None, value)]
        for i, v in items:
            ty = types[0] if len(types) == 1 else None
            yield obj, key, i, path, ty
            if isinstance(v, dict) and ty and ty not in PRIMITIVE:
                if ty in ("BackboneElement", "Element"):
                    yield from walk(v, path, False)
                elif ty == "Resource":
                    if v.get("resourceType") in DEFINED:
                        yield from walk(v, v["resourceType"], False)
                elif ty in DEFINED:
                    yield from walk(v, ty, False)


def get(holder, key, i):
    return holder[key] if i is None else holder[key][i]


def put(holder, key, i, value):
    if i is None:
        holder[key] = value
    else:
        holder[key][i] = value


def mutations(resource):
    """(kind, broken copy) for what can be broken in `resource`."""
    out = []

    def apply(kind, pred, change):
        r = copy.deepcopy(resource)
        for holder, key, i, path, ty in walk(r, r["resourceType"]):
            if pred(get(holder, key, i), path, ty):
                change(holder, key, i)
                out.append((kind, r))
                return

    s = lambda v: isinstance(v, str)
    apply("date-feb-30", lambda v, p, t: t in ("date", "dateTime") and s(v) and re.match(r"\d{4}-\d{2}-\d{2}", v),
          lambda h, k, i: put(h, k, i, get(h, k, i)[:4] + "-02-30" + get(h, k, i)[10:]))
    apply("dateTime-no-zone", lambda v, p, t: t == "dateTime" and s(v) and re.search(r"T\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)$", v),
          lambda h, k, i: put(h, k, i, re.sub(r"(Z|[+-]\d\d:\d\d)$", "", get(h, k, i))))
    apply("empty-string", lambda v, p, t: t in ("string", "code", "uri") and s(v),
          lambda h, k, i: put(h, k, i, ""))
    apply("empty-object", lambda v, p, t: isinstance(v, dict) and t and t not in PRIMITIVE and t != "Resource",
          lambda h, k, i: put(h, k, i, {}))
    apply("uri-space", lambda v, p, t: t in ("uri", "url", "canonical") and s(v) and v,
          lambda h, k, i: put(h, k, i, get(h, k, i) + " x"))
    apply("extension-url-space", lambda v, p, t: p == "Extension.url" and s(v),
          lambda h, k, i: put(h, k, i, get(h, k, i) + " x"))
    apply("contained-id", lambda v, p, t: p.endswith(".id") and t == "id" and s(v),
          lambda h, k, i: put(h, k, i, "a b"))
    apply("integer-64-bit", lambda v, p, t: t in ("integer", "unsignedInt", "positiveInt") and isinstance(v, int),
          lambda h, k, i: put(h, k, i, 5000000000))
    apply("code-double-space", lambda v, p, t: t == "code" and s(v) and v,
          lambda h, k, i: put(h, k, i, get(h, k, i) + "  x"))
    # A value at an element R4 binds `required`, put outside the value set:
    # a code changed, or given no value but a data-absent-reason; a
    # CodeableConcept's codes changed, its codes kept under another system,
    # text in place of its codings, or a SNOMED CT coding alone. Every
    # bound element of the example, a copy each — the first found would be
    # Narrative.status nearly every time, and a corpus-wide "tried once" was
    # spent on examples the validator refuses as they are.
    dar = {"extension": [{"url": "http://hl7.org/fhir/StructureDefinition/data-absent-reason", "valueCode": "unknown"}]}
    kinds = (("binding-code-outside", "code"), ("binding-code-absent", "code"),
             ("binding-coding-outside", "CodeableConcept"), ("binding-coding-other-system", "CodeableConcept"),
             ("binding-text-only", "CodeableConcept"), ("binding-coding-snomed-only", "CodeableConcept"))
    for kind, ty in kinds:
        seen = set()
        for n in range(1000):
            r = copy.deepcopy(resource)
            for holder, key, i, path, t in walk(r, r["resourceType"]):
                v = get(holder, key, i)
                if path not in REQUIRED_BINDING or path in seen or t != ty or path in NOT_BROKEN_AT:
                    continue
                if kind == "binding-code-outside" and s(v):
                    put(holder, key, i, "not-a-code")
                elif kind == "binding-code-absent" and s(v) and i is None:
                    del holder[key]
                    holder["_" + key] = copy.deepcopy(dar)
                elif ty == "CodeableConcept" and isinstance(v, dict) and v.get("coding"):
                    if kind == "binding-coding-outside":
                        for c in v["coding"]:
                            c["code"] = "not-a-code"
                    elif kind == "binding-coding-other-system":
                        for c in v["coding"]:
                            c["system"] = "urn:oid:1.2.3.4.5.6.7"
                    elif kind == "binding-coding-snomed-only":
                        # A system the validator leaves to a terminology server:
                        # without one it doesn't check the binding.
                        v["coding"] = [{"system": "http://snomed.info/sct", "code": "261665006"}]
                    else:
                        put(holder, key, i, {"text": v.get("text") or "x"})
                else:
                    continue
                seen.add(path)
                out.append((kind if n == 0 else f"{kind}.{n}", r))
                break
            else:
                break
    # A core extension whose value R4 binds `required`, its code put outside:
    # each such extension of the example, a copy each.
    seen = set()
    for n in range(1000):
        r = copy.deepcopy(resource)
        for holder, key, i, path, t in walk(r, r["resourceType"]):
            v = get(holder, key, i)
            if t != "Extension" or not isinstance(v, dict) or v.get("url") not in REQUIRED_EXTENSION or v["url"] in seen:
                continue
            if s(v.get("valueCode")):
                v["valueCode"] = "not-a-code"
            elif isinstance(v.get("valueCodeableConcept"), dict) and v["valueCodeableConcept"].get("coding"):
                for c in v["valueCodeableConcept"]["coding"]:
                    c["code"] = "not-a-code"
            else:
                continue
            seen.add(v["url"])
            out.append(("binding-extension-outside" if n == 0 else f"binding-extension-outside.{n}", r))
            break
        else:
            break
    # Few small examples carry such an extension: a data-absent-reason put on
    # the first primitive of the resource, with a code outside its value set,
    # and as its control with "unknown" (which only the code then decides).
    for kind, code in (("binding-extension-added", "not-a-code"), ("binding-extension-control", "unknown")):
        r = copy.deepcopy(resource)
        for key, value in r.items():
            res = resolve(r["resourceType"], key) if key not in ("resourceType", "id") and not key.startswith("_") else None
            if res and len(res[1]) == 1 and res[1][0] in PRIMITIVE and s(value) and "_" + key not in r:
                r["_" + key] = {"extension": [{"url": "http://hl7.org/fhir/StructureDefinition/data-absent-reason",
                                               "valueCode": code}]}
                out.append((kind, r))
                break
    # A coding of an HL7 code system (HL7 Terminology's, R4's): its code put
    # outside the system — the validator's "Unknown code", whatever the
    # element's binding; beside a coding kept as it was (the binding still
    # met, so only the system can refuse it); a quantity's; the code in
    # another case (some systems aren't case sensitive); a display not the
    # system's; a version the validator doesn't have (it warns).
    hl7 = lambda v: isinstance(v, dict) and s(v.get("code")) and v["code"] \
        and re.match(r"http://(terminology\.)?hl7\.org/", str(v.get("system", "")))
    quantity = ("Quantity", "Age", "Count", "Distance", "Duration", "SimpleQuantity", "MoneyQuantity")
    apply("coding-unknown-code", lambda v, p, t: t == "Coding" and hl7(v),
          lambda h, k, i: get(h, k, i).update(code="not-a-code"))
    apply("coding-unknown-beside-known",
          lambda v, p, t: t == "CodeableConcept" and isinstance(v, dict) and any(hl7(c) for c in v.get("coding", [])),
          lambda h, k, i: get(h, k, i)["coding"].append(
              dict(next(c for c in get(h, k, i)["coding"] if hl7(c)), code="not-a-code")))
    apply("quantity-unknown-code", lambda v, p, t: t in quantity and hl7(v),
          lambda h, k, i: get(h, k, i).update(code="not-a-code"))
    apply("coding-code-case", lambda v, p, t: t == "Coding" and hl7(v) and v["code"].upper() != v["code"],
          lambda h, k, i: get(h, k, i).update(code=get(h, k, i)["code"].upper()))
    apply("coding-wrong-display", lambda v, p, t: t == "Coding" and hl7(v) and s(v.get("display")),
          lambda h, k, i: get(h, k, i).update(display="Not the display of this code"))
    apply("coding-version-unknown", lambda v, p, t: t == "Coding" and hl7(v),
          lambda h, k, i: get(h, k, i).update(version="0.0.0-none"))
    # A literal reference given a `type` other than the one its URL names.
    apply("reference-type-mismatch",
          lambda v, p, t: t == "Reference" and isinstance(v, dict) and "type" not in v
          and re.fullmatch(r"[A-Z][A-Za-z]+/[A-Za-z0-9\-.]{1,64}", str(v.get("reference", ""))),
          lambda h, k, i: get(h, k, i).update(type="Basic" if not get(h, k, i)["reference"].startswith("Basic/") else "Patient"))
    # A narrative's div: what txt-1 refuses, as written to slip past a
    # string search.
    for kind, inner in (("narrative-script", "<scriptx>a</scriptx><script>alert(1)</script>"),
                        ("narrative-event-attribute", "<p\tonclick=\"x()\">a</p>"),
                        ("narrative-javascript-link", "<a href=\"javascript&#58;alert(1)\">a</a>"),
                        ("narrative-unknown-element", "<video>a</video>"),
                        ("narrative-not-well-formed", "<p>a</b>"),
                        # The validator's structural rules, and what it may
                        # accept that a narrow reading would refuse: which is
                        # stricter, the comparison decides.
                        ("narrative-block-in-paragraph", "<p><div>a</div></p>"),
                        ("narrative-li-outside-list", "<li>a</li>"),
                        ("narrative-link-in-link", "<a href=\"#x\"><a href=\"#y\">a</a></a>"),
                        ("narrative-duplicate-id", "<p id=\"d1\">a</p><p id=\"d1\">b</p>"),
                        ("narrative-pre-xml-space", "<pre xml:space=\"preserve\">a</pre>"),
                        ("narrative-html-entity", "<p>a&ensp;b&hearts;c&thetasym;</p>"),
                        ("narrative-self-nesting", "<b>a<span><b>b</b></span></b>"),
                        ("narrative-content-in-br", "<p>a<br>b</br></p>"),
                        ("narrative-colgroup-p", "<table><colgroup><p>a</p></colgroup><tr><td>b</td></tr></table>"),
                        ("narrative-thead-td", "<table><thead><td>a</td></thead></table>")):
        div = resource.get("text", {}).get("div") if isinstance(resource.get("text"), dict) else None
        if isinstance(div, str) and ">" in div:
            r = copy.deepcopy(resource)
            at = div.index(">") + 1
            r["text"]["div"] = div[:at] + inner + div[at:]
            out.append((kind, r))
    apply("extension-value-and-extensions",
          lambda v, p, t: t == "Extension" and isinstance(v, dict) and any(k.startswith("value") for k in v),
          lambda h, k, i: get(h, k, i).setdefault("extension", []).append({"url": "http://example.org/x", "valueString": "y"}))

    # A required element left out: of the resource, and of something inside it.
    for kind in ("required-left-out", "required-left-out-nested"):
        r = copy.deepcopy(resource)
        if kind == "required-left-out":
            targets = [(r, r["resourceType"])]
        else:
            targets = [(get(h, k, i), p if t in ("BackboneElement", "Element") else t)
                       for h, k, i, p, t in walk(r, r["resourceType"])
                       if isinstance(get(h, k, i), dict) and t and t not in PRIMITIVE and t != "Resource"]
        found = False
        for holder, base in targets:
            for key in list(holder):
                path = f"{base}.{key}"
                if path in T and T[path][0] >= 1:
                    del holder[key]
                    holder.pop("_" + key, None)
                    out.append((kind, r))
                    found = True
                    break
            if found:
                break

    # A second type for a choice.
    rt = resource["resourceType"]
    for key in resource:
        res = resolve(rt, key)
        if res and res[0].endswith("[x]"):
            stem = res[0].rsplit(".", 1)[1][:-3]
            for alt, val in (("string", "x"), ("boolean", True), ("dateTime", "2026-01-01")):
                name = stem + alt[0].upper() + alt[1:]
                if alt in T[res[0]][2] and name not in resource:
                    r = copy.deepcopy(resource)
                    r[name] = val
                    out.append(("choice-two-types", r))
                    break
            break
    return out


# The txt-1 elements (the validator's list): every one inside every one, one
# level, as narratives of their own — so the comparison covers the structure
# rules for every pair, not the pairs someone thought of.
NARRATIVE_ELEMENTS = [
    "p", "br", "div", "h1", "h2", "h3", "h4", "h5", "h6", "a", "span", "b", "em", "i", "strong", "small", "big", "tt",
    "dfn", "q", "var", "abbr", "acronym", "cite", "blockquote", "hr", "address", "bdo", "kbd", "sub", "sup", "ul", "ol",
    "li", "dl", "dt", "dd", "pre", "table", "caption", "colgroup", "col", "thead", "tr", "tfoot", "tbody", "th", "td",
    "code", "samp", "img", "map", "area",
]


ATTRS = {"img": ' src="x.png" alt="x"', "area": ' alt="x"', "map": ' name="m"', "a": ' name="n"'}
EMPTY = {"br", "hr", "img", "area", "col"}


def element(name, inner=""):
    if name in EMPTY and inner == "":
        return f"<{name}{ATTRS.get(name, '')}/>"
    return f"<{name}{ATTRS.get(name, '')}>{inner}</{name}>"


def valid_inner(name):
    """`name` in its smallest form that is valid on its own, so a pair is
    judged on the pair: an empty element empty, a container with the one
    child it needs."""
    if name in EMPTY:
        return element(name)
    return {
        "ul": "<ul><li>b</li></ul>", "ol": "<ol><li>b</li></ol>", "dl": "<dl><dt>b</dt></dl>",
        "table": "<table><tr><td>b</td></tr></table>", "tr": "<tr><td>b</td></tr>",
        "thead": "<thead><tr><td>b</td></tr></thead>", "tbody": "<tbody><tr><td>b</td></tr></tbody>",
        "tfoot": "<tfoot><tr><td>b</td></tr></tfoot>", "colgroup": "<colgroup><col/></colgroup>",
        "map": '<map name="m"><area alt="x"/></map>',
    }.get(name, element(name, "b"))


def wrap_outer(name, content):
    """`name` holding `content`, inside the parent it needs (a list item in a
    list, a cell in a row in a table, an area in a map), so the outer element
    is never what is refused."""
    el = element(name, content) if not (name in EMPTY and content == "") else element(name)
    return {
        "li": f"<ul>{el}</ul>", "dt": f"<dl>{el}</dl>", "dd": f"<dl>{el}</dl>",
        "td": f"<table><tr>{el}</tr></table>", "th": f"<table><tr>{el}</tr></table>",
        "tr": f"<table>{el}</table>",
        "caption": f"<table>{el}<tr><td>x</td></tr></table>",
        "thead": f"<table>{el}<tr><td>x</td></tr></table>",
        "tbody": f"<table>{el}</table>", "tfoot": f"<table>{el}<tr><td>x</td></tr></table>",
        "colgroup": f"<table>{el}<tr><td>x</td></tr></table>",
        "col": f"<table>{el}<tr><td>x</td></tr></table>",
        "area": f'<map name="m">{el}</map>',
    }.get(name, el)


def narrative_file(dst, name, n, body):
    div = f'<div xmlns="http://www.w3.org/1999/xhtml"><p>text</p>{body}</div>'
    r = {"resourceType": "Basic", "id": f"pair{n}", "code": {"text": "x"}, "text": {"status": "generated", "div": div}}
    json.dump(r, open(os.path.join(dst, f"pairs-{name}.json"), "w"))


def own_content(name):
    """The smallest content `name` is valid with, for its control."""
    if name in EMPTY:
        return ""
    return {"ul": "<li>b</li>", "ol": "<li>b</li>", "dl": "<dt>b</dt>", "table": "<tr><td>b</td></tr>",
            "tr": "<td>b</td>", "thead": "<tr><td>b</td></tr>", "tbody": "<tr><td>b</td></tr>",
            "tfoot": "<tr><td>b</td></tr>", "colgroup": "<col/>", "map": '<area alt="x"/>'}.get(name, "b")


def element_pairs(dst, start):
    """For each (outer, inner) pair of narrative elements: inner in its
    smallest valid form directly in outer, outer in the parent it needs.
    Each outer has a control — itself with its own smallest content, no
    inner: a pair is counted only when both accept its control, so a refusal
    can only be the pair's. Then each element alone, empty and holding text
    (an outer inside a div covers the parent rules)."""
    n = start
    for outer in NARRATIVE_ELEMENTS:
        n += 1
        # "!" sorts before the inner names: the control is sent first.
        narrative_file(dst, f"{outer}-!control", n, wrap_outer(outer, own_content(outer)))
        for inner in NARRATIVE_ELEMENTS:
            n += 1
            narrative_file(dst, f"{outer}-{inner}", n, wrap_outer(outer, valid_inner(inner)))
    for name in NARRATIVE_ELEMENTS:
        n += 1
        narrative_file(dst, f"{name}-empty", n, wrap_outer(name, ""))
        n += 1
        narrative_file(dst, f"{name}-text", n, wrap_outer(name, "x"))
    return n - start


def code_systems(obj, out):
    """system → a code the examples give it (every coding and quantity)."""
    if isinstance(obj, dict):
        if isinstance(obj.get("system"), str) and isinstance(obj.get("code"), str):
            out.setdefault(obj["system"], obj["code"])
        for v in obj.values():
            code_systems(v, out)
    elif isinstance(obj, list):
        for v in obj:
            code_systems(v, out)


def hl7_concept(resource):
    """The first CodeableConcept of `resource` with a coding of an HL7 code
    system: (holder, key, index), or None."""
    for holder, key, i, path, ty in walk(resource, resource["resourceType"]):
        v = get(holder, key, i)
        if ty == "CodeableConcept" and isinstance(v, dict) and any(
                isinstance(c, dict) and isinstance(c.get("code"), str) and c["code"]
                and HL7_SYSTEM.match(str(c.get("system", ""))) for c in v.get("coding", [])):
            return holder, key, i
    return None


def beside_systems(examples, systems, dst, per_system=6):
    """Asks, for each code system, whether the validator checks an unknown
    code of an HL7 code system beside a coding of it: it leaves some systems
    (SNOMED CT, LOINC...) to a terminology server, and with none checks no
    coding of a CodeableConcept that has one of them. sazare's
    LEFT_TO_A_SERVER must be those systems, no more and no fewer: asked of the
    validator for every system there is a name for, not the ones that come to
    mind.

    In `per_system` examples each, one CodeableConcept (with a coding of an
    HL7 system) is made of
      beside:  [the HL7 coding with an unknown code, a coding of the system]
      control: [the HL7 coding as it was, a coding of the system]
    and once per example
      alone:   [the HL7 coding with an unknown code]
    A beside copy is judged when its example's `alone` is refused (the
    element is checked) and its `control` is accepted by the validator (the
    system's coding is no error of its own: an example.org URL, a URL under
    hl7.org/fhir that names no definition)."""
    candidates = [(name, r) for name, r in examples if hl7_concept(r)][:60]
    written = {}

    def write(name, resource, tag, codings, entry):
        r = copy.deepcopy(resource)
        holder, key, i = hl7_concept(r)
        cc = get(holder, key, i)
        known = next(c for c in cc["coding"] if isinstance(c, dict) and HL7_SYSTEM.match(str(c.get("system", ""))))
        cc["coding"] = codings(known)
        file = f"{name}~{tag}.json"
        json.dump(r, open(os.path.join(dst, file), "w"), ensure_ascii=False)
        written[file] = entry

    for name, resource in candidates:
        write(name, resource, "coding-unknown-alone", lambda known: [dict(known, code="not-a-code")],
              {"role": "alone", "example": name})
    for k, (system, code) in enumerate(sorted(systems.items())):
        for j in range(per_system):
            name, resource = candidates[(k + j * 11) % len(candidates)]
            other = {"system": system, "code": code}
            entry = {"system": system, "example": name}
            write(name, resource, f"coding-unknown-beside-system.{k}.{j}",
                  lambda known: [dict(known, code="not-a-code"), other], dict(entry, role="beside"))
            write(name, resource, f"coding-beside-system-control.{k}.{j}",
                  lambda known: [known, other], dict(entry, role="control"))
    json.dump(written, open(beside_systems_path(dst), "w"), indent=0)
    return len(written)


CODE_COPY = "code-copy"
UNKNOWN_CODE = "sazare-no-such-code"


def code_copies(packages, dst):
    """Where the packages the validator loads define a code system more than
    once, an unknown code (is the copy it reads complete, so checked?) and,
    where complete copies' codes differ, each code in some and not in all; each
    as a meta.tag of a Basic both accept: sazare's code-systems.tsv must have
    read the copy the validator reads. Returns how many."""
    copies = collections.defaultdict(list)
    for name in sorted(os.listdir(packages)):
        d = os.path.join(packages, name, "package")
        for file in sorted(os.listdir(d)):
            if not file.endswith(".json"):
                continue
            try:
                r = json.load(open(os.path.join(d, file)))
            except ValueError:
                continue
            if isinstance(r, dict) and r.get("resourceType") == "CodeSystem" and r.get("url") \
                    and r.get("content") != "supplement":
                codes = set()
                stack = list(r.get("concept", []))
                while stack:
                    c = stack.pop()
                    codes.add(c["code"])
                    stack += c.get("concept", [])
                copies[r["url"]].append((r.get("content"), codes))
    base = {"resourceType": "Basic", "id": CODE_COPY, "code": {"text": "a code some copies of its system have"}}
    json.dump(base, open(os.path.join(dst, f"{CODE_COPY}.json"), "w"))
    n = 0
    for url in sorted(copies):
        if len(copies[url]) < 2:
            continue
        complete = [codes for content, codes in copies[url] if content == "complete"]
        differ = set().union(*complete) - set.intersection(*complete) if complete else set()
        for code in [UNKNOWN_CODE] + sorted(differ):
            r = copy.deepcopy(base)
            r["meta"] = {"tag": [{"system": url, "code": code}]}
            n += 1
            json.dump(r, open(os.path.join(dst, f"{CODE_COPY}~{CODE_COPY}.{n}.json"), "w"), ensure_ascii=False)
    return n


def corpus(src, resources, types, dst, packages):
    tho = os.path.join(packages, "hl7.terminology", "package")
    load_definitions(resources, types)
    # The core extensions whose value R4 binds `required`, from
    # extension-definitions.json beside profiles-resources.json.
    for entry in json.load(open(os.path.join(os.path.dirname(resources) or ".", "extension-definitions.json")))["entry"]:
        sd = entry["resource"]
        if sd.get("resourceType") == "StructureDefinition" and any(
                el["id"] == "Extension.value[x]" and el.get("binding", {}).get("strength") == "required"
                for el in sd["snapshot"]["element"]):
            REQUIRED_EXTENSION.add(sd["url"])
    os.makedirs(dst, exist_ok=True)
    seen, n, m = set(), 0, 0
    systems, examples = {}, []
    for line in open(src):
        r = json.loads(line)
        key = (r["resourceType"], r.get("id"))
        if key in seen or r["resourceType"] not in DEFINED or r["resourceType"] in CONFORMANCE:
            continue
        seen.add(key)
        n += 1
        r["id"] = f"e{n}"
        name = f"{n:05d}"
        json.dump(r, open(os.path.join(dst, name + ".json"), "w"), ensure_ascii=False)
        code_systems(r, systems)
        if n % 2 or r["resourceType"] in NOT_BROKEN or len(line) > BREAK_UP_TO:
            continue
        examples.append((name, r))
        for kind, broken in mutations(r):
            json.dump(broken, open(os.path.join(dst, f"{name}~{kind}.json"), "w"), ensure_ascii=False)
            m += 1
    # Every code system HL7 Terminology has a NamingSystem for.
    for file in os.listdir(tho):
        if file.startswith("NamingSystem-") and file.endswith(".json"):
            ns = json.load(open(os.path.join(tho, file)))
            if ns.get("kind") == "codesystem":
                for u in ns.get("uniqueId", []):
                    if u.get("type") == "uri" and u.get("preferred", True):
                        systems.setdefault(u["value"], "x")
    beside = beside_systems(examples, systems, dst)
    pairs = element_pairs(dst, n)
    copies = code_copies(packages, dst)
    print(f"{n} examples, {m} broken copies, {beside} beside {len(systems)} code systems, {pairs} element pairs, "
          f"{copies} codes of systems defined more than once, in {dst}")


def validator_results(path):
    out = {}
    b = json.load(open(path))
    for e in b.get("entry", [{"resource": b}]):
        r = e.get("resource", e)
        f = next((x["valueString"] for x in r.get("extension", []) if x["url"].endswith("operationoutcome-file")), None)
        if f:
            errors = [i for i in r.get("issue", []) if i["severity"] in ("error", "fatal")]
            out[os.path.basename(f)] = [(i.get("details", {}).get("text") or i.get("diagnostics") or "") for i in errors]
            # The validator's id for each message, when it gives one: what the
            # messages are grouped by (their text varies with every example).
            MESSAGE_IDS[os.path.basename(f)] = [
                next((x.get("valueString") or x.get("valueCode") for x in i.get("extension", [])
                      if x.get("url", "").endswith("operationoutcome-message-id")), None)
                for i in errors]
    return out


MESSAGE_IDS = {}


def request(base, method, path, body, content_type="application/fhir+json", extra=None, raw=None):
    data = raw.encode() if raw is not None else json.dumps(body).encode()
    req = urllib.request.Request(f"{base}{path}", data=data, method=method,
                                 headers={"Content-Type": content_type, **(extra or {})})
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read() or b"null")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read())
        except ValueError:
            return e.code, None


def message(body):
    try:
        return body["issue"][0].get("diagnostics", "")
    except (TypeError, KeyError, IndexError):
        return ""


def write_paths(base, resource, original, tag):
    """Each write path's verdict: (stored, status and message)."""
    rt = resource["resourceType"]
    out = {}

    def with_id(r, suffix):
        r = copy.deepcopy(r)
        # A FHIR id: the tag comes from a file name ("!control") — keep only
        # what an id may hold.
        r["id"] = re.sub(r"[^A-Za-z0-9.-]", "-", f"{tag}-{suffix}")[:64]
        return r

    def verdict(s, b):
        return (200 <= s < 300, f"{s} {message(b)}")

    out["POST"] = verdict(*request(base, "POST", f"/{rt}", resource))
    r = with_id(resource, "pu")
    out["PUT"] = verdict(*request(base, "PUT", f"/{rt}/{r['id']}", r))
    # Conditional create (nothing matches) and conditional update (creates).
    r = with_id(resource, "cc")
    out["conditional create"] = verdict(*request(base, "POST", f"/{rt}", r, extra={"If-None-Exist": f"_id={r['id']}"}))
    r = with_id(resource, "cu")
    out["conditional update"] = verdict(*request(base, "PUT", f"/{rt}?_id={r['id']}", r))
    for kind, short in (("transaction", "tx"), ("batch", "ba")):
        for method in ("POST", "PUT"):
            r = with_id(resource, f"{short}{method[1].lower()}")
            url = rt if method == "POST" else f"{rt}/{r['id']}"
            bundle = {"resourceType": "Bundle", "type": kind, "entry": [{"resource": r, "request": {"method": method, "url": url}}]}
            s, b = request(base, "POST", "", bundle)
            if kind == "batch" and s == 200:
                response = b["entry"][0]["response"]
                out[f"batch {method}"] = (response["status"].startswith("2"), f"{response['status']} {message(response.get('outcome'))}")
            else:
                out[f"{kind} {method}"] = verdict(s, b)
    # PATCH: the original stored, then replaced by this content.
    r = with_id(resource, "pa")
    s0, _ = request(base, "PUT", f"/{rt}/{r['id']}", with_id(original, "pa"))
    if 200 <= s0 < 300:
        out["PATCH"] = verdict(*request(base, "PATCH", f"/{rt}/{r['id']}", [{"op": "replace", "path": "", "value": r}],
                                        "application/json-patch+json"))
    # $import: one line; its outcome counts what was imported.
    r = with_id(resource, "im")
    s, b = request(base, "POST", "/$import", None, "application/fhir+ndjson", raw=json.dumps(r) + "\n")
    imported = 0
    if isinstance(b, dict):
        for ext in b.get("extension", []):
            for x in ext.get("extension", []):
                if x.get("url") == "created":
                    imported = x.get("valueInteger", 0)
    out["$import"] = (s == 200 and imported == 1, f"{s} {next((i.get('diagnostics') for i in (b or {}).get('issue', [])[1:2]), '')}")
    return out


def bucket(msg):
    """A validator message without its particulars (quoted values, URLs,
    numbers), for grouping messages the validator gives no id."""
    return re.sub(r"(?<![A-Za-z])'[^']*'|\"[^\"]*\"|\([^)]*\)|https?://\S+|\b\d[\d.:T+-]*\b", "…", msg)


def shorten(text, limit=160):
    """At most `limit` characters, cut between words."""
    return text if len(text) <= limit else text[:limit].rsplit(" ", 1)[0] + " …"


def beside_judgement(beside, verdict, tally, sazare_only, missed):
    """The beside-a-system copies (see beside_systems), judged with their
    controls: a system is asked when one of its beside copies sits in an
    element shown checked (its example's `alone` refused by both) and its
    control is accepted by the validator. Every system must be asked, but one
    whose coding the validator refuses wherever it is put (its control
    refused) — that one is listed."""
    def differs(file, s_ok, v_ok, msg, refusal, kind):
        tally[(kind, s_ok, v_ok)] += 1
        if v_ok and not s_ok:
            sazare_only.append(f"{file}: {refusal}")
        elif s_ok and not v_ok:
            missed.append(f"{file}: validator: {msg}")
        return s_ok == v_ok

    checked = set()  # examples whose element refuses an unknown code (both agree)
    for file, e in beside.items():
        if e["role"] == "alone" and file in verdict:
            s_ok, v_ok, msg, refusal = verdict[file]
            if differs(file, s_ok, v_ok, msg, refusal, "coding-unknown-alone") and not v_ok:
                checked.add(e["example"])
    judged, control_refused = collections.defaultdict(set), collections.defaultdict(int)
    for file, e in beside.items():
        if e["role"] != "beside" or e["example"] not in checked or file not in verdict:
            continue
        control = file.replace("coding-unknown-beside-system", "coding-beside-system-control")
        if control not in verdict:
            continue
        s_ok, v_ok, msg, refusal = verdict[control]
        if not v_ok:
            control_refused[e["system"]] += 1  # the validator refuses the system's coding itself
            continue
        if not differs(control, s_ok, v_ok, msg, refusal, "coding-beside-system-control"):
            continue
        s_ok, v_ok, msg, refusal = verdict[file]
        differs(file, s_ok, v_ok, msg, refusal, "coding-unknown-beside-system")
        judged[e["system"]].add(v_ok)  # asked; a difference is listed above
    systems = {e["system"] for e in beside.values() if e["role"] == "beside"}
    refused_system = sorted(k for k in systems - set(judged) if control_refused[k])
    unasked = sorted(systems - set(judged) - set(refused_system))
    left = sorted(k for k, v in judged.items() if True in v)
    print(f"\nAn unknown HL7 code beside a coding of each of {len(systems)} code systems: {len(judged)} asked "
          f"in an element shown checked; the validator takes it beside {len(left)}"
          + (f" ({', '.join(left)})" if left else "") + ".")
    if refused_system:
        print(f"Not asked, the validator refusing the system's coding itself ({len(refused_system)}): "
              + ", ".join(refused_system) + ".")
    if unasked:
        print(f"Not asked, no copy in an element shown checked ({len(unasked)}): {', '.join(unasked)}.")
    return unasked, refused_system, left


def compare(dirname, vpath, base, baseline_path=None):
    v = validator_results(vpath)
    sazare_only, missed, disagree, gaps = [], [], [], collections.Counter()
    gap_text = {}  # a message for each group, as the validator words it
    path_names = []
    tally = collections.Counter()
    accepted = {}  # examples every path and the validator accept: their broken copies are compared
    only_validator_examples = 0
    beside = json.load(open(beside_systems_path(dirname)))
    beside_verdict = {}  # file → (sazare stores, the validator accepts, its first message)
    for name in sorted(os.listdir(dirname)):
        if not name.endswith(".json") or name not in v:
            continue
        pair = name.startswith("pairs-") and not name.endswith("-!control.json")
        control = name.endswith("-!control.json")
        broken = "~" in name
        if pair and name.count("-") >= 2:
            outer = name.split("-")[1]
            if f"pairs-{outer}-!control.json" in v and f"pairs-{outer}-!control.json" not in accepted:
                continue  # its outer is refused on its own: the pair can't be judged
        original_name = name.split("~")[0] + ".json"
        if broken and original_name not in accepted:
            continue  # refused already as it was: nothing to learn from breaking it
        resource = json.load(open(os.path.join(dirname, name)))
        paths = write_paths(base, resource, accepted.get(original_name, resource), name[:-5].replace("~", "-"))
        path_names = path_names or list(paths)
        verdicts = {ok for ok, _ in paths.values()}
        if len(verdicts) > 1:
            disagree.append(f"{name}: " + "; ".join(f"{p} {'stored' if ok else 'refused ' + m}" for p, (ok, m) in paths.items()))
            continue
        s_ok, v_ok = verdicts.pop(), not v[name]
        refusal = next((m for ok, m in paths.values() if not ok), "")
        if not broken and not pair and s_ok and v_ok:
            accepted[name] = resource  # examples and controls
        kind = ("element pairs" if pair else "element controls" if control
                else name.split("~")[1][:-5].split(".")[0] if broken else "example")
        if name in beside:
            beside_verdict[name] = (s_ok, v_ok, (v[name] or [""])[0], refusal)
            continue  # judged below, with its controls
        tally[(kind, s_ok, v_ok)] += 1
        if v_ok and not s_ok and not known_sazare_only(name, resource["resourceType"], refusal):
            sazare_only.append(f"{name} ({resource['resourceType']}): {refusal}")
        elif not v_ok and s_ok:
            if broken and kind in KNOWN_VALIDATOR_ONLY and all(
                    m.startswith(KNOWN_VALIDATOR_ONLY[kind][0]) for m in v[name]):
                pass
            elif broken or pair or control:
                missed.append(f"{name}: validator: {v[name][0]}")
            else:
                only_validator_examples += 1
                keys = {}
                for text, mid in zip(v[name], MESSAGE_IDS.get(name, [])):
                    keys.setdefault(mid or bucket(text), text)
                for k, text in keys.items():
                    gaps[k] += 1
                    gap_text.setdefault(k, shorten(bucket(text)))
    if any(n.startswith(CODE_COPY + "~") for n in v) and f"{CODE_COPY}.json" not in accepted:
        missed.append(f"{CODE_COPY}.json is refused as it is: the codes the copies of a system disagree on weren't asked")
    unasked, refused_system, left = beside_judgement(beside, beside_verdict, tally, sazare_only, missed)
    print(f"Each file was sent by each of {len(path_names)} write paths ({', '.join(path_names)}); "
          + ("they agreed on each verdict below.\n" if not disagree else f"they disagreed on {len(disagree)} files.\n"))
    print("| kind | both accept | both refuse | only sazare refuses | only the validator refuses |")
    print("|---|---:|---:|---:|---:|")
    for kind in sorted({k for k, _, _ in tally}):
        row = [tally[(kind, True, True)], tally[(kind, False, False)], tally[(kind, False, True)], tally[(kind, True, False)]]
        print(f"| {kind} | " + " | ".join(map(str, row)) + " |")
    stale = [k for k in KNOWN_VALIDATOR_ONLY if not tally[(k, True, False)]]
    for k in stale:
        print(f"\nKNOWN_VALIDATOR_ONLY lists {k}, but no copy of it differs now: take it off.")
    for k, (_, why) in KNOWN_VALIDATOR_ONLY.items():
        if tally[(k, True, False)]:
            print(f"\n{k}: the validator alone refuses {tally[(k, True, False)]}, on purpose: {why}.")
    failed = bool(sazare_only or missed or disagree or stale or unasked)
    if baseline_path:
        baseline = json.load(open(baseline_path))["only_validator_examples"]
        if only_validator_examples > baseline:
            print(f"\nThe validator alone refuses {only_validator_examples} examples, more than the baseline {baseline}: sazare checks less than it did.")
            failed = True
        elif only_validator_examples < baseline:
            print(f"\nThe validator alone refuses {only_validator_examples} examples, fewer than the baseline {baseline}: lower it in {baseline_path}.")
    if gaps:
        print("\nExamples only the validator refuses, by message (what sazare doesn't check):\n")
        for m, n in gaps.most_common(25):
            print(f"- {n} × {gap_text[m]}" + (f" (`{m}`)" if " " not in m else ""))
    if os.environ.get("COMPARE_JSON"):
        # The same results for the conformance page on sazare.dev.
        with open(os.environ["COMPARE_JSON"], "w") as f:
            json.dump({
                "validator": os.environ.get("VALIDATOR_VERSION", ""),
                "rows": [{"kind": kind, "both_accept": tally[(kind, True, True)], "both_refuse": tally[(kind, False, False)],
                          "only_sazare_refuses": tally[(kind, False, True)], "only_validator_refuses": tally[(kind, True, False)]}
                         for kind in sorted({k for k, _, _ in tally})],
                "only_validator_examples": only_validator_examples,
                "only_validator_by_message": [{"examples": n, "id": m if " " not in m else None, "message": gap_text[m]}
                                              for m, n in gaps.most_common()],
                "write_paths": path_names,
                "sazare_only": len(sazare_only), "missed": len(missed), "disagree": len(disagree),
            }, f, indent=1)
    for title, items in (("sazare refuses what the validator accepts", sazare_only),
                         ("Broken copies sazare accepts", missed),
                         ("The write paths disagree", disagree)):
        if items:
            print(f"\n{title} ({len(items)}):\n")
            print("\n".join(f"- {x}" for x in items[:200]))
    return 1 if failed else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["corpus"] and len(sys.argv) == 7:
        corpus(*sys.argv[2:7])
    elif sys.argv[1:2] == ["compare"] and len(sys.argv) in (5, 6):
        sys.exit(compare(sys.argv[2], sys.argv[3], sys.argv[4].rstrip("/"), sys.argv[5] if len(sys.argv) == 6 else None))
    else:
        sys.exit(__doc__)
