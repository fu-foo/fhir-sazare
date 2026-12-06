#!/usr/bin/env python3
"""What the specification allows each REST case of ci/http_compare.py to answer
(design/http-compare.md, §4).

Written from R4's http.html and search.html, and bundle.html, without looking at
a server: for each case, the statuses allowed, the sentence that allows them,
and where a status alone doesn't show it, what the case must leave behind. Where
the specification says two things or nothing, the answer taken is a reading
(READINGS), the maintainer's, with its sentences and its reason.

sazare's own answers within these sets are recorded apart (ci/http_sazare.json):
the reference is the specification's, not sazare's.

  python3 ci/http_reference.py selftest
"""
import sys

FOUR = frozenset(range(400, 500))
FAIL = FOUR | frozenset(range(500, 600))  # "an HTTP 400 or 500 type response"
DELETED = frozenset({200, 204, 202})
# A query with no criterion: refused, but not as "several matched" (412 is what
# matching every resource answers when there is more than one).
NO_CRITERION = FOUR - {412}


def shown(allowed):
    """`4xx`, `4xx or 5xx`, or the statuses."""
    rest = sorted(allowed - FAIL)
    if FAIL <= allowed:
        return " or ".join(["4xx or 5xx"] + [str(x) for x in rest])
    if FOUR - {412} <= allowed and 412 not in allowed:
        return "4xx but 412"
    if FOUR <= allowed:
        return " or ".join(["4xx"] + [str(x) for x in sorted(allowed - FOUR)])
    return " or ".join(str(x) for x in sorted(allowed))


class Rule:
    """The statuses a case may answer, why, and (optional) what it must leave
    behind: `after(status, after) -> None | str` returns what is wrong."""

    def __init__(self, allowed, why, after=None, reading=None):
        self.allowed = frozenset(allowed)
        self.why, self.after, self.reading = why, after, reading

    def judge(self, answer):
        """What in the answer the rule doesn't allow (empty: allowed)."""
        status = answer.get("status")
        out = [] if status in self.allowed else [f"status {status}, allowed {shown(self.allowed)}"]
        if self.after and status in self.allowed:
            wrong = self.after(status, answer.get("after"))
            if wrong:
                out.append(wrong)
        return out


def nothing_written(want):
    return lambda status, after: None if after == want else f"left {after!r}, want {want!r} (nothing written)"


# Where the specification says two things, or nothing: the maintainer's answer.
READINGS = {
    "cond-update-id-differs": (
        "Conditional update, one match, a body id that differs. http.html's list: 'One Match, "
        "resource id provided but does not match resource found: The server returns a 400 Bad "
        "Request'. The same section's end: 'If an id is provided, the server SHALL ignore it'. "
        "Taken: 400. The list names this case; ignoring the id would update a resource other "
        "than the one the client named."),
    "cond-create-twice": (
        "Two conditional creates with one condition in a transaction. http.html is silent (its "
        "identity rule names conditional update and delete). Taken: refused, found or not, so a "
        "duplicate isn't made where the condition was there to prevent one (the maintainer, "
        "2026-12-06)."),
    "cond-create-match-overlap": (
        "A conditional create that found a resource, and a write of that resource, in one "
        "transaction. A found create writes nothing, but the write would change what it "
        "found: taken as the identities overlapping ('If any resource identities (including "
        "resolved identities from conditional update/delete) overlap in steps 1-3, then the "
        "transaction SHALL fail')."),
    "no-criterion": (
        "A conditional interaction whose query holds result parameters only (_count, _sort, "
        "_format, _summary). http.html: the server 'performs a search using its standard "
        "search facilities … with the goal of resolving a single logical id'. A query with no "
        "criterion resolves none. Taken: refused (4xx); matching every resource is not "
        "resolving one."),
    "validation-400": (
        "A body that fails validation. http.html: 400 for 'failed basic FHIR validation rules', "
        "422 for 'applicable FHIR profiles or server business rules', and 'there's no "
        "expectation that servers will tightly adhere to this differentiation'. Either is "
        "allowed; sazare's is 400 (STABILITY.md)."),
    "unknown-parameter": (
        "A search parameter the server doesn't know. search.html: 'In general, servers SHOULD "
        "ignore unknown or unsupported parameters', with 'Prefer: handling=strict' asking for an "
        "error. Both are allowed: 200 (ignored) or 400. sazare refuses (rule 5: what it doesn't "
        "support is a 400, never answered as if done)."),
    "json-search-body": (
        "POST _search with a body that isn't a form. http.html: the POST search takes "
        "'Content-Type: application/x-www-form-urlencoded'; '415 Unsupported Media Type when the "
        "client posts a format that is not supported'. Taken: 415 (or 400); a 200 that drops the "
        "body's criteria answers a broader search than the one asked."),
    "name-without-value": (
        "A search parameter name with no '=' (?family). search.html: 'Empty parameters are not "
        "an error - they are just ignored by the server' may be read of it, as of family=. Taken: "
        "refused (400), while family= is ignored. A body sent to POST _search without a "
        "Content-Type is read as a form, and one that isn't a form (JSON) reads as such a name: "
        "ignoring it would make that body a search for everything (the maintainer, 2026-12-06)."),
    "history-param-once": (
        "A history parameter given twice. http.html: 'Each of these parameters SHALL NOT appear "
        "more than once' (of the client); what the server answers is unsaid. Taken: 400, the "
        "request is not what http.html allows (rule 5: not answered as if one were there)."),
    "patch-identity": (
        "A JSON Patch that changes the resource's id. http.html: the patched result is "
        "'processed as an Update … all the version and error handling etc. apply', and an "
        "update whose id disagrees with the URL's is a 400. Taken: refused (400 or 422), "
        "nothing written."),
}

def history_shape(status, after):
    """http.html, history: 'sorted with oldest versions last, and including deleted
    resources'; 'If the entry.request.method is a PUT or a POST, the entry SHALL
    contain a resource'. The case made four versions, the third a delete."""
    if not after or len(after) != 4:
        return f"{after!r}: want four entries"
    versions = [int(v) for _, _, v in after if v.isdigit()]
    if versions != sorted(versions, reverse=True) or len(versions) != 4:
        return f"versions {[v for _, _, v in after]}: want newest first"
    if not any(m == "DELETE" for m, _, _ in after):
        return "no DELETE entry: deleted resources are included"
    if any(m in ("PUT", "POST") and not has for m, has, _ in after):
        return "a PUT or POST entry without its resource"
    return None


# The cases of ci/http_compare.py, by name.
RULES = {
    # create
    "create": Rule({201}, "create: 'The server returns a 201 Created HTTP status code, and SHALL also return a Location header'"),
    "create-with-id": Rule({201}, "create: 'If an id is provided, the server SHALL ignore it'"),
    "create-unknown-type": Rule({404}, "'404 Not Found - resource type not supported, or not a FHIR end-point'"),
    "create-not-json": Rule({400}, "'400 Bad Request - resource could not be parsed'"),
    "create-type-mismatch": Rule({400, 422}, "create: 'The request body SHALL be a FHIR Resource' of the URL's type; "
                                             "'When the resource syntax or data is incorrect or invalid … 400'"),
    "create-unknown-element": Rule({400, 422}, "'400 Bad Request - … failed basic FHIR validation rules'", reading="validation-400"),
    "create-bad-code": Rule({400, 422}, "a code outside a required binding", reading="validation-400"),
    "create-missing-required": Rule({400, 422}, "a required element absent", reading="validation-400"),
    # read, vread, HEAD
    "read": Rule({200}, "read"),
    "read-unknown": Rule({404}, "read: 'a GET for an unknown resource returns 404'"),
    "read-deleted": Rule({410, 404}, "read: 'a GET for a deleted resource returns a 410 … Systems that do not track deleted "
                                      "records will treat deleted records as an unknown resource'"),
    "read-unknown-type": Rule({404}, "'404 Not Found - resource type not supported'"),
    "read-if-none-match": Rule({200, 304}, "conditional read: 'they SHALL accept either a 304 Not Modified … or full content'"),
    "head-read": Rule({200, 405, 501}, "HEAD: 'same response as a GET, but with no body'; 'Servers that do not support "
                                       "HEAD MUST respond in accordance with the HTTP specification, for example using a 405 … "
                                       "or a 501'"),
    "vread": Rule({200}, "vread"),
    "vread-unknown-version": Rule({404}, "vread: an unknown version is not found"),
    "vread-deleted-version": Rule({410, 404}, "vread: 'If the version referred to is actually one where the resource was "
                                              "deleted, the server should return a 410'"),
    # update
    "update": Rule({200}, "update: '200 OK HTTP status code if the resource was updated'"),
    "update-as-create": Rule({201, 405}, "Update as Create: 'Servers MAY choose to allow clients to PUT a resource to a "
                                         "location that does not yet exist'; '405 … the server does not allow client defined ids'"),
    "update-no-id": Rule({400}, "update: 'If no id element is provided … the server SHALL respond with an HTTP 400'"),
    "update-id-mismatch": Rule({400}, "update: 'or the id disagrees with the id in the URL, the server SHALL respond with an HTTP 400'"),
    "update-deleted": Rule({201}, "update: 'a 201 Created status code if the resource was created (or brought back to life/re-created)'"),
    "update-if-match-ok": Rule({200}, "If-Match with the current version"),
    "update-if-match-stale": Rule({412}, "'If the version id given in the If-Match header does not match, the server returns "
                                         "a 412 Precondition Failed status code'"),
    "update-invalid": Rule({400, 422}, "an update whose body fails validation", reading="validation-400"),
    # patch
    "patch": Rule({200}, "patch, processed as an update"),
    "patch-unknown": Rule({404}, "patch of a resource that isn't there (as conditional patch: 'No matches: … 404')"),
    "patch-if-match-stale": Rule({412}, "patch: 'servers SHALL support conditional PATCH, which works exactly the same as "
                                        "specified for update in Concurrency Management' (412)"),
    "patch-fails-to-apply": Rule({400, 422}, "a patch that can't be applied: refused"),
    "patch-makes-invalid": Rule({400, 422}, "the patched result fails validation", reading="validation-400"),
    "patch-changes-id": Rule({400, 422}, "a patch that changes the id", reading="patch-identity",
                             after=lambda s, a: None if a == ["1", 404] else f"left {a!r}: written"),
    # delete
    "delete": Rule(DELETED, "delete: '200 OK … or a 204 No Content … or a 202 Accepted'"),
    "delete-again": Rule({200, 204}, "delete: 'Performing this interaction on a resource that is already deleted has no "
                                     "effect, and the server should return either a 200 OK … or a 204 No Content'"),
    "delete-unknown": Rule(DELETED, "delete: 'or if the resource does not exist at all, the server should return either a "
                                    "200 OK … or a 204 No Content … or a 202'"),
    "delete-referenced": Rule(DELETED | {409}, "delete: 'servers MAY choose to enforce business rules regarding deletion of "
                                               "resources that are being referenced … but they also MAY NOT' (409 if they do)"),
    # conditional create
    "cond-create-none": Rule({201}, "conditional create: 'No matches: The server processes the create as above'"),
    "cond-create-one": Rule({200}, "conditional create: 'One Match: The server ignores the post and returns 200 OK'"),
    "cond-create-many": Rule({412}, "conditional create: 'Multiple matches: The server returns a 412 Precondition Failed'"),
    "cond-create-count-only": Rule(NO_CRITERION, "If-None-Exist with result parameters only", reading="no-criterion"),
    # conditional update
    "cond-update-none-no-id": Rule({201}, "conditional update: 'No matches, no id provided: The server creates the resource'"),
    "cond-update-none-with-id": Rule({201, 405, 400}, "conditional update: 'No matches, id provided: The server treats the "
                                                      "interaction as an Update as Create interaction (or rejects it…)'"),
    "cond-update-one": Rule({200}, "conditional update: 'One Match, no resource id provided … performs the update'"),
    "cond-update-one-id-matches": Rule({200}, "conditional update: 'resource id provided and it matches the found resource'"),
    "cond-update-one-id-differs": Rule({400}, "conditional update, one match, another id", reading="cond-update-id-differs",
                                       after=lambda s, a: None if a == ["1", 404] else f"left {a!r}: written"),
    "cond-update-many": Rule({412}, "conditional update: 'Multiple matches: The server returns a 412 Precondition Failed'"),
    "cond-update-sort-only": Rule(NO_CRITERION, "conditional update with result parameters only", reading="no-criterion"),
    # conditional delete
    "cond-delete-none": Rule({200, 204}, "conditional delete: 'No matches or One Match: The server performs an ordinary delete'"),
    "cond-delete-one": Rule({200, 204}, "conditional delete: one match"),
    "cond-delete-many": Rule({412, 200, 204}, "conditional delete: 'A server may choose to delete all the matching resources, or "
                                              "it may choose to return a 412 Precondition Failed'",
                             after=lambda s, a: None if (a == [200, 200]) == (s == 412) else
                             f"answered {s} and left {a!r}"),
    "cond-delete-count-only": Rule(NO_CRITERION, "conditional delete with result parameters only", reading="no-criterion"),
    # conditional patch
    "cond-patch-none": Rule({404}, "conditional patch: 'No matches: The server returns a 404 Not Found'"),
    "cond-patch-one": Rule({200}, "conditional patch: 'One Match: The server performs the update against the matching resource'"),
    "cond-patch-many": Rule({412}, "conditional patch: 'Multiple matches: The server returns a 412 Precondition Failed'"),
    "cond-patch-format-only": Rule(NO_CRITERION, "conditional patch with result parameters only", reading="no-criterion"),
    # search
    "search-get": Rule({200}, "search: 'If the search succeeds, the server SHALL return a 200 OK'"),
    "search-post-form": Rule({200}, "search: 'servers that support search SHALL also support a POST based search'"),
    "search-post-form-and-url": Rule({200}, "search: 'parameters may appear in both the URL and the body'"),
    "search-empty-value": Rule({200}, "search.html: 'Empty parameters are not an error - they are just ignored by the server'",
                               after=lambda s, a: None if a == 1 else f"found {a}, want 1 (family= ignored)"),
    "search-name-no-value": Rule({200, 400}, "a parameter name with no '='", reading="name-without-value"),
    "search-post-json-body": Rule({415, 400}, "POST _search with a JSON body", reading="json-search-body"),
    "search-unknown-param": Rule({200, 400}, "an unknown search parameter", reading="unknown-parameter"),
    "search-unknown-type": Rule({404}, "'404 Not Found - resource type not supported'"),
    # content negotiation
    "accept-xml": Rule({200, 406}, "'406 Not Acceptable is the appropriate response when the Accept header requests a format "
                                   "that the server does not support' (200 where it does)"),
    "format-xml": Rule({200, 406}, "_format=xml, as Accept"),
    "accept-json-generic": Rule({200}, "'If a client provides a generic mime type in the Accept header (… application/json), the "
                                       "server SHOULD respond with the requested mime type'"),
    "accept-any": Rule({200}, "Accept: */*"),
    "accept-unsupported": Rule({406}, "'406 Not Acceptable is the appropriate response when the Accept header requests a format "
                                      "that the server does not support'"),
    "post-xml": Rule({201, 415}, "'415 Unsupported Media Type when the client posts a format that is not supported' (201 where it is)"),
    "post-text-plain": Rule({415}, "'415 Unsupported Media Type when the client posts a format that is not supported'"),
    "post-json-generic": Rule({201, 415}, "a create sent as application/json"),
    "post-no-content-type": Rule({201, 400, 415}, "a create without Content-Type: the specification says nothing "
                                                  "(sazare's answer is not promised: STABILITY.md)"),
    # history
    "history-instance": Rule({200}, "history: 'a Bundle with type set to history … sorted with oldest versions last, and "
                                    "including deleted resources'", after=history_shape),
    "history-unknown": Rule({404}, "history: 'If a request is made for a history that is not available … the server "
                                   "should return a 404 Not Found'"),
    "history-count": Rule({200}, "_count: 'The server is not bound to return the number requested, but cannot return more'; "
                                 "paging 'SHALL use the method described below'",
                          after=lambda s, a: None if a and a[0] <= 1 and a[1] else f"{a!r}: want at most 1 entry and a next link"),
    "history-since": Rule({200}, "_since: 'Only include resource versions that were created at or after the given instant'",
                          after=lambda s, a: None if a == ["2"] else f"versions {a!r}, want ['2']"),
    "history-param-twice": Rule({200, 400}, "a history parameter twice", reading="history-param-once"),
    "history-unknown-param": Rule({200, 400}, "an unknown history parameter", reading="unknown-parameter"),
    "history-type": Rule(FOUR | {200, 501}, "type-level history: an interaction a server may support "
                                            "(CapabilityStatement: history-type)"),
    "history-bundle-to-base": Rule({200, 400, 422}, "'servers SHOULD accept a history Bundle'"),
    # Prefer, HEAD, a version's conditional read, the CapabilityStatement
    "prefer-minimal": Rule({201}, "'Prefer: return=minimal … asks to return no body … Servers SHOULD honor this header'"),
    "prefer-representation": Rule({201}, "'Prefer: return=representation … asks to return the full resource'"),
    "prefer-operationoutcome": Rule({201}, "'Prefer: return=OperationOutcome … asks the server to return an "
                                           "OperationOutcome resource'"),
    "head-search": Rule({200, 405, 501}, "HEAD: 'Anywhere that a GET request can be used, a HEAD request is also allowed … "
                                         "same response as a GET, but with no body'; not supported: 405 or 501",
                        after=lambda s, a: None if a in ("", None) else f"a body: {a!r}"),
    "vread-if-none-match": Rule({200, 304}, "conditional read: 'they SHALL accept either a 304 Not Modified … or full content'"),
    "capability": Rule({200}, "capabilities: 'GET [base]/metadata' returns the CapabilityStatement"),
    # Bundle
    "transaction": Rule({200}, "transaction: 'servers SHALL either accept all actions and return a 200 OK'"),
    "transaction-one-fails": Rule(FAIL, "transaction: 'or reject all resources and return an HTTP 400 or 500 type response'",
                                  after=nothing_written(404)),
    "transaction-same-identity-twice": Rule(FAIL, "transaction: 'A resource can only appear in a transaction once (by identity)'"),
    "transaction-put-then-delete": Rule(FAIL, "transaction: 'If any resource identities … overlap in steps 1-3, then the "
                                              "transaction SHALL fail'"),
    "transaction-cond-ref-none": Rule(FAIL, "conditional references: 'if there are no matches, or multiple matches, the "
                                            "transaction fails, and an error is returned to the user'"),
    "transaction-cond-ref-one": Rule({200}, "conditional references: 'if there is a single match, the server replaces the "
                                            "search URI with a reference to the matching resource'"),
    "transaction-two-cond-creates-no-match": Rule(FAIL, "two conditional creates with one condition", reading="cond-create-twice",
                                                  after=nothing_written(0)),
    "transaction-two-cond-creates-one-match": Rule(FAIL, "two conditional creates with one condition", reading="cond-create-twice"),
    "transaction-two-cond-creates-fullurl": Rule(FAIL, "two conditional creates with one condition, each with a fullUrl",
                                                 reading="cond-create-twice", after=nothing_written(0)),
    "transaction-cond-create-match-and-put": Rule(FAIL, "a found conditional create and a PUT of it", reading="cond-create-match-overlap"),
    "transaction-empty": Rule({200}, "transaction: 'It is not an error if the submitted bundle has no resources in it'"),
    "transaction-get-entry": Rule({200, 400}, "a GET entry: 'a mix of other interactions defined on this page (e.g. read, "
                                              "search …)'; a server that doesn't support it refuses"),
    "transaction-relative-fullurl": Rule({200, 400}, "a fullUrl that isn't absolute: bundle.html makes fullUrl absolute or a "
                                                     "urn; http.html doesn't say what a server answers"),
    "batch-one-fails": Rule({200}, "batch: 'the HTTP response code is 200 Ok if the batch was processed correctly, regardless "
                                   "of the success of the operations within'", after=nothing_written(200)),
    "bundle-collection-to-base": Rule({200, 400, 422}, "'A server may choose to accept bundle types other than batch or transaction'"),
    "bundle-entry-no-request": Rule({400, 422}, "'Each entry SHALL carry request details (Bundle.entry.request)'"),
}


def selftest():
    bad = [k for k, r in RULES.items() if r.reading and r.reading not in READINGS]
    assert not bad, f"rules naming no reading: {bad}"
    unused = set(READINGS) - {r.reading for r in RULES.values()}
    assert not unused, f"readings no rule names: {sorted(unused)}"
    # What http.html states outright.
    assert RULES["create"].judge({"status": 201}) == []
    assert RULES["create"].judge({"status": 200})
    assert RULES["update-if-match-stale"].judge({"status": 409})
    assert RULES["delete"].judge({"status": 204}) == [] and RULES["delete"].judge({"status": 200}) == []
    assert RULES["transaction-one-fails"].judge({"status": 400, "after": 200})  # something was written
    assert RULES["cond-delete-many"].judge({"status": 200, "after": [200, 200]})  # "deleted all", yet both there
    assert RULES["batch-one-fails"].judge({"status": 400, "after": 404})
    assert RULES["cond-delete-count-only"].judge({"status": 412})  # matched several: not refused for no criterion
    print(f"http_reference: {len(RULES)} rules, {len(READINGS)} readings: selftest passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["selftest"]:
        selftest()
    else:
        sys.exit(__doc__)
