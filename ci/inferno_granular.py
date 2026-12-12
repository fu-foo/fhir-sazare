#!/usr/bin/env python3
"""Inferno's US Core granular-scope tests against sazare, without a browser.

A draft (not merged): it checks the wiring only. The kit's granular groups
each start with a SMART App Launch (optional) and then repeat the searches of
the US Core FHIR API group with the token the launch got. Here the launch is
left out and the tokens are made by this script, signed with the secret
sazare is configured with: one with resource-level scopes for the FHIR API
group, one per granular group with that group's scopes (read from the kit,
smart_scopes_constants.rb) and the patient. All three run in one Inferno
session (`inferno execute_script`), as the granular tests compare their
results with the FHIR API group's.

  prepare KIT_DIR SECRET AUDIENCE ISSUER OUT_DIR VERSION   -> OUT_DIR/granular.yaml
  report RESULTS_JSON                                       -> what each test said
"""
import base64
import hashlib
import hmac
import json
import re
import sys
import time

PATIENT = "patient-example"
SUITE = {"v800": "us_core_v800", "v700": "us_core_v700"}


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def token(secret, audience, issuer, scope, patient=None):
    now = int(time.time())
    claims = {"iss": issuer, "aud": audience, "sub": "inferno", "iat": now, "exp": now + 4 * 3600, "scope": scope}
    if patient:
        claims["patient"] = patient
    head = b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
    body = b64(json.dumps(claims).encode())
    sig = hmac.new(secret.encode(), f"{head}.{body}".encode(), hashlib.sha256).digest()
    return f"{head}.{body}.{b64(sig)}"


def granular_scopes(kit, version):
    """The kit's own lists: GROUP1 and GROUP2 for this version."""
    src = open(f"{kit}/lib/us_core_test_kit/custom_groups/smart_scopes_constants.rb").read()
    out = []
    for group in ("SMART_GRANULAR_SCOPES_GROUP1", "SMART_GRANULAR_SCOPES_GROUP2"):
        block = src[src.index(group):]
        block = block[block.index(f"'{version}'"):]
        block = block[: block.index("]")]
        scopes = re.findall(r"'(patient/[^']+)'", block)
        if len(scopes) != 4:
            sys.exit(f"{group} {version}: expected 4 scopes, found {scopes}")
        out.append(scopes)
    return out


def prepare(kit, secret, audience, issuer, out, version):
    g1, g2 = granular_scopes(kit, version)
    url = "http://localhost:18080"
    auth = lambda scope, patient=None: {"access_token": token(secret, audience, issuer, scope, patient)}
    # With the SMART App Launch 2.0 option the suite's groups are 1 (launch),
    # 2 (US Core FHIR API) and 3 (granular): 3.1.2 and 3.2.2 are the FHIR API
    # parts of Granular Scopes 1 and 2 (the kit's own reference-server script,
    # execution_scripts/reference_server/us_core_server_610_smart_2_with_commands.yaml).
    script = {
        "sessions": [{"suite": SUITE[version], "suite_options": {"smart_app_launch_version": "smart_app_launch_2"}}],
        "steps": [
            {"status": "created", "start_run": {"runnable": "2", "inputs": {
                "url": url, "patient_ids": PATIENT, "smart_auth_info": auth("user/*.rs")}},
             "timeout": 2400},
            {"status": "done", "last_completed": "2", "start_run": {"runnable": "3.1.2", "inputs": {
                "granular_scopes_1_auth_info": auth(" ".join(g1), PATIENT), "received_scopes": " ".join(g1)}},
             "timeout": 1200},
            {"status": "done", "last_completed": "3.1.2", "start_run": {"runnable": "3.2.2", "inputs": {
                "granular_scopes_2_auth_info": auth(" ".join(g2), PATIENT), "received_scopes": " ".join(g2)}},
             "timeout": 1200},
            {"status": "done", "last_completed": "3.2.2", "action": "END_SCRIPT"},
        ],
    }
    # YAML is a superset of JSON: the runner reads this as it is.
    with open(f"{out}/granular.yaml", "w") as f:
        json.dump(script, f, indent=1)
    print("granular 1:", " ".join(g1))
    print("granular 2:", " ".join(g2))


def report(path):
    results = json.load(open(path))
    rows = []
    for r in results:
        rid = r.get("test_id") or r.get("test_group_id") or ""
        if "granular" not in rid and r.get("test_group_id") is None:
            continue
        rows.append((rid, r.get("result"), (r.get("result_message") or "").replace("\n", " ")[:300]))
    tests = [x for x in rows if "granular" in x[0]]
    groups = [x for x in rows if "granular" not in x[0]]
    print("== groups (FHIR API group and its children)")
    counts = {}
    for _, res, _ in groups:
        counts[res] = counts.get(res, 0) + 1
    print("  ", counts)
    print("== granular tests")
    for rid, res, msg in tests:
        print(f"{res:6} {rid.split('-')[-1]}: {msg}")
    if not tests:
        sys.exit("no granular test ran: the wiring is broken")


if __name__ == "__main__":
    if sys.argv[1] == "prepare":
        prepare(*sys.argv[2:8])
    elif sys.argv[1] == "report":
        report(sys.argv[2])
    else:
        sys.exit(__doc__)
