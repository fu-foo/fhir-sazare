# SMART authorization, in the one binary

Status: **proposed, revision 3** (after Opus's and Gemini's reviews of #236, and of #238–#242); §12 decided (the maintainer, 2026-12-15) · Target: 1.0 (the maintainer, 2026-12-13: 1.0 waits for this) · Author: Claude Code, with the maintainer

## 1. Why

sazare is a resource server: it checks a token (API key, Basic, JWT) and answers. Tokens
for people come from an identity provider the operator runs beside it; sazare's own
`/token` serves only SMART Backend Services. The README says so ("No built-in OAuth
authorization server for user login"), and by the book that separation is right.

What it costs is the thing sazare is for: one file, started, and it works. A SMART app
can't be pointed at a fresh sazare, and Inferno's US Core suite can't be run against it
past the FHIR API group: the launch groups need an authorization server, and the
granular-scope groups need tokens only a launch gives.

The maintainer's decision (2026-12-13, knowing the argument for separation): sazare
carries a small SMART authorization server in the same binary, so that the whole Inferno
US Core suite runs against one process, and 1.0 waits until it does. This design keeps
the separation where it matters, inside: the authorization server is a crate apart that
the resource server meets only through tokens and keys (§4), off unless asked for, and
idle when an identity provider is used instead.

## 2. What is claimed at the end, and what is not

Claimed, each with its check in CI (CLAUDE.md rule 8):

- **Inferno's US Core suites, v7 and v8, every group, against sazare alone**: SMART App
  Launch (standalone and EHR launch, OpenID Connect, token refresh), the US Core FHIR
  API with the launch's token, and Granular Scopes 1 and 2, under the SMART App Launch
  2.0 and 2.2 options. The kit marks the launch groups optional (US Core: a capability
  set SHOULD be supported, SHALL for certified systems); they are run and pass all the
  same, or the README lists which doesn't and why. All of it of a sazare served over
  TLS (§3).
- **Every server requirement of SMART App Launch 2.2 accounted for** (§3): tested by
  Inferno, tested by sazare, or listed as not applicable with its reason.
- **US Core's SMART obligations** (scopes.html: the required scopes, the granular scopes
  for Condition and Observation, token introspection, the well-known metadata).

Not claimed:

- **ONC certification**, or Inferno's (g)(10) certification kit. sazare is not a
  certified EHR and this doesn't make it one.
- **An identity provider.** No registration by users, no password reset, no MFA, no
  federation, no SAML, no admin screens. Users and apps are the operator's, in the
  configuration file (§5.1). An operator who needs more uses an identity provider, as
  today; nothing of this design runs then.
- **Dynamic client registration** (RFC 7591), **User-access Brands**, **SMART App
  State**, the patient banner and style contexts (`context-banner`, `context-style`),
  standalone encounter context. Their capabilities are not listed in the well-known
  document, and no capability set sazare claims needs them (conformance.html: Patient
  Access for Standalone Apps is `launch-standalone`, a public or symmetric client,
  `context-standalone-patient`, `permission-patient`; Clinician Access for EHR Launch
  is `launch-ehr`, a public or symmetric client, `context-ehr-patient`,
  `context-ehr-encounter`, `permission-user`, `permission-patient`).

## 3. What is required, and who checks it

Passing Inferno is the goal one can see. It is not the requirement. Counted from the
kits' own requirement lists (smart-app-launch-test-kit 1.0.2,
`requirements/generated/smart_stu2_2_requirements_coverage.csv`; us-core-test-kit at
5e01e4e, `us_core_v800_requirements_coverage.csv`):

| SMART App Launch 2.2.0, server SHALL / SHALL NOT | all | tested by Inferno's SMART suite |
|---|---|---|
| app-launch.html | 40 | 24 |
| scopes-and-launch-context.html | 30 | 6 |
| conformance.html | 37 | 10 |
| client-confidential-asymmetric.html | 18 | 0 |
| client-confidential-symmetric.html | 1 | 0 |
| token-introspection.html | 11 | 7 |
| backend-services.html | 17 | 6 |
| brands.html | 18 | 0 |
| **all** | **172** | **53** |

Inferno tests 53 of 172, and the US Core suite runs a part of those tests. What it
leaves out is where an authorization server goes wrong without anyone seeing: that the
`code_verifier` is checked (app-launch #31), that `state` comes back exact (#59), that a
refresh token is bound to its client and never widens what was granted (#103, #104),
that a batch is authorized entry by entry (scopes #130), that a patient-scoped grant
establishes one patient (#164), that an assertion's `jti` is not taken twice
(asymmetric #336). A server can pass every Inferno test and fail all of these.

So the check is the list, not the kit (rule 1: rules come from the specification):

- `ci/smart_requirements.tsv`: one row for each of the 172, by the kit's id, with how it
  is met: `inferno <test id>`, `test <name of a sazare test>`, `n/a` for a row asked
  only of a server that lists a capability or has a field sazare's well-known document
  doesn't (the 18 of brands.html; the capabilities §2 leaves out), or `operator <a
  heading of the README>` for what is asked of whoever runs the server and no server
  can do for them (a HIPAA risk regime, one time source, consent policies: US Core's
  security page). The rows come from the kit's CSV by a
  generator (`ci/regenerate.sh` runs it); only the last column is written by hand.
- A CI check (`ci/smart_requirements.py`): every row has an answer; a row can't go from
  met to unmet (a ratchet, as `validator_baseline.json`). Until a row is met it reads
  `planned <milestone>`, and the README's claim waits for none left. So that a row isn't
  met in name only:
  - a sazare test is taken from **the test run's results** (it ran and passed), not
    found in the source: an ignored test, or one behind a feature CI doesn't build,
    meets nothing;
  - the test says which rows it holds (`requirement: app-launch-31` in its doc comment),
    the check reads that, and a test may hold a few rows, not dozens;
  - an `n/a` row names the capability sazare doesn't list, and the check reads the
    well-known document of a running server to see it isn't there (brands.html's 18).
    The name is the one the row itself depends on (the capability its text names, or
    what the check lists for the row), so a name that is merely absent from the
    document, a misspelt one included, answers nothing;
  - a row still `planned` for a milestone that has ended fails;
  - what a row says is never sent (`tenant` in a token response, which has no
    capability to go by) is answered by a test that it isn't, not by `n/a`.
- US Core 8's own list has 268 server SHALL / SHALL NOT, 138 with an Inferno test. This
  design accounts for the ones of scopes.html and security.html the same way. The rest
  (profiles, search, must-support) are a question for after it: the README claims the
  FHIR API suite, not the list.

What US Core 8 adds for every server (scopes.html of 8.0.1, read 2026-12-13):

- Resource-level scopes for the types sazare serves, and the granular scopes for
  Condition (`category` encounter-diagnosis, problem-list-item, health-concern) and
  Observation (`category` laboratory, social-history, vital-signs, survey, sdoh): "Other
  systems only need to support scopes for the US Core APIs they support", and sazare
  serves both.
- "US Core Server SHALL support token introspection."
- In `/.well-known/smart-configuration`: `scopes_supported` listing the required scopes,
  and `introspection_endpoint`. "Servers SHALL allow users to select a subset of the
  requested scopes at the approval time."
- A capability set for user-facing apps SHOULD be supported (Patient Access for
  Standalone Apps, Clinician Access for EHR Launch); for certified systems both SHALL.
- And security.html, for every system (the kit's ids): "For Authentication and
  Authorization, Systems SHALL support any SMART App Launch Version 2.0.0" (#570), which
  reads past the SHOULD above and is the maintainer's decision put as a requirement;
  TLS 1.2 or higher for what crosses a network that isn't secure (#564); audit logs
  (#562); one source of time (#558). SMART's backend-services.html asks TLS 1.2 of every
  exchange (#231). So what this design claims, it claims of a sazare **served over
  TLS** (its own `server.tls`, or a proxy's): §12.5, §12.11.

The table's rows are the kit's reading of the pages. Where the kit counts a lowercase
"should" as a SHALL (scopes #130: "batch and transaction requests should be validated
based on the actual requests within them"), the row says so.

Found while reading, a defect of today: the well-known document lists `permission-v2`,
which conformance.html defines as "support for SMARTv2 granular scope syntax"; sazare
reads the `cruds` letters and grants nothing to a scope with a query. The README says
so; the document claimed the capability all the same (§12.9; **taken out**, 2026-12-15,
and back with G1's first part, which evaluates such a scope for a read and a search).

## 4. The shape: one binary, two parts

```
                    one process, one port
 ┌──────────────────────────────┐      ┌───────────────────────────────┐
 │ sazare-authz (new crate)     │      │ sazare-server (as today)      │
 │  /authorize  /token          │      │  FHIR REST, search, Bundles   │
 │  /introspect /jwks           │ ───▶ │  checks a token:              │
 │  login, consent, launch page │tokens│   signature, iss, aud, exp,   │
 │  users, apps, grants, keys   │ keys │   scopes, patient             │
 └──────────────────────────────┘      └───────────────────────────────┘
```

- **`sazare-authz`** is a library crate with no dependency on `sazare-server` or
  `sazare-store`. It owns everything about a person at a browser. It learns about FHIR
  data through one small trait the server implements (`Directory`: does this Patient
  or Practitioner exist, a name to show at consent, the patients a practitioner may
  pick from and a patient's encounters, a page at a time). It never reads or writes a
  resource.
- **`sazare-server`** learns about the authorization server only what it would learn
  about an identity provider: the keys to check a signature with, and the claims of a
  token (`scope`, `patient`, `fhirUser`, `client_id`). The check of a token is today's
  code (`auth.rs`), as it checks a backend client's token or an identity provider's
  (§12.3 decides which of the two signatures sazare's own tokens carry). Nothing in a
  handler asks "was this token ours".
- **Off by default.** Without its settings (§9) no route of it exists (404, as
  `/.well-known/smart-configuration` is today), and `auth.jwt.jwk_url` (an identity
  provider) together with it is a configuration error: one issuer of people's tokens.
- **Backend Services** (`smart.rs`: `/token` with `client_credentials`) moves into the
  crate unchanged in behaviour, so one token endpoint answers the three grants. Its
  promises in STABILITY.md stay.

The test of the boundary: `sazare-authz` builds and passes its tests without the server,
and the server's tests pass with tokens made by a test key and no `sazare-authz` in the
picture (as `authz_matrix_test.rs` does today).

## 5. The authorization server

### 5.1 Who and what it knows

All from the configuration file, read at start; no database of users, no screen to edit
them (§12.2).

- **Apps** (clients): `client_id`, a name shown at consent, `redirect_uris` (each
  compared as a whole string, no patterns), `launch_uri` (for the launch page), the
  scopes it may be granted, and how it authenticates: `public` (PKCE alone) or
  `asymmetric` (`jwks` or `jwks_url`, as a backend client today). `symmetric` (a client
  secret) is decided in §12.4.
- **Users**: a name, an Argon2id hash (as Basic users: `auth hash-password`), and who
  they are in FHIR: `fhir_user: Patient/x` or `Practitioner/y`. That one field decides
  what they can ever grant:
  - a **patient user** grants `patient/` scopes for their own Patient (or the ones
    listed for them: a parent). Never `user/` or `system/` scopes: in sazare a `user/`
    scope reaches every patient. What a `patient/` grant writes is its patient's alone
    (#238: one field naming the patient was enough, so a write could land in another
    patient's record; found by the review of this design). Whether a patient user may
    grant write scopes at all in 1.0 is §12.12.
  - a **practitioner user** grants `user/` scopes, and `patient/` scopes for a patient
    they pick.
  These users are not Basic users: their password opens the login page only, never the
  API or the dashboard.

### 5.2 The authorization request

`GET` or `POST /authorize` (`authorize-post`), SMART App Launch 2.2 §"Obtain
authorization code". Checked before anything is shown, in this order.

Answered with a page here, never a redirect (RFC 6749 §4.1.2.1: the target isn't
trusted yet):

1. No parameter is there twice (RFC 6749 §3.1), in the query, in the body, or one in
   each (`authorize-post`).
2. `client_id` is a registered app.
3. `redirect_uri` is one of its registered ones, the same string.

From here a failure goes back to the app at `redirect_uri` as `error=`, with `state`
when there is one:

4. `state` is there (`invalid_request` without): it comes back exact (app-launch #59).
5. `response_type=code` (`unsupported_response_type`); `request` and `request_uri` are
   refused (`request_not_supported`, `request_uri_not_supported`).
6. `aud` is this server's FHIR base URL.
7. `code_challenge` is there, 43 to 128 characters of base64url, and
   `code_challenge_method=S256`: for every app, public or not. `plain` or none is
   `invalid_request`. There is no setting to turn PKCE off.
8. `scope`: unknown scopes are dropped, not errors; what is left is cut to what the app
   may have and, after login, to what the user may grant (§5.1).
9. `launch` (EHR launch) names a launch this server made, for this app, not yet used,
   not expired, and, once the user is known, made by this user (§5.5).

A request that passes is **kept by the server** (in memory, a random id, bound to the
browser's session, minutes to live): what the user logs in for and consents to is that
stored request. `nonce`, when sent, is kept with it for the `id_token`.

### 5.3 Login, consent, and the pages

- Pages are HTML forms rendered by the server, with **no script at all**
  (`Content-Security-Policy: default-src 'none'; style-src 'self'; frame-ancestors
  'none'; base-uri 'none'`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store`).
  No script means nothing to inject into, and that CI can be the user with plain HTTP
  requests (§10). `form-action` is `'self'` on the login page; on the consent page it
  also names the origin of the request's `redirect_uri` (checked in §5.2): Chromium and
  WebKit hold the redirect that answers a form post to `form-action`, so `'self'` alone
  would stop the consent's redirect to the app in those browsers and nowhere else.
- **Every form carries a token** bound to the browser's session, the login form too: a
  session cookie exists before login (so a login can't be forged into a victim's
  browser to make them act as the attacker), and a new id replaces it at login (no
  fixation). The stored authorization request and the form tokens move to the new id
  in the same step, and nothing is found by the old one after it: a request left
  behind would be lost at login, and one still reachable by the old id is the fixation
  the new id is there to end. The cookie: random, `__Host-` prefix and `Secure` under TLS, `HttpOnly`,
  `SameSite=Lax`, path `/`; sessions are kept in memory, ended by time, by logout, or
  by a restart. (With `SameSite=Lax` a `POST /authorize` coming from another site
  arrives without the cookie: the user logs in again. That is the safe side.)
- **Login**: user and password; an unknown user costs an Argon2 verification too, and
  the message is one. The lockout is today's (`failed_logins`): by the client's
  address, so one address guessing can't lock a user out for everyone else. What it is
  not: behind a reverse proxy every request has the proxy's address, and loopback
  addresses aren't counted (§12.13).
- **Consent**: the app's registered name, the user, and each scope asked for as its own
  checkbox, in words ("Read and search Observations: laboratory"), so a subset can be
  given (US Core). A patient picker when the grant needs a patient and the user may
  choose. The form posts **only** the stored request's id, the scopes ticked and the
  patient picked; `client_id`, `redirect_uri`, the challenge and `state` are read from
  the stored request, never from the form. What is ticked and picked is checked again
  against what was offered (a patient not offered, a scope not asked for: refused).
- A decision is not remembered: each authorization shows consent (no silent grant to an
  app that only looks like the last one).
- A real browser sees what a script playing the user can't (CSP, cookie attributes,
  redirects after a post): the pages are walked through in Chrome and in Firefox,
  login to the app's redirect, by a CI job (§10).

### 5.4 Codes and tokens

- **Authorization code**: 256 random bits, kept in memory (hashed) for 60 s, for one
  use, bound to the app, the `redirect_uri`, the challenge, the user, the scopes and
  the patient. Shown twice, the second use fails and the grant it made is revoked
  (RFC 6749 §4.1.2); the access token already out lives to its end (below).
- **`POST /token`**, `authorization_code`: the app authenticates as registered (none
  for `public`, a signed assertion for `asymmetric`, checked by today's code with its
  `jti` memory); `redirect_uri` equals the request's; `code_verifier` hashes to the
  challenge. Answer: `access_token`, `token_type: Bearer`, `expires_in`, `scope` (what
  was granted, which may be less than asked), `patient` when one is in context
  (`encounter` too, from an EHR launch that had one), `id_token` with `openid`,
  `refresh_token` with `offline_access` or `online_access`; `Cache-Control: no-store`,
  `Pragma: no-cache`.
- **Access token**: a JWT as `/token` issues today for backend clients, 300 s by
  default (`token_ttl_secs`), carrying `scope`, `patient`, `fhirUser`, `client_id` and
  the grant's id (for the audit log). Not revocable one by one: its life is its limit,
  and that is why it is short (§12.3 on its signature).
- **Refresh token**: 256 random bits, stored as a SHA-256 hash in a new file of the data
  directory (`authz.sqlite`: grants and refresh tokens; UPGRADING notes it, the backup
  takes it; the RSA key that signs `id_token`s is in the data directory too and the
  backup takes it as well, so a restored server signs with the key apps already have,
  and a backup is then a secret to keep as the data directory is: the README says so). Bound to its app (and the app's authentication), never more than the
  grant's scopes, fewer if asked. **Rotated at each use**; an old one shown again
  revokes the grant (a stolen copy and the app can't both go on). `offline_access` lives
  for a set time (§9), `online_access` no longer than the login session, which a restart
  ends (sessions are in memory): after one, an `online_access` token is refused.
- **Revoking**: a grant ends when its app gives its refresh token up (`POST /revoke`,
  RFC 7009), when its user ends it (a page of their grants, each with a button), when
  its refresh token is shown twice, or when, at start, its user or app is no longer in
  the configuration or the user's `fhir_user` has changed. A 30-day token nobody can
  cut off would be the alternative.
- **`id_token`** (`openid`, with `fhirUser`): RS256, `iss` this server, `aud` the app,
  `sub` stable for the user, `fhirUser` the absolute URL of the user's resource, and the
  request's `nonce` when it had one (OpenID Connect Core). The key
  is an RSA key of this server's, made at first start if none is given, in the data
  directory with the store's permissions; `GET /jwks` and
  `/.well-known/openid-configuration` publish it. (aws-lc-rs, already in the tree,
  makes RSA keys (rustls brings it), so the `rsa` crate need not be added: it has
  carried a timing advisory (RUSTSEC-2023-0071), and CI's `cargo audit` fails on any.
  If making the key proves a problem on a platform, the key is the operator's to
  supply: decided at that milestone, said in the README either way.)
- **`POST /introspect`** (RFC 7662; US Core SHALL): for a token of this server's,
  `active`, `scope`, `client_id`, `exp`, and `patient`, `fhirUser`, `iss`, `sub` when it
  has them; for anything else `{"active": false}` and nothing more. The caller
  authenticates, as SMART says (token-introspection #282), with a bearer token of this
  server's, a backend service's or an app's: a client allowed to introspect (a setting
  on the client or the app), or an operator's credentials. Not open.
- **A revoked grant and the 300 seconds.** Revoking ends the refresh token at once and
  makes introspection answer `active: false` at once. The resource server takes an
  access token already issued until it expires: it checks the signature and the time,
  and asks nobody (§4). Up to `token_ttl_secs`, then. The README says so where it
  describes revoking; a deployment that can't have that shortens the lifetime.

### 5.5 EHR launch

"Launched from the EHR" needs an EHR's screen. The authorization server serves one page
for it (`/launch`), **for practitioner users only** (a patient user is refused, 403: a
launch names a patient, and theirs to name is their own). After login, the user picks a
patient, optionally one of that patient's encounters, and a registered app; the server
makes a launch (random id, 5 minutes, one use, bound to user, app, patient and
encounter) and sends the browser to the app's `launch_uri` with `iss` and `launch`. The
app's authorization request then names it; at `/authorize` the user logged in must be
the one who made it (§5.2, 9). The patient is not asked for again, and the token
carries it, and the encounter with `launch/encounter`. Consent is shown as for any
request (§5.3). The dashboard stays as it is (operators, Basic); it can link here.

## 6. The resource server's part

### 6.1 Granular scopes

A scope with a query (`patient/Observation.rs?category=…|laboratory`) is a search on its
type ("constraints based on FHIR REST API search parameter syntax"). It is evaluated
with the search machinery sazare has, not with a rule for `category` (rule 2).

**What a grant is.** Today `scope_grant` answers one of two things for a type and a
permission: everything, or the patient's compartment. With queries that is no longer
enough, and the definition is written here first, for the SQL and the one-resource
check both to be made from:

> For a type and a permission (`r` and `s` each on its own, never mixed), the grant is a
> list of **terms**, joined by OR ("scopes can be combined to represent a union of
> access"). Each scope naming the type (or `*`) with that permission gives one term:
> **(the token's patient's compartment, if the scope is `patient/`) AND (its query, if
> it has one)**. A term with neither is everything, and the grant is then everything.

So `patient/Observation.rs?category=laboratory` with `user/Observation.rs?category=
vital-signs` is (this patient's AND laboratory) OR (vital-signs, any patient): not the
compartment over both (too narrow), and not everything because a `user/` scope is there
(too wide, and the easy mistake from today's code). `compartment_restricted` and the
two-valued `Grant` are replaced by this list; tests hold mixed tokens of each shape.

- **What a query may hold, at first: only what the differential tests cover.** A token
  parameter of the type with a plain value (`system|code`, `code`), parameters joined
  by `&`. Not a modifier (`:not`, `:missing`, `:in`…), not a comma (an OR within a
  value), not a chain, `_has`, `_filter` or a result parameter: SMART 2.2 calls
  modifiers, chains and `_filter` in scopes experimental. The one-resource answer and
  the SQL are shown equal only where the differential tests go, so that is where the
  line is; widening it is widening them first.
- **Fail closed, and say so**: a scope whose query is outside that line grants nothing,
  and the 403 names it, as today's does for every query. So does a wildcard with a
  query (`patient/*.rs?category=…`): "`*`" in the definition above is a scope without
  one. A parameter means different things from type to type and is absent from most, so
  such a scope gives no term for any type.
- **Search**: the terms are joined into the search's SQL, where the patient compartment
  is joined today, so totals, pages and `_summary=count` count only what the token may
  see. The searches a transaction makes inside (a conditional reference, `ifNoneExist`,
  a conditional update's match) go the same way.
- **One resource** (read, vread, a history entry, an included resource, `$everything`,
  a Bundle entry, the match of a conditional interaction): "does this version match a
  term", answered from the resource itself: the values `IndexBuilder` extracts from it,
  matched by the search rules, since only the current version is in the index. Two ways
  to one answer is how they come apart. `sazare-store`'s differential tests already
  hold a model that evaluates a query against a resource's extracted values and compare
  it with the executors; the matcher is that model made the product's. Both use the
  same extraction, so an error there shows in both alike and can't set them apart; what
  the tests must grow to is the data (they generate Patients and Observations: G1 adds
  Condition and `category`) and the R4 examples with the scope queries.
- **History**: an instance's history and a vread need `r`; a type's and the system's
  history need `s`. Each version is judged by itself: a version that matched is shown
  though the current one doesn't, and the reverse is not (the token may see laboratory
  results; a result that was one is one at that version). That holds for the
  compartment part of a term as for the query: a version that was patient a's is a's
  to see after the resource was moved to b, and the versions since are not. Whether
  today's history answers so is looked at in G1 before anything is changed, and it
  has a row in §7. Looked at (2026-12-15, with G1's first part): a vread judges the
  version by itself, as here; an instance's history is refused whole when any of its
  versions is outside the compartment, which shows less than this rule and never
  more. G2 decides between them; G1 changes neither (a scope with a query grants
  nothing for a version or a history yet). Decided (2026-12-15, the maintainer): the
  rule here. An instance's history shows the versions within reach and leaves the
  others out, of its entries and its total, for the compartment as for a query; with
  no version within reach it is the 404 of an id that isn't there. What it says of a
  version shown (created or updated, the time it was current) is read from all the
  versions. It tells nothing a vread of each version didn't.
- **Out of scope looks like not there**: a read of a resource the grant leaves out is a
  404, as another patient's is (Inferno takes any 4xx), and no OperationOutcome names
  an id the grant leaves out.
- **Every path that returns or changes a resource is listed with its test** before the
  first line is written, in the PR, as the ten write paths are for `write::prepare`:
  read, vread, the three histories, search (GET and POST, `Patient/x/Observation`, the
  system's with `_type`), `_include` and `_revinclude` with `:iterate`, chained
  parameters and `_has` (through a type the grant narrows: refused, since they would
  tell what is outside it), `$everything`, batch and transaction entries (scopes #130)
  and their inner searches, the conditional interactions, Subscriptions (rest-hook and
  `/ws`: a token whose grant for the criteria's type is narrowed may not create one),
  and whatever the list turns up. And the ones a narrowed token must not reach at all,
  each with a test that it doesn't: `$export` and its files (it takes `system/*`
  unnarrowed, as today; `_typeFilter` is not a way round), `$import`, the dashboard's
  `$browse` and `$status`.
- **Writes**: US Core's granular scopes are `.rs`. For `c`, `u`, `d` with a query the
  rule would be: the new content matches (create), the stored and the new both match
  (update, patch), the stored matches (delete). Until that is built and tested they
  grant nothing, said in the 403 (§12.6).

### 6.2 What else changes there

- The key source of §4, and `fhirUser` and `client_id` read from a token for the audit
  log.
- `/.well-known/smart-configuration` with the authorization server on: `issuer`,
  `jwks_uri`, `authorization_endpoint`, `token_endpoint`, `introspection_endpoint`,
  `grant_types_supported`, `code_challenge_methods_supported: ["S256"]`,
  `response_types_supported`, `scopes_supported`, and `capabilities`. A capability is
  added by the change that makes its test pass, never before (the lesson of
  `permission-v2`); the document is checked against the behaviour as the
  CapabilityStatement is (`ci/http_compare.py`'s `capability` case).

## 7. Threats, and the test that holds each

Each is a test in `sazare-authz` or the server's `tests/`, shown to fail with the check
taken out (CLAUDE.md), and a row of the PR that adds it.

| Threat | What stops it |
|---|---|
| Open redirect: a link to `/authorize` that sends the user to a site of the attacker's | §5.2: nothing is redirected until `client_id` and `redirect_uri` are checked, whole-string |
| A stolen authorization code used by another app or twice | bound to app, `redirect_uri` and PKCE; one use; reuse revokes |
| PKCE left out or downgraded | S256 required of every app; no `plain`; no switch |
| A forged login, authorization or consent post (CSRF, login CSRF); the pages framed (clickjacking) | a token in every form bound to a session that exists before login; `SameSite=Lax`; `frame-ancestors 'none'` |
| Consent form tampered: the app, the redirect, a scope or a patient that wasn't offered | the request is the server's copy; the form carries its id, the ticks and the pick, checked against what was offered (§5.3) |
| A parameter sent twice to pass one check and be used by another | refused before anything else, on a page (§5.2, 1) |
| A patient user granting more than their own record | the user's kind caps the grant (§5.1); a `user/` or `system/` scope is never theirs |
| A patient's token writing into another patient's record | a `patient/` grant writes only what is in its patient's compartment and no other's (#238) |
| A patient user making a launch for another patient | `/launch` is for practitioner users (§5.5); a launch is used only by the user who made it |
| A grant revoked, its access token still taken | not stopped: up to `token_ttl_secs` (§5.4), said in the README |
| A scope with a query read wider than it is (a `user/` scope beside it; `r` taken for `s`) | the grant is the list of terms of §6.1, and tests of mixed tokens |
| A refresh token stolen; scopes widened at refresh | hash only at rest; rotation, reuse revokes the grant; scope never above the grant's; bound to the app |
| A `launch` id guessed, replayed, or used by another app or user | 256 bits, 5 minutes, one use, bound to all three |
| A token made for another server; an assertion replayed | `aud` required and checked (today's code); `jti` remembered (today's code) |
| Algorithm confusion on a signature | the algorithm from the key's type, never the header (today's rule, `smart.rs`) |
| An `id_token` or a refresh token presented as an access token | an `id_token`'s `aud` is the app, not this server, and its key is not the access tokens' (§12.3); a refresh token is no JWT |
| A grant that outlives its reason: the user removed, the app removed, the token lost | revoked at start, by the user, by the app (§5.4) |
| Login guessed; users told apart | lockout; one cost for known and unknown users; one message |
| A resource moved from one patient to another: its earlier versions shown to the new patient, or its later ones to the old | each version judged by itself, compartment and query (§6.1); a test moves one and reads its history with each patient's token |
| Session fixation; a session read by a script | new id at login, the stored request moved to it and nothing left under the old one; `HttpOnly`; no script on the pages |
| Codes or tokens in logs, the audit log, `Referer`, or caches | never logged (ids only); `no-referrer`; `no-store` |
| Introspection used to probe tokens | caller authenticated; unknown tokens answer only `active: false` |
| Memory filled with pending authorizations | bounded tables, oldest dropped; the lockout per address |
| Granular scope bypass through another path | §6.1's list, each path with its test |

One the pages can't close by themselves: **a page under `/apps/` is the same origin**
as the login and consent pages (`apps.dir` serves the operator's static apps from this
server). Script from that origin can fetch the consent page, read its token and post
it: whatever the forms carry. And a SMART app served from `/apps/` and launched by this
server is just what one would set up. It is closed by another origin. In 1.0 the two
aren't served together: `apps.dir` configured with the authorization server on is
refused at start (§12.8), and an operator who wants both serves the apps from another
origin (another server, or another sazare without the authorization server).

## 8. Audit

The audit log gains: login (success and failure, the user), consent given or refused
(user, app, scopes, patient), each grant made, refreshed and revoked (the grant's id),
each introspection (the caller). Never a code, a token or a password. Resource
requests name the grant's id and `client_id` from the token, so a record of data read
leads back to the consent that allowed it.

## 9. Settings

Each is a promise (rule 7), so few, and none that weakens the flow. Under the
`auth.smart` that exists, with a switch of its own (decided, §12.1):

```yaml
auth:
  jwt:
    issuer: "https://fhir.example"      # as today; the base URL every endpoint derives from
  smart:
    backend_clients: [...]              # as today
    authorization:
      enabled: true                     # the one line that opens the login and consent pages
      apps:
        - client_id: growth-chart
          name: "Growth Chart"
          redirect_uris: ["https://apps.example/growth/callback"]
          launch_uri: "https://apps.example/growth/launch"
          auth: public                  # or: asymmetric, with jwks / jwks_url
          allowed_scopes: ["launch", "launch/patient", "openid", "fhirUser",
                           "offline_access", "patient/*.rs"]
      users:
        - username: drsmith
          password_hash: "$argon2id$…"
          fhir_user: "Practitioner/smith"
        - username: amy
          password_hash: "$argon2id$…"
          fhir_user: "Patient/amy"
      refresh_token_days: 30            # offline_access; default 30
```

At start:

- `enabled: true` with no app or no user is refused (on, and nothing could log in or be
  launched). Apps or users written with `enabled` false or absent start with the flow
  off and a warning that says so (the line forgotten is noticed).
- Together with `auth.jwt.jwk_url` (an identity provider): refused (§4).
- `redirect_uris` and `launch_uri` must be `https`, or `http` on a loopback address (a
  native or local app); anything else is refused. No setting loosens this.
- A `client_id` that is this server's FHIR base URL is refused (an `id_token` for that
  app would carry the access tokens' audience).
- `auth.jwt.secret` is required and at least 32 bytes, as today's check has it.
- Together with `apps.dir`: refused (§7, §12.8). And with `SAZARE_UI_DIR` (a UI of
  the operator's at `/ui/`): the same pages on the same origin (found by a review of
  the whole, 2026-12-16, which named it as something to keep in mind).

Not settings: PKCE, the code's life, rotation, the pages' headers, consent every time.

## 10. The check, in CI

- **Inferno with a user played by a script.** The kit's `execute_script` runs a session
  step by step and, where a test waits for the browser, runs a command (the kit drives
  its own reference server this way, with Selenium). `ci/smart_user.py` is that
  command: with plain HTTP and a cookie jar it follows the authorization URL, posts the
  login and the consent forms, and follows the redirect back to Inferno. No browser:
  the pages have no script (§5.3). The draft #235 showed the first half (2026-12-13:
  the FHIR API group, then the FHIR API parts of both granular groups, in one session,
  each step with its own token; the granular tests failed as a server that grants
  nothing to such scopes should make them). The launch steps are added as the
  milestones reach them. CI's tokens stand in for a launch's in the FHIR API parts
  only, and differ from one: they live four hours (a launch's 300 s), carry no
  `fhirUser` or `client_id` (added when §6.2's audit entries read them), and
  `received_scopes` is what was asked for, not what a consent granted. Inferno runs on the runner itself, so its redirect URI is
  `http://localhost:4567/…`: a loopback address, inside what §9 allows.
- **What the script can't see, a browser is shown** (§5.3): CSP, cookie attributes and
  redirects after a post are a browser's. A CI job (`authorization-browser`,
  `ci/authorization_walk.py`) walks a standalone launch through in Firefox and in
  Chrome, headless, driven by WebDriver, with a server and an app's page of its own:
  the stylesheet applied under the CSP and no script on a page, the cookie's
  attributes and its change at login, a wrong password, a patient's name with markup
  in it, Allow ending at the app's `redirect_uri` with the code and the state, the
  token reading the patient picked and no other, Back not deciding a request twice,
  and the pages refused in another site's frame. (Decided at A2, when there were
  pages: the walk by hand had no Chromium, and what only Chromium stops went unseen.)
- **Both kits.** The US Core suite (v7, v8; SMART 2.0 and 2.2 options), and the SMART
  App Launch kit's own STU2.2 suite, which also has groups the US Core suite leaves
  out: Backend Services (run against today's server since milestone B) and token
  introspection.
- **The requirements table** (§3), the **threat tests** (§7), the **differential tests**
  and the **path list** (§6.1), the well-known document against the behaviour (§6.2).
- **TLS**: the claim is of a sazare served over TLS (§3), and Inferno's TLS tests of the
  authorize and token endpoints need HTTPS, so the job serves sazare over TLS (a
  certificate made in the job, trusted by Inferno there): §12.5.

## 11. Milestones

Each is one or a few PRs, released as 0.33.x and on with the flow off by default; each
names the Inferno groups it turns green and the rows of the table it meets.

| | What | Inferno, when done |
|---|---|---|
| S | A `patient/` grant writes a resource that names no patient but its own, anywhere in it (#238, then #243: holes of today's, found by the reviews) | (sazare's tests) |
| 0 | The requirements table (#241), each row with its milestone or why it isn't asked of sazare; #235 made a real job, over TLS (#242: FHIR API group and the granular groups with CI's tokens, expected to fail) | the job runs |
| G1 | The grant as a list of terms; granular scopes for read and search; the differential tests grown to them; (the readers of test results and of Inferno's results, which the table's `test` and `inferno` answers stand on, came with B) | Granular Scopes 1 and 2, FHIR API parts, with CI's tokens |
| B | Before the crate: the rows today's code already meets (an expired token and a wrong `aud` refused; Backend Services; asymmetric client authentication) answered by tests and in the ratchet; the SMART kit's Backend Services group run against today's server, as the base A1 is compared with | the SMART kit's Backend Services group |
| G2 | Granular scopes: every other path of §6.1 | (sazare's tests) |
| A1 | The crate; Backend Services moved in; the bound on `token_ttl_secs`; the rows today's code meets (the settings, `apps.dir` and the keys moved to A2 and A4: below) | the SMART kit's Backend Services group |
| A2 | The settings (`enabled`, apps, users) and `apps.dir` with them refused at start; login, consent, codes, PKCE, `/token` for a public app; the well-known document's authorization endpoint | Standalone Launch; the FHIR API group with the launch's token; the granular groups' launches |
| A3 | Asymmetric apps at `/token`; refresh tokens, revoking, `authz.sqlite` | Token Refresh |
| A4 | The RSA key and `/jwks`; `id_token`, `fhirUser`, `openid-configuration` | OpenID Connect |
| A5 | The launch page and launch contexts | EHR Launch |
| A6 | Introspection | the SMART kit's introspection groups |
| A7 | Every row of the table met or `n/a`; README, STABILITY.md, sazare.dev; 1.0 | every group, both kits |

S comes before everything: it is a hole in what is released. **G1 is not done when
Inferno is green.** The kit's granular search tests take a refused search as an empty
one, and pass on it when the search isn't for a value the scope names
(`Condition?patient=…` under a scope for one category): ten of the nineteen in each
group pass today, on 403s, having compared nothing (#242 lists them and holds them to
it). A server may go on refusing those searches and pass. §6.1 asks for more, the
resources the scope does cover, and sazare's own tests are what hold it to that. B
comes before A1 because moving Backend Services into the crate is where what works
today is most likely to break, and a row in the ratchet is what would show it. G1 comes
next: it is the
resource server's own duty with or without this design, it is needed by every later
step that runs the granular groups, and it corrects what the well-known document says
today. `apps.dir` with the authorization server is refused from A1, before there is a
login page to protect (A2).

**What B found (2026-12-14).** Twenty-six rows are answered by tests of today's code
(`sazare-server/tests/smart_requirements_test.rs`: an expired token refused, a scope's
type and interaction, the grant within what the client is registered for, the token
response, the errors, the assertion as RFC 7523 says, keys registered directly and by
URL with RS384 and ES384, the well-known document). Reading the rest against the code
found what today's code does **not** meet; these rows stay `planned A1`, and A1 is
where each is done, not carried over as it is:

- **`jku`** (asymmetric #338; **done**, 2026-12-14: the key is resolved as the row
  says, in `sazare-authz`, and a test answers the row). An assertion's `jku` header was not read. The row: when
  it is there it must be the JWKS URL registered for the client, or verification fails.
  The registered keys are what verify either way, so nothing is taken that shouldn't
  be; what is missing is the refusal. The same row asks for one key by `kid`, and
  failure when none or more than one matches: today an assertion with no `kid` is
  verified with a client's only key, and of two keys with one `kid` the first is used.
- **The JWKS cache** (#341, #342; **done**, 2026-12-14: kept as the response's
  `Cache-Control` says, five minutes at most, and a test answers both rows). A key set
  fetched from a client's URL was used for five minutes, whatever the response's
  `Cache-Control` said: longer than a client that says `max-age=60`, or `no-store`,
  allows.
- **`jti` after a restart** (#336). The `jti`s seen are in memory, and an assertion
  taken before a restart was taken again after it, while in time. **Fixed without
  waiting for A1** (the maintainer, 2026-12-14): after a start, an assertion that
  expires within five minutes of it (the longest one may live, so every one that could
  have been taken before) is refused, with `Retry-After`; nothing on disk. The row is
  answered by a test. A1 keeps this rule, or replaces it by a memory in `authz.sqlite`
  if refusing short-lived assertions after a start proves a burden. Fixing it found a
  second way to use one twice: a `jti` was forgotten at the assertion's `exp`, and the
  assertion taken for a minute after (the leeway); remembered now through that minute.
- **"Short-lived"** (backend-services #261; **done**, 2026-12-15: the bound of §12.14,
  and a test answers the row). `token_ttl_secs` had no upper bound: 300 by
  default, and a configuration could say a year. The row is met by a bound (SMART: an
  `expires_in` over 300 SHOULD NOT be), which is a setting's promise changed
  (STABILITY.md). Decided (§12.14): over 3600 refused at start, over 300 warned of.
- **The access token's `aud`** (app-launch #96). **No finding** (corrected 2026-12-15).
  This said `aud` is compared only when `auth.jwt.audience` is set and that
  `auth.smart` doesn't ask for the setting. It does: `auth.smart` needs
  `auth.jwt.secret`, and since 0.30.0 a configuration with a key and no audience is
  refused at start, so a server that issues tokens always has an audience and always
  compares it (§7's "`aud` required and checked" holds). What the row asks beyond that
  is of the launch: the authorization request's `aud` is this server's FHIR base
  (§5, A2), where the row stays planned.

Left `planned` without a finding: what is the operator's act and not a request's
(#240 a client pre-authorized, #316 assigned its `client_id`, #305 the registered keys
kept from corruption: all `auth.smart.backend_clients` in the configuration file), #247
(when a token is required at all), and #249 (the sum of the rows above).

**B's second part.** The SMART kit's Backend Services group runs in the tokens job
(Inferno as the client, registered by the JWKS it serves, asking `/token` over TLS):
nine of its ten tests pass, and the tenth fails as listed, for the authorization
endpoint the well-known document doesn't have until A2. That is the base A1 is
compared with. The table reads Inferno's results (`inferno <test id>`, the test in a
run's results once, passed), and the two TLS rows (#231, US Core #564) are answered by
the kits' TLS tests, of a sazare served by its own `server.tls` (§12.5 for one behind
a proxy). The kit's "invalid JWT" test sends no invalid JWT (it repeats the wrong
assertion type of the test before it); sazare's own test is what sends them.

**A1's first part (2026-12-14).** The crate exists: `sazare-authz`, with the token
endpoint of Backend Services (`token`), the token endpoint's URL (`endpoint`) and the
rule for which algorithms a key verifies (`keys`, which the resource server's check of
an identity provider's key uses too). Moved as it was: the tests of B, written against
the server, pass unchanged, and the crate has one of its own that asks the token
endpoint with no server around it. The crate reads no configuration: per request the
server hands it what `auth.smart` and `auth.jwt` say (a borrowed view,
`BackendServices`), and keeps the route and the lockout of an address (its own, shared
with Basic logins), for which the crate says which answers count. A test holds that the
crate names no other crate of the workspace. Not yet in the crate: the well-known
document (it also says what the resource server does; it moves when the crate has
endpoints of its own to list, A2), keys and `/jwks` (§12.3), the refusal of `apps.dir`
with the authorization server (§12.8), and B's findings still open (each a change of
behaviour, one PR each).

**A1's rows (2026-12-15).** Fifteen of the rows planned A1 are met by today's code
and answered by tests: the well-known document at its place, as `application/json`
whatever is accepted, with the token endpoint, the grant types, the capabilities (the
ones this server has, and all of them) and absolute URLs; a server that lists
`client-confidential-asymmetric` taking such a client with RS384 and with ES384; a
client registered with its `client_id` before it asks; a system-level scope reaching
every patient's data of its type with no user. Four rows are of the authorization flow
and are milestone A2's: the authorization endpoint in the document (#373),
`code_challenge_methods_supported` (#394: PKCE of a flow there isn't yet), the document
"as described" whole (app-launch #30), and US Core's required scopes in
`scopes_supported` (US Core #168: today's list is what the registered clients may be
granted). Left `planned A1`: #247, #249 and #305 (above), US Core #122 (asked of a
requestor, not of a server: the table has no answer of that form yet), and US Core
#130 (the required scopes at system level, to be read from US Core's own list, not
from memory). **Found**: two entries of `auth.smart.backend_clients` with one
`client_id` are taken at start, and the second is never used (the first found by its
id answers): what is written there is ignored silently. Refused at start since
(decided 2026-12-15), by the entry's place and its id.

**What is left of A1 goes with the milestone that needs it (decided 2026-12-15).**
The table above put the settings of the authorization server (`enabled`, apps, users),
the refusal of `apps.dir` with it, and the keys with `/jwks` in A1. A setting is a
promise, and `enabled: true` in a release with no login page would be one that does
nothing: the settings and the refusal of `apps.dir` come with A2, in the change that
brings the pages they are for, and the RSA key and `/jwks` with A4, which signs the
first `id_token` with it. A1 is the crate, Backend Services in it, B's findings, and
the rows above.

**A2, how it is cut (2026-12-15).** No release may hold a setting that does nothing,
so the settings and the routes come last, together, and what they need is built before
them in the crate, each part with its tests and no way in from outside:

1. The check of an authorization request (§5.2) and PKCE's verification. **Done**
   (`sazare_authz::authorize`): the nine steps in their order, a refusal that is a page
   until the app and its address are known and a redirect after, the error's address
   built with the state exact; tests for the open redirect, a parameter twice and PKCE
   left out or downgraded, each shown to fail with its check taken out. `launch` is
   refused until A5 makes launches.
2. Sessions, the form tokens, login and its lockout, and the pages with their headers
   (§5.3). **Done** (`session`, `login`, `pages`): a session before login, a new id at
   login with everything moved and nothing left under the old one; requests kept ten
   minutes, eight a session; sessions thirty minutes unused and eight hours at most,
   ten thousand of them; a login at one cost for a known and an unknown user, held
   back by name 1, 2, 4 … 60 seconds after each failure (§12.13), answered at once
   with the wait; the login page and its headers. Each with tests shown to fail with
   the check taken out. Not seen in a browser yet: nothing serves the pages (part 4
   walks them through Chromium and Firefox, §5.3).
3. Consent, the scopes cut to what the app may have and the user may grant (§5.1), the
   authorization code, and `/token` for `authorization_code` with a public app (§5.4).
   In two changes. **Done, the scopes** (`scopes`): the covering rule below, tried on
   every pair of 378 shapes against the rule written out from their parts; the user's
   cap (a patient user: `patient/` scopes of `r` and `s`, and a scope that also writes
   is not narrowed, it isn't granted; a practitioner user: `patient/` and `user/`;
   nobody a `system/` scope); `fhir_user` read as `Patient/x` or `Practitioner/y` and
   nothing else. The scopes that ask for what later milestones make (`openid`,
   `fhirUser`, `offline_access`, `online_access`, `launch`) are dropped until then,
   listed for an app or not: only `launch/patient` is granted beside resource scopes.
   The crate reads a scope itself (it can't name the server); a test in the server
   holds the two readings to the same answer on every scope made of a set of parts.
   **Done, the rest** (`consent`, `code`, the consent page): what a user is offered
   (within the app's list and the user's kind; a patient user their own record alone),
   a consent post held to what was offered (a scope or a patient that wasn't: refused;
   a patient's scope with no patient picked: the page again; nothing ticked: denied);
   the code, 256 bits kept as its SHA-256 for a minute, used up by being shown whatever
   comes of it, and known for an hour after so a second showing names the grant to
   revoke; `/token` for a public app, which names itself (`client_id`) and is held to
   the code's binding, answering `access_token`, `token_type: Bearer`, `expires_in`,
   `scope` and `patient`, not to be stored. The token is HS256 with `auth.jwt.secret`
   (§12.3) and carries `sub` (the user), `scope`, `patient`, `fhirUser`, `client_id`
   and the grant's id. Revoking a grant has nothing to act on until A3's refresh
   tokens: the exchange reports the grant, and part 4 logs it.
4. The settings (§9) with what start refuses (`apps.dir` among it), the routes, the
   `Directory` the server implements, the well-known document's authorization endpoint,
   the rows of the table, the README, and Inferno's Standalone Launch in CI.
   In two changes. **Done, the settings and the routes** (`sazare-server`'s
   `authorization`): `auth.smart.authorization` (`enabled`, `apps`, `users`) with §9's
   refusals and notes; `GET`/`POST /authorize`, its login and consent forms, its
   stylesheet, and the code grant at `/token`; the well-known document with the
   authorization endpoint, `authorization_code`, `S256` and the capabilities of what
   is built (`launch-standalone`, `client-public`, `context-standalone-patient`,
   `permission-patient`, `permission-user`, `authorize-post`). A flow test plays the
   user by HTTP, and the pages were walked through in Firefox 162 (headless, driven by
   Marionette): the stylesheet applied under the CSP, the cookie's attributes, the
   session id changed at login, Allow ending at the app's `redirect_uri` with the code
   and the state, Back not bringing the consent page again, and the page not shown in
   another site's frame. **Not walked in Chromium** then (none on the machine; in
   CI since, below): the
   `form-action` source for the redirect's origin, which Chromium and WebKit need and
   Firefox doesn't, is held by a test of the header alone. What §9 has and this
   doesn't yet: `launch_uri` (A5), `auth: asymmetric` (A3) and `refresh_token_days`
   (A3) are not settings until what they are for exists. The `Directory` is the
   server's own lookup, not a trait: the patients offered are the first 200 by id,
   with no search and no pages, which a deployment with more needs before this is
   done. STABILITY.md says the authorization server is not a promise yet.
   **Done, the rows** (65, by thirteen tests in `authorization_flow_test.rs`): PKCE,
   CORS for a browser-based app, an app's registration, the decision reaching the app
   at its `redirect_uri`, the `state`, what the capabilities listed say, the token
   response and its headers, the launch context, the two standalone capability sets,
   and US Core's required scopes (`<patient|user|system>/Type.rs` for the 23 types the
   table's own rows name, read from the table and not written by hand, each granted by
   a launch or to a backend client and then used). One row of A2's stays planned: US
   Core #168 (`scopes_supported` listing every required scope: the document lists an
   app's scopes as registered, `patient/*.rs` and not one a type), to be settled with
   what Inferno's test of it reads. **Done, Inferno's Standalone Launch in CI**
   (the tokens job): the SMART kit's STU2.2 suite, its Standalone Launch group, with
   Inferno registered as a public app. Inferno makes the authorization request and
   waits for the browser; the script's step for that state runs
   `ci/inferno_launch.py`, which logs in, allows what is offered for the seed's
   patient, and goes where the server sends it. The launch's seven tests pass, with
   discovery's four and the TLS test before them; the OpenID Connect tests (8) and the
   token refresh tests (6) are skipped for want of an `id_token` and a refresh token,
   each listed with the input it didn't get, until A4 and A3. With the authorization
   server on in that job, the Backend Services group's discovery test that asked for
   an authorization endpoint passes too: all ten. Not run then: the US Core suite's own
   launches (its granular groups begin with one, and CI made their tokens), and
   the FHIR API group with a launch's token (below). **Done, the walk through a browser as a
   CI job** (`authorization-browser`): Firefox 161 and Chrome 158 on the runner, 19
   checks each. Shown to fail: with the app's origin taken out of the consent page's
   `form-action`, Firefox passed all 19 and Chrome failed six, its browser left on
   the server's page with no code (so the header is held by a browser now, not by a
   test of the header alone); a cookie without `HttpOnly`, `style-src 'none'`, and
   the two framing headers taken out together each failed their checks in Firefox
   (either framing header alone still stops the frame: the walk shows the frame
   refused, the unit test that each is sent). **Done, the US Core suite's own
   launches** (the tokens job; CI makes no token any more): the suite's Standalone
   Launch for SMART 2.0, asking for the kit's resource-level scopes
   (`patient/Type.rs` for each type), then the FHIR API group with that launch's
   token, a patient's where it was a `user/*.rs` one CI signed: all 544 pass. Then
   each granular group's launch for its four scopes, the kit's test that they were
   granted, and its FHIR API part with the launch's token: 19 and 19 pass. Left out
   of what is asked: `openid`, `fhirUser` and `offline_access`, which the kit asks
   for by default and sazare doesn't grant until A4 and A3; so each launch's OpenID
   Connect (7) and refresh (3) tests are skipped, each listed. One test fails and is
   listed with its reason: US Core's test of the well-known document
   (`us_core_smart_well_known_capabilities`), which finds a FHIR resource scope in
   `scopes_supported` and then no `introspection_endpoint` (A6). It is the test
   Inferno has for row #168 (and #167, #171, #173): until A6 it can't say that row
   is met, and what it reads of `scopes_supported` is only that one resource scope
   is there. A launch's token lives fifteen minutes in that job
   (`auth.smart.token_ttl_secs`), the FHIR API group being run with one token and
   no refresh token to get another (A3). Not run: the kit's EHR launches (A5), and
   the suite's SMART 2.2 option's launches (the SMART kit's own STU2.2 group is).

**A3, how it is cut (2026-12-16).** As A2: nothing a release holds does nothing, so the
setting (`refresh_token_days`) and the scopes come with the route that uses them.

1. The grants and their refresh tokens, in `authz.sqlite` (§5.4). **Done** (`grants`):
   a token kept as its hash; rotation at each use, an old token shown again revoking
   the grant; a refresh asking for no more than the grant's scopes (whole strings, as
   they were granted), fewer for one access token and the grant unchanged; a token
   another app shows refused with nothing changed, used up or revoked; a grant ended
   at its time, by its app (by any token of it, used or not), by its user, with its
   login session, and at a start when its user or app is gone or the user is someone
   else in FHIR; the file for its owner alone, and one of another schema refused.
   Each shown to fail with its check taken out (fifteen breaks). Read here as
   decided, to be said in the README when a route uses it: an `offline_access` grant
   ends `refresh_token_days` after its consent (a refresh doesn't move the end: a
   grant used daily would otherwise never be consented to again); an `online_access`
   grant ends at its session's last moment, at its logout, and at a start (it is
   marked ended there, sessions being in memory). An ended grant's row is kept thirty
   days, so a token of it shown again is known for what it is, then dropped.
2. `POST /token` with `refresh_token` for a public app; `offline_access` and
   `online_access` granted at consent and the grant kept; a code shown twice revokes
   its grant; `refresh_token_days`; the file in the backup, UPGRADING; the rows.
   **Done.** The two scopes are granted as any other an app lists (ticked or not at
   consent, each with a line of its own there); the grant is kept before the token
   response is made, so no refresh token is out for a grant that isn't there to be
   revoked; a refresh answers as the exchange does, with the next refresh token; a
   refresh, like the exchange, refuses a parameter sent twice. `refresh_token_days`
   is 1 to 365 (30). The file is opened at a start only with the authorization
   server on (none is made without), and one that can't be opened or is of another
   schema stops the start. `backup` copies it where it is. An access token has a
   `jti` now: two of one grant made in the same second were the same string, and "a
   new access token" was not one. The well-known document lists `refresh_token`,
   `permission-offline` and `permission-online`. Thirteen rows of the table are met
   (app-launch 100, 101, 103, 104, 109 to 115; conformance 365, 366), by three
   tests; a fourth takes a server through a restart (an offline grant there, an
   online one ended, a user's changed `fhir_user` revoking theirs) and a backup of
   the file into another data directory. Fourteen breaks, each failing a test (one
   had passed: a refresh parameter sent twice, then given its test). **Not built
   here:** there is no logout route, so an `online_access` grant ends at its
   session's eighth hour or a restart and never sooner (part 4 gives the user a
   page, and the way to end one).
3. Asymmetric apps (`auth: asymmetric`, `jwks` or `jwks_url`) at `/token`, for a code
   and for a refresh. **Done.** The check of a client's assertion is one method now
   (`token::Assertions`), which Backend Services and the apps both call, with the one
   memory of assertions taken: nothing of it was written twice. An app registered as
   asymmetric is known by its assertion and nothing less (its `client_id` alone:
   401); a `client_id` beside an assertion must be the assertion's; two assertions in
   a request are refused before either is read; PKCE is required of it as of any
   app. **A grant is bound to how its app authenticated** (§5.4: "and the app's
   authentication"): the store keeps it, a refresh compares it, and a start ends the
   grants of an app registered another way since, so a key taken out of the
   configuration doesn't leave a refresh token that the name alone can use. At
   start: asymmetric with no keys, with both sources, with a key set that has no
   key, or a `jwks_url` that isn't https (or http on a loopback address) is refused,
   and so are keys on a public app (they would never be asked for). `symmetric` is
   not a value (§12.4). A flow test takes a signed app through nine refusals, the
   exchange, a replayed assertion, the refresh, and a restart as a public app; ten
   breaks, each failing a test. No row of the table is A3's for this part: the
   capability was listed for Backend Services already, and its rows were met there.
4. Revoking: `POST /revoke` and the user's page of grants. **Done.** `/revoke` (RFC
   7009; `revocation_endpoint` in the well-known document) takes a refresh token from
   its app, authenticated as at `/token`, and ends the grant by any token of it; 200
   whether the token was the app's or no one's, and for an access token a 400
   (`unsupported_token_type`): nothing ends one before its time (§5.4), and 200
   would say something did. `/authorize/grants` is the user's page: after login (a
   login no app asked for now ends there, where it ended at a message), the live
   grants of that user alone, each a form with the session's token and a button;
   another user's grant, or one not there, is one answer (404). `/authorize/logout`
   ends the session at the server and the `online_access` grants given in it, before
   the cookie is cleared. `/token` and `/revoke` share one function for who the app
   is. The walk through a browser goes on to the page: the grant listed, ended by
   its button, its refresh token refused after, signed out (27 checks, Firefox 162
   here; CI runs both). Eleven breaks, each failing a test; one had passed (a
   sign-out that left the session at the server: the browser forgets the cookie
   either way), and has a test that sends the kept cookie again.
5. Inferno: `offline_access` asked for in the launches, the refresh tests no longer
   skipped. **Done** (the tokens job). Each of the US Core suite's three launches
   asks for `offline_access` (the kit's default, no longer left out) and its three
   token refresh tests pass; the FHIR API group and the two granular parts then run
   with the tokens the refresh gave: 544, 19 and 19 pass, as before. The SMART kit's
   Standalone Launch group: 18 pass (the launch's twelve, and its two refresh groups,
   without a `scope` and with the scopes received), 8 skipped for want of an
   `id_token` (A4). Still listed as failing: US Core's test of the well-known
   document, for `introspection_endpoint` (A6). **§12.7's question is answered:**
   Inferno's client keeps the refresh token each answer gives and uses that one
   next, across the groups of the US Core suite as within the SMART kit's, so
   rotation with no grace period refused nothing of it. Not run: Inferno as an
   asymmetric app (its launches here are a public app's; sazare's own flow test is
   what holds an asymmetric app's exchange and refresh), and `online_access` (the
   kit asks for it in its EHR launches, A5).

**A4, how it is cut (2026-12-16).**

1. The key that signs `id_token`s (§5.4). **Done** (`idkey`): an RSA key of 2048
   bits made by aws-lc-rs (which rustls brings; taken without its default features,
   so the lock file gains one line and no crate), written as PKCS#8 PEM to
   `authz-key.pem` in the data directory for its owner alone, and read from there at
   every start after (a file that is there is never written over; one that holds no
   RSA key of 2048 bits is refused). Its public half as a JWK Set, its `kid` the
   key's RFC 7638 thumbprint (the RFC's own example is a test), and RS256
   signatures that name the key. The public numbers are read from the key's
   `RSAPublicKey` DER by a few lines here (the crate's accessors for them come with
   a feature that brings another crate). Seven breaks, each failing a test. Not
   tested: a key shorter than 2048 bits (aws-lc makes none to test with).
2. `GET /jwks` and `/.well-known/openid-configuration`; `openid` and `fhirUser`
   granted, the `id_token` in the token response; `issuer`, `jwks_uri` and
   `sso-openid-connect` in the SMART document; the key in the backup; the rows.
   **Done.** The `id_token`: `iss` the issuer as configured, `sub` the user's name,
   `aud` the app's `client_id` (never this server: §12.3), `iat`, `exp` (the access
   token's life), `nonce` when the request had one, and `fhirUser` only with its
   scope, as `<FHIR base>/<Patient|Practitioner>/<id>`. None at a refresh (nobody
   signed in). The key is opened at a start with the authorization server on, with
   the grants' file, and neither file is made with it off. The test of §12.3: the
   access token is HS256 and verifies with no published key; the `id_token` is a 401
   at the API; and a token forged with the published key as an HMAC secret is a 401.
   `backup` copies the key as it is, for its owner alone, never over one that is
   there. The ten rows of A4 are met by two tests (48 planned of 222); twelve
   breaks, each failing a test. **Decided here, to be confirmed: `fhirUser` names
   the user's resource and doesn't open it.** SMART describes the scope as
   "permission to retrieve information about the current logged-in user"; in sazare
   reading that resource takes a scope for its type, as any read does, and an app
   that asks `openid fhirUser` with scopes for Condition and Observation alone gets
   the URL and a 403 behind it. Letting the scope read that one resource would be a
   rule of the resource server's, for tokens of any issuer (§4: it doesn't ask whose
   a token is), and so a change for servers with an identity provider too: not made
   without being asked for. Part 3 shows what Inferno's test of the claim does with
   it.
3. Inferno: `openid fhirUser` asked for, the OpenID Connect tests no longer skipped.
   **Done** (the tokens job). The launches ask for what the kit asks for by default,
   nothing left out. The SMART kit's Standalone Launch group passes whole: 26 of 26
   (discovery, the launch, OpenID Connect's eight, the two refresh groups). The US
   Core suite's three launches: 57 of 60 pass and nothing is skipped; the FHIR API
   group and the granular parts pass as before (544, 19, 19). Three fail and are
   listed, each with its reason: US Core's test of the well-known document
   (`introspection_endpoint`, A6), and, in each of the two granular launches,
   Inferno's test of the `fhirUser` claim, which reads the resource the claim names
   with the launch's access token: a token for Condition and Observation alone, and
   so a 403 (part 2's decision, seen at work; with the resource-level launch's
   token, which has a scope for Practitioner, the same test passes). That group is
   optional in the kit. The first run had that test fail in the resource-level
   launch too, with a 404: the job's user named a Practitioner the seed doesn't have
   (`practitioner-example` for `pract-example`, written so since A2 and read by
   nothing until this test). sazare doesn't look at start whether a user's
   `fhir_user` is in the store: a name that is wrong is found when an app reads it.

**A5, how it is cut (2026-12-16).**

1. The launch page and the launch's context (§5.5), in one change: nothing of it
   could be released apart (a `launch` scope granted with nothing to make a launch,
   or a `launch_uri` nothing reads). **Done.** `launch`: a launch is 256 bits kept as
   a hash, five minutes, one request; named by another app it is left as it was, by
   its own it is used up at step 9 of §5.2, whatever comes of the request. The
   request then carries it; once somebody is signed in, they must be the launch's
   user, or the request is dropped and its app told `access_denied`. Consent offers
   the launch's patient alone, picked (the form's post is held to it as to any
   offer); the grant has the launch's encounter, and the token response says it to
   a grant with `launch` or `launch/encounter`, at a refresh too. `launch` and
   `launch/encounter` are granted only to a request that names a launch. `/launch`:
   two pages with no script (the patient and the app, then one of that patient's
   encounters or none), each post checked against what the page offered (a patient
   of the store, an app with a `launch_uri`, an encounter of that patient's
   compartment), for a practitioner user alone; the second page's CSP names the
   app's origin, where its post's redirect ends. A login for the page says so in
   its form's action (`?then=launch`: a word, never an address). New setting:
   `launch_uri` on an app (https, or http on a loopback address). The capabilities
   `launch-ehr`, `context-ehr-patient` and `context-ehr-encounter` are listed.
   A5's sixteen rows are met by three tests (32 planned of 222). Seven of them are
   of `fhirContext`, `intent` and `tenant`, which sazare doesn't send: the test
   holds that they stay absent (what the rows ask of their contents is asked of
   nothing), and that a launch scope for another type (`launch/ImagingStudy`) is no
   scope here, refused at start and dropped from a request. The walk through a
   browser goes on to the launch (34 checks, Firefox 162 here). Nineteen breaks,
   each failing a test; one had passed (an app without a `launch_uri` opened by a
   post that named it) and has its test. **Found by a test of this change:** a
   refusal that follows a login (another user's launch) answered without the new
   session's cookie, so the user was signed in at the server and not in their
   browser; the cookie goes with it now. **To confirm:** the launch page is for
   practitioner users (§5.5); a patient user's own launch from a portal is not
   offered, though the capabilities of "Patient Access for EHR Launch" are all
   listed (they are the clinician set's too).
2. Inferno: the EHR launches of both kits, the launch page worked by the script.
   **Done** (the tokens job). Inferno waits twice in an EHR launch: for the launch,
   which `ci/inferno_launch.py --ehr` makes by working sazare's launch page as the
   user (the seed's patient, the app, the patient's encounter) and going where the
   server sends it, Inferno's launch address with `iss` and `launch`; then for the
   browser to come back from the request that names the launch, which the script
   answers as for a standalone launch, signing in as the same user. The SMART kit's
   EHR Launch group passes whole: 28 of 28 (discovery, the launch, OpenID Connect,
   the two refresh groups). The US Core suite's EHR Launch (SMART App Launch 2.0),
   in a session of its own: 21 of 22 pass, and the one that fails is the suite's
   test of the well-known document (`introspection_endpoint`, A6), listed. Inferno
   has two launch addresses (one a suite), and an app has one `launch_uri`: the US
   Core suite's EHR launch is registered as a second app. Both passed at the first
   run; the one line "not as expected" was the check's own (it took the test that
   reads the launch request for one that makes none). Not run: the EHR launches of
   the two granular groups (their FHIR API parts run with the standalone launches'
   tokens), the suite's SMART 2.2 option, and Inferno as an asymmetric app.

**A6, how it is cut (2026-12-16).**

1. `POST /introspect` (§5.4). **Done.** For an access token of this server's (HS256
   with the secret, this issuer, this audience), in its time to the second, whose
   grant, if it was kept, has not been ended: `active: true` with `scope`,
   `client_id` (a backend client's token is of the client itself), `exp`, `iat`,
   `iss`, `sub`, the launch context the token response had (`patient`, and
   `encounter`, which the access token now carries when the response says it), and
   `fhirUser` as the id_token had it, for a token granted `openid` and `fhirUser`.
   Anything else is `{"active": false}` with nothing beside it: twelve kinds are
   tried (a refresh token, an id_token and the operator's key among them). A grant
   ended makes its token inactive at once; the API takes it to its end (§5.4).
   **Who may ask (§5.4 said "a setting on the client or the app"; built as a
   scope):** an operator's credentials, or a token of this server's with the scope
   `introspect`, which a backend client or an app is granted as any scope its
   `allowed_scopes` list. A scope is what "an appropriately-scoped bearer token"
   (token-introspection #282) says, it needs no new setting, and the token itself
   then shows whether it may ask. It lets a token ask and reads no data. The caller
   comes through the API's own authentication (and its lockout); on a server with
   `auth.enabled: false` nobody is told apart, so nobody is let in. The well-known
   document names the endpoint. A6's thirteen rows are met by three tests (19
   planned of 222). Seventeen breaks, each failing a test; one had passed (anyone
   let in on a server whose API asks no credentials) and has its test.
2. Inferno: the SMART kit's Token Introspection group, and US Core's test of the
   well-known document no longer listed as failing. **Done** (the tokens job). The
   group gets a token by a standalone launch of its own, asks the endpoint the
   well-known document names about it and about a string that is no token, and
   holds the two answers to the token response (`client_id`, the scopes as a set,
   `exp`, `patient`, `iss` and `sub` and `fhirUser` against the id_token's; for the
   string, `active: false` and one member in the answer): 16 of 16 pass, at the
   first run. The caller is an operator's API key of the job's own, given as the
   header the kit lets a tester give; the script's file, which holds it, is removed
   after the run, and the results (which have the header among their inputs) are
   not uploaded. US Core's test of the well-known document passes in the suite's
   standalone launch and in its EHR launch: of the US Core suite's launches, 58 of
   60 and 22 of 22 pass. **What is left listed as not passing in the whole job is
   two tests**: the read of the `fhirUser` claim's resource in each granular launch
   (A4, part 2's decision). The change that added the endpoint (part 1) failed this
   job by itself, as it should: the test listed as failing passed, and a listed
   failure that passes is a stale entry. The two parts went in together.

**A7, how it is cut (2026-12-16).**

1. The rows of the table that were still planned: nineteen, of milestones G2 (11),
   A1 (4), A2 (1) and A7 (3), left behind as their milestones went by. **Done, but
   for one.** Fifteen are met by tests, each of what sazare already did (the resource
   server holding a token to its scopes, patient-level and user-level and written
   the v1 way; a scope for every type; a Bundle refused for the one request in it
   the token may not make; the server's own rule over a scope that would allow
   more; audit entries of what a launch's token does; a link between Patients, which
   joins nothing for authorization and which the README now says), two by tests
   that were there and say so now (a client's assertion validated; Backend Services
   with the asymmetric capability and `system/` scopes), and three are the
   operator's, said in the README (whether a request needs a token at all, the
   integrity of a client's registered keys, TLS in production). One was built:
   **`scopes_supported` writes out, for an app's scope of every type, the scope of
   each type that has a built-in US Core profile** (us-core-scopes #168; the types
   are read from the generated profiles, not listed by hand; a backend client's
   list stays as written, since it is compared as whole strings and its wildcard
   grants no narrower scope). **One row is left planned, for a decision:
   scopes-and-launch-context #123.** SMART notes that where a server lets an update
   create, "this is allowed by the update scope"; sazare takes a create for a
   create and asks for `c` as well as `u` (403 with `u` alone, since 0.x), and a
   patient-level grant never creates by PUT at all. To meet the row as written, `u`
   alone would create for `user/` and `system/` scopes: a loosening of what is
   released, not made without being asked for. The table: 221 of 222 answered (187
   by tests, 2 by Inferno's, 26 `n/a`, 6 the operator's).
2. What is claimed (§2): the README, STABILITY.md and sazare.dev, once the points
   left "to confirm" in A2 to A6 are decided; then 1.0. **Decided (2026-12-16, the
   maintainer, each as recommended; §12.15 to §12.23), and written:** the last row
   of the table (#123) is answered, so the table has none planned and its check
   takes every milestone for ended; STABILITY.md has a section for the
   authorization server, each promise with what checks it, and what of it is not
   covered (the pages' looks and words, the sizes of their lists, the lifetimes of
   a session and a code); the README claims it, with what CI shows for each claim
   and what is not claimed. **§2's claim is narrower than it was written:** CI runs
   the US Core v8 suite with tokens under its SMART 2.0 option, not v7 nor the 2.2
   option, and not the granular groups' EHR launches; and one optional test doesn't
   pass in the two granular launches (§12.15). The README says each. A start now
   says which users' `fhir_user` is not in the store (§12.19). Left: the SMART
   groups on sazare.dev's conformance page, which is generated from CI's results
   and doesn't read the tokens job's yet; then the release.
3. sazare.dev. **Done:** the conformance page has a section for SMART App Launch,
   made as the others are, from the results of the last run on main that was as
   expected: each group of both kits with how many tests ended how, the tests
   listed as not passing with why, and how the table's rows are answered. The
   tokens job writes the two files (a group is written by the check that found it
   as expected, so the page shows no run that wasn't), and no number of it is in
   the README. The site's own pages are the maintainer's to word.
4. The US Core suite's SMART App Launch 2.2 option (decided 2026-12-16, once it
   was read what the option is). **Done.** The option puts the SMART kit's STU 2.2
   groups where the 2.0 option has the STU 2 ones: CORS tests (discovery, the token
   endpoint, the `fhirUser` claim's resource) and the 2.2 reading of the token
   response. The scopes it asks for, the granular scopes and the FHIR API groups
   are the same text as the 2.0 option's. So nothing was to be built: the groups
   are the ones the SMART kit's own STU 2.2 suite runs, and passed already. CI now
   runs the suite's Standalone Launch and EHR Launch under the option, each a
   session of its own: 24 of 24 and 26 of 26 pass, at the first run. Not run under
   it: the FHIR API group and the granular groups (the 2.0 option's, run), so the
   granular groups' launches under 2.2 are not claimed. The v7 suite with tokens
   is left for after 1.0.

**A review of the whole before 1.0 (2026-12-16; by a model, each point checked against
the code before anything was changed).** Five points:

1. *A login's Argon2 check ran beside the server's bound on them.* So: a Basic
   login's check takes one of four places (`verify_password_async`), and the login
   page's ran in a blocking thread of its own, as many at once as were sent with
   different names. Fixed: one bound for both; a test holds every place and sees a
   login wait.
2. *`authz.sqlite`'s write transactions are deferred, and fail at once beside a
   backup's read.* **Not so:** in WAL a reader holds no writer up, and the file has
   one writer (one connection, behind a lock), so a deferred transaction never
   finds its snapshot stale. A test now holds a read transaction open through a
   refresh, a keep, a revoke and a backup, and passed before any change. The
   transactions were made `BEGIN IMMEDIATE` all the same, as the store's are: it
   costs nothing with one writer and stays right if there is ever a second.
3. *The forms of these routes are read up to the server's limit for Bundles.* So,
   and a password of that size was hashed. Fixed: a form of the authorization
   server's routes is read up to 64 KiB.
4. *`journal_size_limit` is not set on `authz.sqlite`.* Set, as on the store's
   files; of no consequence for a file this small.
5. *STABILITY.md is still a draft* (the release's to change), *and a UI from
   `SAZARE_UI_DIR` isn't refused beside the authorization server as `apps.dir` is.*
   The second is §12.8's hole by another door, and is refused at start now.

**A second review of the whole (2026-12-16; by another model, each point checked
against the code first).** Four new points:

1. *The authorization server offers and grants scopes the API gives nothing for*: a
   type that is no R4 type, a query the API doesn't evaluate, a write with a query.
   **So** (a test asked for nine such scopes and was offered all nine). Fixed where
   the knowledge is: the resource server says whether a scope would grant nothing
   (`auth::scope_grants_nothing`), and the authorization server drops such a scope
   before consent, as one it doesn't know. Listed for an app, it stops the start:
   its type and permissions when the configuration is read, its query once the
   search parameters are loaded.
2. *A refresh for fewer scopes still says the launch's patient.* **So**: `encounter`
   was held to the scopes and `patient` wasn't. Fixed, in the answer, the token and
   so at introspection; a scope asked twice at a refresh is one scope.
3. *The consent and launch pages read every Patient id to show two hundred.* **So.**
   One page of the type is read now.
4. *Small ones.* The revocation and introspection endpoints were derived from the
   token endpoint's address and left out when it didn't end in `/token`: **so**;
   they are said beside the authorization endpoint now. *The memory of assertions
   is keyed by `jti` alone, not by client:* **so, and meant** (a test says why: a
   `jti` of another client's is refused too, stricter than asked, and the assertion
   is verified before it is remembered); tried, the change failed that test, and
   was taken back. *No single flight for a client's key set, no bound on that
   memory:* not changed (an entry is made only for a verified assertion of a
   registered client, and lives five minutes).

The same review took the first one's point on `authz.sqlite`'s transactions for
valid; the test of a reader held open through the writes says otherwise (above).

**A third review (2026-12-16; another model's, of everything since 0.33.0's review;
each point reproduced or read before anything was changed).** Its first point is not
the authorization server's (a patient-scoped write naming another patient by
`Patient/<id>/x`, in the released 0.33.0: fixed by itself, CHANGELOG). The others:

2. *Requests anyone can send put signed-in users out*: ten thousand sessions at most,
   the one unused longest dropped, and a request without a cookie opens one. **So.**
   The sessions somebody signed in to are counted by themselves now (each took a
   password), and of the others one that keeps a request goes after those that keep
   none. What remains: ten thousand requests in ten minutes still put out a request
   waiting for its login, whose user starts again from the app; a bound on memory
   that nobody can fill doesn't exist.
3. *An `online_access` grant outlives its session's thirty idle minutes.* **So, and
   as decided** (A3, above: it ends at the session's last moment, a sign-out, a
   start); the README said "with the login session", which reads as more. The README
   and STABILITY say now what ends it. (Ending it with the idle time would end every
   such grant thirty minutes after consent, the user being in the app and not on
   these pages; counting a refresh as use would keep a browser signed in for as long
   as an app refreshes.)
4. *The consent's post doesn't ask again whose launch a request names.* **So, and
   more than the review said**: the requests a session keeps go on through a login,
   so with Dr Smith's launch for patient b waiting at consent, a patient user who
   signed in to the same browser allowed it and got a code for patient b (a test did).
   It takes the same browser, between the page and its post. The post asks now, as
   the two earlier steps do; and an offer to a patient user names a launch's patient
   only when it is that patient.
5. *Two hundred patients at consent.* As decided and as the README says; not changed.

**The same reviewer on the three fixes (2026-12-16).** No hole left in them, by
its own runs. Two places where the scope check before consent and the API differed:
a scope with a query and write permissions (`….cruds?category=…`) was said to
"grant nothing" though its `r` and `s` read (it is still not offered, the consent
would name writes that do nothing; the message says so and how to write the read),
and a `patient/` scope that only writes a type no such scope writes
(`patient/Practitioner.cud`, `patient/Subscription.write`) was offered: dropped
now, with the rest. Left for after 1.0: whose compartment a stored resource is in
(`CompartmentDef::patients_of`) reads `Patient/<id>` alone, so an operator's
resource naming its patient by an absolute URL is not shown to that patient's
token; it refuses, and reading it with `reference::written` needs the base
compared (another server's `Patient/<id>` is not this one's). And a line in the
README on what many requests do to a login that waits.

**A review of 0.33.1 and of main after the three (2026-12-16; the second reviewer
again).** Three points are the resource server's and in the released 0.33.1 (a
transaction refused, a `canonical`, a base with `_history`: CHANGELOG). Two are here:
a sign-in over a signed-in session gave the session a new id and left the
`online_access` grants given in it with the old one's mark, so no sign-out ended them
(**so**: a test refreshed one after another user had signed in); a session ends
there now, and its grants with it, as at a sign-out. And `sazare-server check`
answered 0 for an app's scope whose query the API doesn't evaluate, which the start
after it stopped on (**so**); `check` says it too, with the same search parameters.
Not taken: looking at a backend client's `allowed_scopes` the same way (released
configurations start today that would stop).

**Two reviews of 0.33.2 and of main after it (2026-12-17; both reviewers).** One
point is here: a code is shown up to a minute after its consent, and a sign-out (or a
sign-in over the session) between the two ended the grants that existed, of which the
code's was none yet. Exchanged afterwards, it made an `online_access` grant of a
session that was over, which nothing ended before the session's eighth hour (**so**:
a test signed out, exchanged the code and refreshed). The grants' store remembers the
sessions that ended while the process runs (a table of its connection, gone with it as
the sessions are; no schema change), `keep` refuses a grant of one in the transaction
that would write it, so no order of the two leaves one, and the token endpoint answers
`invalid_grant` with no access token. An `offline_access` grant is of no session, and
its code is exchanged after a sign-out. The other two points are the resource
server's (a `DELETE` entry's `fullUrl`, in 0.33.2 and before 0.33.1; what a primitive
carries beside its value: CHANGELOG). Proposed for after 1.0 and not taken now:
judging a patient-scoped write by what the index makes of it (`IndexBuilder`'s
references), beside the reading of the body, so the two can't read a text two ways.

**The two reviewers on 0.33.3 and on main after it (2026-12-17).** Nothing to fix in
the three changes by either. One point here, from the second: a sign-out ended "the
session's grants" also for a session nobody was signed in to, which has none, and
since the change above each such sign-out left a row for eight hours: requests that
cost no password could add rows without end (the 10,000 sessions held before a login
don't bound it: each sign-out frees one). A sign-in over a session already asked who
was signed in; both ask it in one place now (`Grants::end_session_of`), and a session
nobody signed in to is not remembered.

**How an app's `allowed_scopes` are read (decided 2026-12-15, the maintainer): a
listed scope covers a narrower one.** A backend client's are compared as whole strings
(`grant_scopes`), and stay so. §9's example gives an app `patient/*.rs`, and an app
asks for `patient/Observation.rs`, or for it with a query: whole strings would grant
neither, and every scope an app may ask (US Core's thirty types and its granular ones
among them) would have to be listed. The rule, for a resource scope: the same context
(`patient/`, `user/` or `system/`: none stands for another), the listed type the same
or `*`, every permission asked among the listed ones (`.read` is `rs`, `.write` is
`cud`, `.*` is `cruds`), and a query on the asked scope only where the listed one has
none, or the same one. Any other scope (`openid`, `launch/patient`, `offline_access`)
is granted when it is listed as it is written. Part 3 brings it, with a test of every
pair of shapes.

**G1's first part (2026-12-15).** The grant as a list of terms (`auth::scope_reach`,
`Term`, `Reach`), for a read of a resource and a search of its type, alone or as a
batch's entry (a Bundle entry answers as the request alone, which the authorization
matrix holds, so the batch's GET entries came with it and not with G2). The terms go
into the search as `SearchQuery::any_of`, which both engines answer; one resource is
judged by `sazare_store::matches_all` from its extracted values; the differential
tests compare both with the reference model on generated Patients, Observations and
Conditions, with limits of every shape. What a query may hold is what those tests
cover: token parameters with one plain value. **Fail closed by construction**: every
other path still goes by `AuthUser::grant`, which doesn't see a scope with a query, so
a path not yet given its rule grants nothing to one. The well-known document lists
`permission-v2` again, and the eight rows of US Core's granular scopes and
`conformance-370` are answered by tests. Left for G2, each with its test: versions and
history, `$everything`, what `_include` and `_revinclude` bring, the conditional
interactions and a transaction's inner searches, Subscriptions, and writes (§12.6:
nothing in 1.0). Not covered by a test: the search on an index without compartments
(the fallback that reads every match, only while an index from before 0.16 is being
replaced).

**G2's first part (2026-12-15).** The same reach, where a resource is read or found
by another way than a read and a search of its type: one version (`vread`, judged by
itself, the record of a delete by the content it deleted); what a search brings
(`_include`, `_revinclude`: `filter_mixed_by_compartment` asks `within_reach`); what
`$everything` gathers, each judged when it is gathered, so its total and pages are of
what is shown (the total counted what the pages left out, also for a `patient/` scope
without a query asked for another patient: fixed with this); the match of a
conditional interaction and of a conditional reference (`visible_upto` is a
`search_within_reach`). An instance's history, each version judged by itself (§6.1, decided 2026-12-15).
Left: writes (§12.6: nothing in 1.0), and the general rows of the table planned G2, which
today's tests answer and which need their `requirement:` comments.

## 12. Decisions

Decided (the maintainer):

1. **A switch of its own**: `auth.smart.authorization.enabled` (2026-12-13, with Opus's
   and Gemini's views). What opens a login page is one line to see and one line to turn
   off; §9 says what start refuses and what it warns of.

Decided as proposed (the maintainer, 2026-12-15): 2 to 7 and 9 to 13, each as its
proposal below says, with what the two reviews said. 8 was decided otherwise than
proposed, and 14 is B's finding:

2. **Users in the configuration file only** (proposed; both for): no user database, no
   screen, a restart to change one, as Basic users and API keys today.
3. **The access token's signature.** Proposed for 1.0 (both for): as today, HS256 with
   `auth.jwt.secret`, the RSA key for the `id_token` alone, so the two can't stand in
   for each other; with §9's two checks at start, and a test that the RSA key never
   verifies an access token. The other way signs both with the RSA key; nothing asks
   for that yet, and it needs a rule to tell the two tokens apart.
4. **Symmetric apps (a client secret)**: not in 1.0, the capability not listed
   (proposed; both for). Public meets the capability sets, asymmetric is SMART's
   preferred. The table has two rows that follow this decision and wait for it
   (`conformance-356` and `client-confidential-symmetric-344`, now `n/a capability
   client-confidential-symmetric`).
5. **TLS in the Inferno job**: serve sazare over TLS there (proposed now; both for).
   "Every group" includes the TLS tests, and the claim is of a server over TLS (§3).
6. **Granular scopes on writes** (§6.1): granting nothing in 1.0 (proposed; both for).
   US Core's are read-only.
7. **Refresh tokens**: rotation with reuse revoking the grant, 30 days for
   `offline_access` (proposed; both for). If Inferno's client is found to reuse an old
   one across its groups, rotation keeps a short grace (seconds), decided with what A3
   shows (shown, 2026-12-16: it doesn't reuse one, and there is no grace; §11, A3,
   part 5). Read since (2026-12-14, the SMART kit 1.0.2 CI loads, `token_refresh_test.rb`
   and `token_refresh_body_test.rb`): the refresh test keeps the refresh token the
   response gives (the old one only when the response has none) and hands it on as the
   session's `smart_auth_info`, so within the kit's own tests a rotated token isn't
   used again. Not read: every place the US Core suite wires a group's inputs to
   another's; A3's run is what shows that.
8. **`/apps/` on the same origin** (§7). **Decided (2026-12-15): with the authorization
   server on, `apps.dir` is refused at start**, and 1.0 has no second port. The
   proposal after the reviews was a second port for `/apps/` (a setting for the port:
   one more promise), with the refusal until it was built. The refusal alone closes the
   hole and promises nothing; a port can be added later without breaking a
   configuration, and taken back it could not be. Not chosen: saying it and warning
   (the first proposal; both reviews against), or a sandboxed origin for `/apps/` (it
   would break apps that use storage or call the API as same-origin).
9. **`permission-v2` today**: take it out of the well-known document now, in a small
   change of its own, and put it back with G1 (proposed; both for). Done, 2026-12-15.
10. **SMART 2.0 and 2.2 both in CI** (proposed; both for). The requirements table is
    of SMART 2.2 and US Core 8 alone. If the README is to claim US Core 7 and SMART 2.0
    by more than Inferno's groups passing, their lists need rows too; proposed: the
    claim for those is the Inferno groups, and the table says which versions it is of.
11. **Plain HTTP.** Proposed (both for, with the condition now written into §3): sazare
    serves the flow over HTTP when configured so (a trial on one machine, a classroom, a
    proxy that ends TLS in front), warns at start when the issuer is `http` and not a
    loopback address, and the README says what that risks and that the claims are of a
    server over TLS.
12. **A patient user's write scopes.** With #238 and #243 a `patient/` grant writes
    only a resource that names no patient but its own (#238's rule left absolute URLs
    and elements outside the compartment's fields; the second review found it, which
    is the argument for this proposal). Proposed for 1.0 all the same: a patient user grants `.rs` only
    (what US Core's patient apps ask for), write scopes for patient users coming later
    with their own tests; a practitioner user grants what the app may have.
13. **The lockout behind a proxy** (§5.3): today's counts by the client's address and
    skips loopback, so behind a reverse proxy on the same machine a login is never
    locked. Proposed: the login page's lockout also counts by user name with a delay
    that grows (never a hard lock a stranger could cause), decided in A2 with a test.
    The delay is a time before which the next attempt for that name is answered 429
    with `Retry-After`, at once: never a request held open while it waits (both
    reviews: holding them lets one user name's worth of posts use up the connections),
    and it has a ceiling (a minute, say), so the user it is for is never kept out long;
    trusting a forwarded-address header is a setting and a risk of its own, not
    proposed.
14. **The life of a Backend Services token** (§11, backend-services #261).
    **Decided (2026-12-15)**: `auth.smart.token_ttl_secs` over 3600 is refused at
    start, and over 300 (what SMART says an `expires_in` should not exceed) is warned
    of. A behaviour change for a configuration that says more than an hour, listed as
    one; the row is answered by a test of the bound.

Decided 2026-12-16 (the maintainer), each as recommended when A2 to A7 raised it:

15. **`fhirUser` names the user's resource and doesn't open it.** Reading it takes a
    scope for its type. SMART's words for the scope ("permission to retrieve
    information about the current logged-in user") would be met by letting it read
    that one resource; that would be a rule of the resource server's, for tokens of
    any issuer. Not made. One optional Inferno test doesn't pass for it in the two
    granular launches, and the README says so.
16. **Who may introspect is said by a scope, `introspect`**, sazare's own name, not by
    a setting on the client (§5.4 had a setting).
17. **The launch page is for practitioner users.** A patient's own launch from a
    portal is not offered.
18. **The rows of `fhirContext`, `intent` and `tenant`** are answered by a test that
    these stay absent.
19. **A user whose `fhir_user` is not in the store is said at start**, not refused
    (the resource may be loaded later).
20. **An `offline_access` grant ends `refresh_token_days` after its consent** (1 to
    365, 30 by default); a refresh doesn't move the end.
21. **An update that would create needs `c` as well as `u`** (as released). SMART's
    note on it (#123) is read as leave, not duty.
22. **As built in A2, and kept:** the pages list the first 200 patients and
    encounters; a patient user's scope that also writes is not granted (not
    narrowed to its reading part); a code is used up by any showing, a mismatched
    one too; CORS allows every origin (a token is what lets a request in, and no
    cookie of sazare's goes to the API).
23. **The authorization server is a promise of STABILITY.md from 1.0**, as its
    section there says.
