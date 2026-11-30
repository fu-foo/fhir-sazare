#!/usr/bin/env python3
"""Compare sazare's checks of declared profiles with the HL7 FHIR validator:
the US Core examples, and copies broken where US Core is stricter than R4.

  python3 ci/profile_compare.py corpus <us-core package dir> <R4 profiles-resources.json> <dir>
      every example (definitional resources left out), and for each, copies
      with one thing broken that its declared profile forbids and R4 allows
  java -jar validator_cli.jar <dir> -version 4.0.1 -ig hl7.fhir.us.core#8.0.0 -tx n/a -output validator.json
  python3 ci/profile_compare.py compare <dir> validator.json <sazare base URL> [baseline.json]
      send every file to sazare by all ten write paths; compare; report; exit
      1 when sazare refuses what the validator accepts, accepts a broken copy
      the validator refuses, its write paths disagree, or the validator alone
      refuses more files than the baseline (a ratchet).

Where and how to break comes from the profiles' snapshots compared with the
R4 base definitions they constrain (each element's `base` min and max), read
here — not from sazare's own reading of the profiles:

  required      an element the profile makes required (min ≥ 1, R4 min 0), left out
  max-one       an element the profile limits to one (max 1, R4 max *), given twice
  fixed         a code, uri or string the profile fixes (fixed / pattern), changed
  not-in-vs     a code bound `required` to one of US Core's value sets, given a code not in it
  coding-not-in-vs, coding-other-system, text-only
                the same for a CodeableConcept or Coding: codes outside, the codes
                under another system, text instead of codings
  coding-unlisted
                a value set that lists the codes of one system and takes another by a
                filter (DocumentReference.type: NullFlavor UNK, LOINC by scale): a code
                of the listed system it doesn't list (one the system has: NI, from
                v3-codesystems.json beside profiles-resources.json)
  slice-missing a required slice told apart by a pattern on the element ($this), its
                entries changed to match it no longer
  target-type   a reference to a type the element's targetProfile allows, pointed at one
                it doesn't
  choice-type   a choice the profile narrows (value[x] to CodeableConcept), given as a
                type R4 allows and the profile doesn't
  pattern       an element with a pattern that is no primitive (Observation.code's LOINC
                code), changed to match it no longer
  forbidden     an element the profile forbids (max 0) and R4 allows, given a value

Only elements the profile constrains without slicing (ids without ':') are
broken: a slice is matched by its content, and changing the content can move
an element out of one slice into another, which is not one thing broken.
"""
import collections
import copy
import glob
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import validator_compare as vc  # noqa: E402  (the write paths, the validator's results)

# What isn't a resource for storing, as in the R4 comparison; and bundles of
# examples (Bundle is not a US Core profile).
LEFT_OUT = vc.CONFORMANCE | {"Library", "Questionnaire", "Bundle", "CapabilityStatement", "ImplementationGuide",
                             "OperationDefinition"}

# Broken copies sazare is known to accept although the validator refuses
# them, each with why — to be fixed, not to stay. (A miss not listed fails.)
KNOWN_MISSED = {}

BROKEN = "zz-broken"
US_CORE_VS = "http://hl7.org/fhir/us/core/ValueSet/"


def load_profiles(package):
    """url → {element path: ElementDefinition} (unsliced, snapshot); and in
    SLICES, url → [the snapshot's elements, all] for the slice rules."""
    out = {}
    for f in glob.glob(os.path.join(package, "StructureDefinition-*.json")):
        sd = json.load(open(f))
        if sd.get("kind") != "resource" or sd.get("derivation") != "constraint":
            continue
        out[sd["url"]] = {e["path"]: e for e in sd["snapshot"]["element"] if ":" not in e["id"]}
        SLICES[sd["url"]] = sd["snapshot"]["element"]
        TYPE_OF[sd["url"]] = sd["type"]
    for f in glob.glob(os.path.join(package, "ValueSet-*.json")):
        vs = json.load(open(f))
        inc = vs.get("compose", {}).get("include", [])
        listed = collections.defaultdict(set)
        for i in inc:
            if "system" in i and "concept" in i:
                listed[i["system"]] |= {c["code"] for c in i["concept"]}
        open_ = {i.get("system") for i in inc if "concept" not in i}
        if listed and open_:
            LISTED_SYSTEMS[vs["url"]] = {s: c for s, c in listed.items() if s not in open_}
    return out


SLICES = {}
LISTED_SYSTEMS = {}  # value set url → {system: codes it lists}, where it also takes a system unlisted
R4_CODES = {}  # R4 code system url → its codes (v3-codesystems.json)
TYPE_OF = {}  # profile url → the resource type it constrains
R4_TYPES = {}  # R4 element path → its types (for a choice, every one R4 allows)

# A valid value of each type, to put where a profile doesn't allow the type.
SAMPLE = {
    "string": "x", "boolean": True, "integer": 1, "dateTime": "2020-01-01", "instant": "2020-01-01T00:00:00Z",
    "time": "10:00:00", "Quantity": {"value": 1}, "CodeableConcept": {"text": "x"}, "Period": {"start": "2020-01-01"},
    "Range": {"low": {"value": 1}}, "Ratio": {"numerator": {"value": 1}}, "Timing": {"event": ["2020-01-01"]},
    "SampledData": {"origin": {"value": 0}, "period": 1, "dimensions": 1}, "Age": {"value": 1},
}


def load_r4(path):
    def codes(concepts):
        for c in concepts:
            yield c["code"]
            yield from codes(c.get("concept", []))
    for e in json.load(open(os.path.join(os.path.dirname(path) or ".", "v3-codesystems.json")))["entry"]:
        cs = e["resource"]
        if cs.get("resourceType") == "CodeSystem":
            R4_CODES[cs["url"]] = list(codes(cs.get("concept", [])))
    for e in json.load(open(path))["entry"]:
        sd = e["resource"]
        if sd.get("resourceType") != "StructureDefinition" or sd.get("kind") != "resource":
            continue
        for el in sd.get("snapshot", {}).get("element", []):
            R4_TYPES[el["path"]] = [t["code"] for t in el.get("type", [])]


def pattern_mutations(resource, profile):
    """pattern: an element the profile gives a pattern or fixed value that is
    no primitive (a CodeableConcept's LOINC code, say), its codes changed so
    it no longer matches. forbidden: an element the profile forbids (max 0)
    and R4 allows, given a value of an R4 type."""
    out = []
    for path, e in profile.items():
        if path.count(".") == 0:
            continue
        pattern = next((e[k] for k in e if k.startswith(("pattern", "fixed")) and isinstance(e[k], (dict, list))), None)
        if pattern is not None:
            spots = locate(resource, path)
            if spots and all(any(matches(v, pattern) for v in (h[k] if isinstance(h[k], list) else [h[k]])) for h, k in spots):
                r = copy.deepcopy(resource)
                for h, k in locate(r, path):
                    h[k] = unmatch(h[k])
                out.append(("pattern", r))
        if e.get("max") == "0" and e.get("base", {}).get("max") not in ("0", None) and path.count(".") == 1:
            key = path.split(".")[1]
            types = R4_TYPES.get(e.get("base", {}).get("path", path), [])
            ty = next((t for t in types if t in SAMPLE), None)
            if ty and not locate(resource, path):
                r = copy.deepcopy(resource)
                name = key[:-3] + ty[0].upper() + ty[1:] if key.endswith("[x]") else key
                r[name] = copy.deepcopy(SAMPLE[ty])
                out.append(("forbidden", r))
    return out


def choice_mutations(resource, profile):
    """choice-type: a choice the profile narrows (value[x] to CodeableConcept),
    given as a type R4 allows and the profile doesn't."""
    out = []
    for path, e in profile.items():
        if not path.endswith("[x]"):
            continue
        allowed = [t["code"] for t in e.get("type", [])]
        base = R4_TYPES.get(e.get("base", {}).get("path", path), [])
        other = next((t for t in base if t not in allowed and t in SAMPLE), None)
        if not other or not allowed or len(allowed) >= len(base):
            continue
        spots = locate(resource, path)
        if not spots:
            continue
        r = copy.deepcopy(resource)
        stem = path.rsplit(".", 1)[1][:-3]
        for h, k in locate(r, path):
            del h[k]
            h[stem + other[0].upper() + other[1:]] = copy.deepcopy(SAMPLE[other])
        out.append(("choice-type", r))
    return out


def allowed_targets(e):
    """The resource types a Reference element may point to, from its
    targetProfile (R4 definitions by name; profiles by the type they
    constrain); None when any will do."""
    out = set()
    for t in e.get("type", []):
        if t.get("code") != "Reference":
            continue
        for tp in t.get("targetProfile", []):
            tp = tp.split("|")[0]
            name = tp.rsplit("/", 1)[-1]
            if tp.startswith("http://hl7.org/fhir/StructureDefinition/"):
                if name == "Resource":
                    return None
                out.add(name)
            elif tp in TYPE_OF:
                out.add(TYPE_OF[tp])
            else:
                return None  # a profile not known here: can't say
    return out or None


def target_mutations(resource, profile):
    """target-type: a reference an element makes to a type its targetProfile
    allows, pointed at a type it doesn't (the id kept)."""
    out = []
    for path, e in profile.items():
        allowed = allowed_targets(e)
        if not allowed or path.count(".") == 0:
            continue
        r = copy.deepcopy(resource)
        changed = False
        for h, k in locate(r, path):
            refs = h[k] if isinstance(h[k], list) else [h[k]]
            for ref in refs:
                lit = ref.get("reference", "") if isinstance(ref, dict) else ""
                parts = lit.split("/")
                if len(parts) == 2 and parts[0] in allowed and "?" not in lit:
                    other = next(t for t in ("Basic", "Device", "Substance", "Practitioner", "Patient") if t not in allowed)
                    ref["reference"] = f"{other}/{parts[1]}"
                    changed = True
        if changed:
            out.append(("target-type", r))
    return out


def pattern_of(e):
    return next((e[k] for k in e if k.startswith(("pattern", "fixed"))), None)


def matches(value, pattern):
    """FHIR pattern matching: everything the pattern states is in the value."""
    if isinstance(pattern, dict):
        return isinstance(value, dict) and all(k in value and matches(value[k], v) for k, v in pattern.items())
    if isinstance(pattern, list):
        return isinstance(value, list) and all(any(matches(x, p) for x in value) for p in pattern)
    return value == pattern


def unmatch(value):
    """`value` changed so that no code in it is what it was."""
    if isinstance(value, dict):
        return {k: (BROKEN if k == "code" else unmatch(v)) for k, v in value.items()}
    if isinstance(value, list):
        return [unmatch(x) for x in value]
    return value


def slice_mutations(resource, url):
    """slice-missing: for a required slice told apart by a pattern on the
    element itself (`$this`), every entry of the sliced element changed to
    match it no longer — no entry for the slice, nothing moved into another."""
    out = []
    elements = SLICES.get(url, [])
    by_id = {e["id"]: e for e in elements}
    rt = resource["resourceType"]
    for e in elements:
        eid = e["id"]
        if e.get("min", 0) < 1 or ":" not in eid:
            continue
        base, slice_name = eid.split(":", 1)
        if "." in slice_name or ":" in slice_name or base.count(".") != 1:
            continue
        disc = by_id.get(base, {}).get("slicing", {}).get("discriminator", [])
        if not any(d.get("path") == "$this" and d.get("type") in ("pattern", "value") for d in disc):
            continue
        pattern = pattern_of(e)
        key = base.split(".")[1]
        items = resource.get(key)
        if pattern is None or not isinstance(items, list) or not any(matches(i, pattern) for i in items):
            continue
        r = copy.deepcopy(resource)
        r[key] = [unmatch(i) for i in items]
        out.append(("slice-missing", r))
    return out


def choice_key(path_in_profile, key):
    """`value[x]` in a profile path for a JSON key `valueQuantity`."""
    return path_in_profile


def locate(obj, path):
    """Every (holder, key) under `obj` (a resource) at the profile path
    `Type.a.b` — `x[x]` matching any `xSomething` key."""
    parts = path.split(".")[1:]
    holders = [obj]
    for depth, part in enumerate(parts):
        last = depth == len(parts) - 1
        found = []
        for h in holders:
            if not isinstance(h, dict):
                continue
            keys = [k for k in h if (k == part or (part.endswith("[x]") and k.startswith(part[:-3]) and k[len(part) - 3:][:1].isupper()))]
            for k in keys:
                if last:
                    found.append((h, k))
                else:
                    v = h[k]
                    found.extend(v if isinstance(v, list) else [v])
        if last:
            return found
        holders = found
    return []


def mutations(resource, profile):
    """(kind, broken copy) for each rule of `profile` the resource can break."""
    out = []
    for path, e in profile.items():
        if path.count(".") == 0:
            continue
        base = e.get("base", {})
        spots = locate(resource, path)
        if not spots:
            continue
        # required: made required here, optional in R4.
        if e.get("min", 0) >= 1 and base.get("min", 0) == 0:
            r = copy.deepcopy(resource)
            for h, k in locate(r, path):
                del h[k]
            out.append(("required", r))
        # max-one: limited to one here, many in R4.
        if e.get("max") == "1" and base.get("max") == "*":
            r = copy.deepcopy(resource)
            for h, k in locate(r, path):
                v = h[k]
                one = v[0] if isinstance(v, list) and v else v
                h[k] = [one, copy.deepcopy(one)]
            out.append(("max-one", r))
        # fixed: a fixed or pattern primitive.
        fixed = [k for k in e if k.startswith(("fixed", "pattern"))]
        if fixed and any(isinstance(e[k], str) for k in fixed):
            r = copy.deepcopy(resource)
            changed = False
            for h, k in locate(r, path):
                if isinstance(h[k], str):
                    h[k] = BROKEN
                    changed = True
            if changed:
                out.append(("fixed", r))
        # not-in-vs: a code bound `required`.
        binding = e.get("binding", {})
        types = [t["code"] for t in e.get("type", [])]
        # Only the profile's own value sets: a required binding the profile
        # inherits from R4 (Device.status, Address.use...) is R4's, broken by
        # the R4 comparison.
        own_vs = binding.get("valueSet", "").startswith(US_CORE_VS)
        if binding.get("strength") == "required" and own_vs and types == ["code"]:
            r = copy.deepcopy(resource)
            changed = False
            for h, k in locate(r, path):
                if isinstance(h[k], str):
                    h[k] = BROKEN
                    changed = True
            if changed:
                out.append(("not-in-vs", r))
        # The same for a CodeableConcept or a Coding: its codes put outside,
        # its codes kept under another system, and (a CodeableConcept) text
        # in place of its codings — a required binding wants a coding of the
        # value set, system and code.
        if binding.get("strength") == "required" and own_vs and types in (["CodeableConcept"], ["Coding"]):
            for kind in ("coding-not-in-vs", "coding-other-system", "text-only"):
                if kind == "text-only" and types != ["CodeableConcept"]:
                    continue
                r = copy.deepcopy(resource)
                changed = False
                for h, k in locate(r, path):
                    items = h[k] if isinstance(h[k], list) else [h[k]]
                    for i, v in enumerate(items):
                        if not isinstance(v, dict):
                            continue
                        codings = v.get("coding", []) if types == ["CodeableConcept"] else [v]
                        if not codings:
                            continue
                        if kind == "text-only":
                            items[i] = {"text": v.get("text") or codings[0].get("display") or "x"}
                        for c in codings if kind != "text-only" else []:
                            if kind == "coding-not-in-vs":
                                c["code"] = BROKEN
                            else:
                                c["system"] = "urn:oid:1.2.3.4.5.6.7"
                        changed = True
                    if not isinstance(h[k], list):
                        h[k] = items[0]
                if changed:
                    out.append((kind, r))
            for system, listed in LISTED_SYSTEMS.get(binding["valueSet"].split("|")[0], {}).items():
                # A code the system has (not one it doesn't: that's another
                # check, the code's existence), outside the value set.
                code = next((c for c in R4_CODES.get(system, []) if c not in listed), None)
                if code is None:
                    sys.exit(f"{system}: no code outside {binding['valueSet']} known (v3-codesystems.json)")
                r = copy.deepcopy(resource)
                changed = False
                for h, k in locate(r, path):
                    unlisted = {"system": system, "code": code}
                    items = h[k] if isinstance(h[k], list) else [h[k]]
                    items = [{"coding": [unlisted]} if types == ["CodeableConcept"] else unlisted for _ in items]
                    h[k] = items if isinstance(h[k], list) else items[0]
                    changed = True
                if changed:
                    out.append(("coding-unlisted", r))
    return out


def corpus(package, r4_resources, dst):
    load_r4(r4_resources)
    profiles = load_profiles(package)
    os.makedirs(dst, exist_ok=True)
    n = m = 0
    for f in sorted(glob.glob(os.path.join(package, "example", "*.json"))):
        res = json.load(open(f))
        if res["resourceType"] in LEFT_OUT:
            continue
        name = os.path.basename(f)[:-5].replace("~", "-")
        json.dump(res, open(os.path.join(dst, f"{name}.json"), "w"))
        n += 1
        declared = [p.split("|")[0] for p in res.get("meta", {}).get("profile", [])]
        seen = collections.Counter()
        for p in declared:
            for kind, broken in (mutations(res, profiles.get(p, {})) + slice_mutations(res, p)
                                 + target_mutations(res, profiles.get(p, {})) + choice_mutations(res, profiles.get(p, {}))
                                 + pattern_mutations(res, profiles.get(p, {}))):
                seen[kind] += 1
                broken["id"] = f"{name[:40]}-{kind}-{seen[kind]}".replace(".", "-")
                json.dump(broken, open(os.path.join(dst, f"{name}~{kind}-{seen[kind]}.json"), "w"))
                m += 1
    print(f"{n} examples, {m} broken copies in {dst}")


def compare(dirname, vpath, base, baseline_path=None):
    v = vc.validator_results(vpath)
    tally = collections.Counter()
    sazare_only, missed, disagree, gaps, gap_text = [], [], [], collections.Counter(), {}
    accepted = {}
    for name in sorted(os.listdir(dirname)):
        if not name.endswith(".json") or name not in v:
            continue
        broken = "~" in name
        original = name.split("~")[0] + ".json"
        if broken and original not in accepted:
            continue  # refused already as it was: nothing to learn from breaking it
        resource = json.load(open(os.path.join(dirname, name)))
        paths = vc.write_paths(base, resource, accepted.get(original, resource), name[:-5].replace("~", "-"))
        verdicts = {ok for ok, _ in paths.values()}
        if len(verdicts) > 1:
            disagree.append(f"{name}: " + "; ".join(f"{p} {'stored' if ok else 'refused ' + m}" for p, (ok, m) in paths.items()))
            continue
        s_ok, v_ok = verdicts.pop(), not v[name]
        refusal = next((m for ok, m in paths.values() if not ok), "")
        if not broken and s_ok and v_ok:
            accepted[name] = resource
        kind = name.split("~")[1][:-5].rsplit("-", 1)[0] if broken else "example"
        tally[(kind, s_ok, v_ok)] += 1
        if v_ok and not s_ok:
            sazare_only.append(f"{name}: {refusal}")
        elif s_ok and not v_ok:
            if broken and name not in KNOWN_MISSED:
                missed.append(f"{name}: validator: {v[name][0]}")
            else:
                for text in v[name]:
                    gaps[vc.bucket(text)] += 1
                    gap_text.setdefault(vc.bucket(text), vc.shorten(text))
    print("| kind | both accept | both refuse | only sazare refuses | only the validator refuses |")
    print("|---|---:|---:|---:|---:|")
    for kind in sorted({k for k, _, _ in tally}, key=lambda k: (k != "example", k)):
        row = [tally[(kind, True, True)], tally[(kind, False, False)], tally[(kind, False, True)], tally[(kind, True, False)]]
        print(f"| {kind} | " + " | ".join(map(str, row)) + " |")
    only_validator = sum(n for (k, s, val), n in tally.items() if s and not val and k == "example")
    failed = bool(sazare_only or missed or disagree)
    if baseline_path:
        baseline = json.load(open(baseline_path))["only_validator_examples"]
        if only_validator > baseline:
            print(f"\nThe validator alone refuses {only_validator} examples, more than the baseline {baseline}.")
            failed = True
        elif only_validator < baseline:
            print(f"\nThe validator alone refuses {only_validator} examples, fewer than the baseline {baseline}: lower it.")
    if gaps:
        print("\nExamples only the validator refuses, by message:\n")
        for m, n in gaps.most_common(25):
            print(f"- {n} × {gap_text[m]}")
    for title, items in (("sazare refuses what the validator accepts", sazare_only),
                         ("Broken copies sazare accepts", missed),
                         ("The write paths disagree", disagree)):
        if items:
            print(f"\n{title} ({len(items)}):\n")
            print("\n".join(f"- {x}" for x in items[:300]))
    return 1 if failed else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["corpus"] and len(sys.argv) == 5:
        corpus(sys.argv[2], sys.argv[3], sys.argv[4])
    elif sys.argv[1:2] == ["compare"] and len(sys.argv) in (5, 6):
        sys.exit(compare(sys.argv[2], sys.argv[3], sys.argv[4].rstrip("/"), sys.argv[5] if len(sys.argv) == 6 else None))
    else:
        sys.exit(__doc__)
