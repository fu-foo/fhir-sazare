# REST answers compared with others

Status: **draft, for the maintainer's decisions (§9)** · Target: before 1.0 (8合目) · Author: Claude Code, with the maintainer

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
- XML, RDF, `_pretty`, issue codes beyond their class (HAPI answers `processing` for
  almost everything), and everything rule 6 keeps out of scope.
- Validation: what a write may hold is the validator's (`ci/validator_compare.py`). Here
  only the status class a refused write answers.
- Authorization (`authz_matrix_test.rs` is written from SMART's rules already).
- Performance and concurrency (9合目).

## 3. What is compared

For each case: the status code; `Location` and `Content-Location` by their path
(`Type/id/_history/n`, the base differs); `ETag` normalised to `W/"n"`; the body's
`resourceType` (and for a Bundle its `type` and each entry's `response.status`); and the
case's **after**: what reads of the touched resources answer once it ran (status,
`versionId`, a count), so "refused" and "nothing written" are checked together.

## 4. The reference

`ci/http_reference.py`, written from http.html and bundle.html without looking at either
server: for each case, the set of answers the specification allows and the sentence that
says so. Where it allows several (a delete: "200 OK … or a 204 No Content … or a 202
Accepted"), the set holds them all; sazare's own choice among them is its promise
(STABILITY.md), checked by its own tests and recorded beside the set.

A case's verdict:
- sazare: its answer in the reference's set, and equal to the recorded choice; else it
  fails (a sazare defect, or a reading to decide, §5).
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
  the maintainer, 2026-12-06). HAPI refuses two such entries sent without a `fullUrl`.
- **Validation failure: 400, not 422.** http.html: 400 for "basic FHIR validation rules",
  422 for "applicable FHIR profiles or server business rules", then: "there's no
  expectation that servers will tightly adhere to this differentiation (nor is it clear
  that it makes much difference whether they do or not)". sazare answers 400 for every
  refused body, declared profiles included; 422 for a JSON Patch that can't be applied or
  that changes the id. (Proposed; §9.)
- **Conditional interactions are not atomic.** The match is searched, then written: a
  resource changed or a second match made in between isn't seen (the compare-and-swap
  re-applies a patch to the new version). http.html asks for no more. (Proposed; §9.)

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

## 9. To decide (the maintainer)

1. A separate job (proposed), or a step in the search comparison's job (one HAPI
   container, but a search comparison's data in HAPI while these run).
2. The validation reading: 400 for every refused body, 422 only for a patch that can't
   apply (proposed), written into STABILITY.md.
3. Conditional interactions not atomic: written into STABILITY.md as a limit (proposed),
   or made atomic before 1.0 (the version found passed to the write, a change in between
   a 412).
4. sazare's own choices where the specification allows several, to become promises:
   delete 204 (not 200 with an OperationOutcome); If-None-Match answered with the
   resource (no 304); a conditional reference that matches nothing in a transaction 412
   (HAPI 404; http.html: "the transaction fails"); a POST without Content-Type read as
   JSON (HAPI 400).
