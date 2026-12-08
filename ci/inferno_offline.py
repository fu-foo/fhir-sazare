#!/usr/bin/env python3
"""What the Inferno run validated, validated again by the HL7 validator CI pins,
with no terminology server.

  ci/inferno_offline.py collect INFERNO_OUTPUT KIT_GENERATED_DIR SEED OUT_DIR
  ci/inferno_offline.py check VALIDATOR_OUTPUT OUT_DIR

The kit's validator asks tx.fhir.org, and while that server refused it (issue
#136, 2026-12-01 to 2026-12-07) the kit couldn't say whether the medication
resources conform. This asks the validator CI pins (-tx n/a, the US Core package
of the suite) too, apart from any terminology server, on the same resources
against the same profiles, and on the server's CapabilityStatement:

`collect`: INFERNO_OUTPUT is what `inferno execute --verbose` printed, run
against the server still up; KIT_GENERATED_DIR is the kit's generated suite
(lib/us_core_test_kit/generated/v8.0.0). Each validation test of the kit names
a resource type and a profile; its group's requests (in the run's JSON) are
made again, and every resource of that type they return is the test's, with the
Medications contained in the group's MedicationRequests (as the kit takes them).
Each is written to OUT_DIR once, with the profiles of all tests it belongs to
added to meta.profile, and so is GET /metadata; and so is every other resource
of SEED (the transaction the server was loaded with), as the server returns it,
with the profiles it declares: the kit tests no profile of theirs; and so is
SEED itself, the Bundle as it is sent. Nothing collected for a test the run
passed fails: the mapping would have lost it.

`check`: VALIDATOR_OUTPUT is the validator's -output for OUT_DIR. It must hold
one OperationOutcome for each file of OUT_DIR and none other, each naming its
file, and be newer than every file of OUT_DIR (an output of an earlier run, of
another directory, a file the validator skipped, an empty output, or a JSON that
isn't its output fail). Any error or fatal fails, with the resource and the
message; warnings are counted.
"""
import collections
import glob
import json
import os
import re
import shutil
import sys
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from inferno_summary import results_of  # noqa: E402


def kit_tests(kit):
    """The kit's validation tests, {test id: (resource type, profile|version)};
    each group's first search test (the one whose results the kit keeps); and
    the search tests that gather Medications (test_medication_inclusion)."""
    validation, first, inclusion = {}, set(), set()
    for path in sorted(glob.glob(os.path.join(kit, "*", "*_test.rb"))):
        src = open(path, encoding="utf-8").read()
        test = re.search(r"^\s*id :(\w+)", src, re.M)
        if re.search(r"first_search: true", src):
            first.add(test.group(1))
        if re.search(r"test_medication_inclusion: true", src):
            inclusion.add(test.group(1))
        if not path.endswith("_validation_test.rb"):
            continue
        rtype = re.search(r"def resource_type\s+'(\w+)'", src)
        call = re.search(r"perform_validation_test\(.*?,\s*'([^']+)',\s*'([^']+)'", src, re.S)
        if not (test and rtype and call):
            sys.exit(f"{path}: not the shape of a validation test this reads (id, resource_type, perform_validation_test)")
        validation[test.group(1)] = (rtype.group(1), f"{call.group(1)}|{call.group(2)}")
    if not validation or not first or not inclusion:
        sys.exit(f"no validation tests, first searches or Medication inclusions in {kit}")
    return validation, first, inclusion


def get(url):
    req = urllib.request.Request(url, headers={"Accept": "application/fhir+json"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)


def resources_in(body):
    if body.get("resourceType") == "Bundle":
        return [e["resource"] for e in body.get("entry") or [] if "resource" in e]
    return [body]


def collect(output, kit, seed, out_dir):
    # The validator checks every file in out_dir: one left by an earlier run would be
    # checked as if this run had returned it.
    if os.path.lexists(out_dir) and (not os.path.isdir(out_dir) or os.listdir(out_dir)):
        sys.exit(f"{out_dir} is not an empty directory: collect writes into an empty or new one")
    tests, first, inclusion = kit_tests(kit)
    # A test's JSON id is suite-group-group-test; its group is the third part.
    group_of, result_of, urls, metadata = {}, {}, collections.defaultdict(list), None
    for _, _, result, j in results_of(output):
        parts = (j.get("test_id") or "").split("-")
        if len(parts) != 4:
            continue
        group_of[parts[3]], result_of[parts[3]] = parts[2], result
        for q in j.get("requests") or []:
            if q.get("verb") == "get" and q.get("status") == 200 and q.get("direction") == "outgoing":
                if q["url"].endswith("/metadata"):
                    metadata = q["url"]
                elif q["url"] not in urls[parts[3]]:
                    urls[parts[3]].append(q["url"])
    missing = sorted(t for t in tests if t not in group_of)
    if missing:
        sys.exit(f"validation tests of the kit not in the run: {', '.join(missing)}")
    if not metadata:
        sys.exit("no GET /metadata in the run")
    fetched = {}

    def returned(test):
        for u in urls[test]:
            if u not in fetched:
                fetched[u] = resources_in(get(u))
            yield from fetched[u]

    # What the kit keeps for a group's validation test: what its first search
    # returned and what its reads read (search_test.rb, read_test.rb); for
    # Provenance, what every group's _revinclude search returned; for
    # Medication, what the searches that gather them (MedicationRequest's and
    # MedicationDispense's, test_medication_inclusion) included, and the
    # Medications contained in what they returned, where its medication
    # references one ('#'). A contained one keeps its id, and is written under
    # its container's: ids needn't be unique across resources. Its key is
    # Medication_<container type>-<container id>_<id>: an id can't hold "_"
    # ([A-Za-z0-9-.]), so it is no other key (a Medication whose id is
    # "MedicationRequest-x-y" would otherwise have had a contained one's key, and
    # one of the two would have gone unchecked, silently).
    copies, profiles = {}, collections.defaultdict(set)
    for test, (rtype, profile) in sorted(tests.items()):
        group = group_of[test]
        if rtype == "Provenance":
            sources = [t for t in group_of if t.endswith("_provenance_revinclude_search_test")]
        elif rtype == "Medication":
            sources = [t for t in group_of if t in inclusion]
        else:
            sources = [t for t in group_of if group_of[t] == group and (t in first or t.endswith("_read_test"))]
        kept = [r for t in sources for r in returned(t)]
        found = [(f"{r['resourceType']}-{r['id']}", r) for r in kept if r.get("resourceType") == rtype]
        if rtype == "Medication":
            found += [(f"Medication_{r['resourceType']}-{r['id']}_{c['id']}", c) for r in kept
                      if r.get("resourceType") in ("MedicationRequest", "MedicationDispense")
                      and ((r.get("medicationReference") or {}).get("reference") or "").startswith("#")
                      for c in r.get("contained") or [] if c.get("resourceType") == "Medication"]
        if not found and result_of[test] == "pass":
            sys.exit(f"{test}: passed in the run, and nothing collected for it")
        for key, r in found:
            copies[key] = r
            profiles[key].add(profile)
    base = metadata[:-len("/metadata")]
    for e in json.load(open(seed, encoding="utf-8"))["entry"]:
        key = f"{e['resource']['resourceType']}-{e['resource']['id']}"
        if key not in copies:
            copies[key] = get(f"{base}/{e['resource']['resourceType']}/{e['resource']['id']}")
    os.makedirs(out_dir, exist_ok=True)
    for key, r in copies.items():
        r = json.loads(json.dumps(r))
        if key in profiles:
            meta = r.setdefault("meta", {})
            meta["profile"] = sorted(set(meta.get("profile") or []) | profiles[key])
        json.dump(r, open(os.path.join(out_dir, f"{key}.json"), "w"), indent=1)
    # Named with "_", as no Type-id key can be: a seed holding a Bundle "seed" or
    # a CapabilityStatement "metadata" would otherwise have been overwritten.
    json.dump(get(metadata), open(os.path.join(out_dir, "CapabilityStatement_metadata.json"), "w"), indent=1)
    shutil.copyfile(seed, os.path.join(out_dir, "Bundle_seed.json"))
    by_type = collections.Counter(re.split("[-_]", k)[0] for k in copies)
    print(f"{len(profiles)} resources for the kit's {len(tests)} validation tests "
          f"({sum(map(len, profiles.values()))} resource-profile pairs), {len(copies) - len(profiles)} other "
          f"resources of the seed ({', '.join(sorted(set(copies) - set(profiles)))}), GET /metadata, and the seed Bundle: "
          + ", ".join(f"{t} {n}" for t, n in sorted(by_type.items())))
    return 0


def check(path, out_dir):
    body = json.load(open(path, encoding="utf-8"))
    outcomes = [e.get("resource") or {} for e in body.get("entry") or []] if body.get("resourceType") == "Bundle" else [body]
    if not outcomes:
        sys.exit(f"{path} holds no OperationOutcome: the validator validated nothing")
    if any(oo.get("resourceType") != "OperationOutcome" for oo in outcomes):
        sys.exit(f"{path} is not the validator's -output: it holds more than OperationOutcomes")
    sources = [next((e.get("valueString") for e in oo.get("extension") or []
                     if e.get("url", "").endswith("operationoutcome-file")), None) for oo in outcomes]
    # Compared by real path: collect writes only into an empty directory, so the
    # files of out_dir are those of this run, and an -output of another is told apart.
    checked = collections.Counter(os.path.realpath(s) for s in sources if s)
    written = {os.path.realpath(f) for f in glob.glob(os.path.join(out_dir, "*.json"))}
    if not all(sources) or set(checked) != written or max(checked.values(), default=1) > 1:
        unchecked, other = sorted(written - set(checked)), sorted(set(checked) - written)
        sys.exit(f"{path} doesn't validate {out_dir} file by file: "
                 f"{len(written)} files, {len(outcomes)} outcomes; not validated: "
                 f"{', '.join(map(os.path.basename, unchecked[:5])) or '-'}; not in it: "
                 f"{', '.join(other[:5]) or '-'}; without a file: {sum(not s for s in sources)}")
    # The validator writes its output after collect wrote the files: a file newer is
    # of a later collect, into the same path, that this output didn't validate.
    newer = sorted(f for f in written if os.path.getmtime(f) > os.path.getmtime(path))
    if newer:
        sys.exit(f"{path} is older than {len(newer)} files of {out_dir} "
                 f"({', '.join(map(os.path.basename, newer[:5]))}): it is an earlier run's output; "
                 f"run the validator on {out_dir} again")
    errors, warnings = [], 0
    for oo, source in zip(outcomes, sources):
        for i in oo.get("issue") or []:
            if i.get("severity") in ("error", "fatal"):
                where = ", ".join(i.get("expression") or i.get("location") or [])
                errors.append(f"{os.path.basename(source)}: {where}: {i.get('details', {}).get('text')}")
            elif i.get("severity") == "warning":
                warnings += 1
    if errors:
        print(f"the validator finds {len(errors)} errors in what the Inferno run validated:")
        for e in errors:
            print(f"  {e}")
        return 1
    print(f"{len(outcomes)} resources, no error ({warnings} warnings).")
    return 0


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["collect"] and len(args) == 5:
        sys.exit(collect(*args[1:]))
    if args[:1] == ["check"] and len(args) == 3:
        sys.exit(check(*args[1:]))
    sys.exit(__doc__)
