# Changelog

All notable changes to sazare. Versions follow [Semantic Versioning](https://semver.org/);
from 1.0, [STABILITY.md](STABILITY.md) says what a patch, a minor and a major version may
change. Before 1.0, a minor version (0.x.0) could change behavior. Such changes are listed
under **Behavior changes**. See [UPGRADING.md](UPGRADING.md) for how to upgrade.

## 1.0.0 — 2026-12-18

### Behavior changes
- **An instance's history shows the versions the token reaches, and leaves the others
  out.** For a token with `patient/` scopes, `GET /Type/id/_history` of a resource that
  was ever another patient's (moved from one patient to another, or naming two) was
  refused whole, a 404, also where the current version and most of the others were the
  token's patient's. Now each version is judged by itself, as `GET
  /Type/id/_history/v` already judges it: the versions that were the patient's are the
  entries and the `total`, and a history with none is the 404 of an id that isn't there.
  What an entry says (created or updated) is read from all the versions, so a version
  shown after one left out is still an update. Nothing is shown that a read of each
  version didn't give. API keys, Basic users and tokens with `user/` or `system/`
  scopes see every version, as before.

- **Two entries of `auth.smart.backend_clients` with one `client_id` are refused at
  start.** The first was used for every request of that client, and the second's keys
  and allowed scopes were never read: a key added in a second entry verified nothing,
  and a scope added there was never granted, with nothing said. The error names the
  entry and the id. A configuration written so doesn't start until the two are one
  entry (UPGRADING).

### Changed
- `POST /token` without `grant_type` answers its 422 as an OAuth error in JSON
  (`invalid_request`), where it was the form reader's text.

### Added
- `CITATION.cff`: how to cite sazare (GitHub's "Cite this repository").
- The documentation as a site with contents and search:
  [sazare.dev/docs](https://sazare.dev/docs/), made from the README and the documents
  beside it.
- **An authorization server, begun: a standalone launch by a public app** (SMART App
  Launch; design/smart-authorization.md, milestone A2). With
  `auth.smart.authorization.enabled: true`, sazare serves its own login and consent
  pages at `<issuer>/authorize` and exchanges the code at `/token`
  (`grant_type=authorization_code`). Off by default: without that line no route of it
  exists, and nothing changes for a server that doesn't set it. Apps and users are in
  the configuration file; apps are public (PKCE with S256, required), or sign their
  token requests (`auth: asymmetric` with `jwks_url` or `jwks`); a patient user
  grants `patient/` scopes that read their own record, a practitioner user `patient/`
  scopes for a patient picked at consent and `user/` scopes. With `offline_access` or
  `online_access` granted, the app gets a refresh token (`grant_type=refresh_token`;
  milestone A3): used once and replaced at each use, an old one shown again ending the
  grant; never more than what was granted; `offline_access` for `refresh_token_days`
  after the consent (30), `online_access` for the login session. The grants are in a
  new file of the data directory, `authz.sqlite`, which `backup` copies. With `openid` granted, the token response has an
  `id_token` (RS256; `fhirUser` in it when that scope is granted too), verified with
  the keys at `<issuer>/jwks`, which `/.well-known/openid-configuration` names
  (milestone A4); its key is `authz-key.pem` in the data directory, which `backup`
  copies. A launch from the EHR's side starts at `<issuer>/launch` (milestone A5): a
  practitioner user picks a patient, an app with a `launch_uri` and an encounter or
  none, and the app's token says `patient` and `encounter`. Token introspection (RFC 7662) is at
  `<issuer>/introspect` (milestone A6), for an operator or a token with the scope
  `introspect`. The well-known document's `scopes_supported` writes out, for an app's
  scope of every type (`patient/*.rs`), the scope of each type that has a US Core
  profile. **Not built**: apps with a client secret. STABILITY.md has a
  section for it: what of it is a promise from 1.0. A start says which users'
  `fhir_user` is not in the store. A grant is ended by
  its app (`POST /revoke`, RFC 7009) or by its user (a page of the access they have
  given, at `<issuer>/authorize/grants`, with a sign-out). `apps.dir` or `SAZARE_UI_DIR` together with it is refused at start
  (a page under `/apps/` or `/ui/` would share the login page's origin). The pages hold no
  script; the flow is tested with the user played by HTTP requests, and walked through
  in Firefox and Chrome by a CI job. See the README, Authorization.
- **SMART v2 granular scopes, for an instance's history.** A scope with a query
  (`patient/Observation.rs?category=…|laboratory`) granted nothing there (403); it now
  reads the history, of the versions its query matched. With this, a scope with a
  query is evaluated wherever a resource is read or found; it still doesn't write.

## 0.33.3 — 2026-12-17

### Security
- **A token with `patient/` scopes could put a resource into another patient's
  record, by a transaction** (0.33.2, and 0.33.0 and earlier; 0.33.1 refused it, by
  the text that 0.33.2 changed). While a transaction is judged, a reference to a
  sibling entry's `fullUrl` is read as the resource that entry will be. That was done
  for every entry with a `fullUrl`, and the transaction itself does it for the entries
  that write one (`POST`, `PUT`): a `DELETE` entry with the `fullUrl` `Patient/p2`
  made every `Patient/p2` in the bundle be judged as `Observation/new`, a reference to
  no patient, and stored as it was written. p1's token wrote an Appointment with p2 as
  a participant so, and it was in p2's compartment: p2's searches and `$everything`
  showed it. Nothing of p2's was read or changed by it. One function now says which
  entries a `fullUrl` stands for, for the judging and for the writing. Found in a
  review of 0.33.2.

### Fixed
- **What a primitive carries beside its value (`_status` and the like), for a write
  with `patient/` scopes.** The R4 definitions were not followed into it: a
  `valueCanonical` in an extension there was not judged as 0.33.2 says a `canonical`
  is (no search reads one there, so nothing was found by it), and an Expression's
  `reference` there, a link, was held to a Reference's forms and refused (403). Both
  are read as anywhere else.

### Behavior changes
- **A transaction with `patient/` scopes** (Security, above): 403 where a reference
  is written as the `fullUrl` of an entry that writes no resource (a `DELETE`, a
  `GET`) and names another patient. Such an entry's `fullUrl` stands for nothing in a
  reference, as in the transaction itself; one of a `POST` or `PUT` entry as before
  (reworded in 1.0.0; 0.33.3 said "a `DELETE` entry", and a `GET` entry's was the same).

## 0.33.2 — 2026-12-16

### Security
- **A token with `patient/` scopes could name another patient in a `canonical`, and
  by a base with `_history` in it** (two more ways, after 0.33.1's; every version
  through 0.33.1). (1) Ten types of the patient compartment have an element of type
  `canonical` that a search parameter of type reference reads
  (QuestionnaireResponse.questionnaire, MeasureReport.measure, and
  `instantiatesCanonical` of CarePlan, Communication, DeviceRequest,
  FamilyMemberHistory, NutritionOrder, Procedure, RequestGroup and ServiceRequest). It
  is a string of its own, not a Reference, and the write check looked at References:
  p1's token wrote a QuestionnaireResponse with `questionnaire: "Patient/p2"`, and
  `QuestionnaireResponse?questionnaire=Patient/p2` found it. A `canonical` is judged
  now as a reference is, wherever the R4 definitions say an element is one. (2)
  `https://x/Patient/p2/_history/Practitioner/b` was taken for `Practitioner/b`, and
  the search index, cutting a version off at the first `/_history/`, kept `p2` as the
  id a search without a type finds (`performer=p2`, as it finds a Practitioner of that
  id). A base with a `_history` step is none of a reference's forms now. As in 0.33.1,
  nothing of the other patient's was read or changed. Found in a review of 0.33.1.

### Fixed
- **A transaction with `patient/` scopes whose entries name each other was refused,
  in 0.33.1 alone.** An entry created in the bundle (`POST`) has no id while the
  bundle is judged, and what stood for it in a sibling's `urn:uuid:` reference was a
  text that is none of a reference's forms, which 0.33.1 began to refuse: a
  DiagnosticReport naming the Observation posted beside it answered 403 ("resource is
  not in the patient compartment"). It is written again. A Patient created in the
  bundle is still one such a token may not name. Entries naming a `PUT` entry, and
  bundles of other tokens, were not affected.

### Behavior changes
- **A write with `patient/` scopes** (Security, above): 403 for a resource with a
  `canonical` that names a Patient other than the token's, or one written so that it
  can't be told which (`Patient/<id>|1`); and for a reference by an absolute URL whose
  base has a `_history` step. A `canonical` to anything else (a Questionnaire, a
  PlanDefinition, with or without `|version`) is written as before.

## 0.33.1 — 2026-12-16

### Security
- **A token with `patient/` scopes could still write a resource that names another
  patient, by writing the reference with something after the id** (every version
  through 0.33.0: 0.32.10 and 0.33.0 closed the other ways and left this one).
  `Patient/p2/x`, `Patient/p2/`, `Patient/p2/_history` and
  `Patient/p2/$everything` in an element outside the ones
  the compartment is read from (Observation.performer, say) were not counted as a
  reference to a Patient: the check read a reference's last two steps, and the search
  index its first two, as `Patient/p2`. So p1's token created an Observation that a
  clinician's search `Observation?performer=Patient/p2` found. (Written ` Patient/p2`,
  `Patient//p2`, `patient/p2` or `p2` alone, it was found by `performer=p2` only, as a
  Practitioner of that id is.) Nothing of p2's was read or changed by it; what was
  written is in p1's compartment and shows in p2's record to who searches by that
  element. **Now a reference is read one way** (`sazare_core::reference::written`):
  `Type/id` with an R4 type, with or without a base before it and
  `/_history/<version>` after it, `#id`, `urn:uuid:<uuid>` or `urn:oid:<oid>`, to the
  letter. A write with `patient/` scopes whose resource holds a reference of any other
  form is refused, a 403 that says which: there is nothing left to read two ways. To
  look for what was written so before the upgrade, search the reference parameters of
  the types such tokens write for the other patient (`Observation?performer=Patient/<id>`)
  and compare `subject`; the audit log has each such create under the token's client.
  Found in a review of 0.33.0.

### Behavior changes
- **A write with `patient/` scopes takes references in R4's forms only** (Security,
  above): 403 for a resource with a reference that is not `Type/id` (an R4 type; a base
  and `/_history/<version>` allowed), `#id`, `urn:uuid:` or `urn:oid:`. Beside the
  forms that named another patient, that refuses a link to something that is no FHIR
  resource, written into a Reference (`http://www.optdocs.com/prescription/12345`: 8
  of the 1,882 references in the R4 examples of the compartment's types are such).
  Three elements named `reference` are a `uri` of their own by R4 and take any link
  (DetectedIssue.reference, Immunization.education.reference, Expression.reference).
  API keys, Basic users and tokens with `user/` or `system/` scopes write as before.

## 0.33.0 — 2026-12-15

### Security
- **A patient-scoped token could still write a resource naming another patient**, after
  0.32.10. That fix held a `patient/` write to the fields sazare reads the compartment
  from, written as `Patient/<id>`. It missed two things. A reference written as an
  absolute URL (`https://<any base>/Patient/b`) wasn't read as a patient at all, while a
  search by `b` finds it: with `patient/Provenance.c`, patient A's token created a
  Provenance with targets `Patient/a` and `<base>/Patient/b`, and `Provenance?target=b`
  returned it. And the fields are fewer than R4's Patient compartment has, and a
  resource may name a patient anywhere: an Observation with patient A as subject and
  patient B as performer, a Communication to B, an AllergyIntolerance recorded by B, an
  extension, patient A's own `Patient.link`. Patient B's own patient-scoped reads never
  showed these (they go by the same fields), a clinician's search by the element did.
  Now **every reference to a Patient anywhere in the resource**, written relative or
  absolute, with or without `/_history/<version>`, must be the token's patient, in what
  is sent and in what is stored: otherwise 403. A reference that is a Patient and can't
  be told which is refused too (a contained Patient, a conditional reference left
  unresolved, a reference by identifier alone that doesn't say its `type` is something
  else). Affected as before: servers taking tokens with `patient/` write scopes
  (`auth.jwt`); `user/` and `system/` grants, API keys and Basic users are not. Since
  0.1.0. Found by Opus's review of #238. The test of 0.32.10 looked through patient B's
  token and couldn't see it; a new one looks with the operator's key, by the id and by
  the reference, after each way to write, and fails on 0.32.10's rule for every case
  but one.
- **A client assertion could be used again after a restart.** `/token` (SMART Backend
  Services) takes a client's signed assertion once: it remembers the `jti`s taken, in
  memory. A restart forgot them, so an assertion already taken was taken again after
  it, for as long as it was in time (five minutes at most, plus the minute's leeway on
  `exp`). Who could use it: someone holding a copy of an assertion a client had sent,
  on a server restarted within that time; they got a token with that client's scopes.
  Now, after a start, every assertion that could have been taken before it is refused:
  one that expires within five minutes of the start, which is the longest an assertion
  may live. Nothing is kept on disk. Affected: servers with `auth.smart`, since 0.6.1.
  Found reading the code against SMART's requirement (client-confidential-asymmetric,
  the `jti` check), which a test now holds (`ci/smart_requirements.tsv`).
- **A client assertion living the full five minutes could be used a second time in the
  minute after it expired**, with no restart. An assertion is taken until a minute past
  its `exp` (the leeway for clocks that differ), and its `jti` was remembered until its
  `exp` or five minutes from when it was shown, whichever is later: for an assertion
  made to expire in exactly five minutes, the usual one, those are the same moment, and
  the minute after it was open. Now a `jti` is remembered for as long as its assertion
  would be taken. Same servers, same holder of a copy, since 0.6.1. Found while fixing
  the one above.
- **A search told of resources its token couldn't read, through a chained or `_has`
  parameter.** Such a parameter matches on resources of another type
  (`Practitioner?_has:Observation:performer:code=…` on Observations), and that type was
  held to nothing: not to the token's scopes, not to its patient. So a patient's token,
  which reads Practitioners and Organizations (they are outside the patient compartment),
  learned from which of them a search returned whether **another patient** has an
  Observation with a given code, status, date or patient; and a token with a scope for one
  type only (`user/Patient.rs`) could ask about another type's resources one criterion at
  a time (`Patient?_has:Observation:subject:code=…`,
  `Observation?subject:Patient.birthdate=…`). What came back was never the other
  resource, only which resources of the searched type matched. Now the type gone through
  needs its own `s`, and only what the token reaches of it counts: a patient's token
  goes through that patient's resources alone. Affected: servers that accept JWTs
  (`auth.jwt`) with `patient/` scopes, or with scopes for some types and not others;
  `_has` since 0.6.3, chained parameters since 0.1.0. API keys, Basic users and tokens
  with `user/*` or `system/*` read scopes for every type are not affected. Found reading
  the search paths for the granular scopes (Added, below).

- **A patient's token read every patient's Appointments, and five more types.** What a
  `patient/` scope reaches is the patient compartment; a type outside it (Practitioner,
  Organization) is read whoever's token asks, for following references. Which types are
  in it was a list written by hand, and six of the 66 that R4's `CompartmentDefinition`
  names were not on it: **Appointment, AppointmentResponse, AuditEvent, ClaimResponse,
  Group and Schedule**. So a patient's token with a scope covering one of them
  (`patient/*.rs`, `patient/Appointment.rs`) read, searched and counted every patient's:
  another patient's appointments, a Group's members, a claim's adjudication. Now every
  type R4 names is in the compartment, by construction: a type the list doesn't write
  gets its elements from R4's definition (`sazare-core/compartment/patient.tsv`,
  generated), so one can't be left out by not being written down. Affected: servers that
  accept JWTs (`auth.jwt`) with `patient/` scopes and hold resources of those types,
  since 0.1.0. Upgrading is recommended for such servers. Found comparing the list with
  R4's definition, after the two above.
- **A token that may update a type, and not read it, read it by PATCH.** A JSON Patch
  is applied to the resource as stored: a `test` operation succeeds or fails by a stored
  value, and the answer to a PATCH is the whole resource. The request took `u` alone,
  so a token with `user/Observation.u` and no `r` (a client meant only to write) got
  any Observation back by patching it with a `test` that holds, or learned a value from
  whether one did. Now a PATCH takes `r` too, and a resource the token's `r` doesn't
  reach is not there for it. Affected: servers that accept JWTs (`auth.jwt`) with a
  scope that updates a type without reading it (SMART v2's `u` without `r`; v1's
  `.write` without `.read`), since 0.1.0.
- **A token with a scope for Subscription was sent resources it couldn't read.** A
  Subscription's criteria name a type (`Observation?status=final`), and each resource
  written that matches is sent to its rest-hook endpoint, whole when it asks for a
  payload. Writing a Subscription took the Subscription scope alone: nothing asked
  whether the token could read the type its criteria watch. So a token with
  `user/Subscription.c` and no scope for Observation, pointing a Subscription at an
  endpoint of its own, received every Observation written from then on, any patient's;
  a token whose Observation scope was narrowed by a query received what the query
  leaves out; and over `/ws` a token with `Subscription.r` alone learned when a matching
  resource was written. Now writing a Subscription, and binding to one on `/ws`, takes
  `s` and `r` reaching every resource of the type its criteria watch, and `s` so of each
  type a chained or `_has` parameter in them goes through. Affected: servers that accept
  JWTs (`auth.jwt`) and give a token a scope that writes or reads Subscriptions without
  a read scope for every type (`user/*.rs`, `system/*.rs`), since 0.1.0. Tokens with
  `patient/` scopes were already refused both. **Subscriptions already stored are not
  looked at**: see UPGRADING. Found looking for what else a search's criteria reach,
  after the chained parameters above.

- **`$everything`'s total counted resources it didn't show.** For a token reading
  Patients by a `user/` scope and another type by a `patient/` one,
  `Patient/[another patient]/$everything` left that patient's resources of the type out
  of its pages and counted them in `total`: how many Observations another patient has.
  The count is now of what is shown. Affected: servers that accept JWTs with such a mix
  of scopes. Found by the granular scopes' test of `$everything`.

### Behavior changes
- **A patient-scoped write of a resource that names another patient anywhere is a 403**
  (Security, above), and so is one with a reference by identifier alone and no `type`,
  or to a contained Patient: they were stored.
- **A Bundle entry that would change or delete a resource shared with another patient
  refuses the Bundle (403)**, as the same request alone answers since 0.32.10. A batch
  entry answered 404 (a PUT) or 204 (a DELETE, deleting nothing) and a transaction 404,
  as if the resource weren't there, while the token can read it. Nothing was changed or
  deleted either way. Found by Gemini's review.
- **A PATCH needs the `r` permission as well as `u`** (Security, above): with `u` alone
  it is a 403 saying so, where it was applied. A PUT needs `u` alone, as before: it
  sends the whole content and is answered with what it sent.
- **Appointment, AppointmentResponse, AuditEvent, ClaimResponse, Group and Schedule are
  in the patient compartment** (Security, above). With a `patient/` scope: another
  patient's is a 404 to read and left out of searches, as an Observation is; the
  token's own patient's can be created and changed where the scope writes (they were
  never written by such a token, as types outside the compartment aren't); and
  `Patient/[id]/$everything` has the patient's, for any caller. SupplyRequest is its
  `deliverTo`'s (R4's element), where it was its `requester`'s. The search index is
  rebuilt once for this (UPGRADING).
- **Writing a Subscription, and binding to one on `/ws`, needs the read and search
  scopes of the type its criteria watch** (Security, above), reaching every resource: a
  `user/` or `system/` scope without a query. A token with `user/Subscription.cruds`
  and `user/Observation.rs` writes one for `Observation?…` as before; without the
  second, or with it narrowed (`?category=…`, or a `patient/` scope), it is a 403
  naming the type. Changing a stored Subscription is held to the same.
- **A search with a chained or `_has` parameter needs the `s` scope of the type it goes
  through** (Security, above): `Observation?subject:Patient.name=…` with a token that has
  no `Patient.s` (or `.read`) is a 403 naming Patient, where it was answered. The same
  for the criteria of a conditional create, update, patch or delete. A token with
  `patient/` scopes for that type is answered, by what its patient's resources match.
- **For five minutes after a start, `/token` refuses an assertion that expires within
  five minutes of the start** (Security, above): 400 `invalid_client`, saying why, with
  `Retry-After`; not counted towards the lockout. A client whose assertions live the
  full five minutes is never refused for this. One with shorter ones is refused until
  five minutes after the start, less their life (four minutes for assertions of one
  minute), and gets its token when it tries again.
- **`/token` refuses a client assertion whose header has no `kid`**, where it verified
  one with the client's key when the client had a single key. SMART has the client name
  the key (`kid` is required in the header), and has the server verify with the single
  key the `kid` names: so also refused now, an assertion whose `kid` two of the client's
  keys carry (the first was used; two under one `kid` of different types, an RSA and
  an EC key, are still told apart by the assertion's `alg`), and one whose `jku` header
  isn't the `jwks_url` registered for the client (the header wasn't read; the keys
  registered verified either way, so nothing was taken that shouldn't have been). All
  400 `invalid_client`, saying which. With a `jku` that is the URL registered, the keys
  are that URL's, also for a client with keys inline too. A client that signs without
  a `kid` must add it (UPGRADING); Inferno's client sends one.
- **Keys fetched from a backend client's `jwks_url` are kept no longer than the
  response's `Cache-Control` says.** They were used for five minutes whatever it said,
  where SMART has the server keep a client's key set no longer than the client's header
  allows: a client that answered `max-age=60` and then took a key out of its set had it
  still verify for up to five minutes. Now `max-age` is the time (less the response's
  `Age`), `no-store` and `no-cache` mean the set is fetched for each assertion, and
  five minutes stays the longest, and the time when the response says nothing. A
  response with `Expires` and no `max-age` isn't kept (the time isn't worked out). A
  client's server that answers `no-store` is now asked for its keys at every token
  request of that client's: one that should be asked less says `max-age`.
- **A client assertion's `aud` must be the token endpoint in its normal form**, the one
  `/.well-known/smart-configuration` shows (`https://fhir.example/token` for a
  `token_endpoint` configured as `HTTPS://Fhir.Example:443/token`). The form configured
  was taken too through 0.32.x, as 0.32.2 said it would be, and since 0.32.3 a warning
  in the log has named each client that sent it; from this version it is a 400
  `invalid_client`. Nothing changes where the endpoint is configured in its normal form.
- **A token endpoint not written `scheme://host/…` is refused at start**: `https:/h`,
  `https:h`, two separators other than `//`, or a `\` anywhere. The URL parser fixes
  these up to the host meant; 0.32.5 to 0.32.x started with them and noted at start
  that 0.33.0 would not. The error says how the URL was read: write it so (UPGRADING).
- **`auth.smart.token_ttl_secs` over 3600 is refused at start**, and over 300 is noted
  there. The setting had no upper bound: a Backend Services token lived as long as it
  said, a day or a year, and a token issued can't be taken back before it expires.
  SMART has these tokens short-lived (SHALL), with an `expires_in` that should not
  exceed 300, the default. A server configured with more than an hour doesn't start
  until the setting is 3600 or less (UPGRADING); its clients ask for a new token when
  theirs expires, as they do today.
- **A token's scope with a query now grants what the query matches, to read and to
  find** (Added, below). It granted nothing: a token carrying
  `patient/Observation.rs?category=…|laboratory` and nothing else for Observation was
  refused (403), and is now shown the patient's laboratory results. An identity provider
  that put such scopes in its tokens gave nothing by them until now (UPGRADING).
  `/.well-known/smart-configuration` listed `permission-v2`, which SMART defines as
  "support for SMARTv2 granular scope syntax", before the server had it; it lists it
  still, now with the support behind it.
- **A search with a chained or `_has` parameter through a type the token's scopes narrow
  with a query is refused** (403, naming the type): what matched would tell of
  resources outside the query. Such a token could search nothing of that type before,
  and other tokens are answered as before.

### Added
- **SMART v2 granular scopes, for a read and a search.** A scope with a query
  (`patient/Observation.rs?category=http://terminology.hl7.org/CodeSystem/observation-category|laboratory`)
  narrows a read of a resource and a search of its type, alone or as a batch's entry, to
  what the query matches. A token's scopes are a union of terms, each (the token's
  patient's compartment, if the scope is `patient/`) and (its query, if it has one): a
  granular `patient/` scope beside a granular `user/` one reaches the patient's
  resources of the first query and anyone's of the second, not the compartment over
  both and not everything. The terms go into the search itself, so totals, pages and
  `_summary=count` are of what the token reaches; a read outside it is a 404, as
  another patient's resource is. What a query may hold: token parameters of the type,
  each with one plain value, joined by `&`, which is what US Core's scopes for Condition
  and Observation are. Anything else grants nothing and the 403 says why. The same holds
  wherever a resource of the type is read or found: one version of it (each judged by
  itself), what a search brings by `_include` and `_revinclude`, what `$everything`
  gathers (its total and pages too), and the match of a conditional interaction or a
  conditional reference. A scope with a query doesn't write, and grants nothing for an
  instance's history yet. The search and the one-resource check are compared with one
  reference model on generated data (`sazare-store`'s differential tests), and the
  README says what is covered.

### Changed
- **The token endpoint has a crate of its own, `sazare-authz`** (the first step of the
  authorization server, design/smart-authorization.md): what answers `/token` for SMART
  Backend Services, the rule for which algorithms a key verifies, and the token
  endpoint's URL moved there from `sazare-server`, with no change to what a client or
  an operator sees. Still one binary. The crate depends on no other of the workspace;
  the server hands it its settings and keeps the route and the lockout. The answers
  are held by the tests and the Inferno group that were put in place before the move
  (`ci/smart_requirements.tsv`; the SMART kit's Backend Services group).

## 0.32.10 — 2026-12-13

### Security
- **A patient-scoped token could write into another patient's record.** A resource a
  `patient/` grant writes had to be in its patient's compartment, and one field naming
  that patient was enough. Types that name patients in several places or in a list
  (Provenance.target, Task.for and .owner, Coverage.beneficiary and .subscriber, Person's
  links, Account.subject (added in 0.33.0; the fix covered it, the note left it out))
  could name another patient too: with `patient/Provenance.c`, patient A's token
  created a Provenance with targets A and B, which then appeared in B's reads, searches
  and `$everything`; an update did the same, and A's token could change or delete a
  resource shared with B. By every way to write (create, update, patch, the conditional
  forms, batch and transaction entries). Now a `patient/` grant writes only a resource
  that is in its patient's compartment and no other's, the content sent and the one
  stored both: otherwise 403 ("… in another patient's compartment too"), noted in the
  audit log (narrowed in 0.33.0: a Bundle entry on a stored one answered 404 or 204, and
  the rule missed absolute URLs and elements outside the compartment's fields; see the
  next version). Reading is as before (a resource in the patient's compartment is theirs to
  read, shared or not). Tokens with such write scopes come from an identity provider
  (`auth.jwt`); `user/` and `system/` grants, API keys and Basic users are not affected.
  Since 0.1.0 for Task, 0.6.1 for the others. Found by Opus's review of the SMART
  authorization design (#236). A test writes each of the four types every way with one
  patient's token and looks at what the other patient finds; without the rule, or with
  it not held to the stored resource, it fails.

### Behavior changes
- **A patient-scoped write of a resource that names another patient too is a 403**
  (Security, above): it was stored.
- **`rest.security` of the CapabilityStatement (auth on) changes** (below): the codings
  carry no `display`; an API key is `text`, not the code `OAuth`; every kind of
  credential configured is listed; and the `oauth-uris` extension is gone (with
  `auth.smart`): a client reads the token endpoint from
  `/.well-known/smart-configuration`, which the security description names.

### Fixed
- **The CapabilityStatement of a server with auth on didn't validate**: under
  `rest.security.service` the display of `SMART-on-FHIR` was written "SMART on FHIR", an
  error to the HL7 validator ("Wrong Display Name"), and Inferno's CapabilityStatement
  test failed for it. Nothing showed it: CI's Inferno run and its validation of
  `/metadata` use a server with auth off, where the section isn't there (found running
  Inferno against a server that requires tokens). The codes now carry no display (it is
  optional, and it was written by hand: "Basic Authentication" for `Basic` too). An API
  key was listed as `OAuth`, which it isn't: it is now text alone ("API key
  (Authorization: Bearer)"), as the binding allows where no code suits. And each kind of
  credential configured is listed, not SMART alone once `auth.jwt` is set. With
  `auth.smart`, the `oauth-uris` extension held `token` alone; its definition requires
  `authorize` too (two errors to the validator, found by the check below on its first
  run), and sazare has no authorization endpoint, so the extension is left out. CI now
  validates `/metadata` of a server with JWT, Basic, an API key, and all three, with the
  pinned HL7 validator (`ci/capability_security.sh`, in the Inferno job); a test holds
  every combination to a code of R4's `restful-security-service` or text, and no display
  (with the display back, or the API key as `OAuth`, it fails).

## 0.32.9 — 2026-12-13

### Fixed
- **A rebuild of the search index could leave out a resource written while it built**,
  until the next write to it or the next rebuild: replaying such writes into the new
  generation, a read of the store that failed was taken for a resource that is gone,
  and removed it (also the rows the rebuild's fill had written), and a write to the new
  generation that failed was logged only; the switch then made that generation the one
  in use. Each is now replayed again with the next batch, and if the last batch, under
  the write gate, still can't, the rebuild ends without switching (as when its fill
  fails): the generation in use, which every write indexed, stays, and the rebuild can
  be run again. A test fails a replay's read once (the new generation holds the write)
  and always (the rebuild ends, the generation in use is kept and finds the write).
  Taking the failed read for a resource that is gone, the write was missing from
  searches; not replaying it again, the new generation held the earlier version; and
  switching all the same, the rebuild did.
- **The dashboard's list asked for one page again and again, without end** (0.32.8),
  when its count was above what the page held: a stored resource that isn't readable
  JSON, or a search index apart from the store. A page found empty went to the last
  page there is, which was the same page. It now goes back only to an earlier page.
  Also from the review of that change: a list closed by Back was opened again by a
  refresh's reading of an emptied page; each refresh wrote the list again, unchanged,
  clearing a selection and moving the row under the pointer; a refresh whose reading
  failed (a 500) replaced the list or the resource shown with the error; and a refresh
  read again while the last reading still ran, one more every 5 s on a slow server.
  Closing a panel now counts as a request of its own, an unchanged list is left as
  is, a failed refresh leaves what is shown, and a refresh doesn't read again while
  the last reading runs. Checked in headless Firefox: the dashboard of 0.32.8 asked
  1,447 times in 2 s for a page of two resources made unreadable, opened the closed
  list again, wrote the list unchanged, showed the 500s, and sent 6 requests for 3
  refreshes of a slow reading; it now asks once, stays closed, keeps the list and
  what was shown, and sends 2. The dashboard's script is now checked in CI: it is a
  file of its own (`src/dashboard.js`, put in the page as before), run by
  `node --test` against a page and a server of the test's own, in a new CI job; a
  test for each of the five, and for an open list and resource following writes.
  On 0.32.8's script the five fail (200 requests in 200 turns for the one page); on
  the script before 0.32.8, the following.

## 0.32.8 — 2026-12-12

### Behavior changes
- **A search during a create, update or PATCH finds the resource by its old contents**
  until the write is done, as a conditional update's always did: every write now stores
  first, then indexes (below), and returns what is stored: the new contents, which
  the search's criteria may not match (found by `family=Old`, a body whose family is
  New). It found it by the new contents and returned the old (a create: not at all,
  though the total counted it). For a moment only; the answer once the write is
  answered is unchanged.

### Added
- **What held the store's lock when a write answered 500 "database is locked"** (fixed
  in 0.32.7) is identified, by elimination: the server opens the store with one write
  connection, so it was a reader, the server's own or that of the backup taken
  alongside the writes (`sazare-server backup`, a process of its own). A read-only
  connection whose two copies of the WAL-index header disagree (a writer is updating
  them) takes the write lock for a moment to read them again, and a write begun
  deferred that had read first was refused at once. A test reads through eight
  read-only connections while updates, each reading its version first, run for 3 s,
  each required to have written; begun deferred, it fails on most local runs with the
  error CI saw, and with no readers it never did in the runs tried.

### Fixed
- **Two writes to one resource at once could leave the search index holding an earlier
  version, or none, until the next rebuild**, while the store held the later one: a
  delete and a PUT that made the resource again (it was then missing from searches), a
  conditional update or delete and an update by id, a batch's write and another, and
  the index put back after a lost compare-and-swap. Each write indexed what it had
  written, and the two writes' store and index steps could come in different orders.
  Nor did a restart put it right, once the index had marked the point it matched (each
  minute, and at a stop). Every write now writes the store, then indexes what the store
  holds, read under the index's lock (`index_as_stored`): the last write to take the
  lock indexes the last version stored. A write indexes only what the store holds: the
  per-resource index helpers are private to the handlers (a rule kept by the code, not
  enforced: the index's own methods stay public). `$import` indexes what it prepared
  where the store still holds what it wrote, else what the store holds. A test pauses
  each kind of write (a delete, a conditional delete or update, an update, a PATCH, a
  batch's update or delete, a transaction, an `$import`) between its store and index
  writes while another write stores a later version, checks that the two met (the
  paused write still waiting when the other is answered), then searches: the index
  holds the later one. A delete
  then a PUT, and a conditional update then an update, failed it before; reading the
  store outside the index's lock fails it for each kind but `$import`, and `$import`
  indexing what it prepared regardless fails it for that one, and a transaction indexing
  what it read before the pause fails it for a transaction. The test of writes at
  once also searches each round's resource by its names. Reported by an outside review.
- **A write the search index couldn't take was missing from searches until the next
  rebuild**, even after a crash and restart: a failed write to the index, or (since the
  index follows the store, above) a failed read of the store, was logged as a warning
  only, and the next mark of the point the index matches (each minute, and at a stop)
  moved past it, dropping the store's record of the change. Such a resource is now
  noted, indexed again by the next write to it or by the next mark, and the mark doesn't
  move past it while it is left (it says so in the log, each minute); a rebuild's switch
  indexes it in the new generation too. A test fails a write's index step, and the
  mark's next try: the mark leaves the point and the change where they were, and the
  next mark indexes it. Retrying nothing, holding nothing back, or noting nothing, it
  fails. Reported by an outside review.
- **A batch's PUT without `ifMatch`, and a conditional update creating under its body's
  id, answered 500 when another write to the resource came at the same moment**: each
  wrote the version it had computed without checking it was still the next, and the
  second write's history row clashed with the first's. The batch's PUT now writes
  against the version it read, reading again when another write came first, as an
  update by id does; the conditional create only while nothing is stored under the id,
  else 409, as when the id named an existing resource. A test sends two of each at
  once, paused between reading and writing: both batches' PUTs stored one after the
  other, one create and one 409. Writing unchecked, each answered a 500. Reported by an
  outside review.
- **A search index built by 0.15 or earlier (v1, used until its rebuild to v2 finishes)
  could keep a resource's full-text key without its text** when a stop came between the
  two deletes of the resource's removal, or of clearing the index: the key was still
  counted as text, and never found. Both deletes are now one transaction. A test
  refuses the key's delete and checks that the text is still there and found; deleted
  apart, the text was gone with its key left.
- **The dashboard's open list of a type, and an open resource, didn't follow writes
  made after they were opened**: the auto-refresh (every 5 s) updated the counts and the
  activity only, so a deleted resource stayed listed until the list was opened again,
  while the count went down. Each refresh now reads the open list again (the same
  page; one emptied by deletes, the last page there is), and the open resource: its new
  contents, or, deleted, a note saying so above what it last held. Checked in headless
  Firefox: a delete leaves the open list and its count, an emptied second page goes
  back to the first, an update shows, a delete is noted. The dashboard as it was fails
  the list's checks, and without reading the resource again, the resource's. These
  checks are a script outside the repository, not in CI: no browser runs there
  (reworded in 0.32.9; 0.32.8 said "the resource's (no browser runs in CI)").

## 0.32.7 — 2026-12-11

### Behavior changes
- **`/health` and the metrics say an index rebuild is over at its switch.** They said
  "rebuilding" (and `sazare_index_rebuild_active` 1) for a moment after the new
  generation was in use and writes had resumed into it; they now say it is over at the
  switch, under the write gate, so a write answered before "rebuilding" stopped being
  said was made before the switch. The rebuild still ends (and another may begin) only
  once it has finished. A test sends `$reindex` with no pause for 10 s and checks that no
  rebuild fails, no generation is built twice, and searches answer
  (`reindex_again_test`); ending the rebuild at the switch let a second begin beside
  the first, and fails it.

### Added
- **A test of writes, index rebuilds, a backup and a stop at once**
  (`all_at_once_test`). Each was tested alone; together, with resources made, deleted
  and made again, others written once, and seeds deleted or changed after a rebuild had
  read them (each once, so no later write repairs them; counted, in rebuilds that then
  switched): after a restart every write answered 2xx is there, the index agrees with the
  store resource by resource, the stop was clean and the rebuild it met (begun) removed;
  the backup, taken while writes are answered (counted), starts as a data directory of
  its own, passes `sazare-server check`, and holds one moment's copy: every write
  answered before it began, none sent after it ended, each writer's writes up to one
  point, and every write answered before one it holds was sent. Shown to fail when the
  rebuild doesn't replay the writes made while it ran (even only the last few, at the
  switch, or only the deletes), when the backup copies the file instead of
  `VACUUM INTO` (the WAL left out), when the stop isn't recorded as clean, and, for the
  test's own checks, on a backup taken after the writes it was checked against and on
  one writer's writes held as they stood earlier than the others'.
  Conditional writes too: a conditional create or update of a new condition creates, one
  sent again and a conditional update each match the one resource their condition made,
  also when it was made during a rebuild that has switched since (counted, the stop
  waiting for it), and a condition never matches two, after the restart or in the
  backup; shown to fail (a conditional write making a second resource at once) when the
  rebuild doesn't replay the writes made while it ran, and when a conditional update
  that creates leaves the index out. A match counts as across a switch only when the
  server's own answers bound it: made after the rebuild had read its first batch, and
  before it switched, and matched by a request sent after it switched and answered
  before the next one switched. Conditional deletes too: each answers 204 and leaves nothing under the
  id (410) or found by the condition; the condition, made again, then matches only the
  resource made again, also when the delete went through a rebuild's replay (counted);
  shown to fail when a conditional delete leaves the index entry, when one with a match
  answers 204 doing nothing, and when the replay leaves a deleted resource's rows (a
  second match, 412). Conditional creates in a transaction too (`ifNoneExist`, the store
  written before the index): conditions made by one and conditions sent again in one
  match across a switch (each counted), made either way and sent again either way;
  shown to fail when a transaction's index writes are left out of the rebuild's journal
  (a conditional update then makes a second resource). Conditional patches too (a JSON
  Patch of the family, by the condition): each matches the one resource made, also
  across a switch (counted), and the patched family is what is then found; shown to fail
  when a conditional patch leaves the index out. Shown to fail, too, when an update lets
  the write gate go between its index and store writes, even for a millisecond (the
  switch replays the store as it was: the update is then missing from searches). The
  conditional writers stop at 900 conditions, under a rebuild's first batch whatever
  their pace.
- **A test of writes to one resource at once** (`test_writes_at_once_to_one_resource_lose_none`):
  PATCHes, conditional PATCHes, conditional updates, updates with If-Match, and updates
  and PATCHes by id against conditional updates, eight at once, ten rounds each. Each
  answers 200 or the loss of the race (412, or 409 after the retries of a write by id
  without If-Match); those answered 200 made the versions 2 to 1 + their count, one
  each, and each version holds its write (a PATCH's: the version before it, and its own
  name). Shown to fail when the conditional update, the PATCH or the update writes
  without its compare-and-swap, and when a PATCH that lost the race writes what it made
  of the old version under the new number instead of patching the new one. A hook only tests build
  with (`test-hooks`) pauses a write after it read its version, so that the writes
  meet there.
- A test that a conditional update matching nothing, its body naming a deleted id,
  creates the resource again under it with its versions going on from the delete's.
- A test that a reference to a conditional create's `fullUrl`, in a transaction, names
  the resource its `ifNoneExist` found, or the one it made.

### Fixed
- **A write could answer 500 "database is locked" under load**: a create (by POST, or a
  PUT of an id not there), a delete, an update or PATCH, a conditional write, a
  transaction Bundle. Each began its transaction deferred and read first (a
  compare-and-swap reads the current version); when another connection held the
  store's write lock at that moment, SQLite refused the upgrade to a write at once
  instead of waiting (`busy_timeout`, 5 s), as it does to keep two readers from waiting
  for each other. Seen once in CI, a DELETE during writes, index rebuilds and a backup
  (`all_at_once_test`). Every write transaction, the store's and the search index's,
  now begins IMMEDIATE: it takes the write lock first, waiting for it. A test holds the
  lock from another connection for 300 ms during each kind of write, each on a resource
  of its own and each required to have written; begun deferred, all but the plain
  write (which writes first) fail as in CI. The index's writes each began with a write,
  and waited already, all but the v1 index's full text, which looks its key up first
  (corrected in 0.32.8; 0.32.7 said "The index's writes each began with a write"). A
  conditional update that creates writes first too. A write answered 500 is logged with
  how long the request took, waits for the write gate and locks included.

### Changed
- Every write of a resource to the search index takes the write gate (held shared) as an
  argument, so a write path that lets the gate go before its index write doesn't
  compile (the type holds it to the index write; holding it across the store write
  too is the code's). Held across both writes, store and index, an index switch never falls
  between them; let go between them, a switch could mark the index as matching the
  store up to a write it doesn't hold yet, a resource then missing from searches after
  a crash until the next rebuild. (No write path did; nothing changes in behavior.)
- The README's build from source uses `cargo build --locked --release`, and the examples'
  `cargo run --locked -- start`, as CI, the release and the Docker image do.

## 0.32.6 — 2026-12-09

### Changed
- **CI (the MSRV check too), the release and the Docker image build with `--locked`.** A
  `Cargo.lock` not brought along with a version change (v0.32.5's release commit missed
  one crate, found by hand) was rewritten silently and passed; it now fails the build.
  CHANGELOG 0.32.5 and UPGRADING's "To 0.32.5" now say "a `\` anywhere else": three or
  more `/` and `\` after the `:` are refused, not noted (reworded in 0.32.6).
- **The README's `docker run` example names `0.32`**: it said `0.27`, left behind by every
  minor release since. CLAUDE.md lists what a release commit changes, this included, and
  a test fails a commit whose README names another version than `Cargo.toml`.

## 0.32.5 — 2026-12-09

### Security
- **A token endpoint refused at start is shown only if every character is allowed.** A
  URL that doesn't parse is shown whole only when all of it is ASCII letters, digits and
  `-._~/` (`sazare/token`); 0.32.4 showed one holding no `:`, `@` or `%`, so a full-width
  `：` and `＠` (`https：//u：pw＠h/token`) or a `:` left out (`https//h/token?key=…`)
  showed the secret. Otherwise the message says what kind of parse error it was, in
  sazare's words, not the URL parser's (which might quote the input one day). A URL with
  another scheme is named by it only for well-known ones (`ftp`, `ws`, …): a scheme can
  be any letters. A URL with a query or fragment is shown up to the `?` or `#` only when
  every character before it is allowed too (`:` besides), after the tabs and spaces the
  parser drops are removed; 0.32.4 showed that part whatever it held, control characters
  (an ESC for the terminal) and full-width ones included.

### Behavior changes
- **A token endpoint written with no host stops sazare from starting.** `http:///token`,
  or any three or more of `/` and `\` after `http:` (`http:\\\token`), was read by the
  URL parser as host `token` and published as `http://token/` since 0.32.1, which
  normalized it: not the host meant. Three or more can't be told from a host left out,
  so `https:///fhir.example/token`, which reached `fhir.example`, stops sazare too: write
  it `https://fhir.example/token`.
- **A token endpoint fixed up to the host meant is noted at start.** `https:/h`,
  `https:h` and a `\` anywhere else (for a `/`; three or more `/` and `\` after the `:`
  are refused, above) are read by the URL parser as the host and path meant
  (reworded in 0.32.6; 0.32.5 said "a `\` anywhere"), and have worked since 0.32.1; 0.32.x
  goes on starting with them, with a warning that 0.33.0 will refuse them.
- **`sazare-server check` prints the warnings `start` gives about the configuration**
  (on stderr, before its result): this one, and the others, such as data found in its
  old place or profiles read from the working directory. Its exit code and stdout are
  unchanged.

## 0.32.4 — 2026-12-09

### Security
- **A token endpoint refused at start is shown only in forms that can't hold a secret.**
  0.32.3 hid the authority of a URL that doesn't parse, but a secret can be written in
  more ways than can be found: a `/` in the password (base64) ended the authority there,
  showing the rest, and a broken `://` (`https:/`, `https:\`) with `%40` hid the `@`,
  showing it all. Now what is shown is allowed, not cleaned: a URL that doesn't parse is
  shown only without `:`, `@` and `%` (`sazare/token`), else only the parser's reason
  (`invalid port number`), which never quotes it; one that isn't http(s) by its scheme;
  one with credentials not at all; one with a query or fragment up to the `?` or `#`
  (an API key may follow). (Narrower than it reads, corrected in 0.32.5: leaving out
  `:`, `@` and `%` was a list of what to hide, not of what to show, so a full-width `：`
  and `＠`, or a `:` left out before a query's key, showed the secret; and the part before
  a query or fragment was shown whatever it held, control characters and full-width ones
  included.)

### Fixed
- The warning naming a client that still uses the token endpoint as configured is
  written only when a token is issued, not for an assertion then refused (a wrong `sub`,
  a replayed `jti`), and gives the `aud` sent and the one expected.

## 0.32.3 — 2026-12-09

### Security
- **A token endpoint that doesn't parse is shown without its authority.** 0.32.2 hid a
  URL only when it held an `@`, so credentials written another way (`%40`, a full-width
  `＠`), which make the URL unparsable rather than credentials, were shown in the start
  error. Past `://`, the authority is now written `…` (`https://…/token`); without
  `://`, a value with an `@` is not shown. A URL that does parse with credentials is
  refused as before, without showing it. (Narrower than it reads, corrected in 0.32.4: a
  `/`, `?`, `#` or `\` in the password ended the authority hidden, showing the rest, and
  a broken `://` with `%40` showed it all.)

### Added
- **A warning names each client still using the token endpoint as configured.** An
  assertion accepted only because its `aud` is the form configured (accepted through
  0.32.x, refused from 0.33.0) is logged with its `client_id`.

## 0.32.2 — 2026-12-09

### Security
- **A token endpoint with credentials is refused without showing them.** 0.32.1 refused
  `https://user:pass@…` but, when the URL also had a query or fragment, another scheme
  or didn't parse, said why with the URL in full, credentials included, on stderr. A
  URL with an `@` is now never written in the message, and credentials are checked
  first.

### Fixed
- **A client keeping the token endpoint as configured goes on working.** 0.32.1 compared
  an assertion's `aud` with the endpoint's normal form only, which refused clients that
  kept the value 0.32.0's discovery showed (the form configured). Both are accepted
  through 0.32.x; 0.33.0 accepts only the normal form (reworded in 0.32.3; 0.32.2 said
  "until 0.33.0"). Discovery and the CapabilityStatement show the normal form.
- The message refusing a token endpoint names it as configured, not in its normal form
  (`HTTPS://Fhir.Example?/token`, not `https://fhir.example/?/token`), so it can be found
  in the configuration.
- serde 1.0.229, yanked, is replaced by 1.0.230 (`cargo audit --deny warnings` in CI
  refused it).

## 0.32.1 — 2026-12-08

### Behavior changes
- **A token endpoint with a query, fragment or credentials stops sazare from starting.**
  `/token` added to an issuer such as `https://fhir.example/?a=b` landed in the query
  (`https://fhir.example/?a=b/token`) and was published as a valid URL; credentials
  (`https://user:pass@…`) would be shown by discovery, which anyone may read.
- **The token endpoint is published and compared in the URL's normal form.**
  `HTTPS://Fhir.Example:443/token` is `https://fhir.example/token`, in discovery, the
  CapabilityStatement and the `aud` a client's assertion must name. The normal form is the
  WHATWG URL's, wider than case and port (UPGRADING lists it; this sentence added in
  0.32.2).

## 0.32.0 — 2026-12-08

### Behavior changes
- **`/.well-known/smart-configuration` says what sazare does, nothing guessed.** With
  `auth.smart` (its own `/token`): the token endpoint, `client_credentials`,
  `private_key_jwt`, the signing algorithms `/token` verifies (read from the same list:
  RS*/PS*/ES256/ES384/EdDSA; it listed four), the scopes the clients may be granted, and
  `client-confidential-asymmetric`, `permission-v1`, `permission-v2`. It no longer lists an
  authorization endpoint (`<issuer>/authorize`, guessed, or a text that wasn't a URI),
  `launch-standalone`, `client-confidential-symmetric`, `authorization_code`, `code` or
  PKCE, none of which sazare does. It also leaves out `code_challenge_methods_supported`,
  though SMART App Launch 2.2 lists it as required (PKCE, for an authorization flow
  sazare doesn't have), and `scopes_supported` when no client is registered. Without
  `auth.smart` it is **404**: sazare can't vouch for an identity provider's capabilities;
  an operator who wants SMART clients to find the provider's configuration at this
  server's base serves it there (a reverse proxy; README). Found by Opus's review.
- The CapabilityStatement's `oauth-uris` names only `/token`'s URL (with `auth.smart`): no
  `<issuer>/authorize` or `<issuer>/token` guessed. It named `<base>/token` when `/token`
  checked assertions against `<issuer>/token`.
- **config.yaml:** `auth.smart` needs its token endpoint's URL (`auth.smart.token_endpoint`,
  or `auth.jwt.issuer` + `/token`), an absolute http(s) URL: without one `/token` refused
  every request, and `issuer: sazare` made `sazare/token`. A trailing `/` of the issuer is
  no longer doubled (`https://fhir.example//token`).
- With Basic credentials, a link followed from another site (a top-level navigation)
  opens only the dashboard's pages (`/`, `$browse`, `/ui/…`); one to the API is refused
  (403). A page could send the browser to `/$export`, a synchronous export of everything,
  again and again (the answer went to the user, not the page, but the load didn't). Found
  by Opus's review of 0.31.0.

### Docs
- UPGRADING (To 0.31.0): a Backend Services client's assertion must carry `aud`.
- README: a current limit, `/ws` reads credentials only from the `Authorization` header
  for now, so a browser page with a bearer token can't open it (not a promise: another
  way may be added).
- CLAUDE.md: when a release may be tagged with a check failing (an expectation gone
  stale, no test failing), as v0.30.1 was.

## 0.31.0 — 2026-12-08

### Security
- **A JWT without `aud` (or without `iss`, when `auth.jwt.issuer` is set) is refused.** The
  claim was compared when a token carried it, and a token leaving it out passed: a token
  issued for no service in particular, or for another by an identity provider that leaves
  `aud` out, was accepted, though 0.30.0 requires `auth.jwt.audience` so that a token is
  for this server. The client assertion at `/token` likewise must carry `aud`. Found by
  the new test of each kind of key.
- **A token whose header names critical extensions (`crit`) is refused**: RFC 7515 says a
  recipient that doesn't understand one MUST refuse the token; the library ignored the
  header. Found by Opus's review.
- **A JWK not meant to verify verifies nothing**: `use` other than `sig`, or `key_ops`
  without `verify` (RFC 7517), for access tokens and client assertions alike.

### Behavior changes
- **config.yaml: what may stop sazare from starting.**
  - `auth.jwt` setting two of `secret`, `public_key_file` and `jwk_url`: one was used
    (`jwk_url`, then `secret`, then `public_key_file`) and the other not read, so tokens
    `/token` signed with the secret failed beside a `jwk_url`.
  - `auth.smart` without `auth.jwt.secret`: `/token` signs with it, and answered every
    request 500 without it.
  - `auth.jwt.public_key_file` is read at start: a file missing or holding no public key
    stopped no start and answered every token 500.
- When `auth.jwt.jwk_url` can't be reached, a token is answered **503** (`transient`,
  saying the keys can't be had now), not 500 "storage error". It isn't counted as a failed
  login any more (nor is an unreadable key file's 500): while the identity provider was
  down, ten requests from one address in a minute locked it out (429), valid tokens and
  all, and behind a proxy every user shares its address. The log says the credentials
  couldn't be decided, not that they failed. Found by Opus's review. A string that isn't a
  JWT is judged before any key is fetched (401, counted), so a guessed API key is counted
  whether or not the identity provider answers.
- When `jwk_url` can't be reached, the keys fetched are used while younger than a day
  (they were dropped once 15 minutes old): only a token whose `kid` they don't have is
  503. A failed fetch isn't tried again for 30 seconds. One fetch runs at a time: requests
  arriving meanwhile use the keys held or wait for it (each fetched for itself, so a slow
  IdP was asked once per request, and tokens with made-up `kid`s multiplied the requests).
  A key set with no key that verifies signatures (`{"keys": []}`) is a failed fetch, not
  a replacement of the keys held. The log says when fetching starts failing and when it
  works again (not on every request), and `/metrics` has `sazare_jwks_age_seconds`, the
  age of the keys in use. Found by Opus's review.
- `exp` and `nbf` have 60 seconds' leeway, stated (the library's default, left implicit).
- A refusal for want of a scope names the token's granular scopes (a query on the scope,
  `patient/Observation.rs?category=…`) that would have allowed it, and says that sazare
  doesn't evaluate them, so they grant nothing (it said only which permission was needed):
  a request refused at the door, a Bundle entry, a conditional interaction (which needs
  `s`), and a PUT that would create (which needs `c`).

### Fixed
- A JWK from `auth.jwt.jwk_url` without `alg` was taken as RS256: an EC key's tokens
  (ES256) were all refused. The algorithms a key verifies now follow from its type, as for
  a Backend Services client's key (one rule for both), narrowed to its `alg` when it names
  one: RS*/PS* for RSA (PS256 was refused), ES256/ES384 for EC, EdDSA for Ed25519.
  `public_key_file` takes an EC or Ed25519 key, or a certificate, too (RSA only before).
- The authorization matrix checks a Basic user too (an operator, like an API key).

### Checks
- Inferno's US Core runs: tx.fhir.org's two refusals ended by 2026-12-07T23:08Z (a request
  over 10 MB without a client-side cache, #136; the CDC Race & Ethnicity code system sent
  as a tx-resource). Every test they failed or skipped passed, in v7 and v8, so CI failed
  on their entries as stale, the release commit of 0.30.1 among the runs. The entries are
  gone: every test passes but the TLS test (HTTPS). The offline validation of what the run
  validated stays, as a check apart from any terminology server.

## 0.30.1 — 2026-12-08

### Security
- **Basic credentials from another page are refused whatever the method, a WebSocket
  included.** 0.30.0 checked writes only: a page on another site opened `/ws` with the
  browser's cached Basic credentials (101; CORS doesn't apply to a WebSocket) and, by
  `bind`, learned whether a Subscription existed and when its resources changed; a GET
  from another site started `$export` jobs (202). Now a request with Basic credentials
  passes only from no browser, the dashboard's own origin (`same-origin`) or the user
  (`none`), or as a top-level navigation (`GET`, `Sec-Fetch-Mode: navigate`,
  `Sec-Fetch-Dest: document`: a link to the dashboard from elsewhere); a browser without
  Fetch Metadata is judged by `Origin`, which must name this server's host. Found by
  Opus's review of 0.30.0.

### Fixed
- A refused API key or user says what to write: `key_sha256` (or `password_hash`), or to
  remove the plaintext line when both are there; it said "set exactly one of key,
  key_sha256", naming a form no longer read. The Docker command in it names the image of
  the running version (`ghcr.io/fu-foo/fhir-sazare:<version>`), and CI runs `auth
  hash-key`, `hash-password` and `new-api-key` in the image as written there.
- README: the configuration is read with serde-saphyr (it said serde_yaml).

## 0.30.0 — 2026-12-07

### Security
- serde_json 1.0.157 (RUSTSEC-2026-0649, published 2026-12-06: deserializing a `RawValue`
  from a map skipped JSON validation; axum turns on `raw_value`).
- **A key or password written in plaintext in config.yaml is refused** (`key:`,
  `password:`): sazare doesn't start, and says how to write it hashed (`key_sha256` from
  `sazare-server auth new-api-key`, or `auth hash-key` for a key to keep; `password_hash`
  from `sazare-server auth hash-password`, with the Docker form). They were accepted with
  a warning, so any copy of the file (a backup, a repository, a ticket) held a working
  credential.
- **An HS256 secret (`auth.jwt.secret`) shorter than 32 bytes is refused**: RFC 7518 asks
  for at least 256 bits for HS256.
- **A write with Basic credentials from another page of the same site is refused.** A
  browser resends Basic credentials it has cached, on a request any page triggers; sazare
  refused such a write only when the browser marked it `Sec-Fetch-Site: cross-site`. A
  page on another port of the host (a development server on `localhost:3000`) or another
  subdomain is `same-site`, and its write went through: a no-cors POST without
  Content-Type (no preflight, read as JSON) created a resource. Now a write with Basic
  credentials passes only with no `Sec-Fetch-Site` (not a browser), `same-origin` (the
  dashboard) or `none`. Found by Opus's review of #180, whose README text this replaces.
- **What only credentials may read is kept away from apps.** Apps are served without
  credentials, every file below each subdirectory of `apps.dir`: with `apps.dir: ""` or
  `"."` beside `data/`, `GET /apps/data/resources.sqlite` answered the whole database, and
  `sazare.run.json` its control token, to anyone, with `auth.enabled` on; `sazare-server
  backup apps/myapp/bk`, or `SAZARE_LOG_FILE` there, did the same after start. One list
  (`ServerConfig::private_paths`: the data directory, its databases wherever they are, the
  config file, the TLS key, the log file and the one before it) is now kept from apps
  three ways: an `apps.dir` holding one is refused at start, `backup` refuses a directory
  under `apps.dir` (and any while `apps.dir` is set but missing: it can't be compared, and
  the backup could create it), and no app or `/ui` file that is one or below one is served (404).
  "Under" is judged by file identity (device and inode; on Windows, volume and file
  index), up from the deepest part that exists, so letter case on a file system that
  ignores it, symlinks and Windows' path forms don't decide. CI's Windows job runs these
  tests. Found by Opus's reviews.
- Every answer says `X-Content-Type-Options: nosniff`; the dashboard (`GET /`) has a
  Content-Security-Policy that loads nothing from another origin (scripts, styles,
  images, connections, plugins, form targets) and can't be framed (`frame-ancestors
  'none'`); a static app (`/apps/`, `/ui/`) can't be framed by another site
  (`frame-ancestors 'self'`). There were none. The dashboard's own inline script and
  styles stay allowed: the page is written that way.
- **`auth.jwt.audience` is required when JWTs are verified, `auth.enabled` or not** (`secret`,
  `public_key_file` or `jwk_url` set): sazare doesn't start without it. Without one, a
  token's `aud` wasn't checked, so a token the same identity provider issued for another
  service was accepted here. Set it to what your identity provider puts in `aud` for this
  server (sazare's own `/token` puts it there already).

### Fixed
- A browser app on another origin can read `Location`, `ETag`, `Last-Modified`,
  `Content-Location`, `Retry-After`, `X-Progress` and a 401's `WWW-Authenticate` (CORS
  `Access-Control-Expose-Headers`).
  It could read only the safelisted headers, so it couldn't learn the id of a resource it
  created, its version, or where to poll a `$export`.

### Behavior changes
- **A text setting left empty, or written `""` where empty means nothing, is refused in
  config.yaml.** Left empty (`host:`, `data_dir: ~`, `level: null`, a list entry's
  `name:`), serde_yaml read it as text — the empty string, "~" or "null" — so `data_dir:`
  became the config file's own directory and `host: null` a host named "null". Written
  `""`, it loaded and failed later or meant something unseen (a key named nothing, the
  current directory, `apps.dir` the config file's directory served to anyone). Each
  setting where empty means nothing (names, ids, URLs, scopes and events, the host, the
  data directory and its files, the log level, the TLS files, `apps.dir`, the JWT's
  issuer, key file and JWKS URL, the token endpoint, a client's JWKS URL, a default
  profile) is refused either way, by name; an empty header value and `ig.dir: ""` (its
  default, the config file's directory) still load. The hint says to give it a value, and, where the setting
  has a default, that the line may be removed instead. A section, list or map written
  empty is still its defaults.
- **A body without `Content-Type` is a 415**: a create, update, patch, `$import`, a Bundle
  or a `_search` form must say what it is. It was read as JSON, which made it a request a
  browser sends from any page with no preflight (the CSRF route closed in #181 for Basic
  credentials; this closes the way in). A script that sends JSON with `curl -d` adds
  `-H 'Content-Type: application/fhir+json'`. A request without a body needs none. A form
  (`application/x-www-form-urlencoded`) is taken only as a `POST _search` body: a JSON
  resource sent with a form's type, another simple request, was created.
- **`$validate` takes `profile` and refuses anything else.** It read only `profile` from
  the URL and the Parameters body, and dropped the rest: `mode=delete` (or create,
  update), a second `profile` or an unknown name were answered as if they weren't there.
  Now each is a 400 that says so (`mode` is not supported: `$validate` checks the
  resource as a write would). An empty value, `_format` and `_pretty` are as before.

### Checks
- config.yaml is read with serde-saphyr; serde_yaml (deprecated, on the unmaintained
  unsafe-libyaml, RUSTSEC-2024-0449) is gone. `tests/config_yaml_test.rs` holds the new
  reader to what serde_yaml made of 1,197 files: the examples, the README's, YAML's edges,
  and, counted rather than chosen, every place of three configurations that fill every
  section (`full.yaml`, `full-rs256.yaml`, `full-jwks.yaml`: the JWT by secret, by key
  file, by JWKS, and a client's own JWKS; a list with two entries) written empty, `~` and `null`, every list and map
  emptied, every text place given `yes`, `0123`, `1.50`, `0x1F` and `.inf`, and every
  number place `"8080"`, `8_080` and `0o17`. `ci/yaml-baseline`, outside the workspace with
  its own lockfile, writes those files and serde_yaml's record. Each reads to the same
  `ServerConfig` or is refused as before, but for two kinds, each admitted by a rule with
  why: an empty text setting (under Behavior changes), and `.inf` inside a client's
  `jwks`, which serde_yaml turned into `null` silently. The reader is set to serde_yaml's
  readings (YAML 1.2 booleans, no `_` in numbers, leading zeros as strings); a section,
  list or map written empty is empty at every level. An error's hint names the setting
  from the file's lines, a list entry's with its index, and leaves out the reader's advice
  to Rust code.
- CI's `audit` job fails on any advisory warning (`cargo audit --deny warnings`) not
  listed in `.cargo/audit.toml` with why: `pin-project-lite` 0.2.18 was yanked and stayed
  so, a warning no one read (updated to 0.2.19). Listed, as unmaintained with no
  vulnerability reported, each to be replaced in a change of its own: chrono
  (RUSTSEC-2026-0543), and unsafe-libyaml through serde_yaml (RUSTSEC-2024-0449), since
  gone with serde_yaml (above) and taken off the list.
- STABILITY.md names, for each REST promise, what checks it in CI (the REST comparison's
  case groups, the search comparison, the tests by name); a promise with nothing named is
  a defect of that page. Three promises had nothing behind them, and now do:
  `$validate` over HTTP (`test_validate_operation`), a Subscription's rest-hook delivery
  end to end (`test_rest_hook_subscription_delivers`), and `_count`'s cap of 1000 with
  more than 1000 stored (`test_count_is_capped_at_1000`; the test named for it had 123).
  Each fails with what it guards broken. CLAUDE.md lists the REST comparison among the
  checks a change meets.

## 0.29.0 — 2026-12-07

### Behavior changes
- **A resource's history takes `_since`, `_at` and `_count`, and refuses anything else.**
  They were all ignored: `_count=1` answered every version (http.html: the server "cannot
  return more"), `_since` and `_at` filtered nothing, `_bogus=1` was a 200. Now `_since`
  keeps the versions made at or after its instant (an instant with a time zone),
  `_at` the versions current at some point in its period, and `_count` pages the history
  (`next` and `previous` links, `_offset`, `total` the whole count). Each may appear once
  ("SHALL NOT appear more than once"); another parameter, `_list` included, is a 400. An
  empty value is no parameter, as in a search.
- **A conditional update, patch or delete with one match is made against the version its
  criteria found**; a write to it in between is a 412 ("changed after the criteria matched
  it"). The update read the version again after the search and wrote it without a
  compare-and-swap: one racing another write to the match could answer a 500 (two writes
  of one version; 2 of 3 runs of the new test, before), or replace what its criteria no
  longer matched. The delete deleted whatever was there. A conditional create (no match)
  is not made atomic: STABILITY.md says so.
- **A search parameter with an empty value is ignored.** search.html: "Empty parameters are
  not an error - they are just ignored by the server". `family=` matched only a family
  equal to nothing, so none; `value-quantity=` and `_count=` were a 400. Now each is as
  if absent. A conditional create, update, delete or patch whose parameters are all empty
  holds no criterion, so it is refused (400), not matched against everything. A name with
  no `=` at all (`?family`) is still a 400 (0.28.0): a body sent without Content-Type that
  isn't a form reads as such a name, and must not become a search for everything.

### Changed
- The CapabilityStatement says `conditionalRead: not-supported` for every type (it said
  nothing): If-None-Match and If-Modified-Since are answered with the resource, no 304.
- STABILITY.md writes down sazare's answers where the specification leaves a choice: a
  body refused for what it holds is a 400 (422 only for a JSON Patch that can't apply or
  changes the id); a delete is a 204; a conditional reference matching nothing is a 412.
  Not promised (What is not covered): no 304 for a conditional read (one may be added),
  and a body without Content-Type read as JSON.

### Checks
- The REST comparison, milestone 2 (design/http-compare.md, §7–8): 101 cases. Added: a
  resource's history (order, deletes, `_count`, `_since`, a parameter twice, an unknown
  one), type-level history, a history Bundle POSTed to [base], `Prefer: return=minimal |
  representation | OperationOutcome`, HEAD on a search, If-None-Match on a version, and
  the CapabilityStatement checked against the answers (`updateCreate`, the conditional
  interactions, `patch`, `history-instance`, `history-type`, transaction, batch): what it
  says sazare does, the cases show it does, and the reverse. sazare's record now holds what
  each case left behind as well as its status and issue code.
- REST answers are compared with the specification and HAPI FHIR (CI's `http` job,
  `ci/http_compare.py`, design/http-compare.md): 87 cases at first (create, read, vread, HEAD,
  update, patch, delete, each conditional interaction, search by GET and POST, content
  negotiation, transaction and batch), each with its status, issue code and what it
  left behind. `ci/http_reference.py`, written from http.html, search.html and
  bundle.html, holds the answers the specification allows and the sentence that allows
  them, and 9 readings where it says two things or nothing. sazare's answers must be
  among them and as recorded (`ci/http_sazare.json`: a change of status or issue code is
  a reviewed diff); HAPI's differences are listed with why, and one that no longer
  occurs fails. A ratchet (`ci/http_baseline.json`) keeps the count. HAPI's settings that
  change REST answers are written out in `ci/hapi/application.yaml`.

## 0.28.0 — 2026-12-06

### Added
- **Conditional patch**: `PATCH /{type}?params` patches the one resource the search
  finds, as `PATCH /{type}/{id}` does (If-Match, validation, 422 for a patch that can't
  apply); none is a 404, several a 412. It was a 405 with no body. http.html (patch):
  servers with PATCH and conditional update SHOULD support it. The match is a search as
  the caller, so it needs `s` and sees only what the token may see, as a conditional
  update's does.
- **The CapabilityStatement says `updateCreate: true`**: a PUT to an id with nothing
  stored creates it (a patient-scoped token's doesn't), which the statement left out.

### Behavior changes
- **A PUT's body carries the URL's id; with none, a 400.** `PUT /Patient/x` with a body
  that had no `id` was stored as `Patient/x` (201 or 200). http.html (update): "If no id
  element is provided, or the id disagrees with the id in the URL, the server SHALL
  respond with an HTTP 400". The same for a PUT entry in a transaction or batch. A
  conditional update's body may still leave the id out, as http.html allows.
- **A transaction that names one resource twice is a 400.** Two PUTs of one id stored two
  versions, the last one winning; a PUT and a DELETE of one id did both. http.html: "If
  any resource identities … overlap in steps 1-3, then the transaction SHALL fail". This
  counts PUTs and DELETEs, and the resource a conditional create found against them. Two
  conditional creates with one condition are refused too, whether they find something or
  not: finding nothing, both were created, the duplicate the condition was there to
  prevent (http.html says nothing of it; HAPI FHIR refuses two such entries sent without a
  `fullUrl`). Two conditions that find one resource still answer 200 each. HAPI FHIR
  (8.12), sent the same requests, answers 400 to a PUT with no id and to two PUTs of one
  id, and lets a PUT and a DELETE of one id both run.
- **An unknown search parameter is a 400 in a conditional create, update or delete and
  in a conditional reference, as in a search.** Only a search and a Subscription's
  criteria checked it: a conditional create or update took `bogus=1` as matching nothing
  and made a new resource (201), the duplicate it was there to prevent; a conditional
  delete deleted nothing (204); a conditional reference matched nothing. The check is now
  where every query is read, and the 400 says `not-supported` from each (a conditional
  interaction said `invalid`).
- **A conditional interaction needs a criterion.** A query of result parameters only
  (`_count`, `_sort`, `_format`, `_summary`, `_elements`, `_total`) holds no criterion
  and matched every resource of the type: with one Organization stored,
  `DELETE /Organization?_summary=count` deleted it, a conditional patch patched it, an
  `If-None-Exist: _count=1` returned it and a reference `Organization?_format=json`
  pointed at it; with several, a 412. Now a 400, for a conditional create, update,
  delete, patch and reference alike (only a query string with nothing in it was refused
  before, by each handler).
- **A Subscription's criteria may use `_text` and `_content`.** They were refused as
  unknown (the criteria's own check looked every parameter up in the type's list, where
  `_` parameters other than `_id`, `_lastUpdated`, `_profile`, `_tag` and `_security`
  aren't); the criteria are now read as any query is.
- **A search parameter with no value is a 400, and a POST `_search` whose body isn't a
  form is a 415.** A name with no `=` (`GET /Patient?bogus`) was dropped and the search
  answered without it; a POST `_search` with a JSON body (a `Parameters` resource) was
  read as a form whose one name had no value, so its criteria were lost and every
  resource of the type was returned. Now each is refused and says why. http.html's POST
  search takes a form; HAPI FHIR (8.12) answers a JSON body the same broad way, found by
  sending both servers the same requests. Empty pairs (`a=1&&b=2`, a trailing `&`) still
  ask nothing, and an empty form is a search with no criteria.

### Checks
- Inferno's US Core runs list a second outside cause: since 2026-12-06 (between 01:19Z and
  07:47Z), tx.fhir.org refuses a request that sends the CDC Race & Ethnicity code system
  as a tx-resource, as the kit's validator does when it checks the seed Patient's race and
  ethnicity, so the Patient profile test fails and each type's "MustSupport references …
  are valid" test that reaches the Patient skips (44 in each suite). Listed in
  `ci/inferno_summary.py` KNOWN with the server's words; a title may now name several
  tests (`many`), each passing or ending as listed, and the entry goes stale when none
  does. Asked directly, tx.fhir.org finds the codes in their value sets, and the offline
  check in the same job (the pinned validator, no terminology server) still validates
  every resource.
- The two downloads 0.27.11 left out try again as the others do (`--retry 5
  --retry-delay 15`): the IG packages in `examples/ig/setup.sh` (CI's JP Core job takes
  JP Core from jpfhir.jp through it; it had no `--retry` at all), and the list of HAPI's
  tags in the monthly `search-compare-latest.yml`, now written to a file rather than a
  pipe, so that a retry starts it again.

## 0.27.11 — 2026-12-06

### Checks
- The US Core comparison is two steps, the validator and sazare, and the validator's
  times are in the log: in one step, the 21 minutes it once took (0.27.9, after the R4
  comparison in the same job; under 2 minutes alone since 0.27.10) could not be split
  between them.
- CI's downloads (the R4 definitions and examples, the HL7 validator, the packages,
  Synthea's jar, the generators' sources) try again for about 75 seconds, not 7:
  packages.fhir.org failed to resolve twice on 2026-12-05 through all four tries of
  `--retry 3` (curl retries a name that does not resolve, 1, 2 and 4 seconds apart), and
  passed when run again.

## 0.27.10 — 2026-12-05

### Changed
- The Docker image is built for each platform on a runner of that architecture, and the
  two are tagged as one image: arm64 was built under emulation on an amd64 runner, about
  55 minutes a build. The image is the same (Debian, the same Dockerfile, amd64 and
  arm64 under the same tags).

### Checks
- CI builds and runs the Docker image on arm64 too (the upgrade from a root-owned volume
  included): arm64 was first built after the merge, and never run. The published image
  is checked to hold both platforms.
- The validator comparison runs as two jobs side by side: the R4 examples and their
  broken copies, and the declared profiles with US Core (one job took 39 minutes, 21 of
  them US Core's). Each checks that the validator loaded the listed packages, asked of a
  run without an IG, so either one run again alone, later, still fails on a new release
  of HL7 Terminology.

## 0.27.9 — 2026-12-05

### Checks
- The offline validation's `collect` refuses an output directory that isn't empty (or is
  a file): the validator checks every file in it, and one left by an earlier run would
  have been checked as if this run had returned it.
- `check` takes the output directory too, and passes only when the validator's output
  holds one OperationOutcome for each of its files, naming it, and none other, and is
  newer than every file in it. What passed before:
  - an output of another directory;
  - an output of an earlier run into the same path, the directory since removed and
    collected again;
  - an output missing a file the validator skipped, or with an outcome naming no file;
  - a JSON that isn't the validator's output (the seed Bundle: "70 resources, no
    error");
  - an output with no OperationOutcome ("0 resources, no error").
- The CI step runs `check` whatever the validator exits, and fails if either does.

## 0.27.8 — 2026-12-05

### Checks
- The offline validation writes the server's CapabilityStatement and the seed Bundle as
  `CapabilityStatement_metadata.json` and `Bundle_seed.json`: with `-` they were names a
  resource of the seed could have (a Bundle `seed`, a CapabilityStatement `metadata`),
  and one would have overwritten the other, silently. No key holds `_` but a contained
  Medication's, which holds two.

### Docs
- README: `LEFT_TO_A_SERVER` is checked against the validator's jar in CI (it said "read
  from", as if CI took the list from the jar).

## 0.27.7 — 2026-12-05

### Checks
- The offline validation's key for a contained Medication is
  `Medication_<container type>-<container id>_<id>`: with `-` between them it could be a
  stand-alone Medication's (whose id were `MedicationRequest-x-y`), and one of the two
  would have gone unchecked, silently. An id can't hold `_`.

### Docs
- README and sazare.dev name the ten systems whose CodeableConcepts the validator leaves
  unchecked without a terminology server (`LEFT_TO_A_SERVER`): "a code only such a server
  knows" read wider (UCUM is not among them).

## 0.27.6 — 2026-12-05

### Checks
- The Inferno job's offline validation (`ci/inferno_offline.py`) also validates the seed
  Bundle as it is sent. v8: 73 resources, v7: 68, no error. With the seeds' fullUrls as
  they were it fails on every entry (70 errors in v8).
- The offline validation collects the Medications the kit keeps from MedicationDispense
  too: the kit gathers them in both groups' searches (`test_medication_inclusion`:
  `_include`d, and contained where the medication references one); it looked at
  MedicationRequest's alone. A contained Medication keeps its id (it was given its
  container's id before its own, which can pass the 64 characters an id may have: a
  75-character one made an error of its own). The seeds' one MedicationDispense has a
  coded medication, so the numbers are unchanged; a seed with a contained one there is
  collected now and was not.
- `ci/VersionOrder.java` skips an empty line: no input at all gave `[""]` and an
  `ArrayIndexOutOfBoundsException`.

### Docs
- The Inferno seeds' entries have `urn:uuid:` fullUrls (a UUID v5 of the entry's
  `Type/id`, in the URL namespace): they were relative (`Patient/patient-example`), which
  the validator refuses ("The fullUrl must be an absolute URL"). The references in them
  stay relative and so point at the server, where the transaction's PUTs put them; an
  absolute URL would have named a base the seed can't know. sazare answers the
  transaction as before (70 entries, 201 each; references stored as written). That
  sazare accepts a relative fullUrl is left for the review of the REST API.
- The seeds' medication adherence code is SNOMED CT `1156699004` "Complies with drug
  therapy", in the extension's value set (VSAC 2.16.840.1.113762.1.4.1240.8), as the
  code it replaced (`taking-as-directed`) meant. 0.27.5 had put `275928001` "Drugs -
  partial non-compliance", from US Core's own examples: outside that value set, and
  meaning otherwise. The binding is extensible and the code SNOMED CT, so neither the
  validator without a terminology server nor sazare tells the two apart.
- README and sazare.dev say what the offline validation leaves unchecked: a
  CodeableConcept holding a SNOMED CT, LOINC, RxNorm or other code only a terminology
  server knows is not checked at all, the medication codes among them. They said "codes
  only a terminology server knows", narrower than that.

## 0.27.5 — 2026-12-05

### Checks
- The Inferno job validates again what the run validated, with the HL7 validator CI
  pins (7.0.9, `-tx n/a`, the suite's US Core package) instead of the kit's, which asks
  tx.fhir.org (`ci/inferno_offline.py`): the resources each of the kit's validation
  tests kept (what its group's first search returned and its reads read, `_revinclude`d
  Provenance, Medications contained in the MedicationRequests), against that test's
  profile, the seed's resources no test keeps (Endpoint, Media), and `GET /metadata`.
  Any error fails. While tx.fhir.org refuses the kit (#136) this is what says the
  medication resources conform, apart from codes only a terminology server knows.
  v8: 69 resources for 53 tests (99 resource-profile pairs), 2 others and the
  CapabilityStatement, no error; v7: 64 for 51 tests (115 pairs), 2 and the
  CapabilityStatement, no error. With the v8 seed as it was it fails on the two below.
- The Inferno list of tests not passed matches the terminology server's message in
  full (it ended in `.*`, read across lines), so a message that says more fails.
- The version-order check reads the validator's answers split at `\n` alone, as it
  writes them (Java's `readLine` also split at `\r`, Python's `splitlines` at U+2028
  and others), and `forms()` makes versions holding them: 1,356 versions, 1,838,736
  pairs, 0 differ (3,179 skipped).

### Docs
- `examples/us-core-seed.json` and `examples/us-core-v8-seed.json` (the Inferno seeds):
  the medication adherence extension's code is SNOMED CT `275928001`, as in US Core's own
  example (it named a code system `http://hl7.org/fhir/us/core/CodeSystem/us-core-medication-adherence`
  that doesn't exist: the validator refuses it), and the questionnaire-uri extension
  names `https://loinc.org/44249-1/` (it named `http://hl7.org/fhir/Questionnaire/phq9`,
  which doesn't resolve; the validator refuses it, and `example.org` too). The kit's own
  run didn't show the first: the medication tests stopped at tx.fhir.org (#136).
- README and sazare.dev say what the offline validation covers.

## 0.27.4 — 2026-12-04

### Checks
- `compare_versions` walks a version that isn't semver by UTF-16 code units in the
  natural order too (the validator's `NaturalOrderComparator` walks a Java String by
  chars), so a character outside the BMP is two surrogates, neither a digit, compared by
  their values: `1.0.0-😀` is before `1.0.0-１a`, as the validator has it (it was after).
  0.27.3 said strings are compared by UTF-16 code units; only the semver part was. No such
  version is in the packages: `code-systems.tsv` is unchanged.
- The version-order check makes versions with characters outside the BMP (an emoji, a
  mathematical digit `𝟏`, alone and as a release label) and keeps the reviewed pair in
  `ci/version-order-cases.json`: 1,352 versions, 1,827,904 pairs, none ordered otherwise
  than the validator 7.0.9 jar (3,179 it fails on itself skipped). With 0.27.3's
  `natural_order` it fails, naming 6,550 pairs.
- `ci/inferno_summary.py` looks for the JSON from the line after "JSON Test Results:",
  not two lines after, so it doesn't depend on the bar between them.

## 0.27.3 — 2026-12-04

### Checks
- The Inferno job's list of tests not passed (`ci/inferno_summary.py`, `KNOWN`) is
  matched by what each test says, not by its result alone: every error message of a
  listed fail, and a listed skip's summary, must be what the listed cause says, so a new
  failure inside a listed test fails the job too (a listed test sums up every resource
  of its type). A listed title must name exactly one test of the run. The kit runs with
  `--verbose` for the messages; its whole output is kept as a job artifact.
- The cause, from those messages (v7 and v8 alike): tx.fhir.org refuses a request over
  10 MB that has no client-side cache (`X-Cache-Id`), and the kit's validator sends
  11–12 MB without one when it checks the seed's medication codes. 0.27.2 named the
  RxNorm version US Core's value set names, from a reproduction with another validator,
  not from the run. The skipped test follows from the MedicationRequest the dispense's
  `authorizingPrescription` points to, not from the Medication.
- `compare_versions` follows the validator on two more points (from the validator 7.0.9
  sources, each pair asked of its jar): a release label or build is compared as an
  integer where the second is one (`Utilities.isInteger`) and the first isn't, so
  `1.0.0+00000000010` is after `1.0.0+2` and `1.0.0--00000000010` equals `1.0.0--10`
  (equal labels go on to the build); and semver takes ASCII digits only (`1０.0.0`,
  `1.0.0-１a` are not), while a 10-digit integer is bounded as the validator bounds it,
  by comparing strings (`１000000000` is not one). Strings are compared by UTF-16 code
  units, as Java does. (Only in semver: the natural order, where other versions go, was
  corrected in 0.27.4.) None of these shapes is in the packages: `code-systems.tsv` is
  unchanged.
- The version-order check also compares the versions the reviews gave
  (`ci/version-order-cases.json`), fixed, besides those `forms()` makes, which now has
  these shapes too: 1,256 versions, 1,577,536 pairs, 0 differ (the validator fails on
  3,179, skipped). With 0.27.2's `compare_versions` it fails.

### Docs
- README names the Inferno failures' cause as above.
- sazare.dev's home page no longer says the Inferno suites pass; it says what README says.
- CHANGELOG 0.27.1 and 0.27.2 say where they were corrected.

## 0.27.2 — 2026-12-04

### Checks
- The generator's `compare_versions` reads a version as semver only by Semantic
  Versioning 2.0's grammar (the patch optional), as the HL7 validator does: a number or
  numeric label with a leading zero (`01.0.0`, `1.0.0-01`) or a label with an empty part
  (`1.0.0-a..b`) is not semver, and is ordered by the validator's natural order. It
  ordered such versions otherwise; none is in the packages, so `code-systems.tsv` is
  unchanged. CI's comparison with the validator's own ordering now also covers every
  pair of 744 versions made in each shape the grammar tells apart (553,536 pairs; the
  validator itself fails on 834 of them, which are skipped), besides the 132 pairs the
  packages give. With 0.27.1's code it fails on 16,872 of them.
- `ci/VersionOrder.java` writes UTF-8, as it reads.
- The Inferno US Core job checks each run against a list of the tests not passed
  (`ci/inferno_summary.py`, `KNOWN`), each with its outside cause: a test not passed
  that isn't listed fails the job, and so does one listed that passes again or is gone.
  It had failed on every run since 2026-12-01 on the three medication profile tests
  (#136), so a new failure would have been lost among them; and a run with validator
  errors besides those wasn't retried. The fourth test listed, MustSupport references
  in MedicationDispense, is skipped for the same reason. The conformance page shows
  each test not passed with its cause, from the latest run. (Corrected in 0.27.3: this
  named the cause as the RxNorm version US Core names, missing from the terminology
  server, and the skip as following from the Medication; the tests' own messages show
  otherwise, and a listed test was matched by its result alone.)

### Docs
- README no longer says the Inferno suites pass: every test passes but the listed ones.

## 0.27.1 — 2026-12-04

### Checks
- The generator orders the versions of a code system's copies as the HL7 validator does
  on the 132 pairs the packages give (corrected in 0.27.2: this said "as the HL7
  validator does" alone, and it didn't on every shape of version),
  and CI checks it: the validator's own comparison
  (`CanonicalResourceManager.compareByResourceVersion`, called on the pinned jar) and the
  generator's `compare_versions` must agree on every pair of versions the packages it
  loads give one system (132). It ordered 20 of them otherwise (R4's dated versions,
  `2018-08-12`, against HL7 Terminology's semver), with no effect on `code-systems.tsv`
  (R4's copy is left out where HL7 Terminology has one); now it follows the validator's
  natural order.
- The check of the systems the validator leaves to a terminology server also requires
  the methods its InstanceValidator calls (`isServerSide`, `hasServerSide`) to be in the
  classes read, so a decision moved elsewhere fails rather than comparing a list nothing
  uses; and reads a `tableswitch`'s bounds as signed, as the JVM defines them.

### Docs
- README says which codes the comparison asks of the validator: an unknown code of each
  system the R4 examples name, and every system defined more than once; the other
  systems' codes are generated, not each asked.

## 0.27.0 — 2026-12-04

### Behavior changes
- **A code system defined by more than one package is read from the copy the HL7
  validator reads.** sazare took HL7 Terminology's first, R4's next; the validator takes
  R4's own copy of a system R4 defines outside terminology.hl7.org, and otherwise the
  copy with the highest version. Three systems change, each now as the validator has it:
  - DICOM (`http://dicom.nema.org/resources/ontology/DCM`): R4's copy is complete (3,156
    codes) and HL7 Terminology's holds none, so its codes weren't checked; an unknown
    one is now refused (400), as the validator refuses it.
  - `http://hl7.org/fhir/concept-properties`: R4's 5 codes, not HL7 Terminology's 20.
  - `artifact-version-policy-codes`: the extension package's 5.2.0 (`metadata`,
    `strict`), not HL7 Terminology's 3.0.0, which adds `loose` and `package`.

### Checks
- The validator comparison asks, for every code system the packages it loads define more
  than once (1,756 codings), an unknown code and each code some complete copies have and
  others don't: which copy it reads. Before this release 18 of them differed (sazare
  stored what the validator refuses); none do now.
- The packages the HL7 validator loads are checked after each comparison against
  `ci/validator-packages.txt`, the ones `code-systems.tsv` is generated from: the
  validator takes the newest release of HL7 Terminology and the extension packages when
  it runs, so a new release changed what it knows with nothing in sazare or CI's pin
  changing. It now fails the job, to be regenerated from (`ci/regenerate.sh` reads the
  versions from the same file).
- The systems the validator leaves to a terminology server are read from its jar (the
  strings its `isServerSide` compares with) and must be `LEFT_TO_A_SERVER`, beside the
  measurement system by system: a system no example and no HL7 Terminology NamingSystem
  names is covered too.

### Docs
- UPGRADING's "To 0.25.0" lists the writes stored that were refused before (a
  CodeableConcept with a coding of SNOMED CT, LOINC…), not only those refused now.

## 0.26.0 — 2026-12-03

### Behavior changes
- **A narrative's `<p>` holds only inline content**: a heading (`h1`–`h6`), `address`,
  `dl` or `hr` inside a paragraph, at any depth (`<p><span><hr/></span></p>`), is refused
  (400), as HL7 validator 7.0.9 refuses it (txt-1; HTML 4 allows only inline content in a
  paragraph). 7.0.8 took them, and so did sazare; outside a paragraph they're taken as
  before. The difference listed in 0.25.1, followed.
- CI's comparison pins validator 7.0.9 (was 7.0.8); nothing else differs between them.

## 0.25.1 — 2026-12-03

### Behavior changes
- **A CodeableConcept with a coding of NDF-RT (`http://hl7.org/fhir/ndfrt`) is taken as it
  is too**, like one of SNOMED CT or LOINC: the HL7 validator leaves NDF-RT to a
  terminology server as well. Found by asking it of every code system the R4 examples
  name and every one HL7 Terminology has a NamingSystem for (681), not only the 186 the
  examples name; no other system does it.

### Checks
- The validator comparison asks that on every run: an unknown HL7 code beside a coding of
  each of those systems, in six examples each, with controls (the element refuses an
  unknown code alone; the validator takes the system's coding beside a valid one). A
  system the validator adds to or drops from the ones it leaves to a server fails there.
- CI regenerates every generated file from its published source (`ci/regenerate.sh`, the
  `generated` job) and fails if one isn't the file checked in: a generated file edited by
  hand, or a generator changed without its output, no longer goes unseen.

### Known differences with the newest HL7 validator
- Validator 7.0.9 (released after 0.25.0; CI pins 7.0.8, which this release agrees with)
  refuses an `address`, `dl`, `h1`–`h6` or `hr` inside a narrative's `<p>` (txt-1; HTML 4
  allows only inline content there). sazare stores them, as 7.0.8 does; it refuses the
  other block elements there (`div`, `ul`, `table`…) already. To follow in the next
  version, with the pinned validator raised to 7.0.9. Nothing else differs.

## 0.25.0 — 2026-12-03

### Behavior changes
- **A coding of an HL7 code system must name one of its codes, whatever the binding**:
  `{"system": "http://terminology.hl7.org/CodeSystem/observation-category", "code":
  "bogus"}` is refused (400) in `Observation.category` (bound `preferred`), in an
  `example`-bound element and in an extension's value alike, as the HL7 validator
  refuses it ("Unknown code"); a quantity's system and code likewise. The code systems
  are every complete one the validator knows without a terminology server — HL7
  Terminology 7.5.0's, R4's, the extension packages' (1,277) — generated from the
  packages (`generate.py --code-systems`, `code-systems.tsv`); case is compared as the
  system says. A system the validator doesn't hold (LOINC, SNOMED CT) isn't checked. A
  coding may not name a supplement as its system. Fourteen R4 examples have such a code
  (`Tab` and `patch` as a dose form's code, three others): they're listed in the
  examples' test as invalid, and the search comparison leaves them out of both servers.
- **At an element R4 binds `required`, a coding's version must be one the validator has**
  (`condition-clinical` `2.0.0` is refused; `3.0.0` and R4's `4.0.1` are taken, or
  none): the value set can't be checked otherwise, and the validator refuses it.
  Elsewhere a version isn't compared (the validator warns).
- **A CodeableConcept with a coding of SNOMED CT, LOINC, RxNorm, NDC, CVX, ICD-9-CM,
  ICD-10, ICD-10-CM or CPT is taken as it is, required bindings included**: the HL7
  validator leaves those systems to a terminology server and, without one, checks none
  of the CodeableConcept's codings (asked of it with each of the 186 other systems the R4
  examples name: no other does that). A `Condition.clinicalStatus` coded in SNOMED CT
  alone was refused (400) since 0.22; it's stored now, as the validator accepts it (rule
  4). Found by the comparison's new breakages.
- **Not compared, on purpose: a coding's display.** The validator refuses a display that
  isn't the system's in English; its own option (`-display-issues-are-warnings`) makes
  that a warning, a display changes between releases of HL7 Terminology, and one in
  another language is no error. The comparison with the validator counts each such copy
  as a listed difference (`KNOWN_VALIDATOR_ONLY`).
- The validator comparison breaks codings six more ways (an unknown code, one beside a
  known coding, a quantity's, the code's case, a display, a version): all agree with the
  validator but the listed display and the validator's internal error on a version in
  `meta.tag`.

## 0.24.0 — 2026-12-01

### Behavior changes
- **`meta.lastUpdated` is written in the host's time zone** (`2026-01-01T08:30:00.123456+09:00`,
  to the microsecond), and so is an export's `transactionTime`: one function writes every
  instant sazare writes (six wrote `Utc::now()` apart). The point in time is the same; a
  search by date without a zone, compared with the value as written (0.23), now finds an
  update on its local day — written in UTC, `_lastUpdated=2026-01-01` missed a morning
  update in Japan and found an evening one in New York on the next day. The zone is the
  operating system's (`TZ`); the Docker image now carries the time-zone data, and a
  container is UTC unless `TZ` is set (README, docker-compose.yml). Found in the
  maintainer's review of the search readings.
- **`ne` on a resource with several values is any value not equal** (it was "none equal",
  since 0.23): a blood pressure 120/80 is `component-value-quantity=ne120`, by its 80, as
  `gt`, `lt` and `eq` match by any value, and as HAPI answers. "Has none equal" has
  no form in R4 (below). A quantity's `ne` still looks only at the values of the given unit. Decided in the maintainer's review of the search readings:
  with several values no answer is right, and finding the resource beats leaving it out
  silently.

- **`:not` only on tokens**, as R4 defines it ("reverse the code matching described in the
  paragraph above"): on a number, date, quantity, string or reference it is a 400 (it
  was taken as "no value matching", sazare's own, which another server answers otherwise).
  Found by the review of the search reference.

### Added
- The search reference (`ci/search_reference.py`) reviewed against search.html by an AI in
  a separate session (Claude Opus, the family of its author; sazare's code unread). Not
  yet by a person. Its findings are fixed in the reference: a string's comma
  alternatives and escapes, a quantity's escapes (removed twice), a Timing read by its
  outer limits, one reading's explanation (where a date's range above starts: the reading
  kept, the ranges table's example cited), and the corpus's gaps — the day after a
  Period's end, strings with commas and escapes, a quantity system with a bar, integers,
  Timings, several values in one resource (1,629 → 2,154 searches). sazare answers every one as the corrected reference
  does. The search comparison names the parameters whose prefixes it can't search.
- README: "on a day" is `ge` and `le` (or `ap`), not `eq`, which means "inside that day";
  `meta.lastUpdated` and the time zone it's written in.

## 0.23.0 — 2026-12-01

### Behavior changes
- **Every built-in search parameter is generated from its definition**: R4's
  (`search-parameters/r4.tsv`) and, for what R4 doesn't define, US Core's (`us-core.tsv`,
  from the package) — none written by hand. 223 hand-written definitions of 31 types took
  precedence over R4's expressions and left parts of them out; the search comparison
  found four, and others followed: `Organization?name` now finds an `alias`,
  `DocumentReference?identifier` a `masterIdentifier`, `Observation?combo-code` a
  component's code, `Procedure?date` a `performedPeriod`, and `Encounter?date` is the
  `period` as a range, not its start as a point. `patient` is no longer another name for
  `subject`: it is R4's `subject.where(resolve() is Patient)`, so a reference to a Group
  or Device isn't found by it (`subject` still finds every type). AllergyIntolerance's
  `status`, which R4 doesn't define, is a 400 (unknown parameter); use `clinical-status`.
  New: US Core's `race` and `ethnicity` on Patient. The search index is rebuilt in the
  background on the first start (its parameters changed); searches use the old one until
  then. Search times measured unchanged (`bench/run.sh 10000 5`: every query within
  noise, import 8,900/s both).

- **A date's `ge` and `le` follow search.html's prefix table** (design/search-compare.md,
  decision 5): "ge — the range above the search value intersects (i.e. overlaps) with
  the range of the target value, or the range of the search value fully contains the
  range of the target value"; `le` likewise below. A value that starts before the search
  value's range and ends inside it is neither: a birth year `2000` is not
  `birthdate=ge2000-12` (it was: any overlap with the search value or after counted),
  an Observation dated `2013` is not `date=le2013-01`, a Period ending on 14 March is not
  `ge2013-03-14`. A value inside the search range, one reaching past it, and an open
  Period that may reach past it still match. Search times are unchanged within 10%
  (`bench/run.sh 10000 5`: `birthdate=ge1980` 2.8 → 3.1 ms, `date=ge2020-01-01`
  4.4 → 4.7 ms; a first version as a union of `gt` and `eq` doubled them).
- **A `code` has the system of its value set** (search.html, token: for the `code` type,
  "the system is defined in the value set"). A value of type `code` (`Account.status`,
  `Patient.gender`, `Address.use`, …) was indexed with no system, so
  `Account?status=http://hl7.org/fhir/account-status|active` found nothing, silently,
  and `status=|active` ("has no system") found it. It is now indexed with the system of
  the code system its required value set draws on (from the R4 definitions, as the
  validator checks the binding): the system form finds it, `|active` doesn't, the code
  alone (`status=active`) as before. An element not bound `required` keeps no system.
  Found by the search comparison (`|code`, milestone 3), where HAPI answers so. The index
  format changed (10).

### Added
- CI compares search with HAPI FHIR 8.12 (`ci/search_compare.py`, design in
  `design/search-compare.md`): the R4 examples loaded into both, a search for every
  parameter both list with values found in the data (about 2,000), the ids of the matches
  over all pages; monthly with the newest HAPI too. Its first run found sazare defects,
  listed to be fixed: escaped `,` `|` `$` `\` in a search value match nothing (fixed, below);
  hand-written definitions leave out parts of R4's expressions (`Organization.alias`,
  `DocumentReference.masterIdentifier`, `Observation.component.code` in `combo-code`, a
  Procedure's `performedPeriod`); a Period with only an end is found by no date search;
  a Timing's bounds aren't indexed; a string (`scheduledString`) is indexed as a date; a
  profile declared with its version (`_profile=url|1.0`) isn't found (these four fixed,
  below). Searches are counted
  as checked only where sazare's answer is HAPI's or one known from the data (a reference as
  written; resources of the comparison's own), never where a difference is explained away.
  It also found where search.html is read two ways: a date compared with a time that has a
  zone — sazare takes the UTC day, HAPI the date the time is written on
  (`KNOWN_SPEC_READINGS`).
- The search comparison goes beyond values as written (milestone 3): a string with `:exact`
  and `:contains`, a token's code alone, `system|`, `|code` and `:not`, a reference's
  type, `:missing` on every parameter, typed and untyped chains and `_has`,
  `_include`/`_revinclude` (the included resources compared too), `_sort` both ways (the
  set with HAPI's, the order against the values in the data), and each date, number and
  quantity value with every prefix. Where the answer follows from the data — a reference
  as written, `:missing`, an include, a prefix's range rule — both servers are checked
  against it, not against each other. Synthea's patients too (a pinned release, seed and
  date, about 24,000 resources): their resources over every page, `_revinclude`, a chain,
  `_has` and a sort. It found sazare's `code` without a system (Behavior changes, above);
  every other difference is HAPI's or a reading, listed with why.
- **A reference for search's range rules, written from search.html**
  (`ci/search_reference.py`, milestone 2): the prefixes on numbers, dates and quantities
  and string folding, each rule quoting its sentence, search.html's own examples its
  first tests; where search.html says two things, the reading taken is listed
  (`READINGS`, the maintainer's decisions). A boundary corpus (`ci/search_corpus.py`,
  1,629 searches: dates at every precision with offsets, instants, open Periods, numbers
  and quantities at their implied ranges, strings with case, accents, punctuation, CJK)
  is searched in sazare and in HAPI; sazare must answer each as the reference does (CI
  fails otherwise). It found the fixes below on numbers, `ne`, fractions, instants,
  `ge`/`le` and strings. The reference has not yet been reviewed by anyone but its author.

### Fixed
- **Escapes in a search value are honoured** (search.html, "Escaping Search
  Parameters"): `\,` `\|` `\$` `\\` are the characters, not separators.
  `Patient?family=Smith\,Jr` found none of the Patients named `Smith,Jr` (the value was
  split on every comma), and `identifier=urn:x|a\|b` none with that identifier (split on
  every bar). Every reader of a value now splits it with one function that skips escaped
  separators (`split_unescaped`), then reads each piece unescaped: alternatives,
  `system|code`, a quantity's `number|system|code`, `_text`/`_content`, chains and `_has`;
  the index that serves during an upgrade too. The differential tests generate such
  values and searches, and the search comparison's escaped searches now all agree with
  HAPI's or the known answer (one, `\\` in a string, is HAPI's defect).
- **Date searches over every date type, `_profile` as a uri** (search.html, "date"; R4
  `_profile` is a uri). A Period with only an end is open before it (search.html:
  "a missing lower boundary is 'less than' any actual date"); it was found by no date
  search (`CarePlan?date=ge2013-04-14` missed four of the examples). A Timing is searched
  by its outer limits, the earliest of its events and bounds' start to the latest of
  its events and bounds' end; its bounds weren't indexed. A choice named without its type
  (`CarePlan.activity.detail.scheduled`) is a date only as date, dateTime, instant, Period
  or Timing: a `scheduledString` was indexed as a date. `_profile=url|1.0` finds a profile
  declared with its version: as a token, the `|` was read as `system|code`; the
  CapabilityStatement declares it a `uri`, R4's type (it said `token`). The search
  index is rebuilt in the background on the first start (its format changed, 6);
  searches use the old one until then.
- **Dates compared as written, not by their UTC date** (search.html: "Dates do not have
  time zones, and time zones should not be considered"; design/search-compare.md,
  decision 3). A time with an offset was compared by its UTC date, so in Japan (+09:00)
  a record made between 00:00 and 09:00 was found as the day before:
  `2026-01-01T08:00:00+09:00` by `date=2025-12-31`, not by `date=2026-01-01`. A search
  value without an offset (a date, or a time without one) is now compared with each
  value's date and time as written, as HAPI FHIR does; one with an offset stays a point
  in time, where a date-only value is a UTC day. A Period or Timing whose limits are
  in order in time but not as written (two zones) is, as written, the span of both.
  The index keeps each date's range as written too (format 7, a new table `v_wdate`): it is rebuilt in the background on the
  first start, and until then searches are answered in UTC, as before.
- **Number and quantity bounds are the decimals written**, and **`ne` means none equal**
  (found by the boundary corpus against the reference written from search.html,
  `ci/search_reference.py`). A search value's implied range was computed in floating
  point, so its bounds moved off the decimals they stand for: `probability=0.8`
  ([0.75, 0.85)) found 0.85 (0.8 + 0.05 is 0.8500000000000001), and
  `value-quantity=5.4` ([5.35, 5.45)) missed 5.35. The bounds are now computed exactly
  and rounded once, as a stored value is (`sazare_core::number`; one function for both
  index versions instead of two copies). `ne` matched a resource with any value
  outside the range, so a RiskAssessment holding 0.8 and 0.3 was `ne0.8`; it now
  matches a resource with a value and none equal ("the value for the parameter in the
  resource is not equal to the provided value"), for numbers, quantities and dates. A
  quantity's `ne` with a unit looks at the values of that unit ("matches a quantity
  with the given unit"): 5.4 kg is not `ne5.4|…|mg`, 6 mg is.
- **A fraction of a second spans its last digit; an instant is a point** (search.html:
  "The limits implied by the precision of the value"; an instant "is considered a fixed
  point in time with an interval smaller than the precision of the system, i.e. an
  interval with an effective width of 0"). Any fraction was a microsecond, so
  `date=2013-01-14T10:00:00.5Z` didn't find `10:00:00.55Z`; now `.5` spans a tenth of
  a second, `.55` a hundredth. An instant without a fraction spanned a second, so
  `effectiveInstant` `10:00:00Z` was `gt10:00:00.5Z`; an element of type instant
  (`effectiveInstant`, `Observation.issued`, `meta.lastUpdated` for `_lastUpdated`, …,
  by the R4 definitions, reached through the keys that led to the value) is now
  indexed as a point. The index format changed (8): it is rebuilt in the background on
  the first start.
- **String search ignores punctuation and extra whitespace, and folds case fully**
  (search.html: "insensitive to casing and included combining characters ...
  Punctuation and non-significant whitespace (e.g. repeated space characters, tab vs
  space) should also be ignored"). `family=obrien` didn't find `O'Brien`, `van der berg`
  didn't find `Van  der Berg`, and `strasse` didn't find `Straße` (lower-casing leaves
  `ß`; Unicode case folding makes it `ss`, and `ﬁ` `fi`). Strings are now compared
  with accents dropped, case folded (Unicode CaseFolding, the `caseless` crate),
  punctuation removed and whitespace runs as one space, none at the ends; `:exact`
  is unchanged. The index format changed (9): it is rebuilt in the background on the
  first start.

## 0.22.0 — 2026-11-30

### Behavior changes
- **A declared profile is checked with what it inherits.** The built-in US Core profiles
  were differentials, which state only what a profile changes from the one it builds
  on: what the vital signs inherit from us-core-vital-signs, or the lab Observation
  from us-core-observation-clinical-result (`subject` required, among others), went
  unchecked. They are now the package's snapshots (`sazare-core/profiles/generate.py`,
  from `hl7.fhir.us.core` 8.0.0), so data breaking those constraints is refused on
  write where it was stored.
- **More of a declared profile is checked**, each found by the profile comparison first
  (all accepted before, all refused by both after, nothing refused by sazare alone):
  a required slice told apart by a pattern on the entry (`$this`: a US Core
  Observation's own `category`, 91 copies), and a choice the profile narrows
  (`value[x]` to CodeableConcept, `effective[x]` to dateTime or Period, 26).
- **A reference whose `type` contradicts its URL** (`{"reference": "Basic/1", "type":
  "Practitioner"}`) is refused, as the HL7 validator does (an R4 check; 182 copies in
  the R4 comparison). Pointing a reference at a type a profile's `targetProfile` doesn't
  allow is still accepted: the validator accepts it too, unable to resolve the
  reference (475 copies, accepted by both).
- **A profile declared with its version** (`…/us-core-patient|8.0.0`, as US Core's own
  examples do) was not found, so not checked (a warning). It is now, when the version
  is the one built in; another version is still not found (a warning).
- **A code outside the value set R4 binds `required` is refused** — `Address.use`,
  `Narrative.status`, `Device.status`, a Condition's `clinicalStatus`, the value of a core
  extension such as data-absent-reason: 366 elements and 30 extensions, generated from the
  R4 definitions (`sazare-core/structure/r4-bindings.tsv`). Before, a hand-written list
  covered 22 elements, and a CodeableConcept by its code alone. Now a CodeableConcept needs
  a coding of the value set by system and code — text alone is no code — and a bound code
  given no value (only `_status` with a data-absent-reason) is refused, as the HL7
  validator refuses both (data moved from a server that took `_status` with only a
  data-absent-reason is refused for it: `sazare-server check` lists it). Where R4 doesn't enumerate the codes (MIME types, UCUM units,
  currencies) a code is still required, which one isn't checked. In the R4 comparison,
  copies put outside a required binding six ways: the validator refused 1,668 that sazare
  stored; now none (one listed difference: a Subscription payload sazare can't send).
- **A declared profile's required binding is checked by system and code**, against R4's
  value sets and, built in now, the value sets the US Core profiles bind `required`
  (`sazare-core/profiles/us-core-terminology.json`, generated from the package): a coding
  of another system, or text alone, is refused; a value set known only by its systems (a
  filter on LOINC) checks the system. Before, US Core's own value sets weren't there, and
  a coding was matched by its code alone. A value set listing one system's codes and
  taking another's by a filter (DocumentReference.type: NullFlavor `UNK`, LOINC by scale)
  checks each include on its own: NullFlavor `NI` is refused, any LOINC code taken. The
  US Core comparison has no known miss left.
- **A write's warnings are answered.** A body stored with warnings — a declared profile
  that isn't loaded (another version, an unknown URL), violations of a profile in `warn`
  mode — was stored silently: the warnings were dropped on every write path but
  `$validate`. `Prefer: return=OperationOutcome` now answers them after the
  informational issue; a Bundle entry that succeeds carries them in
  `response.outcome`; `$import` lists them by line (the first 100, then how many more);
  a profile that isn't loaded is logged once. Only for what was stored: a conditional
  create that found its match answers none. Still accepted, as the HL7 validator
  accepts it ("has not been checked").
- **`sazare-server check` lists what a write refuses**, not only the R4 rules: also a
  declared profile's checks (US Core's built in, the IG's in `ig_dir`) and a default
  profile in `enforce` mode, loaded as the server loads them. Before, a resource stored
  breaking its declared profile wasn't listed (exit 0), though an update of it was refused.

### Added
- CI compares the checks of declared profiles with the HL7 validator
  (`ci/profile_compare.py`): the US Core 8.0.0 examples, and copies broken where US Core
  is stricter than R4 — required elements left out (405), elements limited to one
  given twice (6), codes outside its value sets (a code, a coding by code or by system,
  text alone, a code a value set's listed system doesn't list). On that corpus sazare
  refuses nothing the validator accepts and accepts no broken copy it refuses. It found
  the changes above: before them, it accepted all 405 + 6. Also broken:
  required slices, narrowed choices, patterns (23), forbidden elements (1), reference
  target types (accepted by both). The profiles' FHIRPath invariants (us-core-6...)
  are not evaluated (README, Limitations).
- `sazare-core/profiles/generate.py` stops on an element key it neither keeps nor drops
  knowingly, so a new kind of constraint (`minValue`, `maxLength`...) isn't dropped
  unseen.

## 0.21.0 — 2026-11-29

### Security
- Answers told a patient-scoped token which ids exist. Found by a new test that checks
  every token kind × interaction × target, searches, Bundles, conditional interactions,
  operations and paths written otherwise against a policy written from the SMART scopes
  (`authz_matrix_test.rs`):
  - A token without a patient, or writing a type outside the compartment, got 403 for
    an existing id and 404 for a missing one. Both are decided by type and scope, now
    before any lookup: 403 either way.
  - Patching or updating another patient's resource answered 403, a missing id 404:
    now 404, as reading it does — in a Bundle too (a batch entry 404, a transaction
    404; it was 403 there). Deleting it answered 403 (in a Bundle, even when it had
    been deleted): it now deletes nothing and answers 204, as a delete of nothing.
- A PUT with a patient-scoped token no longer creates: on an id with nothing stored it
  answers 404, as on another patient's id (create with POST). It created (201), so
  the answer told which ids were someone's — and ids a client chooses (a hospital's
  patient numbers) can be guessed. A patient-scoped token without the `c` permission
  could also create that way. A conditional update matching nothing doesn't create for
  it either (it created, with the body's id if it had one). `user/` and `system/`
  scopes keep update-as-create. Each such refusal is in the audit log ("a
  patient-scoped token can't create by PUT").
- What the token isn't told is in the audit log: every refusal of another patient's
  resource (reads, writes, history, `$everything`, Bundle entries) is an error entry
  with who, from where and on what, and what was tried (a Bundle entry's own: a PUT in
  a batch is an update). They weren't recorded before. Leaving another patient's
  resources out of what a search returns is the search answering, not recorded.
- A storage error says SQLite's extended result code ("disk I/O error" alone doesn't
  say which I/O failed).

### Behavior changes
- A conditional update replaces only what its criteria match. Matching nothing, with a
  body id naming an existing resource, it replaced that resource (another patient's
  record, by a wrong criterion): now 409 Conflict, as later FHIR versions say. Matching
  one, with a body id naming another resource, it replaced the match silently: now 400,
  as R4 says (http.html#cond-update). Found by Opus and Carbon.
- A PUT that creates — an id with nothing stored, or a conditional update matching
  nothing — needs the `c` permission as well as `u` (a token with `system/*.u` created),
  both reaching every resource: a `c` from patient/ scopes only doesn't create by PUT
  (404, as a patient grant's PUT). `user/Observation.u patient/Observation.c` created
  for any patient (Carbon).
- A conditional interaction needs the type's `s` permission: it matches by searching as
  the caller. Without `s` it found nothing and created a duplicate of what existed — a
  conditional create or update with `system/*.cu` made a second copy, silently (Opus).
  Now 403, before matching: create with `If-None-Exist`, Bundle `ifNoneExist`, update,
  delete and conditional references alike (one check, where they all match).
- A DELETE of an id that isn't there (never was, or deleted) answers 204, as R4 says
  (http.html#delete: 200 or 204 "if the resource does not exist at all"); it was 404.
  A Bundle entry already did.
- A batch GET of a deleted resource answers 410, as a read of it does (it was 404).
- The authorization rules are written down: README, Authorization.

## 0.20.0 — 2026-11-29

### Security
- A path ending in `$export` skipped the per-resource scope check whatever its type and
  method: `GET` or `DELETE /Observation/$export` read or deleted a resource with that id
  (which releases before 0.18 accepted) with a token without any Observation scope. Only
  the export routes there are (`GET /Patient/$export`, `GET /Group/{id}/$export`, from the
  same list the router is built from) are now left to the operation's own check. A
  system token reaching such a path was also refused as "Patient-scoped token without
  patient context"; it is refused for its scopes now. The route is matched on the path
  as written (`/Patient//$export` or a trailing slash isn't it). It matters only to a
  store holding such an id, written before 0.18: `sazare-server check` lists them as not
  valid ids. (Found by an external review.)

### Behavior changes
- **`$import`'s answer**, the shape to keep for 1.0:
  - A refused line gets the issues a POST of it answers — their codes (`structure`,
    `required`, `value`, …) and expressions, every one, each said to be of its line —
    where it got one issue of code `processing` with the first message only. Invalid
    JSON is `invalid`, a missing resourceType `required`, a storage error `exception`.
  - The lines a stop of the server left are one issue of code `transient`, listed first:
    send them again as they are. Any other code: fix the line first.
  - `errors` counts every line not imported, those a stop left too, so `created` +
    `errors` is every line holding a resource (the `import-result` definition says
    "lines not imported").
  - With nothing imported: 400 if a line was refused, 503 if only a stop left lines (it
    was 400 for both).

### Added
- [sazare.dev/conformance](https://sazare.dev/conformance/): the validator comparison,
  the Inferno US Core results and the upgrades tested, generated from the last successful
  CI runs on main each time one finishes (`ci/conformance_page.py`); no number on it is
  written by hand.

### Fixed
- A write runs to its end when its client goes away. A request was dropped where it
  waited when the connection closed: an `$import` interrupted by its client (curl stopped
  with Ctrl+C) stopped at the batch it was in, the rest of the file not imported and
  nothing logged; and any write could stop between its store and search index writes, a
  resource stored that searches didn't find until the next restart. Writes (POST, PUT,
  PATCH, DELETE) now run apart from the connection, once their body is received; an
  answer no one is left to receive is logged as a warning ("the client left before the
  answer"). Searches and `$validate`, which write nothing, still end with their client. A
  stop waits for these writes too, within the same 30 s grace; then an `$import` stops at
  a batch's end and logs the line it got to and how many it imported, and the stop says
  "Server shut down gracefully" only when nothing was cut short. Such an import is an
  error in the audit log.
- The upgrade check fails when `check` can't read the old store (exit 1 also means some
  resources don't meet the rules, so the exit code alone didn't tell).

## 0.19.0 — 2026-11-29

### Added
- CI compares sazare's write checks with the HL7 FHIR validator (7.0.8): the R4 examples
  (but definitional resources) and copies broken on purpose in 28 ways — a date that
  doesn't exist, a dateTime without a zone, a required element left out (of the resource,
  and nested), an empty string or object, a uri or extension url with a space, a contained
  resource's id, a 64-bit integer, a code with a double space, an extension with a value
  and extensions, two types of a choice, and fifteen narratives (script, event attribute,
  javascript link, unknown element, not well-formed, block in a paragraph, list item
  outside a list, link in a link, an HTML entity, `<b>` in `<b>`, content in `<br>`, `<td>`
  directly in `<thead>`; and three the validator accepts: a duplicate id, `xml:space` on
  `<pre>`, `<p>` in `<colgroup>`). Where and how to break comes from the R4
  StructureDefinitions, not from sazare's own table. Every file goes through all ten write
  paths (POST, PUT, conditional create and update, transaction and batch POST and PUT
  entries, PATCH, `$import`), which must agree. It fails when sazare refuses what the
  validator accepts, accepts a broken copy the validator refuses, its write paths
  disagree, or the validator alone refuses more examples than `ci/validator_baseline.json`
  (203). Besides, every pair of the 53 narrative elements, one inside the other — the
  inner one in its smallest valid form, the outer one in the parent it needs, each pair
  counted only when its outer element's control (itself with its own smallest content)
  passes — and each element empty and holding text (2,968 narratives), so the structure
  rules are compared for every pair, each in a context where only it decides. Now: 0
  refused by sazare alone; 4,776 broken copies refused by both and 729 accepted by both;
  all 53 controls accepted, and of the 2,915 pairs 1,351 refused and 1,564 accepted by
  both; 0 disagreements.
- `sazare-server check`: lists stored resources that don't meet the R4 rules writes are
  checked with (exit 1 when any). Read-only — safe while the server runs, and before an
  upgrade (no migration).

### Fixed
- **Every write path resolves conditional references and validates the same way.** Batch
  entries, PATCH, conditional update and `$import` stored `Patient?identifier=…` as
  written (create, update and transaction resolved it). One function (`write::prepare`)
  now makes every body ready — references resolved, then validated — and every path calls
  it. In a Bundle it runs before the entries are authorized, so a patient-scoped token
  may use a conditional reference to its own patient in a transaction (it was a 403).
  Resolving searches as the caller, whose scope must allow searching the referenced type
  (a 403 otherwise).
- **A resource's id and an extension's url are checked as an `id` and a `uri`** — in
  contained resources and Bundle entries too (`a b` was accepted). The R4 snapshots type
  them as FHIRPath strings, the FHIR type in an extension the generator now reads.
- **ext-1 and a narrative's `<div>`**: an extension with a value and extensions is refused.
  A `div` is parsed as XML and checked against txt-1's allow-list (the HL7 validator's
  elements and attributes) and the validator's structure (no block — div, ul, ol, table,
  pre — in running text, nor p or blockquote in a paragraph; list items in lists, table
  parts in tables, only their own children there; none of 20 inline elements inside one
  of its kind — `<b><span><b>` — and no link in a link; nothing in `<br>`, `<hr>`, `<img>`,
  `<area>`), well-formed, with
  content (txt-2), no `javascript:`, `vbscript:` or `data:` link (a `data:` image aside,
  references resolved first). Only XML's entities: the validator refuses HTML's named
  ones, `&nbsp;` too (the error says to write `&#160;`). `xml:space` on `<pre>`, any
  content in `<colgroup>` and duplicate ids are accepted, as there.
  Each rule was asked of the validator element by element. `_given: []` is refused like
  `given: []`.
- A Bundle's scopes are checked on every entry before any body: a token that may not write
  a type is refused the Bundle (403) even when that entry's body would also be refused.
- Decimals: `0.000000000000000000001` came back as `1e-21` from a create, update or
  conditional update (a parsed body was re-read through serde, which turned some numbers
  into floats); PATCH too. They are kept. `value-quantity=123456789012345678901234567890`
  found nothing (the implicit range was below float spacing); `NaN`, `inf` and `1e400` in
  a number or quantity search are a 400.
- `sazare-server check` also lists conditional references stored unresolved before.
- `/_history` points to `/{Type}/{id}/_history` (it named `/{Type}/_history`, which isn't
  supported either).
- **Decimals keep their precision.** `5.40` came back as `5.4` and
  `1.000000000000000000001` as `1.0` (numbers were read as 64-bit floats); in R4 the
  precision is part of the value. They are kept as written (an exponent gains its sign:
  `1.0e2` → `1.0e+2`). A decimal beyond 64 bits (`123456789012345678901234567890`) was
  refused; it is stored. Searches still compare values.
- **Conditional references are resolved**: `"reference": "Patient?identifier=urn:mrn|42"` in a
  transaction, a create or an update becomes the one resource the search finds; none or
  several is a 412. It was stored as written, a reference nothing followed (`_include`,
  `_revinclude` and compartments missed it).
- **`Prefer: return=minimal`** answers a create, update or patch without a body, and
  **`return=OperationOutcome`** with an outcome instead of the resource (the headers stay).
  Both were ignored.
- A resource created by `PUT` shows as `PUT` in its history (it was `POST`): each version
  records the method that made it. Versions from before keep the inferred method. A POST's
  entry names the type (`"url": "Patient"`), as R4 has it; it named the resource.
- `GET /{type}/{id}/_history` of an id that never existed is a 404 (it was an empty 200, which
  told an unused id from another patient's, a 404 since 0.18.2).
- A chain's last parameter takes its modifier: `subject.family:exact=Doe`,
  `:contains`, `:missing`, `:not` found nothing (the modifier stayed in the parameter's
  name). An unknown `_` parameter there (`subject._bogus`) is a 400.
- `sazare-server logs --follow` was refused (only `-f` was listed).
- **`$import` is about 27× faster on a real disk.** Each resource was its own store
  transaction, and each store commit waits for the disk: about 170 resources/s on an NVMe
  SSD (CI's disks hid it). Resources are now written 1,000 to a transaction, like the
  index already was: 200k resources in 43 s instead of about 20 minutes. A line that
  fails is still reported and the others kept; the response still comes after everything
  is committed.
- **The dashboard and `/metrics` no longer count the whole store.** Resources per type were
  counted with a scan of every resource on each dashboard refresh (every 5 s) and each
  metrics scrape — seconds at 100M. They are kept in a small table, updated with each write.
- **The dashboard's resource list reads a page, not the whole type.** It sorted every
  resource of the type by the `lastUpdated` inside its JSON for each page (minutes at
  100M); it now walks the search index's `_lastUpdated` order like
  `GET /{type}?_sort=-_lastUpdated`.

### Behavior changes
- `$import`'s result extension and its OperationDefinition are named with `https://`
  (`https://sazare.dev/StructureDefinition/import-result`, `…/OperationDefinition/import`;
  they were `http://`): a canonical URL is compared as text, and `.dev` serves HTTPS only.
- **Writes are checked against more of the R4 definitions** — what was stored before and
  silently misbehaved (an invalid date was left out of the index, so `birthdate=1990-02`
  missed it and `:missing=true` found it):
  - **Required elements** (min 1) of every type, nested ones included
    (`Observation.component.code`, `Extension.url`): from the definitions, instead of a
    hand-written list of 17 types. A value or `_name` with an extension
    (a data-absent-reason) meets it.
  - **Primitive formats**: the R4 regex of each type (`date`, `dateTime` — a time needs a
    time zone —, `instant`, `time`, `uri`, `code`, `id`, `oid`, `uuid`, `base64Binary`,
    `integer`, `decimal`, …), a date that exists (`1990-02-30` is refused), and the
    32-bit range of `integer`, `positiveInt` (≥ 1) and `unsignedInt` (≥ 0).
  - **No empty values** (ele-1): `""`, `{}`, `[{}]`; `_name` holds an Element (id,
    extension) and is checked as one.
  - **One type per choice**: `valueString` with `valueBoolean` is refused.
  The R4 examples pass (`r4_examples_fit`, 11 official examples with errors of their own
  listed). Data already stored is read as before; updating it applies the rules.
- `resources.sqlite` moves to schema version 5: the per-type counts (taken once on the first
  start, a scan of the store), two unused indexes dropped (smaller files, cheaper writes),
  and the method of each history version.

## 0.18.3 — 2026-11-28

### Added
- A tab icon for the dashboard (`/favicon.svg`, also at `/favicon.ico`): さざれ石 grown into
  a rock, with moss. It was empty.
- `--port <n>` for `start` and `run` (over `server.port` and `$SAZARE_PORT`).
- **Chains without types**: `subject.name=Doe` (FHIR's own form) was refused as an unknown
  parameter; only `subject:Patient.name` worked. A hop without a type takes the one type
  it may refer to (R4's targets) that has the next parameter; when several do, the 400
  says which to name.
- `$import` errors read as sentences (`line 3 (Patient): …`, not JSON inside a string); a
  line holding a JSON array says that NDJSON is one resource per line; plurals fixed.
- `$export` with an unknown parameter names it in sazare's words (it listed `_typeFilter`,
  which isn't supported).
- `sazare-server restart`: stop (when running) and start, with `start`'s options — the
  step after changing the configuration.

### Fixed
- **Backups and new data directories are owner-only**: `backup` wrote `resources.sqlite`
  and `audit.sqlite` readable by every local user (the umask's 644); they are 0600 now,
  and directories sazare creates (data, logs, backup, export) 0700. Existing directories
  keep their mode.
- **A request with two `Authorization` headers is refused** (400). The first was used and the
  rest ignored, so a proxy in front checking another one than sazare could be misled.
- A configuration block written as a list (`jwt:` then `- secret: …`, easy beside `api_keys`
  and `basic_auth`, which are lists) or the reverse: the error says to remove or add the `- `.
- A taken port (8080 often is: another server, an editor's port forwarding) made `start`
  print the server's log; it now says plainly that the port is in use and how to choose
  another (`--port`, `SAZARE_PORT`, `server.port`). `run` logs the same.
- `auth new-api-key` prints the key alone on its line (it was indented, and a copied line
  carried the spaces), says that config.yaml takes its hash, and both auth helpers end with
  the next step: restart the server.
- `auth hash-password` says the rule (at least 12 characters) before the password is typed,
  and asks again when it is too short or the two entries differ (it ended after both
  entries); characters are counted, not bytes.
- An unsupported search feature (`_filter`, `:text`, …) is reported as `not-supported`, like
  an unknown parameter (it was `invalid`).
- An argument a command doesn't take is an error with the option probably meant: `start
  demo` started without the demo data, silently (`` `demo` … Did you mean `--demo`? ``).

## 0.18.2 — 2026-11-27

### Security
- **A patient-scoped token reading another patient's resource gets 404**, the answer for
  an id that doesn't exist — it got 403, which told that the id exists. Reads, vreads,
  histories, deleted resources and `$everything` of another patient; in a batch, such a
  read is a 404 entry (it refused the whole Bundle with 403). Writes outside the
  compartment are still a 403.

## 0.18.1 — 2026-11-27

### Security
- **A patient-scoped token could create a Patient outside its compartment**: the
  compartment check saw the body's id (`{"resourceType":"Patient","id":"p1"}`), which a
  create then ignores for a new one. Checks now see the stored id — none for a create,
  the URL's for an update (a PUT of one's own Patient without a body id was refused), the
  match's for a conditional update — and, in a transaction, the body's `urn:uuid:`
  references resolved.
- **Another patient's deleted resource** answered 410 to a read (telling that it
  existed), and a PUT to its id created it again, continuing its history. Both are held
  to the compartment of what it was (the record of its delete): 403.
- SMART Backend Services: a client's JWKS fetched from its `jwks_url` is cached (5
  minutes; a failure 10 s), so assertions no longer each make the server fetch it; the
  assertion's `nbf` is checked.
- `X-Forwarded-Proto` is taken only as `http`/`https`, `X-Forwarded-Host` only as a plain
  host (first of a list); a NUL in a search value is a 400 (full-text search answered
  500); chains and `_has` have the 1000-value cap too.

## 0.18.0 — 2026-11-27

### Security
- **Rest-hook endpoints that reach a private address through IPv6** are refused like the
  private address itself: IPv4-compatible `::a.b.c.d`, NAT64 `64:ff9b::/96` and 6to4
  `2002::/16` (each judged by the IPv4 address inside), site-local `fec0::/10`, and the
  IPv4 ranges 192.0.0.0/24, 198.18.0.0/15 and 240.0.0.0/4.
- A JWT whose `nbf` is in the future is refused.
- `/ui` (`SAZARE_UI_DIR`) followed symbolic links out of its directory; it is served by
  the same code as `/apps` now (no `..`, no symlinks, nothing outside).
- SECURITY.md: no built-in rate limiting, bulk operations and their disk use, TLS reload.
- A parameter with many comma-separated values answered 500 (SQLite's limit of 500
  terms in a compound SELECT); up to 1000 now search correctly, more are a 400.
- Dependencies updated for the advisories `cargo audit` reports, among them the bundled
  SQLite (`rusqlite` 0.43, `libsqlite3-sys` 0.40), `rustls`, `rustls-webpki` and the
  `tokio` I/O-safety fix. `rustls-pemfile` (unmaintained) is replaced by the PEM parser
  in `rustls-pki-types`. Two unmaintained dependencies remain, with no known vulnerability:
  `serde_yaml`'s `unsafe-libyaml` (it reads only the operator's own configuration file)
  and `chrono`.

### Fixed
- **The patient compartment follows the R4 elements**: EpisodeOfCare and NutritionOrder
  are linked by `patient` (not `subject`), SupplyRequest by `requester`, Person by
  `link.target`, Basic by `subject`, EnrollmentRequest by `candidate` — those resources
  were in no compartment (a patient-scoped token was refused them, `$everything` and
  Group `$export` left them out). `$everything` and Group `$export` find members through
  the index's compartment rows, so a field whose search parameter has another name
  (`Task.for`) counts too.
- A transaction that writes and then deletes one resource left it in the search index.
- `_format=application/fhir+json` with its `+` unencoded (the R4 spec's own example), with
  `;charset=…` or in capitals, and an `Accept` in capitals, were a 406.
- `PUT /Type/a_b` with no id in the body, and a Bundle entry `Patient/a/b`, stored an id
  that isn't a FHIR id.
- A chain or `_has` with an unknown parameter, an unsupported modifier or a value that
  isn't a date is a 400 (it found nothing, or ignored the modifier), as at the top level.
  A date of the wrong shape (`2024X06`) isn't taken for one.
- `POST /Type/_search` also reads parameters in the URL.
- A chain or `_has` ending in a number or quantity with a value that isn't one is a 400,
  and one ending in a reference takes this server's absolute URL as the local reference.
  A Subscription `payload` is matched without regard to case.
- A reference search by this server's absolute URL (`subject=https://host/fhir/Patient/1`)
  matches like the local reference; it found nothing.
- A Subscription whose rest-hook `payload` isn't JSON (`application/fhir+xml`) is
  refused; it was accepted and then sent empty pings.
- The CapabilityStatement declares `$validate` on every type and `$everything` on Patient.
- `$export` refuses parameters it doesn't support (400; they were ignored) and a `_type`
  that isn't an R4 type (it exported nothing for it, as if there were none).
- **`log.level` in the configuration took no effect**: only `RUST_LOG` set the log level.
  It does now; `RUST_LOG`, when set, still wins.
- `docker compose up` failed on a fresh checkout: the compose file mounted a
  `./config.yaml` that doesn't exist (Docker then mounts an empty directory there). The
  mount is now commented out — the image has a default configuration; uncomment it after
  creating the file.
- Stopping the server waited for every request in flight without limit (a request whose
  body never came, a large synchronous `$export`): they now get 30 s, then the server
  stops without them.
- `sazare-server backup` no longer copies the search index (derived, rebuilt on
  restore — 6 GB at 10M resources — and without its full-text half anyway).
- A conditional update (`PUT /Type?search`) sent no Subscription notifications or
  webhooks (every other write did); its 201 now has a `Location` header too.
- A Bundle entry's `request.ifMatch` was ignored, so a transaction or batch `PUT` /
  `DELETE` replaced whatever version was current. A transaction now fails as a whole
  (412) when an entry's version isn't current; a batch fails that entry (412).
- URLs the server builds follow the request everywhere: the Bulk Data manifest and status
  URL ignored `X-Forwarded-Host`; the CapabilityStatement's `implementation.url` and the
  SMART description used the bind address (`http://0.0.0.0:8080` in Docker), and `http`
  under the built-in TLS. Under TLS, a request without `X-Forwarded-Proto` is taken as
  https. The CapabilityStatement's OAuth endpoints are the identity provider's (or this
  server's `/token`) instead of a placeholder that wasn't a URI.
- **Every R4 resource type is searchable.** Only 28 types had search parameters; the
  others (Subscription, Medication, MedicationStatement, Consent, …) could be stored, but
  every search of them came back empty — `Medication?status=active` found nothing — and an
  unknown parameter wasn't a 400. All 146 R4 types now have their R4 parameters and are in
  the CapabilityStatement. The first start rebuilds the search index once, in the
  background.
- A resource type that isn't R4 (`POST /Foo`) is refused — 404 for the URL, 400 for a
  body (a Bundle entry, `$import`) — instead of being stored where nothing could find it.
- **`$everything` pages**: it returned a patient's whole compartment in one Bundle (all of
  it in memory), with relative full URLs. It now takes `_count` (100 by default, at most
  1000), `_offset` and `_type`, links the next page, and gives absolute full URLs; other
  parameters (`start`, `end`, `_since`) are a 400.
- **Group `$export` finds the members' resources in the index** instead of reading and
  testing every resource of the compartment's types — a group of a few patients on a large
  server read all of them.
- **A delete is a version in the history.** `DELETE` removed the current resource and
  left no trace in `_history`; it now records a version (the store's schema moves to 3),
  listed as a `DELETE` entry, and a vread of it answers 410. A re-create continues after
  it. History entries say `POST` for a version that created the resource (the first, or
  the one after a delete) and `PUT` otherwise — a re-create used to say `PUT`.
- `_summary=true` keeps each type's summary elements as R4 defines them; four types had
  a list, the others a guess (DiagnosticReport lost `issued` and `performer`). Resources
  returned with `_summary` or `_elements` carry the `SUBSETTED` tag.
- Writes no longer look for Subscriptions when there are none (an `$import` of 10M
  resources read the Subscription list 10M times). A Subscription set to `error` gets a
  new `lastUpdated` with its new version.
- A panic's message is logged (with where it happened) instead of going to stderr only.
- `$import` lists the first 100 errors (and how many more); a file of bad lines made a
  response as large as the file.
- The CapabilityStatement declares conditional update and delete (`single`) and the
  `_include` values of each type.
- Docker: a `HEALTHCHECK` on `GET /health`; `docker-compose.yml` gives a stop 45 s.
- Building needs Rust 1.89 (the README said 1.85; the updated SQLite binding needs 1.89);
  `rust-version` is set, and CI builds with it.

### Behavior changes
- **String search ignores accents as well as case**, as FHIR specifies: `family=jose`
  finds José, `given=nandu` Ñandú. `:exact` still compares as written. (Index format 5:
  part of the one rebuild of this release.)
- **Concurrent updates of one resource all succeed** (without `If-Match` the last one
  wins, each a version): 29 of 30 simultaneous PUTs to one id answered 409. Updates and
  patches of a resource now go one at a time; a patch is applied to the version current
  when it runs. With `If-Match`, one that names a version no longer current is a 412.
- A PATCH that isn't a JSON Patch (a FHIRPath Patch) is a 415 saying so; it was "invalid
  JSON Patch".
- **A create (`POST /Type`) ignores an id in the body** and assigns one, as R4 specifies
  (transaction and batch entries always did). It used to keep the body's id, or answer
  409 when it existed. To choose the id, `PUT /Type/{id}`. `$import` keeps the ids in the
  file.
- **An id is a FHIR id** (1–64 letters, digits, `-`, `.`) on every write; `a b`, `a_b`
  or a 70-character id were stored. Ids already stored are still read.
- Paths that are neither a resource type nor the server's own are a 404 that says so:
  `/_history` answered an empty search, `/Patient/_history` "Patient/_history not found".
- **Resources are checked against the R4 definitions of their shape.** An element the
  type doesn't define (`"bogusField"`, a misspelled `nmae`, `deceasedString`), a value of
  the wrong JSON type (`"gender": 5`), a list where the element has one value or one
  value where it repeats — all were stored as sent. They are now a 400 naming each (the
  first 20), on every write: REST, Bundles, `$import`. All 2912 R4 examples pass. Not
  checked: minimum cardinality, value formats beyond the JSON type, invariants. Writes
  are about 5% slower.
- **JSON only, said so**: a request for another format (`_format=xml`, an `Accept` that
  takes no JSON) is a 406 — it got JSON back — and a body in another (`Content-Type:
  text/plain`, XML) a 415 — it was read as JSON whatever it claimed. A form body is
  accepted for `_search`.
- A date search value that isn't a date (`date=notadate`, `_lastUpdated=gt20xx`) is a 400;
  it matched nothing.
- **Unsupported search syntax is a 400 instead of being ignored.** `_filter`, `_list`,
  `_query`, `_contained`, `_include:iterate`, a malformed or nested `_has`, and unsupported
  modifiers (`:text`, `:below`, `:in`, `:of-type`, `:identifier`, `:exact` on a token, …)
  were dropped, so the search matched more than asked — `Patient?_filter=…` returned
  every patient. Invalid `_count`, `_offset`, `_summary` and `_total` values are a 400
  too. `_format` and `_pretty` are accepted (JSON is the one format).

### Added
- **Searches inside a batch** (`GET Patient?gender=female` as an entry) answer the
  searchset Bundle of that search; they were refused ("must include id"). A conditional
  `PUT`/`DELETE` inside a Bundle is refused as such (it was taken for a resource type).
- `audit.retention_days`: audit entries older than that are deleted (at startup and
  hourly, a batch at a time). Unset, every entry is kept, as before.

### Changed
- The audit log's commits are no longer each synced to disk (one per request, reads
  included): a crash of the server loses nothing, a power loss the last entries.
- A reference's type modifier is applied: `subject:Patient=123` means
  `subject=Patient/123` (the type used to be dropped). `_tag:not=…` and the other `_`
  search parameters keep their modifier (one used to drop the whole parameter).
- **The Linux binaries run on glibc 2.28 or newer** (RHEL 8, Ubuntu 20.04, Debian 10, …).
  They needed glibc 2.39 (Ubuntu 24.04 or newer), so RHEL 8/9, Ubuntu 20.04/22.04 and
  Debian 12 couldn't run them. They are built against glibc 2.28 with zig as the linker —
  not as static musl binaries, which measured ~1.7x slower on large searches.
- **The Docker image is Debian (glibc) instead of Alpine (musl)**, for the same reason:
  large searches ~1.7x faster, imports ~1.3x. It is larger (Debian slim).
  The data volume and the `sazare` user (uid 10001) are unchanged.

### Tests
- The upgrade check in CI starts from 0.17.0, and from 0.16.0 and 0.12.0 as before.

## 0.17.0 — 2026-11-27

### Fixed
- Stopping the server while it rebuilt the search index in the background
  (`sazare-server stop`, SIGTERM) waited for the rebuild to finish — up to an hour at 10M
  resources — after logging that it had shut down. The rebuild now stops at once; its
  partial index is deleted and built again on the next start or `$reindex`.
- The `latest` Docker image follows releases only. Every push to `main` used to rebuild
  it, so `latest` (used by `docker-compose.yml`) could be an unreleased build; the newest
  `main` is now the `edge` tag.
- FHIR answers are `application/fhir+json`. `/metadata` and every error (400, 401, 403,
  404, …) were `application/json`, which strict clients refuse. What isn't FHIR keeps
  `application/json`: the Bulk Data export manifest, `/health`, `/token`,
  `/.well-known/smart-configuration`, the dashboard and static apps.
- The CapabilityStatement lists Appointment (it was stored and searchable, but not
  listed).
- A request handler that panics answers 500 with an OperationOutcome (and is counted in
  `/metrics`) instead of dropping the connection.
- Long-running servers: the SQLite write-ahead logs are cut back to 64 MiB after a
  checkpoint (an `$import` or a rebuild left them at gigabytes for good); a `/ws` client
  that reads nothing holds at most 64 queued notifications, more are dropped (a
  notification only says "search again"); the server pings each `/ws` connection every
  30 s and closes one that answered nothing for a minute.
- **`$export` no longer holds the export in memory.** It read every resource of the
  server at once and kept the output in memory for an hour — 300k resources took 400 MB
  more, and a large server could run out of memory. A job now writes its files under
  `<data_dir>/exports/` (deleted with the job, and on the next start), and the
  synchronous response is streamed as it is read, a page of resources at a time.
- **A crash no longer leaves the search index behind the store.** The two are separate
  databases; a crash or power loss between a write's two commits left a stored resource
  the index didn't find (a transaction Bundle or an `$import` stored first), or index
  rows for a write the store never got — until the next `$reindex`. The store now
  numbers every change to its resources, the index notes every resource it writes, and
  every minute and at shutdown the index records the change it matches. A start after a
  crash indexes again, from the store, only what changed after that point (logged as a
  warning).
- A database written by a newer sazare is refused at startup (migrations are
  forward-only) instead of being opened.
- A background server (`sazare-server start`) turns its log over at 50 MB while it runs
  (`logs/sazare.log.1` holds the one before). It used to do so only when started, so a
  server that ran for months grew one file without end. `SAZARE_LOG_FILE=<path>` gives
  `run` the same (for launchd and Homebrew's service, which keep stdout in one file); the
  Docker examples cap the log Docker keeps.

### Added
- `SECURITY.md`: how to report a vulnerability, and what a deployment must take care of.
- Releases include `SHA256SUMS` for the downloads.
- **Quantity search parameters**: `[prefix]number|system|code`, `number||code` (the code
  or the unit, any system) or the number alone, with FHIR's implicit precision and the
  comparison prefixes, `:missing` and `_sort`. Quantities, Ages, Durations and Money are
  indexed; units are compared as written (no unit conversion). Every R4 quantity
  parameter of the supported types comes with it: `value-quantity`,
  `component-value-quantity`, `combo-value-quantity` on Observation and the rest. The
  first start rebuilds the search index once, in the background. On an index still being
  rebuilt from an older version, a quantity search (or `_sort` by a quantity) answers 503
  until the new one is ready.

### Behavior changes
- `/metadata` and error responses are `application/fhir+json` instead of
  `application/json` (see Fixed).
- The resource store's schema moves to version 2 (a change log for the search index).
  Like every migration it is forward-only: to go back to 0.16, restore the backup taken
  before upgrading (UPGRADING.md).
- A `/ws` client that reads nothing gets at most 64 queued notifications; more are
  dropped.

### Performance
- **Writes wait for one disk sync, not three.** The search index no longer syncs each
  commit to disk (`synchronous=NORMAL`): what a power loss drops from it is indexed again
  from the store at the next start (see above). A single `PUT` on an NVMe disk: 21 ms →
  10 ms.
- **Faster index writes**: a rebuild and `$import` no longer clear rows a new resource
  can't have, and reuse their SQL statements. 300k resources: `$import` 72 s → 50 s, a
  rebuild 49 s → 27 s.
- **Patient-scoped searches narrow in the index.** A token limited to one patient's
  compartment used to read every match of a search and test each resource for the
  compartment before paging — every Observation of the server for a bare
  `GET /Observation`. Each resource's patient compartments are now indexed (computed by
  the same test the access check applies), and the compartment is one more criterion of
  the search: pages and totals come straight from the index. The page is still checked
  against the compartment. The first start rebuilds the search index once, in the
  background; until it switches, patient-scoped searches test each match as before, and
  quantity searches answer 503.

## 0.16.0 — 2026-11-26

### Changed
- **Index rebuilds happen in the background.** When the search index has to be rebuilt —
  new search parameters, a new index format, a missing full-text index — the server
  answers at once from the current index and builds a new one beside it (a new *index
  generation*, `search_index.gN.sqlite`), then switches to it; writes made during the build
  are replayed into it, and the old files are deleted once their last search is done. At
  10M resources the server used to be unreachable for the hours a rebuild took. Progress
  is in `GET /health` (`index.state`, `done`, `total`) and `/metrics`
  (`sazare_index_rebuild_active`, `sazare_index_rebuild_remaining`). `index.rebuild:
  blocking` restores the old wait; `manual` rebuilds only on `POST /$reindex`.
- `POST /$reindex` starts a background rebuild and answers 202 (409 while one runs).
- **Search index v2.** A new index format: integer keys for resource types, parameters,
  code systems and resources, one table per kind of value, and queries compiled to a
  single SQL statement driven by the most selective criterion. At 10M resources the index
  is 6 GB instead of ~60 GB, and searches that took seconds to a minute answer in
  milliseconds (unsorted and sorted pages of 9.6M Observations: 0.1–0.4 ms instead of
  0.7–62 s); totals stay exact. An existing index is rebuilt in the background on first
  start, the old one serving searches until the switch (see UPGRADING.md).
- `_total=none` now skips counting the matches (the next link still appears when there is
  a next page): the cheap way to page through searches matching millions of resources.

### Added
- **Every R4 search parameter of the supported resource types** (of type token, string,
  date, reference and number): the R4 definitions are bundled and fill what the built-in
  lists lacked — 211 parameters, among them Patient `address*`, `telecom`, `phone`,
  `email`, `active`, `deceased`, `language` (#34). They are advertised in
  `GET /metadata`; existing data is indexed for them by the background rebuild.
- `_include` works for every reference parameter, including those defined by an
  expression (e.g. `Appointment:patient`).
- Search parameter expressions (built-in and custom) may name a choice element without its
  type, as several R4 definitions do: `ServiceRequest.occurrence` finds
  `occurrenceDateTime` / `occurrencePeriod`.

### Behavior changes
- Unsorted search results come back in index order (insertion order for an unfiltered
  search) instead of by id. The order of an unsorted search is unspecified; use `_sort`.
  Ties in `_sort` keep insertion order.

### Tests
- Upgrade check in CI: a data dir written by 0.15.1 opened by this build — searches answered
  by the old index during the background rebuild and by the new one after the switch match
  the old release's, and a write made during the rebuild is found.
- Differential search tests: generated datasets (case and accent variants, repeated and
  missing values, open periods, references) × generated queries (tokens in all four forms,
  string modifiers, date prefixes, `:missing`, `:not`, OR lists, chains, `_has`, `_sort`,
  paging) are checked against a reference model of the FHIR search rules — the net under
  the search index v2 rewrite. Verified to catch planted errors in each area.

### Performance
- Searches (including `_summary=count`, `_include` / `_revinclude` and `$everything`) run on
  a pool of read-only index connections, off the async worker threads, waiting for a free
  connection before taking a thread. A long search —
  an exact total over millions of matches — no longer holds up other searches or the
  writer, and a long write (an `$import` batch) no longer holds up searches.

## 0.15.1 — 2026-11-26

### Fixed
- `sazare-server stop` could fall back to terminating the server (SIGTERM / `taskkill`)
  instead of asking it to stop: the control port judged the first network segment of
  the request alone, and the token header could arrive in a later one. It now reads the
  whole request, and `stop` sends it in one write.
- Basic-auth passwords (`password_hash`) are verified off the async worker threads, at most
  four at a time: a burst of wrong passwords — loopback addresses (reverse proxies) are not
  locked out — could otherwise occupy every worker, and each Argon2 check also takes
  ~19 MB of memory.
- A malformed `password_hash` (no salt or hash part) is a configuration error at startup,
  not a login that always fails.
- Empty `SAZARE_CONFIG`, `SAZARE_DATA_DIR`, `SAZARE_APPS_DIR`, `SAZARE_IG_DIR` mean unset
  (as compose files and unit templates often pass them).
- `auth hash-password` / `auth new-api-key` quote the names they print, so any name gives
  valid YAML; a hashing error is reported instead of printing an empty hash.

## 0.15.0 — 2026-11-26

### Changed
- **Commands instead of a bare server** (breaking): `sazare-server start` runs the server
  in the background and returns once it is up; `stop` shuts it down cleanly; `status`
  shows its URL and pid; `run` keeps it in the foreground (Docker, systemd, launchd,
  `brew services`); `backup <dir>` replaces `--backup <dir>`. `sazare-server` alone prints
  the help. A server in the foreground could be killed by an accidental Ctrl+C or a
  closed terminal; a background one can't.
- **One server per data directory**: a lock file keeps a second server off the same
  databases (it used to be possible, and unsafe).
- **Unknown configuration keys are an error** (a typo like `enable: true` left auth off,
  silently). The deprecated `plugins` key is removed.
- **Locations no longer depend on where sazare is started**: the configuration file is
  `--config`, `$SAZARE_CONFIG`, `./config.yaml` or the user configuration file; relative
  paths in it are relative to the file; data defaults to the user data directory; IG
  directories to the configuration file's directory (`ig.dir`, `SAZARE_IG_DIR`). The
  startup log states each. Existing `./data` / IG directories in the current directory
  are still used, with a warning.
- **Hashed credentials**: `key_sha256` for API keys and Argon2id `password_hash` for users,
  generated by `sazare-server auth new-api-key` / `auth hash-password`. Plaintext is
  warned about.
- `sazare-server logs [-f] [-n N]`; README: starting at boot or login (`brew services`,
  systemd, launchd, Windows Task Scheduler).
- Documentation is English only: the Japanese section of the README is gone, and sample
  names in the examples, the sample app, the benchmark data and the tests are no longer
  Japanese.
- **`examples/jp-core/` became `examples/ig/`**: a generic implementation-guide loader
  (`setup.sh <package-url>…`, `--terminology`, `--terminology-package`) and example
  loader, with JP Core as the worked example. JP Core is still checked end to end in CI
  (`ci/jp_core_check.sh` takes its search values from the package's own examples). The
  unused copies of JP Core examples under `sazare-core/tests/fixtures/` are gone.

### Behavior changes
- String `:exact` is case-sensitive, as FHIR defines it: `family:exact=Smith` no longer
  matches `SMITH` or `smith`. (It compared lower-cased values.) Plain and `:contains`
  string searches stay case-insensitive. String values are now indexed as written, so the
  first start after upgrading rebuilds the search index once.

## 0.14.0 — 2026-11-26

### Performance
Measured on 10M resources (300k Patients, 9.6M Observations, 68 GB):
- **Startup no longer scans the database**: it checked whether the index was empty with
  `COUNT(*)` and ran `PRAGMA optimize` (statistics) on every start — together over ten
  minutes at this size. Existence checks and no statistics pass: 0.3 s. The indexes are
  built to plan well without statistics.
- **Multi-parameter searches narrow first**: the most selective kind of parameter is
  evaluated first, and once the candidates are few, the remaining parameters are checked
  only against them. `Observation?patient=X&code=Y` 1,023 ms → 1 ms;
  `…&date=ge2020-01-01` 5,346 ms → 0.7 ms. `:not` / `:missing` complement against the
  candidates instead of the whole type.

## 0.13.0 — 2026-11-26

Security release: a second review (an external model's, verified line by line) found
authorization gaps the 0.11.0 hardening missed.

### Changed
- **Plugins are now "static apps", served under `/apps/<name>/`** instead of at the top
  level, and only when a directory is configured (`apps.dir` / `SAZARE_APPS_DIR`; there
  is no implicit `./plugins` any more). Apps can no longer collide with FHIR or server
  routes, so the reserved-name rules are gone. The listing moved from `/$plugins` to
  `/$apps`. `plugins.dir` / `SAZARE_PLUGIN_DIR` still work, with a deprecation warning.

- **The Docker image runs the server as an unprivileged user** (`sazare`, uid 10001). On
  start, the entrypoint hands the data directory to that user — volumes written by
  earlier images (as root) keep working with no manual step — and then drops root.
  Started with `--user`, it runs as that user and leaves ownership alone.

### Security
- Dashboard: values from stored resources and the audit log (names, ids, resource types)
  are HTML-escaped, and click targets no longer embed them in inline JavaScript. A
  resource with markup in, e.g., `Patient.name.text` could run script in an operator's
  browser.
- Conditional create (`If-None-Exist`, also in Bundles) and conditional update/delete only
  match resources the caller may see: a patient-scoped token could get another patient's
  resource back, or learn that it exists.
- Patient-scoped access can no longer create, change or delete resources outside the
  patient compartment (Practitioner, Organization, Medication, ...). Reading them for
  reference resolution still works.
- SMART scopes are read with their context and per permission:
  - The patient-compartment restriction is decided per resource type and permission, so
    a token mixing `patient/` and `user/` scopes (e.g. `patient/Observation.rs
    user/Observation.c`) no longer escapes it for what it may do only as the patient.
  - Bulk Data (`$export`, `$import`) requires a `system/` scope; `user/*.read`/`write`
    no longer passes.
  - SMART v2 permissions (`.c` `.r` `.u` `.d` `.s` and combinations such as `.rs`,
    `.cruds`) are understood; v2 granular scopes with a query (`?category=...`) grant
    nothing instead of everything of the type.
  - `POST /{type}/_search` and `$validate` need read/search, not write.
- `_include`, `_revinclude` and `$everything` leave out resource types the token's scopes
  don't allow reading.
- `/ws` needs Subscription read access, and patient-scoped tokens can't listen.
- `POST /token`: a backend client without `allowed_scopes` is granted no scopes (it used to
  get whatever it asked for); failed token requests count toward the failed-login lockout.
- A plugin can't be named `metrics` (it would have shadowed `/metrics`).

### Availability
- HTTPS: TLS handshakes run concurrently with a 10 s timeout. A client that opened a
  connection and never finished the handshake used to stop the server from accepting
  anyone else.
- Outbound calls (JWKS for JWT validation, SMART client JWKS, webhooks) have connect and
  total timeouts, and the JWKS fetch no longer holds a lock that every JWT request waits on.
- JWTs naming a `kid` are verified with that key only; an unknown `kid` refetches the JWKS
  once (picking up a key rotation) instead of falling back to the first key. A token
  without `kid` is accepted only when the JWKS has a single key.
- Async `$export` jobs expire an hour after finishing, and at most 8 are held at once
  (429 with `Retry-After` beyond that); the export is built off the async worker threads.
- `$browse` pages are capped at 100; `public_key_file` is read once, not per request.
- Subscription criteria are evaluated against the changed resource alone (an in-memory
  index of just that resource), so a write no longer costs a search over the whole type;
  criteria with chains or `_has` still use the full index.
- The TLS accept task stops — and releases the port — as soon as the server stops.
- Expired export jobs are dropped on any lookup (status/file → 404), not only when the
  next export starts; the synchronous export also runs off the async worker threads.

### Fixed
- Patient-scoped searches narrow to the compartment before paging, so `total`, the page and
  the `next` link are right (another patient's matches on the first page used to hide
  later ones).
- `$everything` covers every Patient-compartment resource type (it had a fixed list of 9)
  and answers with `application/fhir+json`.
- REST create/update keep every `meta` element (`tag`, `security`, `extension`); they were
  dropped, so `_tag` / `_security` missed resources written through REST.
- Re-creating a deleted resource continues its version history instead of overwriting
  version 1 (and the history table now refuses to overwrite any version).
- A create with a client-chosen id is atomic (two racing creates: one gets 409).
- `PUT` and batch/transaction entries refuse a body whose `resourceType` or `id` differs
  from the URL (400).
- `PATCH` can't change `resourceType` / `id` (422), validates a patched Subscription,
  stamps `meta` even when the patch removed it, and is a compare-and-swap (409 when the
  resource changed meanwhile).
- Subscriptions written through batch/transaction, conditional update or `$import` get
  the same validation as through REST.
- A history Bundle without versions omits `entry` instead of sending `[]`; audit entries
  record PATCH as an update.

## 0.12.0 — 2026-11-25

### Added
- `GET /metrics`: Prometheus metrics (requests and latency by route template, resources by
  type, database sizes, version, uptime). Operator-only when auth is enabled.
- Standard R4 reference search parameters the built-in lists lacked (e.g.
  `Observation.performer`, `MedicationRequest.medication`, `Patient.general-practitioner`,
  `Encounter.participant`), so chaining, `_include` and `_revinclude` through them work.
- The search index is rebuilt automatically on start when the set of search parameters
  changed (new built-ins after an upgrade, or an added/edited `searchparameters/` file).
- CI: Inferno US Core v7 runs alongside v8; a backup → restore round trip is tested.

### Behavior changes
- `_include` / `_revinclude` naming a parameter that is not a reference parameter of the
  source type is a 400 (it used to include nothing, silently).
- Chained searches deeper than 4 reference hops are a 400.

## 0.11.0 — 2026-11-25

Security release: authorization hardened throughout.

### Security
- Patient compartment enforced for patient-scoped tokens on every path: history/vread,
  update and PATCH content, conditional update, `_include`/`_revinclude` results.
- Subscriptions: patient-scoped tokens may not create or change them; `channel.endpoint`
  must be an absolute http(s) URL; rest-hook delivery reaches public addresses only, follows
  no redirects, times out after 30 s.
- `$reindex` / `$demo` are operator-only (API key, Basic user, or `system/*.write`).
- Bundles authorize every entry like the equivalent direct request.
- State-changing requests relying on browser-cached Basic credentials from another site are
  refused.
- Failed logins are audit-logged; 10 failures/minute from one address → 429 (loopback
  exempt).
- Plugin names that could shadow API routes are rejected; WebSocket `bind` only to existing
  websocket Subscriptions; the SMART token endpoint refuses to issue tokens when it can't
  verify the assertion audience.

### Behavior changes
- The binary listens on **127.0.0.1** by default (Docker keeps `0.0.0.0`). Set
  `server.host: "0.0.0.0"` — with auth enabled — to serve the network.
- With auth enabled, Subscriptions can't deliver to loopback/private addresses unless
  `subscription.allow_private_endpoints: true`.
- `POST /` (Bundles) accepts API keys and JWTs, not only Basic.

## 0.10.0 — 2026-11-24

### Added
- Full-text search: `_content` (whole resource) and `_text` (narrative). Case-insensitive
  substring matching, so Japanese works. Stored in `search_index.fts.sqlite`, built on the
  first start for existing data.
- `_total=none`.

### Changed
- `$import` writes the search index in batches (63.5k resources: 29.5 s → 16.6 s);
  `$reindex` uses one transaction per resource.
- `_sort` on narrowed result sets reads only those resources' values.

## 0.9.0 — 2026-11-24

### Added
- `validation.default_profiles`: validate resources that declare no `meta.profile` against a
  profile per type (`enforce` or `warn`).
- `_sort` (`_id`, `_lastUpdated`, any search parameter; `-` for descending).

### Behavior changes
- Without `_count`, searches return pages of **100** (they returned every match, although the
  links advertised 100). `_count` is capped at 1000.

## 0.8.0 — 2026-11-24

### Added
- JP Core code validation (opt-in): `examples/jp-core/setup.sh --terminology` loads JP Core
  and jpfhir-terminology; required bindings, including slices, are checked against complete
  code systems.
- Number search for custom SearchParameters of type `number`.
- CI: JP Core end-to-end job.

### Fixed
- `$export`: a malformed `_since` is a 400 (it was ignored, exporting everything).

## 0.7.0 — 2026-11-24

### Added
- JP Core guide and scripts (`examples/jp-core/`): all 8 JP Core search parameters work.
- `--backup <dir>` (online, consistent), `--config <path>`, `server.max_request_mb`.
- Custom search parameters: `where(... and ...)`, `where(resolve() is X)`, `[n]`.
- CI: Inferno US Core v8, search benchmark.

### Changed
- Search 30–600× faster on larger datasets (covering indexes; migrated automatically).

### Fixed
- Request bodies over 2 MB were rejected regardless of configuration.
- Custom search parameters were queried as strings (date prefixes, token `system|code`).
- Chain and `_has` ignored date prefixes; `$export` `_since` with an unencoded `+`.

### Behavior changes
- A `+` in a search value means a space (except in dates, where it stays a literal `+`).

## Earlier releases

0.1.0 – 0.6.6: see [GitHub Releases](https://github.com/fu-foo/fhir-sazare/releases).
