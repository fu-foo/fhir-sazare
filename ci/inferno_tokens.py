#!/usr/bin/env python3
"""Inferno's US Core suite against a sazare that requires tokens, over TLS,
without a browser (design/smart-authorization.md, milestone 0).

  ci/inferno_tokens.py prepare KIT_DIR URL CLIENT_ID USER OUT_DIR SUITE    -> OUT_DIR/tokens.yaml
  ci/inferno_tokens.py check RESULTS_JSON SUITE OUT_DIR/tokens_asked.json
  ci/inferno_tokens.py prepare-backend URL CLIENT_ID SCOPE OUT_DIR      -> OUT_DIR/backend.yaml
  ci/inferno_tokens.py check-backend RESULTS_JSON
  ci/inferno_tokens.py prepare-standalone URL CLIENT_ID SCOPE USER PATIENT OUT_DIR  -> OUT_DIR/standalone.yaml
  ci/inferno_tokens.py check-standalone RESULTS_JSON
  ci/inferno_tokens.py prepare-ehr URL CLIENT_ID SCOPE USER PATIENT ENCOUNTER OUT_DIR [SUITE]  -> OUT_DIR/ehr[-SUITE].yaml
  ci/inferno_tokens.py check-ehr RESULTS_JSON [SUITE]
  ci/inferno_tokens.py prepare-2-2 URL APP EHR_APP SCOPE USER PATIENT ENCOUNTER OUT_DIR SUITE
                                              -> OUT_DIR/standalone-2-2.yaml, OUT_DIR/ehr-2-2.yaml
  ci/inferno_tokens.py check-2-2 standalone|ehr RESULTS_JSON SUITE
  ci/inferno_tokens.py prepare-introspect URL CLIENT_ID SCOPE USER PATIENT OUT_DIR  -> OUT_DIR/introspect.yaml
  ci/inferno_tokens.py check-introspect RESULTS_JSON

The other Inferno job (inferno.yml) runs the US Core FHIR API group against a
server with auth off, over plain HTTP. This one runs, in one Inferno session
(`inferno execute_script`), each token got as the suite itself gets it, by a
SMART App Launch (milestone A2; until then `prepare` made the tokens):

  1. the suite's Standalone Launch (SMART App Launch 2.0), Inferno a public
     app asking for the kit's resource-level scopes
     (SMART_V2_RESOURCE_LEVEL_SCOPES, `patient/Type.rs` for each type);
  2. the FHIR API group with that launch's token, so the CapabilityStatement's
     security section and the TLS test are in it, and every read and search
     is a patient's token's;
  3. Granular Scopes 1 and 2: each one's Standalone Launch for that group's
     scopes (the kit's own lists, smart_scopes_constants.rb), with the kit's
     test that they were granted, then its FHIR API part with the launch's
     token. They compare what a search returns with what the FHIR API group
     got, which is why all are one session.

While Inferno waits for the browser, the script's step for that state runs
ci/inferno_launch.py, the user (USER, who picks the patient). What is asked is what
the kit asks for by default, `openid`, `fhirUser` and `offline_access` with
the rest: each launch's OpenID Connect tests (A4) and token refresh tests
(A3) run, and the FHIR API group that follows uses the tokens the refresh
gave. One OpenID Connect test fails in the two granular launches and is
listed with its reason (FHIR_USER_READ): it reads the resource the
`fhirUser` claim names, which a token for Condition and Observation alone
doesn't reach. US Core's test of the well-known document passes (an
`introspection_endpoint` since A6). The suite's EHR Launch is run in a
session of its own (`prepare-ehr`). `received_scopes`, which the kit has typed into each FHIR
API part by hand, is given as what was asked, and `check` holds the launch's
answer to it.

`check`: every test of the FHIR API group passes, none listed otherwise, and
there are as many as the pinned kit has (FHIR_API_TESTS). Each test of the
three launches ends as LAUNCH says. Each granular test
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
whole (the kit has it so): discovery, the launch, the OpenID Connect group (A4: with `openid` and
`fhirUser` asked for and granted), and the two token refresh groups (A3:
with `offline_access`).
"""
import collections
import json
import re
import sys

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


# For the conformance page of sazare.dev (ci/conformance_page.py): with
# SAZARE_SMART_SUMMARY naming a file, each check that ends "Each as expected"
# adds what it found there: the group, how many tests ended how, and the ones
# listed as not passing with why. Written only by a check that passed, so
# the page never shows a run that wasn't as expected.
def note_for_the_page(kit, group, counts, not_passing=()):
    import os
    path = os.environ.get("SAZARE_SMART_SUMMARY")
    if not path:
        return
    groups = json.load(open(path)) if os.path.exists(path) else []
    groups = [g for g in groups if (g["kit"], g["group"]) != (kit, group)]
    groups.append({"kit": kit, "group": group, "tests": dict(counts),
                   "not_passing": [{"test": t, "result": r, "why": w} for t, r, w in not_passing]})
    with open(path, "w") as f:
        json.dump(groups, f, indent=1)


SMART_KIT = "SMART App Launch kit, STU 2.2 suite"


def us_core_kit(suite):
    return f"US Core kit, {suite} with its SMART App Launch 2.0 option"
# Why a test listed as not passing doesn't, in words for the page.
WHY = {
    "smart_openid_connect-smart_openid_fhir_user_claim":
        "It reads the resource the fhirUser claim names with the launch's token, whose scopes are for Condition and "
        "Observation alone: a 403. In sazare fhirUser says who the user is; reading that resource takes a scope for its type.",
}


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


# What sazare doesn't grant yet, left out of what a launch asks for.
NOT_ASKED = set()


def resource_scopes(kit):
    """The kit's resource-level scopes for SMART 2.0, without NOT_ASKED."""
    src = open(f"{kit}/lib/us_core_test_kit/custom_groups/smart_scopes_constants.rb").read()
    found = re.search(r"SMART_V2_RESOURCE_LEVEL_SCOPES = '([^']+)'", src)
    if not found:
        sys.exit("SMART_V2_RESOURCE_LEVEL_SCOPES: not found in the kit")
    scopes = [s for s in found.group(1).split() if s not in NOT_ASKED]
    if "launch/patient" not in scopes or sum(s.startswith("patient/") for s in scopes) < 20:
        sys.exit(f"SMART_V2_RESOURCE_LEVEL_SCOPES: not what was expected: {scopes}")
    return scopes


def asked(scopes):
    """A granular launch's scopes: the kit's defaults (DEFAULT_SCOPES) and
    the group's four."""
    return " ".join(["launch/patient", "openid", "fhirUser", "offline_access", *scopes])


def prepare(kit, url, client_id, user, out, suite):
    g1, g2 = granular_scopes(kit, SUITES[suite])
    resource = resource_scopes(kit)
    app = lambda scope: {"auth_type": "public", "use_discovery": "true", "client_id": client_id,
                         "requested_scopes": scope, "pkce_support": "enabled", "pkce_code_challenge_method": "S256"}
    launch = (f'python3 "{sys.path[0]}/inferno_launch.py" "{{wait_outputs.authorization_url}}" '
              f'"{user}" "{PATIENT}"')
    # The suite's groups are numbered as defined, whatever the option: 1-3 the
    # SMART App Launch groups (1.0, 2.0, 2.2), 4 the US Core FHIR API, 5 the
    # granular scopes under SMART 2.0 (6 under 2.2). In 2, the launches are
    # numbered the same way: 2.3 is the Standalone Launch of SMART 2.0 (after
    # 1.0's two), run as one group: discovery, the launch (2.3.2, whose second
    # test builds the address and waits for the browser), OpenID Connect,
    # token refresh. 5.1 and 5.2 are Granular Scopes 1 and 2: 5.x.1.1 the
    # Standalone Launch (5.x.1.3 would be the EHR launch), 5.x.2 the FHIR API
    # part. `check` reads the tests by their ids, not these numbers: a
    # renumbering runs other groups, and their tests aren't the ones it asks
    # for.
    steps = [
        {"status": "created", "start_run": {"runnable": "2.3", "inputs": {
            "url": url, "smart_auth_info": app(" ".join(resource))}}, "timeout": 600},
        {"status": "waiting", "last_completed": "2.3.2.02", "command": launch, "timeout": 600},
        {"status": "done", "last_completed": "2.3", "start_run": {"runnable": "4", "inputs": {
            "url": url, "patient_ids": PATIENT}}, "timeout": 2400},
    ]
    before = "4"
    for n, scopes in ((1, g1), (2, g2)):
        steps += [
            {"status": "done", "last_completed": before, "start_run": {"runnable": f"5.{n}.1.1", "inputs": {
                f"granular_scopes_{n}_auth_info": app(asked(scopes))}}, "timeout": 600},
            {"status": "waiting", "last_completed": f"5.{n}.1.1.2.02", "command": launch, "timeout": 600},
            {"status": "done", "last_completed": f"5.{n}.1.1", "start_run": {"runnable": f"5.{n}.2", "inputs": {
                "received_scopes": asked(scopes)}}, "timeout": 1200},
        ]
        before = f"5.{n}.2"
    steps.append({"status": "done", "last_completed": before, "action": "END_SCRIPT"})
    script = {
        "sessions": [{"suite": suite, "suite_options": {"smart_app_launch_version": "smart_app_launch_2"}}],
        "steps": steps,
    }
    # YAML is a superset of JSON: the runner reads this as it is.
    with open(f"{out}/tokens.yaml", "w") as f:
        json.dump(script, f, indent=1)
    # What `check` holds each launch's answer to.
    with open(f"{out}/tokens_asked.json", "w") as f:
        json.dump({"resource": " ".join(resource), "granular_1": asked(g1), "granular_2": asked(g2)}, f)
    print("resource-level:", " ".join(resource))
    print("granular 1:", asked(g1))
    print("granular 2:", asked(g2))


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
    note_for_the_page(SMART_KIT, "Backend Services", counts)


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
# Every one passes since milestone A4; a skip or a failure to come is listed
# here with its reason, so one that changes is seen.
STANDALONE_GROUP = "smart_full_standalone_launch"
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
    "smart_openid_connect_stu2_2-smart_openid_decode_id_token": "pass",
    "smart_openid_connect_stu2_2-smart_openid_retrieve_configuration": "pass",
    "smart_openid_connect_stu2_2-smart_openid_required_configuration_fields": "pass",
    "smart_openid_connect_stu2_2-smart_openid_retrieve_jwks": "pass",
    "smart_openid_connect_stu2_2-smart_openid_token_header": "pass",
    "smart_openid_connect_stu2_2-smart_openid_token_payload": "pass",
    "smart_openid_connect_stu2_2-smart_openid_fhir_user_claim": "pass",
    "smart_openid_connect_stu2_2-smart_cors_openid_fhir_user_claim": "pass",
    # The refresh, since milestone A3: without a `scope`, then with the
    # scopes received; each uses the refresh token the one before it got.
    "smart_standalone_refresh_without_scopes-smart_token_refresh_stu2": "pass",
    "smart_standalone_refresh_without_scopes-smart_token_refresh_body": "pass",
    "smart_standalone_refresh_without_scopes-smart_token_response_headers": "pass",
    "smart_standalone_refresh_with_scopes-smart_token_refresh_stu2": "pass",
    "smart_standalone_refresh_with_scopes-smart_token_refresh_body": "pass",
    "smart_standalone_refresh_with_scopes-smart_token_response_headers": "pass",
}
# The passing tests that make and receive no request of their own: the two
# TLS tests connect by themselves and say what they found in their messages,
# one reads the document the test before it fetched (its input), and the
# redirect test builds the address and waits (its message is the wait's).
# Every other test that passes has asked the server something, or was asked
# by the browser coming back, or it passed on nothing.
STANDALONE_NO_REQUEST = {
    # These four read the id_token, the configuration or the keys the tests
    # before them got (their inputs).
    "smart_openid_connect_stu2_2-smart_openid_decode_id_token",
    "smart_openid_connect_stu2_2-smart_openid_required_configuration_fields",
    "smart_openid_connect_stu2_2-smart_openid_token_header",
    "smart_openid_connect_stu2_2-smart_openid_token_payload",
    "smart_discovery_stu2_2-well_known_capabilities_stu2",
    "smart_standalone_launch_stu2_2-standalone_auth_tls",
    "smart_standalone_launch_stu2_2-standalone_token_tls",
    "smart_standalone_launch_stu2_2-smart_app_redirect_stu2",
}


def check_listed(path, prefix, expected_of, no_request, title, kit=SMART_KIT, group=None):
    """Each test of the results whose id begins with `prefix` ends as
    `expected_of` says, by the rest of its id; and each one listed is there
    once."""
    tests = [r for r in json.load(open(path)) if r.get("test_id")]
    wrong, errors_only, seen = [], True, collections.Counter()
    for t in tests:
        name = t["test_id"][len(prefix):] if t["test_id"].startswith(prefix) else None
        said = (t.get("result_message") or "").replace("\n", " ").strip()
        expected = expected_of.get(name)
        seen[name] += 1
        if expected is None:
            wrong.append(f"{t['result']} {t['test_id']}: not a test listed for {title}: {said[:200]}")
            errors_only = False
        elif expected == "pass":
            if t["result"] != "pass":
                wrong.append(f"{t['result']} {name}: {said[:300]}")
                errors_only &= t["result"] == "error"
                continue
            requests = t.get("requests") or []
            if isinstance(requests, str):
                requests = json.loads(requests)
            asked = len(requests) if name not in no_request else len(t.get("messages") or t.get("inputs") or [])
            if not asked:
                wrong.append(f"pass {name}: it asked the server nothing")
                errors_only = False
        elif t["result"] != expected[0]:
            wrong.append(f"{t['result']} {name} (listed as {expected[0]}: a stale entry, or an error): {said[:200]}")
            errors_only &= t["result"] == "error"
        elif not re.fullmatch(expected[1], said):
            wrong.append(f"{t['result']} {name}: {said[:300]} (not the reason listed)")
            errors_only = False
    for name in expected_of:
        if seen[name] != 1:
            wrong.append(f"{name}: {seen[name]} tests of this id in the results, not one")
            errors_only = False
    counts = collections.Counter(t["result"] for t in tests)
    not_passing = sum(1 for v in expected_of.values() if v != "pass")
    print(f"{title}: {len(tests)} tests, {dict(counts)} ({not_passing} listed as not passing)")
    for w in wrong:
        print(w)
    if wrong:
        print(f"{len(wrong)} not as expected")
        sys.exit(2 if errors_only else 1)
    print("Each as expected.")
    note_for_the_page(kit, group or title, counts, [(name, v[0], WHY.get(name, "")) for name, v in expected_of.items() if v != "pass"])


def check_standalone(path):
    check_listed(path, f"{BACKEND_SUITE}-{STANDALONE_GROUP}-", STANDALONE, STANDALONE_NO_REQUEST,
                 "SMART STU2.2 Standalone Launch group, Inferno as a public app", group="Standalone Launch")


# The EHR launch (milestone A5). Inferno waits twice: for the launch (the
# script works sazare's launch page as the user and is sent to Inferno's
# launch address with `iss` and `launch`), then for the browser to come
# back from the authorization request that names the launch (the same
# script as for a standalone launch, as the same user).
#
# Of the SMART kit's suite: group 2, run as one group. Of a US Core suite:
# the EHR Launch of its SMART App Launch 2.0 group (2.4: after 1.0's two
# and 2.0's standalone), in a session of its own, so the token it ends with
# takes no other group's place.
EHR_OF = {
    None: {"runnable": "2", "input": "ehr_smart_auth_info", "launch": "2.2.01", "redirect": "2.2.04", "end": "2",
           "launch_uri": "http://localhost:4567/custom/smart_stu2_2/launch", "file": "ehr"},
    "us_core": {"runnable": "2.4", "input": "smart_auth_info", "launch": "2.4.2.01", "redirect": "2.4.2.04", "end": "2.4",
                "launch_uri": "http://localhost:4567/custom/smart/launch", "file": "ehr-us-core"},
}


def prepare_ehr(url, client_id, scope, user, patient, encounter, out, suite=None):
    of = EHR_OF["us_core" if suite else None]
    here = sys.path[0]
    from_the_ehr = (f'python3 "{here}/inferno_launch.py" --ehr "{url}" "{of["launch_uri"]}" "{client_id}" '
                    f'"{user}" "{patient}" "{encounter}"')
    back = f'python3 "{here}/inferno_launch.py" "{{wait_outputs.authorization_url}}" "{user}" "{patient}"'
    session = {"suite": suite, "suite_options": {"smart_app_launch_version": "smart_app_launch_2"}} if suite else {"suite": BACKEND_SUITE}
    script = {
        "sessions": [session],
        "steps": [
            {"status": "created", "start_run": {"runnable": of["runnable"], "inputs": {
                "url": url,
                of["input"]: {
                    "auth_type": "public", "use_discovery": "true", "client_id": client_id,
                    "requested_scopes": scope, "pkce_support": "enabled", "pkce_code_challenge_method": "S256"}}},
             "timeout": 600},
            {"status": "waiting", "last_completed": of["launch"], "command": from_the_ehr, "timeout": 600},
            {"status": "waiting", "last_completed": of["redirect"], "command": back, "timeout": 600},
            {"status": "done", "last_completed": of["end"], "action": "END_SCRIPT"},
        ],
    }
    with open(f"{out}/{of['file']}.yaml", "w") as f:
        json.dump(script, f, indent=1)


# A US Core suite under its SMART App Launch 2.2 option: the launches. The
# option puts the SMART kit's STU 2.2 groups where the 2.0 option has the
# STU 2 ones (the same groups the SMART kit's own suite runs above: CORS
# tests in discovery, at the token endpoint and on the fhirUser claim's
# resource, and the 2.2 reading of the token response); what it asks for,
# the scopes and the FHIR API groups are the 2.0 option's, and are not run
# again. Group 3 of the suite is SMART App Launch 2.2; in it, after 1.0's
# two launches and 2.0's two, 3.5 is the Standalone Launch and 3.6 the EHR
# Launch, each run as one group in a session of its own.
def prepare_2_2(url, app, ehr_app, scope, user, patient, encounter, out, suite):
    here = sys.path[0]
    back = f'python3 "{here}/inferno_launch.py" "{{wait_outputs.authorization_url}}" "{user}" "{patient}"'
    from_the_ehr = (f'python3 "{here}/inferno_launch.py" --ehr "{url}" "{EHR_OF["us_core"]["launch_uri"]}" "{ehr_app}" '
                    f'"{user}" "{patient}" "{encounter}"')
    session = {"suite": suite, "suite_options": {"smart_app_launch_version": "smart_app_launch_2_2"}}
    # `launch` is asked for where there is a launch to name.
    standalone_scope = " ".join(s for s in scope.split() if s != "launch")
    info = lambda client, scope: {"auth_type": "public", "use_discovery": "true", "client_id": client,
                                  "requested_scopes": scope, "pkce_support": "enabled", "pkce_code_challenge_method": "S256"}
    scripts = {
        "standalone-2-2": [
            {"status": "created", "start_run": {"runnable": "3.5", "inputs": {"url": url, "smart_auth_info": info(app, standalone_scope)}}, "timeout": 600},
            {"status": "waiting", "last_completed": "3.5.2.02", "command": back, "timeout": 600},
            {"status": "done", "last_completed": "3.5", "action": "END_SCRIPT"},
        ],
        "ehr-2-2": [
            {"status": "created", "start_run": {"runnable": "3.6", "inputs": {"url": url, "smart_auth_info": info(ehr_app, scope)}}, "timeout": 600},
            {"status": "waiting", "last_completed": "3.6.2.01", "command": from_the_ehr, "timeout": 600},
            {"status": "waiting", "last_completed": "3.6.2.04", "command": back, "timeout": 600},
            {"status": "done", "last_completed": "3.6", "action": "END_SCRIPT"},
        ],
    }
    for name, steps in scripts.items():
        with open(f"{out}/{name}.yaml", "w") as f:
            json.dump({"sessions": [session], "steps": steps}, f, indent=1)


def check_2_2(kind, path, suite):
    """Each test of a US Core suite's 2.2 launch: the SMART kit's STU 2.2
    groups as its own suite has them (STANDALONE, EHR), with discovery
    under the suite's id and US Core's test of the well-known document."""
    of_the_kit, no_request_of_the_kit, group = {"standalone": (STANDALONE, STANDALONE_NO_REQUEST, "us_core_smart_standalone_launch_stu2_2"),
                                                "ehr": (EHR, EHR_NO_REQUEST, "us_core_smart_ehr_launch_stu2_2")}[kind]
    discovery_of_the_suite = f"{suite}_smart_discovery_stu2_2-"
    rename = lambda name: (discovery_of_the_suite + name.split("-", 1)[1] if name.startswith("smart_discovery_stu2_2-")
                           else "smart_token_refresh_stu2-" + name.split("-", 1)[1] if "_refresh_without_scopes-" in name
                           else name)
    # The US Core launch has one refresh group (the kit's own suite has two).
    expected = {rename(name): ends for name, ends in of_the_kit.items() if "_refresh_with_scopes-" not in name}
    expected[f"{discovery_of_the_suite}{US_CORE_WELL_KNOWN}"] = "pass"
    no_request = {rename(name) for name in no_request_of_the_kit} | {f"{discovery_of_the_suite}{US_CORE_WELL_KNOWN}"}
    check_listed(path, f"{suite}-{suite}_smart_app_launch_stu2_2-{group}-", expected, no_request,
                 f"{suite}: {'Standalone' if kind == 'standalone' else 'EHR'} Launch (SMART App Launch 2.2)",
                 kit=f"US Core kit, {suite} with its SMART App Launch 2.2 option",
                 group="Standalone Launch" if kind == "standalone" else "EHR Launch")


# Token introspection (milestone A6): the SMART kit's group 4. It gets a
# token by a standalone launch of its own (4.1), asks the introspection
# endpoint the well-known document names about it and about a string that is
# no token (4.2), and holds the two answers to the token response (4.3). The
# caller's credentials are the tester's to give, as a header: here an
# operator's API key of the job's own, read from the environment
# (SAZARE_INTROSPECT_KEY), never written into the script's file by name.
def prepare_introspect(url, client_id, scope, user, patient, out):
    import os
    key = os.environ.get("SAZARE_INTROSPECT_KEY")
    if not key:
        sys.exit("SAZARE_INTROSPECT_KEY is not set")
    back = f'python3 "{sys.path[0]}/inferno_launch.py" "{{wait_outputs.authorization_url}}" "{user}" "{patient}"'
    script = {
        "sessions": [{"suite": BACKEND_SUITE}],
        "steps": [
            {"status": "created", "start_run": {"runnable": "4", "inputs": {
                "url": url,
                "custom_authorization_header": f"Authorization: Bearer {key}",
                "standalone_smart_auth_info": {
                    "auth_type": "public", "use_discovery": "true", "client_id": client_id,
                    "requested_scopes": scope, "pkce_support": "enabled", "pkce_code_challenge_method": "S256"}}},
             "timeout": 600},
            {"status": "waiting", "last_completed": "4.1.2.02", "command": back, "timeout": 600},
            {"status": "done", "last_completed": "4", "action": "END_SCRIPT"},
        ],
    }
    with open(f"{out}/introspect.yaml", "w") as f:
        json.dump(script, f, indent=1)


INTROSPECT_GROUP = "smart_token_introspection_stu2_2"
INTROSPECT = {
    **{f"smart_token_introspection_access_token_group_stu2_2-{name}": "pass" for name in (
        "smart_discovery_stu2_2-well_known_endpoint", "smart_discovery_stu2_2-well_known_capabilities_stu2",
        "smart_discovery_stu2_2-smart_cors_well_known_endpoint", "smart_discovery_stu2_2-smart_cors_metadata_request",
        "smart_standalone_launch_stu2_2-standalone_auth_tls", "smart_standalone_launch_stu2_2-smart_app_redirect_stu2",
        "smart_standalone_launch_stu2_2-smart_code_received", "smart_standalone_launch_stu2_2-standalone_token_tls",
        "smart_standalone_launch_stu2_2-smart_token_exchange_stu2_2", "smart_standalone_launch_stu2_2-smart_token_response_body_stu2_2",
        "smart_standalone_launch_stu2_2-smart_token_response_headers", "smart_standalone_launch_stu2_2-smart_cors_token_exchange")},
    "smart_token_introspection_request_group-Test01": "pass",
    "smart_token_introspection_request_group-Test02": "pass",
    "smart_token_introspection_response_group-Test01": "pass",
    "smart_token_introspection_response_group-Test02": "pass",
}
INTROSPECT_NO_REQUEST = {
    "smart_token_introspection_access_token_group_stu2_2-smart_discovery_stu2_2-well_known_capabilities_stu2",
    "smart_token_introspection_access_token_group_stu2_2-smart_standalone_launch_stu2_2-standalone_auth_tls",
    "smart_token_introspection_access_token_group_stu2_2-smart_standalone_launch_stu2_2-standalone_token_tls",
    "smart_token_introspection_access_token_group_stu2_2-smart_standalone_launch_stu2_2-smart_app_redirect_stu2",
    # The two that hold an answer the group before them got (their inputs).
    "smart_token_introspection_response_group-Test01",
    "smart_token_introspection_response_group-Test02",
}


def check_introspect(path):
    check_listed(path, f"{BACKEND_SUITE}-{INTROSPECT_GROUP}-", INTROSPECT, INTROSPECT_NO_REQUEST,
                 "SMART STU2.2 Token Introspection group, the caller an operator's key", group="Token Introspection")


EHR_GROUP = "smart_full_ehr_launch"
EHR = {
    "smart_discovery_stu2_2-well_known_endpoint": "pass",
    "smart_discovery_stu2_2-well_known_capabilities_stu2": "pass",
    "smart_discovery_stu2_2-smart_cors_well_known_endpoint": "pass",
    "smart_discovery_stu2_2-smart_cors_metadata_request": "pass",
    "smart_ehr_launch_stu2_2-smart_app_launch": "pass",
    "smart_ehr_launch_stu2_2-smart_launch_received": "pass",
    "smart_ehr_launch_stu2_2-ehr_auth_tls": "pass",
    "smart_ehr_launch_stu2_2-smart_app_redirect_stu2": "pass",
    "smart_ehr_launch_stu2_2-smart_code_received": "pass",
    "smart_ehr_launch_stu2_2-ehr_token_tls": "pass",
    "smart_ehr_launch_stu2_2-smart_token_exchange_stu2_2": "pass",
    "smart_ehr_launch_stu2_2-smart_token_response_body_stu2_2": "pass",
    "smart_ehr_launch_stu2_2-smart_token_response_headers": "pass",
    "smart_ehr_launch_stu2_2-smart_cors_token_exchange": "pass",
    **{f"smart_openid_connect_stu2_2-{name}": "pass" for name in (
        "smart_openid_decode_id_token", "smart_openid_retrieve_configuration", "smart_openid_required_configuration_fields",
        "smart_openid_retrieve_jwks", "smart_openid_token_header", "smart_openid_token_payload", "smart_openid_fhir_user_claim",
        "smart_cors_openid_fhir_user_claim")},
    **{f"smart_ehr_refresh_{scopes}-{name}": "pass" for scopes in ("without_scopes", "with_scopes") for name in (
        "smart_token_refresh_stu2", "smart_token_refresh_body", "smart_token_response_headers")},
}
# As STANDALONE_NO_REQUEST: the tests that read what another got, connect by
# themselves, or wait.
EHR_NO_REQUEST = {
    "smart_discovery_stu2_2-well_known_capabilities_stu2",
    "smart_ehr_launch_stu2_2-smart_app_launch",
    "smart_ehr_launch_stu2_2-ehr_auth_tls",
    "smart_ehr_launch_stu2_2-ehr_token_tls",
    "smart_ehr_launch_stu2_2-smart_app_redirect_stu2",
    "smart_openid_connect_stu2_2-smart_openid_decode_id_token",
    "smart_openid_connect_stu2_2-smart_openid_required_configuration_fields",
    "smart_openid_connect_stu2_2-smart_openid_token_header",
    "smart_openid_connect_stu2_2-smart_openid_token_payload",
}


def ehr_of_us_core(suite):
    """The same for a US Core suite's EHR Launch: the STU2 groups, with the
    suite's own test of the well-known document."""
    expected = {
        **discovery("resource", suite),
        "smart_ehr_launch_stu2-smart_app_launch": "pass",
        "smart_ehr_launch_stu2-smart_launch_received": "pass",
        "smart_ehr_launch_stu2-ehr_auth_tls": "pass",
        "smart_ehr_launch_stu2-smart_app_redirect_stu2": "pass",
        "smart_ehr_launch_stu2-smart_code_received": "pass",
        "smart_ehr_launch_stu2-ehr_token_tls": "pass",
        "smart_ehr_launch_stu2-smart_token_exchange": "pass",
        "smart_ehr_launch_stu2-smart_token_response_body": "pass",
        "smart_ehr_launch_stu2-smart_token_response_headers": "pass",
        **{name: "pass" for name in LAUNCH if name.startswith(("smart_openid_connect-", "smart_token_refresh-"))},
    }
    no_request = {name.replace("smart_ehr_launch_stu2_2-", "smart_ehr_launch_stu2-") for name in EHR_NO_REQUEST if "ehr_launch" in name}
    no_request |= {name for name in LAUNCH_NO_REQUEST if name.startswith("smart_openid_connect-")}
    no_request.add(f"{suite}_smart_discovery_stu2-well_known_capabilities_stu2")
    no_request.add(f"{suite}_smart_discovery_stu2-{US_CORE_WELL_KNOWN}")
    return expected, no_request


def check_ehr(path, suite=None):
    if suite is None:
        return check_listed(path, f"{BACKEND_SUITE}-{EHR_GROUP}-", EHR, EHR_NO_REQUEST, "SMART STU2.2 EHR Launch group, Inferno as a public app",
                            group="EHR Launch")
    expected, no_request = ehr_of_us_core(suite)
    check_listed(path, f"{suite}-{suite}_smart_app_launch_stu2-us_core_smart_ehr_launch_stu2-", expected, no_request,
                 f"{suite}: EHR Launch (SMART App Launch 2.0)", kit=us_core_kit(suite), group="EHR Launch")


# What each test of a US Core Standalone Launch (SMART 2.0) must end as, by
# its id after the launch's group: as STANDALONE above, for the STU2 groups.
LAUNCH = {
    "smart_standalone_launch_stu2-standalone_auth_tls": "pass",
    "smart_standalone_launch_stu2-smart_app_redirect_stu2": "pass",
    "smart_standalone_launch_stu2-smart_code_received": "pass",
    "smart_standalone_launch_stu2-standalone_token_tls": "pass",
    "smart_standalone_launch_stu2-smart_token_exchange": "pass",
    "smart_standalone_launch_stu2-smart_token_response_body": "pass",
    "smart_standalone_launch_stu2-smart_token_response_headers": "pass",
    "smart_openid_connect-smart_openid_decode_id_token": "pass",
    "smart_openid_connect-smart_openid_retrieve_configuration": "pass",
    "smart_openid_connect-smart_openid_required_configuration_fields": "pass",
    "smart_openid_connect-smart_openid_retrieve_jwks": "pass",
    "smart_openid_connect-smart_openid_token_header": "pass",
    "smart_openid_connect-smart_openid_token_payload": "pass",
    "smart_openid_connect-smart_openid_fhir_user_claim": "pass",
    "smart_token_refresh-smart_token_refresh": "pass",
    "smart_token_refresh-smart_token_refresh_body": "pass",
    "smart_token_refresh-smart_token_response_headers": "pass",
}
# Discovery. A granular launch has the SMART kit's two tests; the suite's own
# launch has them under the suite's id, with US Core's test of the document:
# `scopes_supported` with a FHIR resource scope in it, and an
# `introspection_endpoint` (since milestone A6). It reads the document the
# test before it fetched.
US_CORE_WELL_KNOWN = "us_core_smart_well_known_capabilities"


def discovery(key, suite):
    if key != "resource":
        return {"smart_discovery_stu2-well_known_endpoint": "pass", "smart_discovery_stu2-well_known_capabilities_stu2": "pass"}
    return {f"{suite}_smart_discovery_stu2-well_known_endpoint": "pass",
            f"{suite}_smart_discovery_stu2-well_known_capabilities_stu2": "pass",
            f"{suite}_smart_discovery_stu2-{US_CORE_WELL_KNOWN}": "pass"}


# The test of the `fhirUser` claim reads the resource the claim names, with
# the launch's access token. A granular launch's token has scopes for
# Condition and Observation alone, and in sazare `fhirUser` names the user's
# resource without opening it (the README, Authorization; the design, A4):
# the read is a 403 there. With the resource-level launch's token (a scope
# for Practitioner among them) it passes.
FHIR_USER_READ = "smart_openid_connect-smart_openid_fhir_user_claim"
NO_SCOPE_FOR_THE_USER = r"Unexpected response status: expected 200, but received 403.*"

# The kit's own test in a granular launch: the scopes were granted.
GRANTED = "smart_standalone_launch_stu2-us_core_granted_granular_scopes"
LAUNCH_NO_REQUEST = {
    "smart_openid_connect-smart_openid_decode_id_token",
    "smart_openid_connect-smart_openid_required_configuration_fields",
    "smart_openid_connect-smart_openid_token_header",
    "smart_openid_connect-smart_openid_token_payload",
    "smart_standalone_launch_stu2-standalone_auth_tls",
    "smart_standalone_launch_stu2-standalone_token_tls",
    "smart_standalone_launch_stu2-smart_app_redirect_stu2",
    GRANTED,
}
STANDALONE_STU2 = "-us_core_smart_standalone_launch_stu2-"


def check(path, suite, asked_path):
    if suite not in SUITES:
        sys.exit(f"{suite}: not one of {sorted(SUITES)}")
    asked_for = json.load(open(asked_path))
    tests = [r for r in json.load(open(path)) if r.get("test_id")]
    api = [t for t in tests if t["test_id"].startswith(f"{suite}-{suite}_fhir_api-")]
    granular = {n: [t for t in tests if f"granular_scope_{n}_group-" in t["test_id"]] for n in (1, 2)}
    # The three launches: the suite's own (its SMART App Launch group), and
    # each granular group's, told apart by the test's run (one run a launch)
    # and the order they were run in.
    launch_tests = [t for t in tests if STANDALONE_STU2 in t["test_id"]]
    runs = collections.defaultdict(list)
    for t in launch_tests:
        runs[t["test_run_id"]].append(t)
    launches, granular_launches = {}, 0
    for run in sorted(runs.values(), key=lambda run: min(t["created_at"] for t in run)):
        first = run[0]["test_id"]
        if first.startswith(f"{suite}-{suite}_smart_app_launch_stu2-"):
            key = "resource"
        elif f"{suite}_smart_granular_scopes" in first:
            # Granular Scopes 1's launch is run before 2's.
            granular_launches += 1
            key = f"granular_{granular_launches}"
        else:
            key = first
        launches.setdefault(key, []).extend(run)
    other = len(tests) - len(api) - sum(len(g) for g in granular.values()) - len(launch_tests)
    wrong, errors_only = [], True

    def not_as_expected(text, result):
        nonlocal errors_only
        wrong.append(text)
        errors_only &= result == "error"

    def message(t):
        return (t.get("result_message") or "").replace("\n", " ").strip()

    def requests_of(t):
        requests = t.get("requests") or []
        return json.loads(requests) if isinstance(requests, str) else requests

    def answered(t):
        """How many of the test's own requests (not the earlier group's it
        loads to compare with) were answered 200."""
        return sum(1 for r in requests_of(t) if r.get("result_id") == t["id"] and str(r.get("status")) == "200")

    for key in ("resource", "granular_1", "granular_2"):
        expected = {**discovery(key, suite), **LAUNCH}
        if key != "resource":
            expected[FHIR_USER_READ] = ("fail", NO_SCOPE_FOR_THE_USER)
            expected[GRANTED] = "pass"
        seen = collections.Counter()
        for t in launches.pop(key, []):
            name = t["test_id"].split(STANDALONE_STU2, 1)[1]
            seen[name] += 1
            listed = expected.get(name)
            if listed is None:
                not_as_expected(f"{t['result']} launch {key} {name}: not a test listed in LAUNCH", None)
            elif listed == "pass":
                if t["result"] != "pass":
                    not_as_expected(f"{t['result']} launch {key} {name}: {message(t)[:300]}", t["result"])
                elif (name in LAUNCH_NO_REQUEST or name.endswith(("-well_known_capabilities_stu2", f"-{US_CORE_WELL_KNOWN}"))) and not (t.get("messages") or t.get("inputs")):
                    not_as_expected(f"pass launch {key} {name}: it had nothing to look at", None)
                elif name not in LAUNCH_NO_REQUEST and not name.endswith(("-well_known_capabilities_stu2", f"-{US_CORE_WELL_KNOWN}")) and not requests_of(t):
                    not_as_expected(f"pass launch {key} {name}: it asked the server nothing", None)
                if name.endswith("-smart_token_response_body"):
                    got = [o.get("value") for o in outputs(t) if o.get("name", "").endswith("received_scopes")]
                    if got != [asked_for[key]]:
                        not_as_expected(f"launch {key}: the scopes received are {got}, not the ones asked for: {asked_for[key]}", None)
            elif t["result"] != listed[0]:
                not_as_expected(f"{t['result']} launch {key} {name} (listed as {listed[0]}: a stale entry, or an error): {message(t)[:200]}", t["result"])
            elif not re.fullmatch(listed[1], message(t)):
                not_as_expected(f"{t['result']} launch {key} {name}: {message(t)[:300]} (not the reason listed)", None)
        for name in expected:
            if seen[name] != 1:
                not_as_expected(f"launch {key} {name}: {seen[name]} tests of this id in the results, not one", None)
    for key, run in launches.items():
        not_as_expected(f"{len(run)} tests of a launch that is none of the three: {key}", None)

    if len(api) != FHIR_API_TESTS.get(suite):
        not_as_expected(f"{len(api)} tests of the FHIR API group in the results ({FHIR_API_TESTS.get(suite)} with the pinned kit)", None)
    if other:
        not_as_expected(f"{other} tests of neither the FHIR API group, the granular groups nor the launches", None)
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
    counts = collections.Counter(t["result"] for t in launch_tests)
    print(f"Standalone Launch, three times (resource-level scopes, Granular Scopes 1 and 2): {len(launch_tests)} tests, "
          f"{dict(counts)} (listed as failing: 1 of each granular launch, the read of the `fhirUser` claim's resource)")
    counts = collections.Counter(t["result"] for t in api)
    print(f"FHIR API group, with the launch's token, over TLS: {len(api)} tests, {dict(counts)}")
    for n, group in granular.items():
        counts = collections.Counter(t["result"] for t in group)
        print(f"Granular Scopes {n}, FHIR API part, with its launch's token: {len(group)} tests, {dict(counts)} "
              f"({len(NOT_YET)} listed as failing, {len(ON_NOTHING)} as passing on nothing)")
    for w in wrong:
        print(w)
    if wrong:
        print(f"{len(wrong)} not as expected")
        sys.exit(2 if errors_only else 1)
    print("Each as expected.")
    kit = us_core_kit(suite)
    listed = [(f"{FHIR_USER_READ} (the launch of Granular Scopes {n})", "fail", WHY[FHIR_USER_READ]) for n in (1, 2)]
    note_for_the_page(kit, "Standalone Launch, three times: for the FHIR API group, and for Granular Scopes 1 and 2",
                      collections.Counter(t["result"] for t in launch_tests), listed)
    note_for_the_page(kit, "US Core FHIR API, with the launch's token", collections.Counter(t["result"] for t in api))
    for n, group in granular.items():
        note_for_the_page(kit, f"Granular Scopes {n}, its FHIR API part with its launch's token", collections.Counter(t["result"] for t in group))


def outputs(t):
    found = t.get("outputs") or []
    return json.loads(found) if isinstance(found, str) else found


if __name__ == "__main__":
    if len(sys.argv) == 8 and sys.argv[1] == "prepare":
        prepare(*sys.argv[2:8])
    elif len(sys.argv) == 5 and sys.argv[1] == "check":
        check(sys.argv[2], sys.argv[3], sys.argv[4])
    elif len(sys.argv) == 6 and sys.argv[1] == "prepare-backend":
        prepare_backend(*sys.argv[2:6])
    elif len(sys.argv) == 3 and sys.argv[1] == "check-backend":
        check_backend(sys.argv[2])
    elif len(sys.argv) == 8 and sys.argv[1] == "prepare-standalone":
        prepare_standalone(*sys.argv[2:8])
    elif len(sys.argv) == 3 and sys.argv[1] == "check-standalone":
        check_standalone(sys.argv[2])
    elif len(sys.argv) in (9, 10) and sys.argv[1] == "prepare-ehr":
        prepare_ehr(*sys.argv[2:])
    elif len(sys.argv) in (3, 4) and sys.argv[1] == "check-ehr":
        check_ehr(*sys.argv[2:])
    elif len(sys.argv) == 11 and sys.argv[1] == "prepare-2-2":
        prepare_2_2(*sys.argv[2:])
    elif len(sys.argv) == 5 and sys.argv[1] == "check-2-2" and sys.argv[2] in ("standalone", "ehr"):
        check_2_2(*sys.argv[2:])
    elif len(sys.argv) == 8 and sys.argv[1] == "prepare-introspect":
        prepare_introspect(*sys.argv[2:])
    elif len(sys.argv) == 3 and sys.argv[1] == "check-introspect":
        check_introspect(sys.argv[2])
    else:
        sys.exit(__doc__)
