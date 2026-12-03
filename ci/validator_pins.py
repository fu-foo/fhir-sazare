"""What sazare takes from the HL7 validator, checked against the validator CI runs.

  python3 ci/validator_pins.py packages <validator log> ci/validator-packages.txt
  python3 ci/validator_pins.py server-side <validator_cli.jar> sazare-core/src/validation/structure.rs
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
covers a system neither the examples nor HL7 Terminology names.

`version`: prints the listed version of one package (for ci/regenerate.sh).
"""
import re
import struct
import sys
import zipfile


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


def constant_pool(b):
    """{index: ('utf', text) | ('str', utf index)}, and where the pool ends."""
    n, i, k, cp = u2(b, 8), 10, 1, {}
    while k < n:
        tag = b[i]
        i += 1
        if tag == 1:
            length = u2(b, i)
            cp[k] = ("utf", b[i + 2:i + 2 + length].decode("utf-8", "replace"))
            i += 2 + length
        elif tag == 8:
            cp[k] = ("str", u2(b, i))
            i += 2
        elif tag in (3, 4, 9, 10, 11, 12, 17, 18):
            i += 4
        elif tag in (5, 6):
            i += 8
            k += 1
        elif tag in (7, 16, 19, 20):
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
            i = j + 12 + 4 * (u4(code, j + 8) - u4(code, j + 4) + 1)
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
    for name, theirs in sorted(lists.items()):
        if theirs != ours:
            bad = 1
            print(f"{name} isServerSide differs from LEFT_TO_A_SERVER:")
            for s in sorted(theirs - ours):
                print(f"  only the validator: {s}")
            for s in sorted(ours - theirs):
                print(f"  only sazare: {s}")
    if not bad:
        print(f"isServerSide in the validator ({len(lists)} classes) is LEFT_TO_A_SERVER ({len(ours)} systems).")
    return bad


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["packages"] and len(args) == 3:
        sys.exit(packages(args[1], args[2]))
    elif args[:1] == ["server-side"] and len(args) == 3:
        sys.exit(server_side(args[1], args[2]))
    elif args[:1] == ["version"] and len(args) == 3:
        print(listed(args[2])[args[1]])
    else:
        sys.exit(__doc__)
