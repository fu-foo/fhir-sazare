# REST answers compared with others

Status: **decided (§9); milestones 1–3 done (#169, #174, this); revision 2** (after Opus's review) · Target: before 1.0 (8合目) · Author: Claude Code, with the maintainer

## 1. Why

`STABILITY.md` promises, for the REST API, that "what succeeds stays a success, what is a
4xx stays a 4xx of the same meaning". Writes are checked against the HL7 validator and
search against HAPI FHIR and a reference written from search.html
(`design/search-compare.md`). The status codes, headers and side effects of create,
read, update, patch, delete, the conditional interactions and Bundles are checked only by
sazare's own tests, whose expected answers were written from sazare's reading. 1.0 would
freeze that reading.

The first look (PR #163, `ci/http_probe.py`: 80 requests sent to sazare v0.27.11 and to
HAPI 8.12, set against http.html by hand) found what such tests don't:

- POST `_search` with a JSON body matched every resource (its criteria were dropped);
  so did any name without `=value` (#164).
- A PUT whose body had no id was stored; a transaction naming one resource twice stored
  both (#165).
- A conditional PATCH was a 405 with no body; an unknown parameter in a conditional
  create, update or delete matched nothing, so it created a duplicate; a query of result
  parameters only (`_count`, `_format`, …) matched everything, so a conditional delete
  deleted the type's one resource (#166).

All are fixed in 0.28.0. This design makes the first look a check that stays.

## 2. Goals and non-goals

Goals:
- Every promise of STABILITY.md's REST section, case by case, against an expected answer
  written from the specification (http.html, bundle.html), not from sazare.
- The same requests to HAPI FHIR, pinned and configured, as a second yardstick where the
  specification leaves the answer to the server: a difference is listed with why.
- Side effects, not only statuses: what is stored, how many versions, what a later read
  answers (a test that compared only statuses once passed on a bug: CLAUDE.md).
- The CapabilityStatement against the behaviour: what `/metadata` says sazare does, it
  does, and the reverse.

Non-goals:
- XML, RDF, `_pretty`, and everything rule 6 keeps out of scope.
- HAPI's issue codes (it answers `processing` for almost everything). sazare's are
  checked: STABILITY.md's Wording section tells clients to "match on status codes and
  issue codes", so they are part of the promise (an unknown parameter was `not-supported`
  from a search and `invalid` from a conditional interaction until #166).
- Validation: what a write may hold is the validator's (`ci/validator_compare.py`). Here
  only the status class a refused write answers.
- Authorization (`authz_matrix_test.rs` is written from SMART's rules already).
- Performance and concurrency (9合目).

## 3. What is compared

For each case: the status code; for sazare, the issue code of an OperationOutcome; `Location` and `Content-Location` by their path
(`Type/id/_history/n`, the base differs); `ETag` normalised to `W/"n"`; the body's
`resourceType` (and for a Bundle its `type` and each entry's `response.status`); and the
case's **after**: what reads of the touched resources answer once it ran (status,
`versionId`, a count), so "refused" and "nothing written" are checked together.

## 4. The reference

`ci/http_reference.py`, written from http.html and bundle.html without looking at either
server: for each case, the set of answers the specification allows and the sentence that
says so. Where it allows several (a delete: "200 OK … or a 204 No Content … or a 202
Accepted"), the set holds them all. sazare's own answers (its status and issue code for
each case) are recorded apart, in `ci/http_sazare.json`, so the reference stays what it
claims to be: written without looking at an implementation.

A case's verdict:
- sazare: its answer in the reference's set, and equal to its recorded answer (status
  and issue code); else it fails (a sazare defect, or a reading to decide, §5). Where the
  set allows several, the recorded one is a promise only where §9 makes it one.
- HAPI: its answer in the set; else it must be listed in `KNOWN_HAPI_DIFFS` with why, and
  a listed difference that no longer occurs fails (the list stays current).
- Where the two differ within the set, nothing fails: both are allowed. The case is
  counted as "differs, allowed" and shown.

A self-test (`python3 ci/http_reference.py selftest`) checks the reference on cases whose
answer http.html states outright.

## 5. Readings

Where http.html says two things, or nothing, the answer taken is the maintainer's, with
the sentences and the reason (`READINGS`, as in `ci/search_reference.py`). So far:

- **Conditional update, one match, a body id that differs.** The list: "One Match,
  resource id provided but does not match resource found: The server returns a 400 Bad
  Request". The same section's end: "If an id is provided, the server SHALL ignore it".
  sazare answers 400: the list names that case; ignoring the id would update a resource
  other than the one the client named. HAPI ignores it (200).
- **Two conditional creates with one condition in a transaction.** http.html is silent
  (its identity rule names conditional update and delete). sazare refuses (400), found or
  not, so a duplicate isn't made where the condition was there to prevent one (decided by
  the maintainer, 2026-12-06). HAPI refuses two such entries sent without a `fullUrl`
  (#163, cases `transaction-two-cond-creates-*`). With a `fullUrl` each (sent by
  milestone 1's first CI run, #169), HAPI merges them: one resource created, 200, and one
  response entry for the two, where bundle's response has "one entry for each entry in
  the request". Both are CI's cases now.
- **Validation failure: 400, not 422.** http.html: 400 for "basic FHIR validation rules",
  422 for "applicable FHIR profiles or server business rules", then: "there's no
  expectation that servers will tightly adhere to this differentiation (nor is it clear
  that it makes much difference whether they do or not)". sazare answers 400 for every
  refused body, declared profiles included; 422 for a JSON Patch that can't be applied or
  that changes the id. Written into STABILITY.md (decided, §9). HAPI answers a profile
  failure with 422 under its request validator, by memory, not yet seen: a case, and
  a row of HAPI's list if so (a client that branches on HAPI's 422 gets sazare's 400).
- **A conditional interaction's match, and its write.** The match is searched, then
  written. Decided (§9), in two parts:
  - one match (update, patch, delete): made atomic before 1.0. The version found is
    passed to the write and compared there (the compare-and-swap PATCH already has); a
    change in between is a 412, not a write to what no longer matched. After 1.0 this
    would turn a success into a 412, against "what succeeds stays a success".
  - no match (a create), or a second match made in between: a limit, written into
    STABILITY.md. Atomic would need the condition's writes serialised or a unique
    constraint per condition; on one SQLite node the window is small.

## 6. HAPI, pinned and configured

The image and configuration of the search comparison (`ci/hapi/application.yaml`,
`hapiproject/hapi:v8.12.0-2`), with the settings that change REST answers written out,
each with why, so a new HAPI version can't move a row by changing a default:
`allow_multiple_delete: false`, `allow_cascading_deletes: false`,
`enforce_referential_integrity_on_delete: false` (already), `client_id_strategy: ANY`
(already), `allow_external_references: true` (already), `etag_support_enabled: true`,
`expunge_enabled: false`. (Names from the starter's own `application.yaml`; their effect
checked by a case each, not assumed.)

Known so far (#163), each to be listed with the sentence HAPI departs from:
- If-Match with a stale version: 409 ("the server returns a 412 Precondition Failed").
- A batch with an invalid entry: 400 for the whole Bundle ("200 Ok if the batch was
  processed correctly, regardless of the success of the operations within").
- `Content-Type: text/plain`: 400 (415); `Accept: image/png`: 200 in JSON (406).
- A JSON Patch that changes the id: 200, the change dropped.
- A PUT and a DELETE of one id in a transaction: both done ("the transaction SHALL fail").
- A conditional delete with result parameters only: matches every resource.

## 7. The corpus

`ci/http_probe.py`'s 80 cases, grouped: create, read and vread, HEAD, update, patch,
delete, each conditional interaction (none, one, several matches; no criterion; an
unknown parameter), search by GET and POST (form, URL and form, JSON body), content
negotiation, transaction and batch (references, rollback, overlaps, conditional
references and creates). Added in milestone 2: `Prefer: return=minimal |
representation | OperationOutcome`; a history Bundle POSTed to [base] (SHOULD be
accepted); HEAD on a search; `_history` at type and instance level; a transaction's
DELETE and conditional entries in every overlap; If-None-Match on a vread; the ETag
and Last-Modified of each write.

Each case sets up its own resources under ids unique to the run, so no case depends on
another's outcome (a lesson of the first look: HAPI keeps the version for a PUT of the
same content, and a "stale" If-Match wasn't stale there).

## 8. The check, in CI

A job beside the search comparison (its own HAPI container, ~5 minutes): run the corpus
on sazare and HAPI, judge each against the reference, the readings and the lists, and
write the table to the step summary and the conformance page. A ratchet
(`ci/http_baseline.json`) holds the number of cases judged; fewer fails. The
CapabilityStatement check runs in the same job: for each type, `interaction`,
`updateCreate`, `conditionalCreate`, `conditionalUpdate`, `conditionalDelete`,
`conditionalRead`, `versioning`, against a case that exercises each.

Milestones:
1. The reference for the 80 cases, the readings above, HAPI's list, the job and the
   ratchet. Differences found in sazare are listed as defects first, then fixed one PR
   each (as search's were).
2. The cases of §7 not yet sent; the CapabilityStatement check.
3. STABILITY.md: each REST promise names the case group that checks it.

## 9. Decided (the maintainer, 2026-12-06, after Opus's review)

1. **A separate job.** The search comparison compares totals and id sets of what it
   loaded; this one writes and deletes. In one HAPI, each would depend on whether the
   other ran first (a type's `_history`, a conditional interaction's matches). HAPI's
   start, a minute or two, is the price; the jobs run side by side.
2. **400 for every refused body, 422 only for a patch that can't apply or changes the
   id**, written into STABILITY.md (§5).
3. **One match made atomic before 1.0; no match and a second match a limit**, written
   into STABILITY.md (§5).
4. sazare's choices where the specification allows several:
   - **promised**: a delete answers 204; a conditional reference that matches nothing is
     412, in a transaction and out (one path, `write::prepare`, answers both; HAPI 404,
     http.html: "the transaction fails").
   - **not promised**, written into STABILITY.md's "What is not covered": If-None-Match
     and If-Modified-Since are answered with the resource today, and a conditional read
     (304) may be added, so a client sending them must take a 304 (promising no 304 would
     keep conditional reads out until 2.0); a body without Content-Type is read as JSON
     today, not promised (send `application/fhir+json`; text/plain is a 415, and a
     leniency promised can't be tightened).
   - The CapabilityStatement says `conditionalRead: "not-supported"` (it says nothing
     now), checked by the CapabilityStatement case (§8).
