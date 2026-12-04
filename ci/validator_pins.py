"""What sazare takes from the HL7 validator, checked against the validator CI runs.

  python3 ci/validator_pins.py packages <validator log> ci/validator-packages.txt
  python3 ci/validator_pins.py server-side <validator_cli.jar> sazare-core/src/validation/structure.rs
  python3 ci/validator_pins.py version-order <validator_cli.jar> <packages dir>
  python3 ci/validator_pins.py version <package name> ci/validator-packages.txt

`packages`: the packages the validator loaded (its log's "Package Summary") must be
the ones listed, at the versions listed. It takes the newest release of HL7
Terminology and of the extension packages when it runs (asked of it: offline it says
"Latest version of package hl7.terminology found locally is …"), so a new release
would change what it knows with no change in sazare: code-systems.tsv is generated
from the listed versions. Only the run without an IG: with US Core the validator
loads its dependencies too, older releases of the same packages among them.

`server-side`: the code systems the validator leaves to a terminology server — the
strings `isServerSide(String)` compares a system with, read from its bytecode in the
jar — must be structure.rs's LEFT_TO_A_SERVER. The validator comparison measures the
same thing system by system (ci/validator_compare.py, beside_systems); this also
covers a system neither the examples nor HL7 Terminology names. The methods the
validator's InstanceValidator calls to decide it (isServerSide, hasServerSide) must
be in the classes read: if it moved the decision elsewhere, leaving these behind,
the check would otherwise compare a list nothing uses.

`version-order`: where the packages the validator loads (<packages dir>/<name>/package)
define a code system more than once, every pair of their versions, ordered by the
validator's own comparison (CanonicalResourceManager.compareByResourceVersion,
called on the jar by ci/VersionOrder.java; needs a JDK) and by the generator's
compare_versions, which picks the copy code-systems.tsv is read from: they must
agree on each. And every pair of versions made: forms(), in each shape the
grammar tells apart (leading zeros, empty parts, numeric and other labels,
builds, no patch, dates, integers), and the fixed lists of
ci/version-order-cases.json (from reviews), so a new package's version in a
shape not yet seen is covered before it comes; a pair the validator itself
fails on ("x") is skipped there, where in the packages it fails the check.

`version`: prints the listed version of one package (for ci/regenerate.sh).
"""
import importlib.util
import itertools
import json
import os
import re
import struct
import subprocess
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))


def listed(path):
    out = {}
    for line in open(path):
        line = line.strip()
        if line and not line.startswith("# "):
            name, version = line.split("#")
            out[name] = version
    return out


def packages(log_path, list_path):
    want = listed(list_path)
    summary = None
    for line in open(log_path, errors="replace"):
        m = re.search(r"Package Summary: \[(.*)\]", line)
        if m:
            summary = m.group(1)
    if summary is None:
        print(f"No 'Package Summary' in {log_path}: what the validator loaded is unknown.")
        return 1
    loaded = {}
    for item in summary.split(","):
        name, version = item.strip().split("#")
        loaded.setdefault(name, set()).add(version)
    wrong = []
    for name, version in want.items():
        if loaded.get(name) != {version}:
            wrong.append(f"{name}: listed {version}, loaded {', '.join(sorted(loaded.get(name, []))) or 'none'}")
    wrong += [f"{name}: loaded {', '.join(sorted(v))}, not listed" for name, v in loaded.items() if name not in want]
    if wrong:
        print(f"The validator loaded other packages than {list_path} lists:")
        for w in wrong:
            print(f"  {w}")
        print("code-systems.tsv is generated from the listed ones: change the list, run\n"
              "ci/regenerate.sh, and look at what the new release changes.")
        return 1
    print(f"The validator loaded the packages listed ({len(want)}).")
    return 0


# JVM instructions by the bytes of operands after the opcode (the rest have none;
# tableswitch, lookupswitch and wide are walked apart).
OPERANDS = {}
for op in (0x10, 0x12, *range(0x15, 0x1A), *range(0x36, 0x3B), 0xA9, 0xBC):
    OPERANDS[op] = 1
for op in (0x11, 0x13, 0x14, 0x84, *range(0x99, 0xA9), *range(0xB2, 0xB9), 0xBB, 0xBD, 0xC0, 0xC1, 0xC6, 0xC7):
    OPERANDS[op] = 2
OPERANDS[0xC5] = 3
for op in (0xB9, 0xBA, 0xC8, 0xC9):
    OPERANDS[op] = 4


def u2(b, i):
    return struct.unpack(">H", b[i:i + 2])[0]


def u4(b, i):
    return struct.unpack(">I", b[i:i + 4])[0]


def s4(b, i):
    return struct.unpack(">i", b[i:i + 4])[0]


def constant_pool(b):
    """{index: ('utf', text) | ('str', utf index) | ('class', utf index) |
    ('ref', class index, name-and-type index) | ('nat', name index, descriptor
    index)}, and where the pool ends."""
    n, i, k, cp = u2(b, 8), 10, 1, {}
    while k < n:
        tag = b[i]
        i += 1
        if tag == 1:
            length = u2(b, i)
            cp[k] = ("utf", b[i + 2:i + 2 + length].decode("utf-8", "replace"))
            i += 2 + length
        elif tag in (7, 8):
            cp[k] = ("class" if tag == 7 else "str", u2(b, i))
            i += 2
        elif tag in (9, 10, 11, 12):
            cp[k] = ("nat" if tag == 12 else "ref", u2(b, i), u2(b, i + 2))
            i += 4
        elif tag in (3, 4, 17, 18):
            i += 4
        elif tag in (5, 6):
            i += 8
            k += 1
        elif tag in (16, 19, 20):
            i += 2
        elif tag == 15:
            i += 3
        else:
            raise ValueError(f"constant pool tag {tag}")
        k += 1
    return cp, i


def loaded_strings(code, cp):
    """The string constants an instruction of `code` loads (ldc, ldc_w)."""
    out, i = [], 0
    while i < len(code):
        op = code[i]
        if op in (0x12, 0x13):
            idx = code[i + 1] if op == 0x12 else u2(code, i + 1)
            if cp.get(idx, ("",))[0] == "str":
                out.append(cp[cp[idx][1]][1])
        if op == 0xAA:  # tableswitch
            j = (i + 4) & ~3
            i = j + 12 + 4 * (s4(code, j + 8) - s4(code, j + 4) + 1)  # low, high: signed
        elif op == 0xAB:  # lookupswitch
            j = (i + 4) & ~3
            i = j + 8 + 8 * u4(code, j + 4)
        elif op == 0xC4:  # wide
            i += 6 if code[i + 1] == 0x84 else 4
        else:
            i += 1 + OPERANDS.get(op, 0)
    return out


def method_strings(b, method, descriptor):
    cp, i = constant_pool(b)
    i += 6
    i += 2 + 2 * u2(b, i)  # interfaces
    found = []
    for want in (False, True):  # fields, then methods
        n = u2(b, i)
        i += 2
        for _ in range(n):
            name, desc, attrs = cp[u2(b, i + 2)][1], cp[u2(b, i + 4)][1], u2(b, i + 6)
            i += 8
            for _ in range(attrs):
                attr, length = cp[u2(b, i)][1], u4(b, i + 2)
                if want and attr == "Code" and (name, desc) == (method, descriptor):
                    found.append(loaded_strings(b[i + 14:i + 14 + u4(b, i + 10)], cp))
                i += 6 + length
    return found


def server_side(jar_path, rs_path):
    src = open(rs_path).read()
    m = re.search(r"const LEFT_TO_A_SERVER: \[&str; \d+\] = \[(.*?)\];", src, re.S)
    ours = set(re.findall(r'"([^"]+)"', m.group(1)))
    jar = zipfile.ZipFile(jar_path)
    lists = {}
    for name in jar.namelist():
        # The validator checks R4 with its R5 model; `model` is the newer shared one.
        if name.endswith("/ValueSetUtilities.class") and name.startswith(("org/hl7/fhir/r5/", "org/hl7/fhir/model/")):
            for strings in method_strings(jar.read(name), "isServerSide", "(Ljava/lang/String;)Z"):
                lists[name] = set(strings)
    if not lists:
        print(f"No isServerSide(String) in {jar_path}: the validator's code changed; find where it now decides.")
        return 1
    bad = 0
    # Where InstanceValidator, which validates a resource, asks it.
    cp, _ = constant_pool(jar.read("org/hl7/fhir/validation/instance/InstanceValidator.class"))
    callees = set()
    for e in cp.values():
        if e[0] == "ref":
            cls, method = cp[cp[e[1]][1]][1], cp[cp[e[2]][1]][1]
            if method in ("isServerSide", "hasServerSide"):
                callees.add((cls + ".class", method))
    if not callees:
        bad = 1
        print("InstanceValidator calls no isServerSide or hasServerSide: find where it now decides.")
    for cls, method in sorted(callees):
        if cls not in lists:
            bad = 1
            print(f"InstanceValidator calls {cls[:-6]}.{method}, which isn't among the classes read.")
    for name, theirs in sorted(lists.items()):
        if theirs != ours:
            bad = 1
            print(f"{name} isServerSide differs from LEFT_TO_A_SERVER:")
            for s in sorted(theirs - ours):
                print(f"  only the validator: {s}")
            for s in sorted(ours - theirs):
                print(f"  only sazare: {s}")
    if not bad:
        print(f"isServerSide in the validator ({len(lists)} classes, what InstanceValidator calls among them) "
              f"is LEFT_TO_A_SERVER ({len(ours)} systems).")
    return bad


def forms():
    cores = {f"{a}.{b}" for a in ("0", "1", "01", "10") for b in ("0", "1", "00", "2")}
    cores |= {f"{a}.{b}.{c}" for a in ("0", "1", "01", "10") for b in ("0", "1", "00") for c in ("0", "1", "01", "10")}
    labels = ("", "-0", "-1", "-01", "-00", "-0a", "-a", "-A", "-a-b", "-alpha.1", "-alpha.01", "-alpha.2",
              "-alpha.10", "-a..b", "-a.", "-.a", "-", "-x.7.z.92", "-\u00e9", "--10", "--00000000010",
              "-\uff11a", "-\U0001F600", "-\U0001D7CF")
    builds = ("", "+b", "+01", "+2", "+00000000010", "+b.1", "+a..b", "+", "+a.")
    out = set(cores)
    for core in ("1.0.0", "1.0", "01.0.0", "00.1.10", "1.0.1"):
        out |= {core + label + build for label in labels for build in builds}
    out |= {"8c79.", "8c79", "1.0.0.", "1..0", ".1.0", "1.2.3.4", "v1.0", "R4", "2018-08-12", "2013-11", "1,2",
            " 1.0", "1.0 ", "10", "0006", "01", "-1", "2147483648", "99999999999", "1\uff10.0.0",
            "\uff11000000000", "2000000000", "\uff12",
            "\U0001D7CF", "\U0001D7CF0", "a\U0001D7CF", "a2", "\U0001F600", "\uffff",
            "1.0\r", "1.0\u2028", "1\u00850", "1.0.0-a\u2029"}
    return sorted(out)


def compare(jar_path, pairs):
    """The validator's sign for each pair ("x": it fails on it), and compare_versions's."""
    run = subprocess.run(["java", "-cp", jar_path, os.path.join(HERE, "VersionOrder.java")],
                         input="".join(f"{a}\t{b}\n" for a, b in pairs).encode("utf-8"), capture_output=True, check=True)
    theirs = {tuple(line.split("\t")[:2]): line.split("\t")[2]
              for line in run.stdout.decode("utf-8").split("\n") if line}  # "\n" alone, as VersionOrder.java
    spec = importlib.util.spec_from_file_location("generate", os.path.join(HERE, "..", "sazare-core", "structure", "generate.py"))
    generate = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generate)
    for a, b in pairs:
        ours = generate.compare_versions(a, b)
        yield a, b, theirs.get((a, b), "no answer"), str((ours > 0) - (ours < 0))


def version_order(jar_path, packages):
    versions = {}
    for name in sorted(os.listdir(packages)):
        d = os.path.join(packages, name, "package")
        for file in sorted(os.listdir(d)):
            if file.endswith(".json"):
                try:
                    r = json.load(open(os.path.join(d, file)))
                except ValueError:
                    continue
                if isinstance(r, dict) and r.get("resourceType") == "CodeSystem" and r.get("url") and r.get("version"):
                    versions.setdefault(r["url"], set()).add(r["version"])
    pairs = sorted({p for vs in versions.values() for p in itertools.permutations(sorted(vs), 2)})
    if not pairs:
        print(f"No code system in {packages} has two versions: nothing to compare (wrong directory?).")
        return 1
    wrong = [f"{a!r} against {b!r}: the validator {t}, compare_versions {o}"
             for a, b, t, o in compare(jar_path, pairs) if t != o]
    cases = json.load(open(os.path.join(HERE, "version-order-cases.json"), encoding="utf-8"))
    made = sorted(set(forms()).union(*(v for k, v in cases.items() if k != "_")))
    made = list(itertools.product(made, repeat=2))
    skipped = 0
    for a, b, t, o in compare(jar_path, made):
        if t == "x":
            skipped += 1
        elif t != o:
            wrong.append(f"{a!r} against {b!r} (made): the validator {t}, compare_versions {o}")
    if wrong:
        print(f"compare_versions orders {len(wrong)} pairs of versions otherwise than the validator "
              "('x': it fails on the pair itself):")
        for w in wrong[:200]:
            print(f"  {w}")
        return 1
    print(f"compare_versions orders the {len(pairs)} pairs of versions the packages give one code system as the "
          f"validator does, and {len(made) - skipped} of {len(made)} pairs of versions made (forms() and "
          f"version-order-cases.json) "
          f"(the validator fails on the other {skipped}).")
    return 0


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["packages"] and len(args) == 3:
        sys.exit(packages(args[1], args[2]))
    elif args[:1] == ["server-side"] and len(args) == 3:
        sys.exit(server_side(args[1], args[2]))
    elif args[:1] == ["version-order"] and len(args) == 3:
        sys.exit(version_order(args[1], args[2]))
    elif args[:1] == ["version"] and len(args) == 3:
        print(listed(args[2])[args[1]])
    else:
        sys.exit(__doc__)
