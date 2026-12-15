#!/usr/bin/env python3
"""Inferno's US Core suite against a sazare that requires tokens, over TLS,
without a browser (design/smart-authorization.md, milestone 0).

  ci/inferno_tokens.py prepare KIT_DIR SECRET URL ISSUER OUT_DIR SUITE  -> OUT_DIR/tokens.yaml
  ci/inferno_tokens.py check RESULTS_JSON SUITE
  ci/inferno_tokens.py prepare-backend URL CLIENT_ID SCOPE OUT_DIR      -> OUT_DIR/backend.yaml
  ci/inferno_tokens.py check-backend RESULTS_JSON
  ci/inferno_tokens.py prepare-standalone URL CLIENT_ID SCOPE USER PATIENT OUT_DIR  -> OUT_DIR/standalone.yaml
  ci/inferno_tokens.py check-standalone RESULTS_JSON

The other Inferno job (inferno.yml) runs the US Core FHIR API group against a
server with auth off, over plain HTTP. This one runs, in one Inferno session
(`inferno execute_script`):

  1. the same FHIR API group with a token of resource-level scopes
     (`user/*.rs`), so the CapabilityStatement's security section and the TLS
     test are in it;
  2. the FHIR API parts of Granular Scopes 1 and 2, each with a token of that
     group's scopes (the kit's own lists, smart_scopes_constants.rb) and the
     patient. They compare what a search returns with what the FHIR API group
     got, which is why all three are one session.

The kit's granular groups each begin with a SMART App Launch to get their
token. sazare has no authorization endpoint yet, so the launch is left out and
`prepare` makes the tokens, signed with the secret sazare is configured with
(`auth.jwt`). The launches are added as the milestones reach them.

`check`: every test of the FHIR API group passes, none listed otherwise, and
there are as many as the pinned kit has (FHIR_API_TESTS). Each granular test
passes or is in NOT_YET, failing as listed there and for the reason listed
(its message); one listed that passes is a stale entry and fails.

A granular search test that gets no 200 from the server passes too, when the
search isn't for a value the scope names: the kit takes "nothing returned" as
"nothing out of scope returned" and has nothing more to compare
(granular_scope_search_test.rb). Until milestone G1's first part every such
search was refused (403), and those tests passed having checked nothing. A
test that passes so is listed in ON_NOTHING and held to it both ways: one
that gets a 200 is a stale entry, and a test not listed must get one. Both
lists are empty now. Green here still says only what the kit compares: that
a search answers with the resources the scope does cover (the design,
section 6.1) is asked for by sazare's own tests (granular_scopes_test.rs). Exit 0 when all is so; 2 when the only tests not as expected are errors
(the HL7 validator sometimes errs while it is still loading packages, and the
workflow runs the script once more); 1 otherwise.

`prepare-backend` and `check-backend` (milestone B): the SMART App Launch
kit's own STU2.2 suite, its Backend Services group, against the same server
(the US Core kit brings that kit along, at the version its Gemfile.lock has).
This one needs no token made here: Inferno is the client, registered in
sazare's configuration with the JWKS Inferno serves, and asks `/token` itself.
BACKEND lists what each test of the group must end as. The discovery tests
that ask for an authorization endpoint fail until the milestones that add one,
each for the reason listed; the six of the authorization part pass, and are
what A1 is compared with when the token endpoint moves into its crate. (The
kit's "invalid JWT" test sends another assertion type, as the test before it
does, and no invalid JWT: sazare's own test sends thirteen,
smart_requirements_test.rs.)

`prepare-standalone` and `check-standalone` (milestone A2): the same suite's
Standalone Launch group, Inferno as a public app registered in sazare's
configuration. Inferno makes the authorization request and waits for the
browser to come back; the script's step for that state runs
ci/inferno_launch.py, which is the user (the pages hold no script, so HTTP
requests are enough), and Inferno then exchanges the code. The group runs
whole (the kit has it so): discovery, the launch, and the OpenID Connect and
token refresh groups, whose tests are listed with what each ends as until the
milestones that make an id_token (A4) and a refresh token (A3).
"""
import base64
import collections
import hashlib
import hmac
import json
import re
import sys
import time

PATIENT = "patient-example"
SUITES = {"us_core_v800": "v800", "us_core_v700": "v700"}
# The tests of the FHIR API group, with the kit the workflow pins and the seed
# CI loads: another number is another kit or another group, and is looked at
# before this is changed (a kit is raised here and in ci/regenerate.sh together).
FHIR_API_TESTS = {"us_core_v800": 544}

# The granular tests sazare fails: none since milestone G1's first part (a
# scope with a query is evaluated for a read and a search). An entry here is
# a test by its name after the suite (the same in both granular groups) and
# what its message must be; one listed that passes is a stale entry.
NOT_YET = {}
# The granular tests that pass on nothing, none of the test's own requests
# being answered 200 (see the top): none since G1's first part either. A
# test not listed must get a 200.
ON_NOTHING = set()


# The SMART kit's Backend Services group (suite smart_stu2_2, group 3): each
# test by the end of its id, and how it must end: "pass", or the message it
# fails with.
BACKEND_SUITE = "smart_stu2_2"
BACKEND = {
    # Discovery.
    "well_known_endpoint": "pass",
    # With the authorization server on (milestone A2): the authorization
    # endpoint and PKCE's method are in the document.
    "well_known_capabilities_stu2": "pass",
    "smart_cors_well_known_endpoint": "pass",
    "smart_cors_metadata_request": "pass",
    # Authorization.
    "smart_backend_services_token_tls_version": "pass",
    "smart_backend_services_invalid_grant_type": "pass",
    "smart_backend_services_invalid_client_assertion": "pass",
    "smart_backend_services_invalid_jwt": "pass",
    "smart_backend_services_auth_request_success": "pass",
    "smart_backend_services_auth_response_body": "pass",
}
# The tests that make no request of their own: the TLS test connects by
# itself and says what it found in its messages, and two read what the test
# before them got (the well-known document, the token response), which is
# their input. Every other test that passes has asked the server something,
# or it passed on nothing.
BACKEND_NO_REQUEST = {"smart_backend_services_token_tls_version", "smart_backend_services_auth_response_body",
                      "well_known_capabilities_stu2"}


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


def prepare(kit, secret, url, issuer, out, suite):
    g1, g2 = granular_scopes(kit, SUITES[suite])
    auth = lambda scope, patient=None: {"access_token": token(secret, url, issuer, scope, patient)}
    # The suite's groups are numbered as defined, whatever the option: 1-3 the
    # SMART App Launch groups (1.0, 2.0, 2.2), 4 the US Core FHIR API, 5 the
    # granular scopes under SMART 2.0 (6 under 2.2). 5.1.2 and 5.2.2 are the
    # FHIR API parts of Granular Scopes 1 and 2 (5.x.1 is the launch). `check`
    # reads the tests by their ids, not these numbers: a renumbering runs
    # other groups, and their tests aren't the ones it asks for.
    script = {
        "sessions": [{"suite": suite, "suite_options": {"smart_app_launch_version": "smart_app_launch_2"}}],
        "steps": [
            {"status": "created", "start_run": {"runnable": "4", "inputs": {
                "url": url, "patient_ids": PATIENT, "smart_auth_info": auth("user/*.rs")}},
             "timeout": 2400},
            {"status": "done", "last_completed": "4", "start_run": {"runnable": "5.1.2", "inputs": {
                "granular_scopes_1_auth_info": auth(" ".join(g1), PATIENT), "received_scopes": " ".join(g1)}},
             "timeout": 1200},
            {"status": "done", "last_completed": "5.1.2", "start_run": {"runnable": "5.2.2", "inputs": {
                "granular_scopes_2_auth_info": auth(" ".join(g2), PATIENT), "received_scopes": " ".join(g2)}},
             "timeout": 1200},
            {"status": "done", "last_completed": "5.2.2", "action": "END_SCRIPT"},
        ],
    }
    # YAML is a superset of JSON: the runner reads this as it is.
    with open(f"{out}/tokens.yaml", "w") as f:
        json.dump(script, f, indent=1)
    print("granular 1:", " ".join(g1))
    print("granular 2:", " ".join(g2))


def prepare_backend(url, client_id, scope, out):
    # Group 3 of the suite is Backend Services (1 Standalone Launch, 2 EHR
    # Launch, 4 Token Introspection); `check-backend` reads the tests by their
    # ids, so another group run by a renumbering isn't taken for it.
    script = {
        "sessions": [{"suite": BACKEND_SUITE}],
        "steps": [
            {"status": "created", "start_run": {"runnable": "3", "inputs": {
                "url": url,
                "backend_services_smart_auth_info": {
                    "auth_type": "backend_services", "use_discovery": "true",
                    "client_id": client_id, "requested_scopes": scope, "encryption_algorithm": "RS384"}}},
             "timeout": 600},
            {"status": "done", "last_completed": "3", "action": "END_SCRIPT"},
        ],
    }
    with open(f"{out}/backend.yaml", "w") as f:
        json.dump(script, f, indent=1)


def check_backend(path):
    tests = [r for r in json.load(open(path)) if r.get("test_id")]
    wrong, errors_only, seen = [], True, collections.Counter()
    for t in tests:
        name = t["test_id"].rsplit("-", 1)[1]
        said = (t.get("result_message") or "").replace("\n", " ")
        seen[name] += 1
        expected = BACKEND.get(name)
        if not t["test_id"].startswith(f"{BACKEND_SUITE}-smart_backend_services-") or expected is None:
            wrong.append(f"{t['result']} {t['test_id']}: not a test of the Backend Services group listed in BACKEND")
            errors_only = False
        elif expected == "pass" and t["result"] != "pass":
            wrong.append(f"{t['result']} {name}: {said[:300]}")
            errors_only &= t["result"] == "error"
        elif expected != "pass" and t["result"] != "fail":
            wrong.append(f"{t['result']} {name} (listed as failing: a stale entry, or an error)")
            errors_only &= t["result"] == "error"
        elif expected != "pass" and not re.fullmatch(expected, said):
            wrong.append(f"fail {name}: {said[:300]} (not the reason listed)")
            errors_only = False
        elif expected == "pass":
            requests = t.get("requests") or []
            if isinstance(requests, str):
                requests = json.loads(requests)
            asked = len(requests) if name not in BACKEND_NO_REQUEST else len(t.get("messages") or t.get("inputs") or [])
            if not asked:
                wrong.append(f"pass {name}: it asked the server nothing")
                errors_only = False
    for name in BACKEND:
        if seen[name] != 1:
            wrong.append(f"{name}: {seen[name]} tests of this name in the results, not one")
            errors_only = False
    counts = collections.Counter(t["result"] for t in tests)
    listed = sum(1 for v in BACKEND.values() if v != "pass")
    print(f"SMART STU2.2 Backend Services group, Inferno as the client: {len(tests)} tests, {dict(counts)} "
          f"({listed} listed as failing until an authorization endpoint)")
    for w in wrong:
        print(w)
    if wrong:
        print(f"{len(wrong)} not as expected")
        sys.exit(2 if errors_only else 1)
    print("Each as expected.")


def prepare_standalone(url, client_id, scope, user, patient, out):
    # Group 1 of the suite is Standalone Launch, run as one group. While
    # Inferno waits for the browser (in the redirect test, 1.2.02, which is
    # what the runner then names as last completed), the command plays the
    # user.
    launch = (f'python3 "{sys.path[0]}/inferno_launch.py" "{{wait_outputs.authorization_url}}" '
              f'"{user}" "{patient}"')
    script = {
        "sessions": [{"suite": BACKEND_SUITE}],
        "steps": [
            {"status": "created", "start_run": {"runnable": "1", "inputs": {
                "url": url,
                "standalone_smart_auth_info": {
                    "auth_type": "public", "use_discovery": "true", "client_id": client_id,
                    "requested_scopes": scope, "pkce_support": "enabled", "pkce_code_challenge_method": "S256"}}},
             "timeout": 600},
            {"status": "waiting", "last_completed": "1.2.02", "command": launch, "timeout": 600},
            {"status": "done", "last_completed": "1", "action": "END_SCRIPT"},
        ],
    }
    with open(f"{out}/standalone.yaml", "w") as f:
        json.dump(script, f, indent=1)


# What each test of the Standalone Launch group must end as, by its id after
# the suite and the group: "pass", or ("skip", a pattern its message matches).
# The launch itself passes whole. The OpenID Connect tests are skipped for
# want of an id_token (milestone A4) and the refresh tests for want of a
# refresh token (A3): each by the input or the request it didn't get, so one
# that starts to run, or to fail, is seen here.
STANDALONE_GROUP = "smart_full_standalone_launch"
NO_REFRESH = r"Request `token_refresh` was not made in a previous test as expected\."
STANDALONE = {
    "smart_discovery_stu2_2-well_known_endpoint": "pass",
    "smart_discovery_stu2_2-well_known_capabilities_stu2": "pass",
    "smart_discovery_stu2_2-smart_cors_well_known_endpoint": "pass",
    "smart_discovery_stu2_2-smart_cors_metadata_request": "pass",
    "smart_standalone_launch_stu2_2-standalone_auth_tls": "pass",
    "smart_standalone_launch_stu2_2-smart_app_redirect_stu2": "pass",
    "smart_standalone_launch_stu2_2-smart_code_received": "pass",
    "smart_standalone_launch_stu2_2-standalone_token_tls": "pass",
    "smart_standalone_launch_stu2_2-smart_token_exchange_stu2_2": "pass",
    "smart_standalone_launch_stu2_2-smart_token_response_body_stu2_2": "pass",
    "smart_standalone_launch_stu2_2-smart_token_response_headers": "pass",
    "smart_standalone_launch_stu2_2-smart_cors_token_exchange": "pass",
    "smart_openid_connect_stu2_2-smart_openid_decode_id_token": ("skip", r"Input 'standalone_id_token' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_retrieve_configuration": ("skip", r"Input 'id_token_payload_json' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_required_configuration_fields": ("skip", r"Input 'openid_configuration_json' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_retrieve_jwks": ("skip", r"Input 'openid_jwks_uri' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_token_header": ("skip", r"Input 'id_token_header_json' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_token_payload": ("skip", r"Input 'standalone_id_token' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_openid_fhir_user_claim": ("skip", r"Input 'id_token_payload_json' is nil, skipping test\."),
    "smart_openid_connect_stu2_2-smart_cors_openid_fhir_user_claim": ("skip", r"Input 'id_token_fhir_user' is nil, skipping test\."),
    # The refresh test itself gives no message when it has no refresh token.
    "smart_standalone_refresh_without_scopes-smart_token_refresh_stu2": ("skip", r""),
    "smart_standalone_refresh_without_scopes-smart_token_refresh_body": ("skip", NO_REFRESH),
    "smart_standalone_refresh_without_scopes-smart_token_response_headers": ("skip", NO_REFRESH),
    "smart_standalone_refresh_with_scopes-smart_token_refresh_stu2": ("skip", r""),
    "smart_standalone_refresh_with_scopes-smart_token_refresh_body": ("skip", NO_REFRESH),
    "smart_standalone_refresh_with_scopes-smart_token_response_headers": ("skip", NO_REFRESH),
}
# The passing tests that make and receive no request of their own: the two
# TLS tests connect by themselves and say what they found in their messages,
# one reads the document the test before it fetched (its input), and the
# redirect test builds the address and waits (its message is the wait's).
# Every other test that passes has asked the server something, or was asked
# by the browser coming back, or it passed on nothing.
STANDALONE_NO_REQUEST = {
    "smart_discovery_stu2_2-well_known_capabilities_stu2",
    "smart_standalone_launch_stu2_2-standalone_auth_tls",
    "smart_standalone_launch_stu2_2-standalone_token_tls",
    "smart_standalone_launch_stu2_2-smart_app_redirect_stu2",
}


def check_standalone(path):
    tests = [r for r in json.load(open(path)) if r.get("test_id")]
    wrong, errors_only, seen = [], True, collections.Counter()
    prefix = f"{BACKEND_SUITE}-{STANDALONE_GROUP}-"
    for t in tests:
        name = t["test_id"][len(prefix):] if t["test_id"].startswith(prefix) else None
        said = (t.get("result_message") or "").replace("\n", " ").strip()
        expected = STANDALONE.get(name)
        seen[name] += 1
        if expected is None:
            wrong.append(f"{t['result']} {t['test_id']}: not a test of the Standalone Launch group listed in STANDALONE")
            errors_only = False
        elif expected == "pass":
            if t["result"] != "pass":
                wrong.append(f"{t['result']} {name}: {said[:300]}")
                errors_only &= t["result"] == "error"
                continue
            requests = t.get("requests") or []
            if isinstance(requests, str):
                requests = json.loads(requests)
            asked = len(requests) if name not in STANDALONE_NO_REQUEST else len(t.get("messages") or t.get("inputs") or [])
            if not asked:
                wrong.append(f"pass {name}: it asked the server nothing")
                errors_only = False
        elif t["result"] != expected[0]:
            wrong.append(f"{t['result']} {name} (listed as {expected[0]}: a stale entry, or an error): {said[:200]}")
            errors_only &= t["result"] == "error"
        elif not re.fullmatch(expected[1], said):
            wrong.append(f"{t['result']} {name}: {said[:300]} (not the reason listed)")
            errors_only = False
    for name in STANDALONE:
        if seen[name] != 1:
            wrong.append(f"{name}: {seen[name]} tests of this id in the results, not one")
            errors_only = False
    counts = collections.Counter(t["result"] for t in tests)
    skipped = sum(1 for v in STANDALONE.values() if v != "pass")
    print(f"SMART STU2.2 Standalone Launch group, Inferno as a public app: {len(tests)} tests, {dict(counts)} "
          f"({skipped} listed as skipped until an id_token and a refresh token)")
    for w in wrong:
        print(w)
    if wrong:
        print(f"{len(wrong)} not as expected")
        sys.exit(2 if errors_only else 1)
    print("Each as expected.")


def check(path, suite):
    if suite not in SUITES:
        sys.exit(f"{suite}: not one of {sorted(SUITES)}")
    tests = [r for r in json.load(open(path)) if r.get("test_id")]
    api = [t for t in tests if t["test_id"].startswith(f"{suite}-{suite}_fhir_api-")]
    granular = {n: [t for t in tests if f"granular_scope_{n}_group-" in t["test_id"]] for n in (1, 2)}
    other = len(tests) - len(api) - sum(len(g) for g in granular.values())
    wrong, errors_only = [], True

    def not_as_expected(text, result):
        nonlocal errors_only
        wrong.append(text)
        errors_only &= result == "error"

    def message(t):
        return (t.get("result_message") or "").replace("\n", " ")

    def answered(t):
        """How many of the test's own requests (not the earlier group's it
        loads to compare with) were answered 200."""
        requests = t.get("requests") or []
        if isinstance(requests, str):
            requests = json.loads(requests)
        return sum(1 for r in requests if r.get("result_id") == t["id"] and str(r.get("status")) == "200")

    if len(api) != FHIR_API_TESTS.get(suite):
        not_as_expected(f"{len(api)} tests of the FHIR API group in the results ({FHIR_API_TESTS.get(suite)} with the pinned kit)", None)
    if other:
        not_as_expected(f"{other} tests of neither the FHIR API group nor the granular groups", None)
    for t in api:
        if t["result"] != "pass":
            not_as_expected(f"{t['result']} {t['test_id'].split('-', 2)[2]}: {message(t)[:300]}", t["result"])
    for n, group in granular.items():
        if not group:
            not_as_expected(f"no test of Granular Scopes {n} in the results", None)
        seen = collections.Counter()
        for t in group:
            name = t["test_id"].rsplit("-", 1)[1].removeprefix(f"{suite}_")
            seen[name] += 1
            listed = NOT_YET.get(name)
            if listed is None and t["result"] != "pass":
                not_as_expected(f"{t['result']} granular {n} {name}: {message(t)[:300]} (not listed)", t["result"])
            elif listed is not None and t["result"] != "fail":
                not_as_expected(f"{t['result']} granular {n} {name} (listed in NOT_YET as failing: a stale entry, or an error)", t["result"])
            elif listed is not None and not re.fullmatch(listed, message(t)):
                not_as_expected(f"fail granular {n} {name}: {message(t)[:300]} (not the reason listed)", "fail")
            elif t["result"] == "pass" and name in ON_NOTHING and answered(t):
                not_as_expected(f"pass granular {n} {name}: {answered(t)} of its requests answered 200 (listed in ON_NOTHING: a stale entry)", "pass")
            elif t["result"] == "pass" and name not in ON_NOTHING and not answered(t):
                not_as_expected(f"pass granular {n} {name}: none of its requests answered 200, so it checked nothing (not listed in ON_NOTHING)", "pass")
        for name in sorted((set(NOT_YET) | ON_NOTHING) - set(seen)):
            if group:
                not_as_expected(f"granular {n} {name}: listed, not in the results", None)
        for name, times in sorted(seen.items()):
            if times > 1:
                not_as_expected(f"granular {n} {name}: {times} tests of this name", None)
    counts = collections.Counter(t["result"] for t in api)
    print(f"FHIR API group, with a token, over TLS: {len(api)} tests, {dict(counts)}")
    for n, group in granular.items():
        counts = collections.Counter(t["result"] for t in group)
        print(f"Granular Scopes {n}, FHIR API part: {len(group)} tests, {dict(counts)} "
              f"({len(NOT_YET)} listed as failing, {len(ON_NOTHING)} as passing on nothing)")
    for w in wrong:
        print(w)
    if wrong:
        print(f"{len(wrong)} not as expected")
        sys.exit(2 if errors_only else 1)
    print("Each as expected.")


if __name__ == "__main__":
    if len(sys.argv) == 8 and sys.argv[1] == "prepare":
        prepare(*sys.argv[2:8])
    elif len(sys.argv) == 4 and sys.argv[1] == "check":
        check(sys.argv[2], sys.argv[3])
    elif len(sys.argv) == 6 and sys.argv[1] == "prepare-backend":
        prepare_backend(*sys.argv[2:6])
    elif len(sys.argv) == 3 and sys.argv[1] == "check-backend":
        check_backend(sys.argv[2])
    elif len(sys.argv) == 8 and sys.argv[1] == "prepare-standalone":
        prepare_standalone(*sys.argv[2:8])
    elif len(sys.argv) == 3 and sys.argv[1] == "check-standalone":
        check_standalone(sys.argv[2])
    else:
        sys.exit(__doc__)
