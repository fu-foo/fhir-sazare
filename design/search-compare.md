# Search compared with others

Status: **decided (§10), milestone 1 next; revision 2** (after Opus's and Carbon's reviews; quotations checked against R4 search.html and datatypes.html) · Target: before 1.0 · Author: Claude Code, with the maintainer

## 1. Why

Writes are checked against an external yardstick: every write path, the R4 examples and
copies broken many ways, against the HL7 validator (`ci/validator_compare.py`,
`ci/profile_compare.py`). Search has none. What exists:

- `sazare-store/src/differential_tests.rs` compares the search engine with a reference
  model — but the model shares the engine's extraction on purpose and was written from
  the same reading of the rules. Agreement shows the engine is consistent with that
  reading, not that the reading is FHIR's. (The write checks taught this: a review,
  memory and a reading of code were all wrong about narratives; the validator was asked
  instead — CLAUDE.md, rule 4.)
- Inferno (US Core v7, v8) runs searches, but a few per resource type, on its own seed
  data, and mostly checks that what comes back matches — not that nothing is missing.

Places where a reading was taken. Some are where search.html says two things, or leaves
the choice to the system; there sazare's reading is a choice to state, not a defect to
fix (§5, `KNOWN_SPEC_READINGS`):

- `number` with `gt`/`lt`/`ge`/`le`/`sa`/`eb` compares the stored value with the search
  value as a point (`val > 100`); `eq` and `ne` use the implied range (`[99.5, 100.5)`).
  search.html says both:
  - the prefix table: "gt — the range above the search value intersects (i.e. overlaps)
    with the range of the target value", and "The range interpretation is provided for
    decimals and dates";
  - the number section: "gt100 — Values that are greater than exactly 100", and "When a
    comparison prefix in the set lgt, lt, ge, le, sa & eb is provided, the implicit
    precision of the number is ignored, and they are treated as if they have arbitrarily
    high precision".

  A stored `100` searched with `gt100` matches by the table, not by the number section.
  sazare follows the number section.
- `ap`: "the recommended value for the approximation is 10% of the stated value (or for a
  date, 10% of the gap between now and the date), but systems may choose other values".
  sazare: on a number, 10% or the precision, whichever is wider; on a date, a window of
  `max_span` before the search value (not 10% of the gap to now).
- Time zones. A dateTime with a time carries one ("If hours and minutes are specified, a
  time zone SHALL be populated", datatypes.html), so what's left is a value with only a
  date (year, month or day) and a search value sent without an offset (the client
  "SHOULD provide a time zone if the time part is present"). search.html: "Dates do not
  have time zones, and time zones should not be considered. Where both search parameters
  and resource element date times do not have time zones, the servers local time zone
  should be assumed." sazare compares a search value without an offset with each value
  as written, and one with an offset as a point in time, where a date-only value is a
  UTC day, whatever the host's zone (decision 3; fixed after milestone 1).
- String search folds case and accents (NFD, combining marks dropped).
- Escapes ("search.html, Escaping Search Parameters"): `\,` `\|` `\$` `\\` are the
  characters. On 0.22.0 they weren't honoured (found from Carbon's review): a value was
  split on every comma and bar, so `Patient?family=Smith\,Jr` found none of the Patients
  named `Smith,Jr`. Milestone 1 put the escapes in the corpus first; fixed after it (one
  function splits a value, skipping escaped separators).
- Chains, `_has`, `_include`/`_revinclude`, `:missing`, `:not`, a reference's type
  modifier, paging and `_sort` ties.

## 2. Goals and non-goals

Goals
- For every search parameter sazare supports, searches built from the data are answered
  by sazare and by others, and the **sets of ids over all pages** are compared (not
  totals: a total can be estimated or left out).
- Two yardsticks, each where it is strong:
  - **HAPI FHIR** (JPA server, pinned): breadth — every parameter, the values each
    extracts, modifiers, chains, `_has`, includes, paging.
  - **A reference implementation written from search.html** (small, separate, Python):
    depth — the range rules of `date`, `number` and `quantity` (every prefix × the
    precision of the search value × values at the boundaries), and string folding,
    on a corpus made for it. HAPI's reading of these is a reading too.
- Where they differ and the specification says one thing, it decides, and a difference
  from HAPI is listed with the sentence it rests on (`KNOWN_HAPI_DIFFS`), like
  `KNOWN_SAZARE_ONLY` for writes. Where it says two things or leaves the choice to the
  system (§1), nothing is HAPI's error: the reading sazare takes is listed in
  `KNOWN_SPEC_READINGS`, with both sentences, the reading and why, and what HAPI does.
- Each count says what it covered (CLAUDE.md): per parameter type × modifier × prefix,
  how many searches, how many matched something in both. A search both answer with
  nothing proves little; the share of empty answers is reported and kept low.
- The harness is shown to catch a defect: a PR that adds it breaks one rule on purpose
  (`ge` on a date, say) and shows the comparison fail.

Non-goals
- Speed (bench does that), `_content`/`_text` (HAPI needs Lucene for them, and its
  tokenizer is not sazare's trigram substring match), custom SearchParameters.
- Making sazare match HAPI where HAPI departs from the specification.
- What sazare doesn't support (`uri`, composite, `:above`/`:below`/`:in`, `_filter`…):
  sazare answers 400 there (rule 5); the harness checks that it does, and compares
  nothing else.

## 3. Data

Loaded identically into both servers (PUT with the same ids, in transactions), and the
same files into the reference.

1. **The R4 examples** (as in the validator job; those the validator or sazare refuse
   left out): breadth over the resource types and their parameters.
2. **A boundary corpus**, generated by a script (`ci/search_corpus.py`): values at the
   edges of the range rules, on a few parameters whose paths are plain
   (`Patient.birthdate`; `Observation.date` over `effectiveDateTime`, `effectivePeriod`
   and `effectiveInstant`; `Observation.value-quantity`; `RiskAssessment.probability`;
   `Encounter.date` over `period`):
   - dates at every precision (year, month, day, minutes, seconds, milliseconds), with
     offsets (`Z`, `+09:00`, `-05:00`), across midnight and year ends; Periods with a
     start, an end, both;
   - numbers and quantities with different precisions (`100`, `100.0`, `1e2`,
     `99.95`), negative values, zero; quantities with and without system and code;
   - strings with case, accents, CJK and leading/trailing spaces;
   - values with the characters search escapes (`,` `|` `$` `\`), searched escaped;
   - resources with several values in one element (an Observation with two categories,
     a Patient with two names): `:not=A` and `ne` must leave out a resource with A even
     if it also has B.
3. **Synthea** (pinned release, seeds and end date, generated in CI): volume and
   realistic links for chains, `_has`, includes and paging (patients with hundreds of
   Observations). Milestone 3. The end date (`-e`) is part of the pin: without it
   Synthea writes each record up to the day it runs, and the data, and so the searches
   made from it, changed with the date (found 2026-12-17, when a day's new resources
   brought a `_has` search that HAPI pages short, and the job failed on a change of
   nothing).

Data either server refuses is left out of both and listed (a refusal is the write
comparison's business, not this one's).

## 4. Searches

Generated from the data, not written by hand — so they reach every parameter and match
something:

- For each resource type × each parameter in both servers' CapabilityStatements, up to
  N values found in the data, each searched as written, then with each modifier sazare
  supports (`:exact`, `:contains`, `:missing=true|false`, `:not`, `system|code`,
  `|code`, `system|`, a reference's type).
- For `date`/`number`/`quantity`: each of the nine prefixes × the precisions of the
  search value × values just before, at and after a boundary seen in the data.
- Combinations: two parameters (AND), a comma list (OR), a parameter given twice.
- The common parameters named, not left to the CapabilityStatements, which may not list
  them per type: `_id`, `_profile`, `_tag`, `_security`.
- A share of the searches also sent as `POST [type]/_search` (form-encoded), the ones with
  spaces, escapes and repeated parameters among them: the same ids as the GET.
- Chains (one to four hops, typed and untyped), `_has`, `_include`/`_revinclude` —
  from references present in the data.
- `_sort` on each sortable parameter, ascending and descending; `_count` small (7) so
  answers span pages.
- A few searches for values nothing has (a control: both answer empty).

## 5. Comparing

- **Ids**: follow `next` to the end; the set of `search.mode = match` ids must be the
  same; no id twice across pages; on every page but the last, the number of `match`
  entries is `_count` (includes don't count toward it).
- **Included** resources (`search.mode = include`): the same set, separately; and no
  `(type, id)` twice on a page — two matches pointing at one resource, a match that is
  also included.
- **Order** (`_sort`): HAPI's ties and its place for missing values aren't the
  specification's, so the order is checked against the reference — non-decreasing in
  the sort key it computes — and the set against HAPI.
- **`ap`** is not compared with HAPI: its width is the system's choice, and on a date it
  moves with "now", so an answer depends on when CI runs. The reference checks sazare
  against sazare's own stated reading, with "now" fixed.
- **Errors**: a search sazare refuses (400) is compared with nothing; it is counted and
  must be one of the unsupported features (§2), else it is a failure.
- `_lastUpdated` differs between the servers by nature (each sets its own), so it is
  compared only with the reference, on sazare's own `meta.lastUpdated`.

Exit 1 when sazare differs from the reference anywhere the reference covers; differs
from HAPI in a way not in `KNOWN_HAPI_DIFFS` or `KNOWN_SPEC_READINGS`; or a listed
difference no longer occurs (a
list kept current, like `KNOWN_INVALID`). A ratchet (`ci/search_baseline.json`) holds the
coverage counts, so a change that searches less fails too.

## 6. HAPI

- Docker image `hapiproject/hapi`, pinned: **v8.12.0-2** (2026-10-02). v9.0.0-1
  (2026-11-26) is four days old; a monthly workflow runs the newest, as
  `validator-latest.yml` does for the validator.
- Configuration in the repo (`ci/hapi/application.yaml`), each setting with why:
  - `fhir_version: R4`;
  - `reuse_cached_search_results_millis: -1` — otherwise a repeated search may answer
    from a cache filled before the data was loaded;
  - missing fields indexed (`index_missing_fields: ENABLED`, or
    `enable_index_missing_fields: true` in some versions) — otherwise `:missing` isn't
    answered; a control search with `:missing=true` that must find something confirms it
    took effect;
  - `allow_external_references: true` — the examples have absolute references
    (`http://example.org/…`), which referential integrity off may not cover;
  - `client_id_strategy: ANY` — the examples' ids are kept;
  - referential integrity off on write and delete — the examples point at resources
    they don't include;
  - `auto_create_placeholder_reference_targets: false` — otherwise a reference to a
    resource not loaded may create a placeholder, which then turns up in searches;
  - quantity normalization (`normalized_quantity_search_level`) off, set rather than
    left to the default: sazare converts no units, and with it on `1000 mg` matches `1 g`;
  - whether contained resources are indexed (`index_contained_resources`) set to what
    sazare does, or chains differ for that alone;
  - HAPI's string index truncates long values: the boundary corpus has long strings,
    and a difference there is listed;
  - `TZ=UTC` in the container — dates without an offset read alike (§1);
  - default and maximum page size set to what sazare uses, so paging is compared too.

  Each key name and default is to be confirmed in v8.12's `application.yaml` (these are
  from memory).
- HAPI's search parameters are R4's, with fixes of its own to some expressions; a
  difference caused by one of those is listed with the expression R4 gives.

## 7. The reference implementation

`ci/search_reference.py`. Written from search.html — the prefix table, the sections on
number, date, quantity and string, and their examples — not from sazare's code, and
quoting the sentence each rule comes from.

It is written by the same hand as the engine, so it could share the engine's reading —
the trap `differential_tests.rs` is in. Two guards:

- **search.html's own examples are its first tests**, as written there: the number rows
  (`100` is `[99.5 … 100.5)`, `100.00`, `1e2`, `gt100`…), the date rows (`eq2013-01-14`
  matches `2013-01-14T10:00` and not `2013-01-15T00:00`; `lt2013-01-14T10:00` matches
  `2013-01-14`; the `sa`/`eb` Periods…), the quantity rows. No one's reading stands
  between them and the specification.
- **It is reviewed against search.html** by an external reviewer (Opus or Carbon)
  before it is compared with sazare. It evaluates one parameter at a time, on
values it extracts itself with a few lines per parameter of the boundary corpus (the
paths there are plain on purpose: extraction across all parameters is HAPI's part).

Where the specification leaves room (the precision of a stored number; the width of
`ap`, "recommended 10%"), the reference states the reading it takes and why; such a
reading is never settled by what sazare does now.

## 8. Where it runs

A workflow of its own (`search-compare.yml`), called by `ci.yml` on every pull request
and on `main` — not only when search code changes: a change elsewhere (validation, the
FHIRPath subset, the store) can change what search finds — and monthly with the newest
HAPI (`search-compare-latest.yml`). Measured locally in milestone 1: HAPI starts in
about 25 s; loading 700 examples into both takes about 35 s with HAPI's `$reindex`;
2,000 searches about 40 s.

## 9. Milestones

1. **Harness and HAPI** on the R4 examples: token, string, reference, date, number,
   quantity as written; ids over all pages; the coverage table; `KNOWN_HAPI_DIFFS`. Run
   on the current binary first and report every difference before fixing any.
2. **The reference and the boundary corpus**: the range rules and string folding. The
   §1 readings are settled here.
3. **Modifiers, chains, `_has`, includes, `_sort`, paging; Synthea.**

Each difference found becomes a fix of its cause (rule 2) with the comparison as its
test, or a listed difference with the text that justifies it. README and site say what
CI shows (rule 8): which parameters and features are compared, from the workflow's
results.

## 10. Decisions (the maintainer, 2026-11-30, with Opus and Carbon)

1. HAPI pinned at **v8.12.0-2**; the newest monthly.
2. Where the specification says one thing, it decides and HAPI's reading is listed
   (`KNOWN_HAPI_DIFFS`); where it says two or leaves it to the system, sazare's choice is
   listed (`KNOWN_SPEC_READINGS`).
3. Time zones, no setting (revised 2026-11-30 after Opus's measurement, the maintainer
   deciding): a value is compared by the **date and time as written**, in its own zone —
   a search value with an offset as a point in time, as now; without one (a date, or a
   time without an offset), with each stored value's own written date and time, as HAPI
   does. Both without a zone: as written (UTC or local makes no difference then). Only a
   date-only stored value against a search value with an offset needs a zone given to the
   date: **UTC** (`KNOWN_SPEC_READINGS`). Why: sazare compared by the UTC date, so in
   Japan a record made 00:00–09:00 was found as the day before
   (`2026-01-01T08:00+09:00` by `date=2025-12-31`), and search.html says "Dates do not
   have time zones, and time zones should not be considered". Planned for milestone 2,
   fixed after milestone 1: index format 7 keeps each date's range as written too
   (`v_wdate`; a store change, a minor version).
4. **Synthea** in milestone 3: pinned release and seed, a few dozen patients first.
5. **The reference's readings** (the maintainer, 2026-12-01, milestone 2): where
   search.html says two things or leaves the choice, the reference takes the readings in
   `ci/search_reference.py`, `READINGS`: a number's comparison prefixes against the
   search value as a point, a stored number a point, the implied range from the last
   digit written (its own `1e2` example disagrees and is not taken); `ap` within 10% or
   the implied range on a number, overlap on a date; a date's `ge`/`le` by the prefix
   table (a target that starts before the search range and ends inside it is neither),
   the range above or below from the end or start of the search value's range; a
   fraction's precision as written, an instant a point; string punctuation and extra
   whitespace ignored, case by Unicode case folding; `ne` on several values only when
   none equals. Where sazare reads otherwise, that is a defect to fix, not a listed
   reading. The reference is reviewed against search.html before it is compared with
   sazare (§7). Deferred (the maintainer, 2026-12-01: no reviewer available): it was
   compared with sazare unreviewed, and reviewed after 0.23.0 (2026-12-01) by an AI in
   a separate session — Claude Opus, the family of the reference's author, sazare's code
   unread, search.html read through a page-fetching tool's summaries. It halves the
   "same hand" risk (§7), no more: a person's review was owed, the `READINGS`
   first (done, below). The review found two bugs in the reference (a string's alternatives
   and escapes; a quantity's escapes removed twice), a reading explained by the wrong
   sentence (where a date's range above starts: kept, the explanation rewritten), one
   listed that wasn't one (`date-ge-le`), a Timing never tried, and corpus gaps; all
   fixed in the reference first. sazare agreed with the corrected reference on every
   search (1,893): it shared none of the bugs. Decided then: a Timing is not `eq` to a
   day it holds (`timing-eq`), `ap` on a number is closed.
   Then a second reviewer (Carbon) found one more (a Period in two zones read inverted
   as written), and the maintainer reviewed every reading in person (2026-12-01/02):
   ten kept, `ne` on several values changed to any value not equal (0.24.0), and the
   time-zone reading showed sazare should write `meta.lastUpdated` with the host's
   offset (0.24.0). Every reading in `READINGS` is now a person's, not only the
   author's.

The reviews' reasoning, kept:

1. HAPI pinned at v8.12.0-2 (stable two months), newest monthly — or v9.0.0-1 now?
   (Opus and Carbon: v8.12.0-2; a four-day-old major makes HAPI's bugs hard to tell from
   sazare's.)
2. Where the specification says one thing, it decides and HAPI's reading is listed
   (`KNOWN_HAPI_DIFFS`); where it says two or leaves it to the system, sazare's choice
   is listed (`KNOWN_SPEC_READINGS`). Agreed? (Opus: yes, so split. Carbon: yes.)
3. A date-only value, or a search value without an offset: UTC (sazare now; answers
   don't depend on the host), or the host's zone (search.html: "the servers local time
   zone should be assumed")? UTC departs from that SHOULD and goes in
   `KNOWN_SPEC_READINGS` and the README; a setting would be a promise (rule 7).
   (Opus and Carbon: UTC, no setting. Carbon: the index stores dates as numbers, so a
   zone taken from the host would make a data directory moved between hosts, or a DST
   change, answer differently from what was indexed.)
4. Synthea in milestone 3 (Apache-2.0, generated in CI, nothing checked in), or the R4
   examples and the boundary corpus only? (Opus: yes — pinned release and seed, a few
   dozen patients first, CI time measured before more; what either server refuses is
   listed, which the write comparison can use too. Carbon: yes — the R4 examples have a
   resource or two per patient; paging over `_count=7`, chains, `_has` and includes
   pointing at one patient need a patient with many.)
