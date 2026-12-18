# Working on sazare

How changes are made here, for people and for coding agents. The why behind each
rule is in the change that taught it (CHANGELOG, the PR named).

## Design rules

1. **Rules come from the specification, not by hand.** What a resource may hold is
   generated from the R4 definitions (`sazare-core/structure/generate.py` →
   `r4.tsv`, `r4-primitives.tsv`, `r4-bindings.tsv`; search parameters likewise); narrative rules follow
   the HL7 validator. A hand-written list of rules is a sign something should be
   generated. (A hand-written list of required elements covered 17 types, top level
   only; one `min` column covers all of them, nested too. 223 hand-written search
   parameters left parts of R4's expressions out; `r4.tsv` and `us-core.tsv` replace them.
   A hand-written patient compartment left six of R4's 66 types out, and a patient's
   token read every patient's Appointments; `compartment/patient.tsv` names them all.)
2. **Fix the cause of a hole, not the hole.** When a defect is found, ask why it could
   exist and remove that: a fix that adds a rule for one case is a patch; one that
   folds cases into a single mechanism is the right direction. (A string search for
   `<script` was bypassed five ways; parsing the XML and checking an allow-list closed
   them all.)
3. **Every write of a resource body goes through `write::prepare`** (conditional
   references resolved as the caller, then validated). No other write path calls the
   validator (`$validate` and `sazare-server check` call it directly: they only inspect,
   storing and rewriting nothing). A new write path calls `prepare`, or it is a bug. (Conditional references were
   resolved on three paths and stored as written on four others.)
4. **What the HL7 validator accepts, sazare does not refuse.** Where they differ, the
   validator's verdict decides; a deliberate difference is listed with its reason
   (`ci/validator_compare.py`, `KNOWN_SAZARE_ONLY`). Ask the validator itself, not a
   review, memory or a reading of its code: all three were wrong about HTML entities,
   attributes and `<thead><td>`. And ask everything, not what comes to mind: try every
   combination, each in a context where only it can decide (the element pairs, each
   counted only when its control passes); asking element by element still missed rules.
5. **Nothing is ignored silently.** What sazare doesn't support answers a 400 that says
   so; it is never dropped and answered as if done (a search with an unknown
   parameter, a stored conditional reference, an invalid date that left the index).

6. **Scope stays narrow.** R4 (R6 next), JSON, the FHIRPath subset search needs. R5, XML or
   full FHIRPath are not added for parity with other servers.
7. **A setting is a promise.** Each configuration key is covered by `STABILITY.md`; add
   one only when it can be kept for good.
8. **The README and sazare.dev claim only what CI shows.** A claim without a check behind
   it (the write checks were once described wider than they were) is a defect like any
   other. A number that changes is not written by hand: the conformance page is generated
   from CI's results (`ci/conformance_page.py`).

## How changes are checked

- `cargo test --all` and `cargo clippy --all --all-targets -- -D warnings`.
- The R4 examples: `R4_EXAMPLES=… cargo test -p sazare-core -- --ignored r4_examples`
  (see `ci/r4_examples.py`); official examples with errors of their own are listed in
  `KNOWN_INVALID` with reasons, and must keep failing.
- The validator comparison (`ci/validator_compare.py`, the CI `validator` job): the R4
  examples and copies broken many ways, through all ten write paths, against the HL7
  validator. A new rule gets a breakage there; a ratchet (`ci/validator_baseline.json`)
  catches checking less. The packages the validator loads (it takes the newest release
  of some) must be `ci/validator-packages.txt`, the ones the code systems are generated
  from, the systems it leaves to a terminology server, read from its jar, must be
  `LEFT_TO_A_SERVER`, and its jar orders versions as the generator's `compare_versions`
  does (`ci/validator_pins.py`).
- A fix is checked with what it now meets, not only the case it fixes: a stop, a client
  that goes away, a write at the same time. A test puts it in each one that applies.
  (Writes run apart from their connections so a client leaving no longer cut them
  short; that alone made a stop cut them short silently instead.)
- Declared profiles (`ci/profile_compare.py`, in the same CI job): the US Core examples
  and copies broken where US Core is stricter than R4, against the validator with the
  US Core package. The built-in profiles are generated from the package's snapshots
  (`sazare-core/profiles/generate.py`), never edited by hand.
- Generated files (`ci/regenerate.sh`, the CI `generated` job): every generator is run
  again on its published source, and the output must be the file checked in. A
  generated file is changed by changing its generator, never by hand.
- Search (`ci/search_compare.py`, the CI `search` job): the R4 examples in sazare and in
  HAPI FHIR (pinned, configured in `ci/hapi/`), a search for every parameter both list,
  ids compared over all pages. A difference is listed with why: HAPI's, a reading of
  search.html where it says two things, or a sazare defect to fix; a stale entry fails.
- REST answers (`ci/http_compare.py`, the CI `http` job; design/http-compare.md): each
  case's status, issue code and what it left behind, against `ci/http_reference.py` (the
  answers http.html, search.html and bundle.html allow, written from them, with READINGS
  where they say two things or nothing) and sazare's record (`ci/http_sazare.json`); the
  same requests to HAPI FHIR, its differences listed with why; the CapabilityStatement
  against the answers. A change to an answer is a change to the record, reviewed as such.
  STABILITY.md names, for each REST promise, what checks it.
- A count of zero states what it covered, and a test is shown to fail on the defect it
  guards (break the code, watch it fail): "nothing refused by sazare alone" was once said
  of ground never tried, and a test that compared only statuses passed on a bug.
- The dashboard's script (`sazare-server/src/dashboard.js`, in the page at `/`):
  `node --test sazare-server/tests/dashboard.test.mjs` (the CI `dashboard` job),
  against a page and a server of the test's own.
- What SMART App Launch and US Core require of a server that authorizes
  (`ci/smart_requirements.tsv`, the CI `generated` job; design/smart-authorization.md):
  the Inferno kits' requirement lists, each row with how it is met or the milestone that
  will (`ci/smart_requirements.py`). A row met by a test names it, the test's doc comment
  names the row (`/// requirement: <id>`), and the CI `test` job's own results must show
  it ran and passed; one met by an Inferno test names the test's id, read from the
  `us-core tokens` job's results. A row met stays met
  (`ci/smart_requirements_baseline.json`); the README claims the flow when none is planned.
- The authorization server's pages (`ci/authorization_walk.py`, the CI
  `authorization-browser` job): a standalone launch walked through in Firefox and in
  Chrome. What a browser alone enforces is checked in a browser: a test of the
  `form-action` header passed while nothing showed that Chromium needs it, and with the
  app's origin taken out, Firefox passed and Chrome stopped the consent's redirect.
- The documentation at sazare.dev/docs (`ci/book.sh`, the CI `book` job): made from the
  README and STABILITY, UPGRADING, CHANGELOG and SECURITY (`ci/book.py`), never written
  by hand. A new `## ` section of the README is put in a part of `PARTS` there, or the
  job fails; so does a link it can't place, and one in the built book that leads to no
  page or id.
- After a rebase, look for conflict markers before committing.

## Releases and compatibility

`STABILITY.md` is the promise; `UPGRADING.md` says what each version changes on disk. A
store schema change is a minor version. Before a release, the comparison with the newest
HL7 validator (`validator-latest.yml`, also monthly) passes, or what differs is decided:
the agreement is with the version CI pins, and the validator's rules change. A behaviour change is listed under
**Behavior changes** in the CHANGELOG. Docs and release notes are in English.

A release commit, in one place each:

1. The version: `[workspace.package] version` in `Cargo.toml` only, then `cargo update -w`
   brings `Cargo.lock` along (the workspace's crates, and a dependency only if not yet
   locked, which CI's `--locked` rules out): `git diff Cargo.lock` shows the workspace
   crates' versions and nothing else. `Cargo.lock` is not edited by hand (edits by line
   number missed a crate once a dependency was added, v0.32.5); CI builds and tests with
   `--locked`, so one left behind fails it instead of being rewritten silently.
2. The headings: CHANGELOG's `## Unreleased` and UPGRADING's `### Unreleased` become
   the version's (`## X.Y.Z — date`, `### To X.Y.Z`). Every version has its UPGRADING
   notes: without an `### Unreleased`, the release commit writes `### To X.Y.Z` with at
   least "Nothing on disk changes from <the previous version>." (it may write the notes
   there, as v0.32.0's did).
3. The README: the Docker tags line names the version (`X.Y`, `X.Y.x`, `X.Y.Z`), and
   each `ghcr.io/fu-foo/fhir-sazare:X.Y` (the `docker run` example, the `hash-password`
   hint; `git grep -n "fhir-sazare:[0-9]" -- README.md`) its minor version (an example
   names `X.Y`, never `X.Y.Z` or `X`). CI checks both
   (`sazare-server/tests/readme_version_test.rs`): the example named 0.27 through five
   minor releases whose release commits each changed the README.
4. The markers: a note in CHANGELOG or UPGRADING changed after its release says so where
   it is changed, by a marker of any kind (reworded, corrected, narrowed, added) whose
   version is `in NEXT` until the release is known: "(reworded in NEXT; 0.32.5 said …)",
   with `in NEXT` never split across lines. A marker goes where a released note changed,
   not on an `Unreleased` one, which says what it changes anyway. The release commit
   replaces each `in NEXT` with `in X.Y.Z`, and
   `git grep -n "in NEXT" -- CHANGELOG.md UPGRADING.md` finds none left. (`NEXT` alone
   is also an HL7 code, `v3-ActRelationshipSubset`.)

5. The citation: `CITATION.cff`'s `version` and `date-released` are the version and
   the day in CHANGELOG's heading. CI checks both (the same test file as the README's).

A fix released without what main holds unreleased (v0.33.1: a security fix, main
holding the authorization server) goes on a branch `release-X.Y` cut from the released
tag: the fix's commit picked onto it (its CHANGELOG and UPGRADING notes alone), then the
release commit there, steps 1 to 5 as above. A push to `release-*` runs CI and Inferno;
`validator-latest` is started by hand on the branch (`gh workflow run
validator-latest.yml --ref release-X.Y`); Docker runs at the tag only, so its result is
read after it, and a failure there is the next patch version. Afterwards main gets the
notes under the version's headings (out of `Unreleased`) and the version itself (steps
1, 3 and 5: `Cargo.toml`, `cargo update -w`, the README's Docker tags line and
`CITATION.cff`, which tests hold to the version), so main and its `edge` image never name a release older than
the newest; its next release takes a number after it. A tag on a branch that is not
the newest series (0.33.x once 0.34 is out) moves Docker's `latest` back to it
(`docker.yml` gives `latest` to every `v*` tag): change that before such a tag.

A release is tagged once CI, Inferno, Docker and `validator-latest` pass on its commit.
The one exception: a check that failed only because an expectation it holds went stale
(an outside cause listed in a `KNOWN` that ended, so a test listed as failing passes),
with no test failing or erring. Then the tag goes on, the release notes say what failed
and why, and the stale entry is removed in the next change (v0.30.1: tx.fhir.org's
refusals ended, #190).
