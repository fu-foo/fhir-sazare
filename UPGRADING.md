# Upgrading sazare

## The procedure (any version)

1. **Back up** while the server runs:
   ```bash
   sazare-server backup backups/$(date +%Y%m%d-%H%M%S) --config config.yaml
   ```
2. **Replace the binary** — download the release, `brew upgrade sazare`, or pull the new
   Docker image — and restart.
3. **Watch the first start.** Schema migrations run automatically. When the search index
   has to be rebuilt (new search parameters, a new index format), the server **answers at
   once** and builds a new index in the background, switching to it when it is complete;
   until then searches use the previous index and may miss what the new one adds.
   `GET /health` shows the progress (`"index": {"state": "rebuilding", "done": …, "total": …}`)
   and the log says `Switched to search index generation N`. Expect roughly 3,000
   resources per second (about an hour per 10M); plan disk space for the old and the new index side by side.
   `index.rebuild: blocking` waits for the rebuild before serving; `manual` only rebuilds
   on `POST /$reindex`.
4. **Read the Behavior changes** for every version you skip in [CHANGELOG.md](CHANGELOG.md).

## What is migrated, and what is rebuilt

| File | On upgrade |
|---|---|
| `resources.sqlite` | Your data. Migrated in place when needed (never rebuilt). |
| `audit.sqlite` | Audit log. Migrated in place when needed. |
| `search_index.sqlite` | Derived. Migrated, and rebuilt from the resources when the search parameters or index format changed. |
| `search_index.fts.sqlite` | Derived (full text). Created and filled on first start. |

Migrations are **forward-only**: an upgraded database can't be opened by an older version
(from 0.17, a version refuses to start on a database written by a newer one).
To go back, restore the backup from step 1 (copy `resources.sqlite` and `audit.sqlite`
into `data_dir`, delete every `search_index*` file — the index generations
`search_index.gN.*` included — and start the older binary).

## If something goes wrong

- **The server doesn't start**: the log names the failing step. A configuration error (for
  example `Invalid validation.default_profiles`) stops the server on purpose — fix the
  configuration rather than downgrading.
- **Searches miss data after the upgrade**: check `GET /health` — a background rebuild may
  still be running. Otherwise run `curl -X POST http://localhost:8080/$reindex` (operator
  credentials when auth is enabled): it rebuilds in the background (202; 409 while one
  runs). Deleting the `search_index*` files and restarting also rebuilds them.
- **Anything else**: restore the backup and start the previous version, then open an issue
  with the log.

## Version notes

### Unreleased

- **Nothing on disk changes from 0.33.3** for a server without the authorization
  server (`auth.smart.authorization`), which is off unless its `enabled` line is
  written: a configuration without it starts and answers as before. **With it on, a
  new file appears in the data directory: `authz.sqlite`** (the grants that have a
  refresh token; made at the first start with it on, for its owner alone).
  Beside it, **`authz-key.pem`**: the RSA key `id_token`s are signed with, made at
  the same start, for its owner alone. `sazare-server backup` copies both when they
  are there (a backup with the key in it is a secret, as the data directory is), and
  a restore puts them back with the other two. Going back to a version without it, the file is simply not read; it
  can be deleted, and every refresh token ends with it.
- **config.yaml: what may stop sazare from starting.** Two entries of
  `auth.smart.backend_clients` with the same `client_id`. Only the first was ever
  used: before upgrading, put the keys and scopes meant for that client in one entry
  (a key set holds several keys), or give the second a `client_id` of its own.
  `sazare-server check` on the new version says which entry.
- **An instance's history, for a token with `patient/` scopes**, shows the versions that
  were the token's patient's and leaves the others out, where a history with any
  version outside was refused whole (404). A client that took the 404 to mean "not
  mine" now gets the versions that are. A token's scope with a query
  (`?category=…`) now reads a history too, of the versions its query matched (it was a
  403).

### To 0.33.3

- **Nothing on disk changes from 0.33.2.**
- **Clients with `patient/` scopes**: a transaction that names another patient by
  the `fullUrl` of a `DELETE` entry is a 403 (CHANGELOG, Security).

### To 0.33.2

- **Nothing on disk changes from 0.33.1.**
- **Clients with `patient/` scopes**: a `canonical` (`questionnaire`,
  `instantiatesCanonical`, `measure`) that names a Patient other than the token's is a
  403 (CHANGELOG, Security); a transaction whose entries name each other, refused by
  0.33.1, is written again.

### To 0.33.1

- **Nothing on disk changes from 0.33.0.**
- **Clients with `patient/` scopes: references in R4's forms only.** A write whose
  resource holds a reference that is not `Type/id` (with or without a base and
  `/_history/<version>`), `#id`, `urn:uuid:` or `urn:oid:` is a 403 now (CHANGELOG,
  Security): one written `Patient/<id>/…` named another patient to a search. A client
  that wrote a link to a document or to another system's record into a Reference
  writes it where a link belongs (an `Attachment.url`, an `identifier`).

### To 0.33.0

- **`resources.sqlite` is unchanged from 0.32.10; the search index is rebuilt once**
  (below).
- **config.yaml: what may stop sazare from starting.** A token endpoint
  (`auth.smart.token_endpoint`, or `auth.jwt.issuer` + `/token`) not written
  `https://host/…`: `https:/h`, `https:h`, or a `\` in place of a `/`. 0.32.5 to
  0.32.x started with these and said at start that 0.33.0 would refuse them
  (`sazare-server check` on 0.32.x prints that line). Write it as the error shows it
  was read. And `auth.smart.token_ttl_secs` over 3600 (below).
- **A Backend Services client must name the token endpoint in its normal form as its
  assertion's `aud`**, the `token_endpoint` of `/.well-known/smart-configuration`. The
  form configured, when it differs (capitals, a default port), was taken through 0.32.x
  and is a 400 `invalid_client` now. Before upgrading, look in the log of 0.32.3 or
  later for "names the token endpoint as configured": each such line names a client to
  change. None, over a time in which every client has asked for a token, means nothing
  to do; so does a token endpoint configured in its normal form.
- **Patient-scoped writes.** A client with a `patient/` write scope gets
  a 403 for a resource that names another patient in any element, or a Patient by
  identifier alone or contained (CHANGELOG, Behavior changes). Resources such a token
  wrote before are not looked for: to find them, search with an operator's credentials
  by the elements that may name a patient (`Observation?performer=Patient/…`, say).
- **After each start (this upgrade's included), a Backend Services client** whose
  assertions live less than five minutes is refused at `/token` until five minutes
  after the start, less their life, with `Retry-After` (CHANGELOG, Behavior changes).
  A client that tries again needs no change; one that gives up at the first refusal
  does, or can make its assertions live five minutes.
- **`/token` refuses a client assertion with no `kid` in its header** (400
  `invalid_client`), where a client with a single key was verified with it. Before
  upgrading, see that each backend client's assertions name their key: decode an
  assertion's first part (`cut -d. -f1 | base64 -d`) and look for `"kid"`, the `kid` of
  the client's key in `auth.smart.backend_clients` or at its `jwks_url`. A key
  registered without a `kid` can no longer be used: give it one, in the key set and in
  the client.
- **A server whose `auth.smart.token_ttl_secs` is over 3600 doesn't start** (the error
  names the setting). Before upgrading, set it to 3600 or less, or take it out for the
  default, 300. Over 300 starts, with a line at start saying SMART advises 300 or
  less. Tokens already issued keep the life they were given.
- **The search index is rebuilt once, in the background** (index format 11: the
  patient compartments of Appointment, AppointmentResponse, AuditEvent, ClaimResponse,
  Group, Schedule and SupplyRequest). `resources.sqlite` is unchanged. The old index
  answers until the switch (`GET /health` shows the progress). Until then, for those
  seven types and a `patient/` scope: a search reads each match to judge it (correct,
  slower); a chained or `_has` parameter through one of them is a 503; and
  `$everything` leaves them out. Reads by id are held to the patient from the start.
- **A PATCH needs a read scope too.** A client that patches with tokens carrying
  `.write` (or `u`) and no `.read` (or `r`) for the type gets a 403: give its tokens
  the read scope, or have it send the whole resource with PUT.
- **Look at the Subscriptions stored, if tokens could write them.** Until this version
  a token with a scope for Subscription could write one for a type it had no scope to
  read, and be sent that type's resources (CHANGELOG, Security). The fix refuses such
  a write from now on; it can't tell who wrote the ones already stored. List them
  (`GET /Subscription?_count=1000` as an operator) and, for each, see that its
  `channel.endpoint` is one you know and its `criteria` what that receiver may read;
  delete the others. Nothing to do if only operators (API keys, Basic users) or tokens
  with `*` read scopes wrote Subscriptions. A client whose tokens had the Subscription
  scope without the read and search scopes of the type it subscribes to now gets a 403
  naming the type: give its tokens those.
- **A chained or `_has` search parameter needs the search scope of the type it goes
  through.** An app that searches `Observation?subject:Patient.name=…` with a token for
  Observation alone gets a 403 naming Patient: give its tokens `Patient.s` (or `.read`)
  too, as SMART's scopes for a search of Patient are. Nothing to do for API keys, Basic
  users, or tokens with `*` read scopes.
- **A scope with a query (`patient/Observation.rs?category=…`) now grants what its
  query matches, for a read and a search.** It granted nothing. If your identity
  provider puts such scopes in tokens, see that they say what you mean a token to
  read: a token whose only scope for a type was one of these was refused, and is
  answered now.

### To 0.32.10

- **Nothing on disk changes from 0.32.9.** A client with a `patient/` write scope gets a
  403 for a resource that names another patient too, and a client that read
  `rest.security` of the CapabilityStatement finds it changed (CHANGELOG, Behavior
  changes).

### To 0.32.9

- **Nothing on disk changes from 0.32.8.**

### To 0.32.8

- **Nothing on disk changes from 0.32.7.**
- A search during a create, update or PATCH finds the resource by its old contents until
  the write is done (it found it by the new ones and returned the old): every write now
  stores, then indexes what the store holds. The answer once the write is answered is
  unchanged.

### To 0.32.7

- **Nothing on disk changes from 0.32.6.**
- `/health`'s `"rebuilding"` and the `sazare_index_rebuild_active` metric end at the
  rebuild's switch to the new index (under the write gate), no longer a moment after
  it, once the rebuild had wound up: a rebuild timed by them ends slightly earlier. A
  new `$reindex` is still refused (409) until the rebuild has finished.

### To 0.32.6

- **Nothing on disk changes from 0.32.5.** What is stored is served as it was, and
  nothing in the configuration or the answers changes: this release changes how
  sazare is built and checked (`--locked`) and its notes.

### To 0.32.5

- **Nothing on disk changes from 0.32.4.**
- **config.yaml: what may stop sazare from starting.** A token endpoint
  (`auth.smart.token_endpoint`, or `auth.jwt.issuer` + `/token`) with no host:
  `http:///token`, or three or more of `/` and `\` after the scheme's `:`, read as host
  `token`. That includes `https:///fhir.example/token`, which reached `fhir.example`
  (sazare can't tell a `/` too many from a host left out). Write it `https://host/…`.
- **Warned at start, refused from 0.33.0:** a token endpoint the URL parser fixes up to
  the host meant: `https:/h`, `https:h`, or a `\` anywhere else (in place of a `/`;
  three or more `/` and `\` after the `:` are refused, above;
  reworded in 0.32.6; 0.32.5 said "a `\` anywhere"). Write it `https://host/…` before
  0.33.0. `sazare-server check` now prints this and the other warnings `start` gives
  about the configuration, on stderr; its exit code and stdout are unchanged.
- **What a refused token endpoint's message shows:** a URL that doesn't parse is shown
  whole only if every character is an ASCII letter, digit or one of `-._~/`; else the
  kind of parse error, in sazare's words. One with a query or fragment, up to the `?` or
  `#` only if every character before it is allowed (or `:`). Another scheme is named only
  if well known.

### To 0.32.4

- **Nothing on disk changes from 0.32.3.**
- **Logs:** the warning naming a client that still uses the token endpoint as configured
  is written only when a token is issued (0.32.3 wrote it also for assertions then
  refused, a wrong `sub` or a replayed `jti`), and gives the `aud` it sent and the one
  expected.
- **What a refused token endpoint's message shows:** a URL that doesn't parse, by the
  parser's reason only (shown whole only without `:`, `@` and `%`, as `sazare/token`);
  one that isn't http(s), by its scheme; one with a query or fragment, up to the `?` or
  `#`. (Narrowed in 0.32.5: see there.)

### To 0.32.3

- **Nothing on disk changes from 0.32.2.**
- **Logs:** an assertion accepted only because its `aud` names the token endpoint as
  configured, not in its normal form, is logged as a warning with its `client_id`: those
  clients must change their `aud` to the normal form (discovery's `token_endpoint`)
  before 0.33.0.

### To 0.32.2

- **Nothing on disk changes from 0.32.1.**
- **Answers that change:** an assertion's `aud` may again be the token endpoint as
  configured, besides its normal form (0.32.1 accepted only the normal form, stopping
  clients that kept the value 0.32.0's discovery showed). The form configured is accepted
  **through 0.32.x; 0.33.0 accepts only the normal form** (its notes here will say so);
  discovery shows the normal form, the one to keep. (Reworded in 0.32.3; 0.32.2 said
  "until 0.33.0".)

### To 0.32.1

- **Nothing on disk changes from 0.32.0.**
- **config.yaml: what may stop sazare from starting.** A token endpoint
  (`auth.smart.token_endpoint`, or `auth.jwt.issuer` + `/token`) with a query, a fragment
  or credentials (`user:pass@`). Set `auth.smart.token_endpoint` to the plain URL.
- **Answers that change:** the token endpoint is written in the WHATWG URL's normal form:
  for example the scheme and host lower-cased, a default port dropped, `.` and `..`
  segments resolved, an IDN host in punycode, a path's non-ASCII characters and inner
  spaces percent-encoded, an IP address written out (`127.1` is `127.0.0.1`, IPv6
  shortened), leading and trailing spaces dropped, tabs and newlines dropped anywhere.
  Discovery's `token_endpoint` is the one to use. A client naming the token endpoint as
  configured in its assertion's `aud`, by hand or as kept from 0.32.0's discovery (which
  showed it as configured), is refused when the two differ; 0.32.2 accepts that form
  again through 0.32.x. (Corrected in 0.32.2 and 0.32.3: 0.32.1 said only case and the
  default port change, and named only clients configured by hand; 0.32.2 said spaces were
  dropped anywhere.)

### To 0.32.0

- **Nothing on disk changes from 0.31.0.** What is stored is served as it was.
- **config.yaml: what may stop sazare from starting.** With `auth.smart`, its token
  endpoint must be an absolute http(s) URL: `auth.smart.token_endpoint`, or
  `auth.jwt.issuer` + `/token` (an issuer that isn't a URL, such as `sazare`, no longer
  does; set `auth.smart.token_endpoint` to the URL clients reach `/token` at). Without
  either, `/token` refused every request.
- **Answers that change:**
  - `/.well-known/smart-configuration` lists only what `/token` does (no authorization
    endpoint, `launch-standalone` or PKCE), and is **404 without `auth.smart`**. With an
    external identity provider, serve its configuration at that path yourself (a reverse
    proxy; README) if SMART clients should find it there.
  - The CapabilityStatement's `oauth-uris` names only `/token`'s URL.
  - With Basic credentials, a link followed from another site opens only the dashboard's
    pages (`/`, `$browse`, `/ui/…`); one to the API is 403.

### To 0.31.0

- **Nothing on disk changes from 0.30.1.** What is stored is served as it was.
- **config.yaml: what may stop sazare from starting.** Run `sazare-server check` first.
  - `auth.jwt` setting two of `secret`, `public_key_file` and `jwk_url`: one was used and
    the other not read. Remove the one not in use (with `jwk_url` set, it was `jwk_url`;
    else `secret`).
  - `auth.smart` without `auth.jwt.secret`: `/token` never worked without it. Set
    `secret` (and not `jwk_url` or `public_key_file`), or remove `auth.smart`.
  - `auth.jwt.public_key_file` that can't be read or holds no public key.
- **Tokens that may now be refused (401):** without `aud`, or without `iss` when
  `auth.jwt.issuer` is set (have the identity provider put them in); with `crit` in the
  header; verified by a JWK with `use: enc` or `key_ops` without `verify`. A JWK without
  `alg` for an EC key now verifies its ES256 tokens (they were all refused).
- **Backend Services clients (`/token`):** a client assertion must carry `aud`, the token
  endpoint's URL; one without it is refused (`invalid_client`). It is the client that
  puts it in, not the identity provider.
- **Answers that change:** `jwk_url` unreachable is a 503 (was 500) for a token the keys
  held can't judge, and doesn't count toward the lockout for failed logins; keys fetched
  less than a day before are used meanwhile.

### To 0.30.1

- **Nothing on disk changes from 0.30.0.** What is stored is served as it was.
- **Answers that change:** with Basic credentials, a request from another page is a 403
  whatever its method: a WebSocket (`/ws`) or a GET (`$export` included) from another
  site, or a frame of the dashboard on another site. A link to the dashboard from
  elsewhere still opens it (a top-level navigation), and clients that are not browsers
  (no `Sec-Fetch-Site`, no `Origin`) are unaffected. A browser page on another origin
  that read the API with Basic credentials uses a bearer token instead.

### To 0.30.0

- **Nothing on disk changes from 0.29.0.** What is stored is served as it was.
- **config.yaml: what may stop sazare from starting.** Run `sazare-server check` (or
  start it) with your configuration first; each refusal names the setting and the fix.
  - `auth.jwt.audience` is required when `auth.jwt` sets a key (`secret`,
    `public_key_file` or `jwk_url`), `auth.enabled` or not: set it to what your identity
    provider puts in `aud` for this server.
  - an HS256 `auth.jwt.secret` is at least 32 bytes (e.g. `openssl rand -base64 32`).
  - a plaintext `key:` or `password:` is refused. For an API key you keep, `sazare-server
    auth hash-key <name>` reads it (stdin or a prompt) and prints the `key_sha256:` line;
    `auth new-api-key <name>` makes a new one. For a password, `auth hash-password
    <name>` prints `password_hash:`. In Docker, add `--entrypoint sazare-server` (the
    image's entrypoint runs the server). A key with spaces around it or a character
    outside printable ASCII can't be sent in a header, and `hash-key` refuses it.
  - a text setting left empty (`host:`, `data_dir: ~`, `name: null`), or written `""`
    where empty means nothing, is refused; give it a value or, where it has a default,
    remove the line. A section, list or map written empty is still its defaults.
  - an `apps.dir` that holds the data directory or a database, the config file, the TLS
    key or the log file (`SAZARE_LOG_FILE`) is refused: give apps a directory of their
    own (`apps.dir: ""` or `"."` beside `data/` served the database to anyone).
- **`backup`** refuses a directory under `apps.dir`, and any while `apps.dir` is set but
  missing.
- **Answers that change:**
  - a request with a body and no `Content-Type` is a 415 (it was read as JSON): a script
    sending JSON with `curl -d` adds `-H 'Content-Type: application/fhir+json'`. A form
    type is taken only for `POST …/_search`.
  - a write with Basic credentials from a browser page that isn't the dashboard
    (`Sec-Fetch-Site` other than `same-origin` or `none`) is a 403: a UI on another origin
    writes with an API key or a bearer token. Clients that aren't browsers send no
    `Sec-Fetch-Site` and are unaffected.
  - `$validate` refuses `mode` and any parameter but `profile` (400).
  - CORS answers expose `Location`, `ETag`, `Last-Modified`, `Content-Location`,
    `Retry-After`, `X-Progress` and `WWW-Authenticate`; every answer says
    `X-Content-Type-Options: nosniff`; the dashboard has a Content-Security-Policy.
  - a file under `apps.dir` that is (or is below) the data, the config file, the TLS key
    or the log is a 404.

### To 0.29.0

- **Nothing on disk changes from 0.28.0.** What is stored is served as it was.
- **Answers that change:**
  - a search parameter with an empty value (`family=`, `value-quantity=`, `_count=`) is
    ignored, as search.html says; it matched nothing, or was a 400. A conditional
    interaction whose parameters are all empty is refused (400), not matched against
    everything. A name with no `=` (`?family`) is still a 400.
  - a conditional update, patch or delete with one match is made against the version its
    criteria found: a write to that resource in between is a 412 ("changed after the
    criteria matched it"; send the request again). Racing another write, a conditional
    update could answer a 500 before.
  - a resource's history (`/{type}/{id}/_history`) applies `_since`, `_at` and `_count`
    (with `next` and `previous` pages); each may appear once, and any other parameter is
    a 400. They were ignored: a client that sent one of them got every version.
  - the CapabilityStatement says `conditionalRead: not-supported` for every type.
- STABILITY.md now writes down sazare's answers where the specification leaves a choice
  (a refused body is a 400, a delete a 204, a conditional reference matching nothing a
  412, a one-match conditional interaction against the version it found), and what is
  not promised (no 304 for a conditional read; a body without Content-Type read as JSON;
  a conditional create made at the same time as another).

### To 0.28.0

- **Nothing on disk changes from 0.27.11.** What is stored is served as it was.
- **Requests are refused that were answered before**, each with a 4xx that says why:
  - a search parameter with no `=value` (`?bogus`): 400; a POST `_search` whose body
    isn't a form (`application/x-www-form-urlencoded`), JSON included: 415. They were
    answered as if the parameter, or the body's criteria, weren't there.
  - an unknown search parameter in a conditional create (`If-None-Exist`, `ifNoneExist`),
    update, delete or patch, or in a conditional reference: 400, as in a search. A
    conditional create or update took it as matching nothing and created a resource.
  - a conditional interaction with no criterion, only `_count`, `_sort`, `_format`,
    `_summary`, `_elements` or `_total`: 400. It matched every resource of the type.
  - a PUT to `Type/id` whose body has no `id`: 400 (the body must carry the URL's id), as
    a REST update and as a Bundle entry. A conditional update's body may still leave it
    out.
  - a transaction naming one `Type/id` in two entries (PUT, DELETE, or the resource a
    conditional create found), or two conditional creates with one condition: 400.
- **Answered now that was a 405**: a conditional PATCH (`PATCH /{type}?params`).
- **Allowed now that was refused**: `_text` and `_content` in a Subscription's criteria.
- A client that relied on one of the old answers sends what it means instead: the
  parameters as a form or in the URL, a criterion, the id in a PUT's body, one entry per
  resource in a transaction.

### To 0.27.11

- **Nothing changes from 0.27.10**, on disk, in what a write is answered or in the
  Docker image (`code-systems.tsv` is the same); the changes are CI's checks.

### To 0.27.10

- **Nothing changes from 0.27.9**, on disk or in what a write is answered
  (`code-systems.tsv` is the same). The Docker image is built another way (each
  platform on a runner of its architecture) from the same Dockerfile, under the same
  tags; the rest is CI's checks.

### To 0.27.9

- **Nothing changes from 0.27.8**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the offline
  validation's `collect` writes only into an empty directory, and `check` matches the
  validator's output to the files collected).

### To 0.27.8

- **Nothing changes from 0.27.7**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the offline
  validation's file names for the server's CapabilityStatement and the seed Bundle)
  and a word in the README.

### To 0.27.7

- **Nothing changes from 0.27.6**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (a contained
  Medication's key in the offline validation) and the account of what that
  validation leaves unchecked in the README and on sazare.dev.

### To 0.27.6

- **Nothing changes from 0.27.5**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the seed Bundle
  validated offline too; Medications gathered from MedicationDispense as the kit
  gathers them), the Inferno seeds under `examples/` (`urn:uuid:` fullUrls, the
  adherence code in its value set), and the account of them in the README,
  sazare.dev and the CHANGELOG. If you load a seed yourself, sazare answers it as
  before.

### To 0.27.5

- **Nothing changes from 0.27.4**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the Inferno run's
  resources validated again offline by the pinned validator), two codes corrected in
  the Inferno seeds under `examples/`, and the account of them in the README,
  sazare.dev and the CHANGELOG.

### To 0.27.4

- **Nothing changes from 0.27.3**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the version order
  of versions that aren't semver, compared by UTF-16 code units as the validator
  compares them) and the account of them in the CHANGELOG.

### To 0.27.3

- **Nothing changes from 0.27.2**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the Inferno run's
  listed failures matched by their messages, the version order on more shapes of
  version) and the account of them in README, on sazare.dev and in the CHANGELOG.

### To 0.27.2

- **Nothing changes from 0.27.1**, on disk or in what a write is answered
  (`code-systems.tsv` is the same): the release is CI's checks (the version order on
  versions of every shape, the Inferno run against a list of the tests not passed) and
  the README's account of them.

### To 0.27.1

- **Nothing changes from 0.27.0**, on disk or in what a write is answered: the release
  is CI's checks against the HL7 validator and the README's account of them.

### To 0.27.0

- **Nothing on disk changes from 0.26.0.**
- **Writes are refused that were stored before**: a coding of DICOM
  (`http://dicom.nema.org/resources/ontology/DCM`) with a code DICOM doesn't have; of
  `http://hl7.org/fhir/concept-properties` with one of the codes only HL7 Terminology's
  copy has (`synonym`, `status`…); of `artifact-version-policy-codes` with `loose` or
  `package` (the HL7 validator refuses each). What is stored already isn't rechecked and
  is served as it was. `sazare-server check --config …` lists it.

### To 0.26.0

- **Nothing on disk changes from 0.25.1.**
- **Writes are refused that were stored before**: a narrative with a heading (`h1`–`h6`),
  `address`, `dl` or `hr` inside a `<p>`, at any depth (HL7 validator 7.0.9 refuses it;
  7.0.8 took it). What is stored already isn't rechecked and is served as it was; it is
  refused only when written again. `sazare-server check --config …` lists it.

### To 0.25.1

- **Nothing on disk changes from 0.25.0.**
- **Writes are stored that were refused before**: a CodeableConcept with a coding of
  NDF-RT (`http://hl7.org/fhir/ndfrt`) is taken as it is, as one with SNOMED CT or LOINC
  is since 0.25.0 (the HL7 validator, without a terminology server, checks none of it).

### To 0.25.0

- **Nothing on disk changes from 0.24.**
- **Writes are refused that were stored before**: a coding naming an HL7 code system
  (`http://terminology.hl7.org/CodeSystem/…`, `http://hl7.org/fhir/…`) with a code the
  system doesn't have, at any element; and, at an element R4 binds `required`, a version
  of the system the HL7 validator doesn't have. What is stored already isn't rechecked
  and is served as it was; it is refused only when written again. To find it, run the
  new version's `sazare-server check --config …` on the data directory (read-only: it
  lists what a write would now refuse).
- **Writes are stored that were refused before**: a CodeableConcept with a coding of
  SNOMED CT, LOINC, RxNorm, NDC, CVX, ICD-9-CM, ICD-10, ICD-10-CM or CPT isn't checked
  at all, its other codings included (a Condition's clinicalStatus given only in
  SNOMED CT; an unknown HL7 code beside a SNOMED CT one), as the HL7 validator without a
  terminology server doesn't check it. NDF-RT joins them in 0.25.1.

### To 0.24.0

- **Nothing on disk changes from 0.23**: the search index's format and parameters are
  the same, so it isn't rebuilt (from an older version, see To 0.23.0: it is).
- **`meta.lastUpdated` is written with the host's offset, to the microsecond**
  (`2026-01-01T08:30:00.123456+09:00`; it was UTC, `…Z`). Resources written from now on
  carry the local time; those written before keep theirs (the same instant). So, until
  a resource is written again, `_lastUpdated=2026-01-01` finds an old one by its UTC
  date and a new one by its local date. Changing the host's `TZ` later changes only what
  is written after. In Docker, set `TZ` (`-e TZ=Asia/Tokyo`) or the container writes UTC
  as before. A client that parsed `lastUpdated` expecting a `Z` must read any offset.
  Sorting, `_since`, `Last-Modified` and `$export?_since` compare instants, whatever the
  offsets.
- **`ne` finds a resource with any value not equal** (0.23: none equal): a search with
  `ne` on a parameter with several values per resource (a blood pressure's components)
  finds more.
- **`:not` is a 400 on a type other than token** (R4 defines it for tokens only): a
  client that used it on a date, number, quantity or string must drop it.

### To 0.23.0

- **The search index is rebuilt once, in the background**: the search parameters are
  generated from R4 and US Core, and the index format changed (10: each date is kept
  both in UTC and as written; a fraction spans its digits, an instant is a point;
  strings folded fully; a `code` with the system of its value set). `resources.sqlite`
  is unchanged. As before, the old index answers until the switch; until then dates are compared in UTC, as in 0.22, and what
  only the new index holds (an `alias`, a Timing's bounds, …) isn't found yet. Plan disk
  space for the old and the new index side by side. Keeping each date twice makes the
  data directory about 7% larger (CI's bench, 60,000 resources: 178 MB to 190 MB).
- **Date searches without a time zone find other records** (see the CHANGELOG, Fixed): a
  date, or a time without an offset, is compared with each record's date and time as
  written, not its UTC date. Where records carry an offset, a search by date now finds
  those made late or early in the day on the day they are written on: in Japan
  (+09:00), `2026-01-01T08:00:00+09:00` is found by `date=2026-01-01`, no longer by
  `date=2025-12-31`. A client that shifted its dates to UTC to make up for it should
  stop. A search value with an offset (`Z`, `+09:00`) is compared as before.
- **Some searches answer differently** (see the CHANGELOG, Behavior changes): `patient`
  finds only references to a Patient (`subject` finds every type);
  `AllergyIntolerance?status` is a 400 (use `clinical-status`); parameters find what R4's
  expressions cover (`Organization?name` an `alias`, `Procedure?date` a
  `performedPeriod`, …); a Period with only an end, a Timing's bounds and `_profile=url|1.0`
  are found; a `scheduledString` is not a date; `\,` `\|` `\$` `\\` in a value are the
  characters, not separators.
- **The CapabilityStatement declares `_profile` a `uri`** (it said `token`).
- **To go back**, follow the procedure above (restore the backup, delete every
  `search_index*` file). Started on the new index instead, 0.22 rebuilds it again in the
  background (the format is part of what it compares), answering in UTC meanwhile.
- **A date's `ge` and `le` no longer find a coarser value that only begins before the
  search value** (see the CHANGELOG, Behavior changes): a birth year `2000` is not
  `birthdate=ge2000-12`. A client that relied on it can search the coarser precision
  (`ge2000`) or combine `ge` with `eq`.
- **A `code` searched with a system finds it; `|code` no longer does** (see the
  CHANGELOG, Behavior changes): `Account?status=http://hl7.org/fhir/account-status|active`
  finds active Accounts (it found nothing), `status=|active` doesn't (it did). A client
  that searched `|code` on a `code` element should search the code alone.
- **Number and date searches find a little differently at the edges** (see the
  CHANGELOG, Fixed): bounds are the decimals written (`probability=0.8` no longer finds
  0.85), `ne` leaves out a resource with any value equal, and a fraction of a second
  spans its digits. String search ignores punctuation and extra whitespace
  (`family=obrien` finds `O'Brien`) and folds `ß` to `ss`.

### To 0.22.0

- **Nothing on disk changes**: replace the binary and restart.
- **Writes are checked more strictly** (see the CHANGELOG, Behavior changes): a code
  outside a value set R4 binds `required` (`Address.use`, a Condition's
  `clinicalStatus`, the value of a core extension), a CodeableConcept there with text
  alone, a bound code given only a data-absent-reason (`_status`); and, for a declared
  US Core profile, what it inherits, its required slices and narrowed choices, and its
  required bindings by system and code. Data already stored reads as before, but an
  update of a resource that doesn't meet them is refused until it is fixed. Data moved
  from another server is the likeliest to hold such resources. List them with the new
  binary before upgrading — it now checks declared and default profiles too, as a write
  does; read-only, safe while the old server runs:
  ```bash
  sazare-server check --config config.yaml
  ```
- **A client sending `Prefer: return=OperationOutcome`**, a Bundle, or `$import` now gets
  the warnings a body was stored with (a declared profile that isn't loaded, a profile in
  `warn` mode) — after the informational issue, in an entry's `response.outcome`, or by
  line. Nothing that was accepted is refused for them.

### To 0.21.0

- **Nothing on disk changes**: replace the binary and restart.
- **Clients with patient-scoped tokens**: another patient's resource is not there for
  them however they ask — reads, updates and patches 404, a delete deletes nothing and
  answers 204 — and a PUT never creates (404 on an id with nothing stored: create with
  POST). Each such refusal is in the audit log.
- **Any client**: a DELETE of an id that isn't there answers 204 (it was 404), as R4
  says; a PUT that creates needs `c` as well as `u`; a conditional interaction needs `s`
  (it matches by searching); a conditional update no longer replaces a resource its
  criteria didn't match (409), nor one other than its match (400). See the CHANGELOG and
  README, Authorization.

### To 0.20.0

- **Nothing on disk changes**: replace the binary and restart.
- **A resource whose id is `$export`** (accepted before 0.18) was reachable without its
  type's scopes (see the CHANGELOG, Security). `sazare-server check` lists such ids as not
  valid.
- **A client reading `$import`'s answer**: a refused line's issues now have the codes a
  POST of it answers (`structure`, `required`, …) instead of `processing`; the lines a
  stop of the server left are one `transient` issue (send them again); and with nothing
  imported, a stop-only failure is 503, not 400.

### To 0.19.0

- **From 0.18.x the search index is not rebuilt**: its format is unchanged, so the server
  is ready at once — no background rebuild, no room for a second index.
- **Writes are checked against more of the R4 definitions** (required elements, primitive
  formats, empty values, one type per choice, narratives — see the CHANGELOG). Data
  already stored reads as before, but an update of a resource that doesn't meet them is
  refused until it is fixed. Before upgrading, list them with the new binary — read-only,
  no migration, safe while the old server runs. It also lists conditional references
  (`Patient?identifier=…`) stored unresolved by a batch, PATCH or `$import` before:
  ```bash
  sazare-server check --config config.yaml
  ```
- **History entries name the method that made each version** from this version on.
  Versions written before have none recorded and are shown as before: the first version
  (or one after a delete) as `POST`, the others as `PUT` — so a resource created with
  `PUT` before the upgrade still shows `POST` there.
- **`resources.sqlite` moves to schema version 5.** The first start counts the resources
  per type once (a scan of the store before the server answers: 0.2 s for 200k
  resources on an SSD, so a few seconds per 10M), drops two indexes that served nothing,
  and records each new version's HTTP method. To go back, restore the backup from step 1.

### To 0.18.0

- **The search index is rebuilt once, in the background**: every R4 resource type now
  has its search parameters, and strings are folded for accents. As in 0.17, the old
  index answers until the switch.
- **`resources.sqlite` moves to schema version 3** (a delete is recorded in the history).
  To go back, restore the backup from step 1.
- **`POST /Type` ignores an id in the body.** A client that created resources with ids
  of its own by POST must `PUT /Type/{id}` instead (`$import` keeps ids).
- **Writes are checked against the R4 definitions**: a resource with an element its type
  doesn't define, or a value of the wrong JSON type, is a 400 (it was stored). Data
  already stored is not checked; an update of it is.
- Searches with syntax sazare doesn't support (`_filter`, `:text`, a nested `_has`, …)
  answer 400 instead of ignoring it; a resource type that isn't R4 is refused.
- **JSON only, said so**: `_format=xml` or an `Accept` without JSON is a 406, a body that
  isn't JSON a 415. An id that isn't a FHIR id (`a_b`, 65+ characters) is refused on
  writes; stored ones are still read.
- **`log.level` in the configuration now takes effect** (it was ignored): a file that
  says `warn` logs less than before. `RUST_LOG` still wins.
- **Docker**: the image is Debian-based (glibc) instead of Alpine; the data volume and the
  `sazare` user (uid 10001) are unchanged. `docker-compose.yml` no longer mounts
  `./config.yaml` (uncomment the line after creating the file).
- **Linux binaries** need glibc 2.28 or newer (they needed 2.39). Building from source
  needs Rust 1.89.

### To 0.17.0

- **The search index is rebuilt once, in the background** (it now holds each resource's
  patient compartments and its quantities). The old index answers searches until the
  switch — except quantity searches (and `_sort` by a quantity), which answer 503 until
  then; patient-scoped searches are as slow as in 0.16 until then. Plan the time (half an
  hour to an hour per 10M resources) and the disk space for the new index next to the old.
- **`resources.sqlite` moves to schema version 2** (a change log that lets the index catch
  up after a crash). To go back to 0.16, restore the backup from step 1.
- Clients that insisted on `application/json` for `/metadata` or errors now get
  `application/fhir+json`, as FHIR specifies.
- `brew services`: the log (`$(brew --prefix)/var/log/sazare.log`) is turned over at
  50 MB. For `docker run`, add `--log-opt max-size=50m --log-opt max-file=2` (the bundled
  `docker-compose.yml` has it).

### To 0.16.0

- **Index rebuilds no longer block startup.** The server answers immediately and builds the
  new index in the background (`GET /health` shows progress). Index files may now be named
  `search_index.gN.sqlite` (index generations); the newest complete one is used.
- `POST /$reindex` answers 202 at once and rebuilds in the background (it used to block
  until done and answer 200 with counts); 409 while a rebuild runs.
- **The search index is rebuilt once in a new format (index v2)**: about a tenth of the
  size (6 GB instead of ~60 GB at 10M resources) and faster searches. The old index keeps
  answering searches until the new one is complete; plan the time (about an hour per
  10M resources) and the disk space for the new index next to the old one. Unsorted
  searches now come back in index order rather than by id (the order of an unsorted search
  is unspecified; use `_sort` for an order).

### To 0.15.0

- **The first start rebuilds the search index once** (string values are now indexed as
  written, for a case-sensitive `:exact`); the log says so. Plan for it on large data
  sets — about a minute per 100k resources.
- **The command line has commands now.** `sazare-server` alone prints help instead of
  starting the server. Use `sazare-server start` (background) / `stop` / `status`, or
  `sazare-server run` in the foreground. `--backup <dir>` became `sazare-server backup <dir>`.
- Scripts, systemd units and launchd plists that started `sazare-server [--config …]`:
  add `run` (`sazare-server run --config …`). The Docker image needs no change.
- **Unknown configuration keys are an error.** A file that used to load with a typo now
  stops with the line and the valid keys; fix the key. The deprecated `plugins.dir` /
  `SAZARE_PLUGIN_DIR` are gone: use `apps.dir` / `SAZARE_APPS_DIR`.
- **Paths in `config.yaml` are relative to the file** (they were relative to the directory
  sazare was started from). If you started sazare from the directory holding
  `config.yaml`, nothing changes.
- **Without `storage.data_dir`, data goes to the user data directory** (e.g.
  `~/.local/share/sazare`). An existing `./data` that holds data is still used, with a
  warning: set `storage.data_dir` (or move it) to silence it.
- **IG directories** (`profiles/`, `searchparameters/`, `terminology/`) are read from the
  configuration file's directory (or `ig.dir`), not from the current directory; without a
  configuration file, a current directory holding them is still used, with a warning.
- Plain `key:` / `password:` credentials still work but are warned about; replace them with
  `key_sha256` / `password_hash` (`sazare-server auth new-api-key` / `auth hash-password`).

### To 0.14.0

- Nothing to do. Startup no longer counts the index or refreshes SQLite statistics, so
  large databases (millions of resources) start in under a second instead of minutes.

### To 0.13.0 (security release)

- Docker: the server now runs as user `sazare` (uid 10001). Existing volumes are
  handed over automatically on the first start. If you bind-mount a host directory and
  start with `--user`, make sure that user can write it.
- Plugins became static apps: move links from `/<name>/` to `/apps/<name>/`, and
  `/$plugins` to `/$apps`. Set `apps.dir` (or `SAZARE_APPS_DIR`) — a `./plugins`
  directory is no longer picked up on its own. Rename `plugins.dir` to `apps.dir` when
  convenient (the old key still works, with a warning).
- SMART Backend Services clients need `allowed_scopes` in the configuration; a client
  without it is now granted nothing.
- Bulk Data with JWTs needs a `system/` scope (`system/*.read` for export,
  `system/*.write` for import).
- Patient-scoped tokens can't change resources outside the patient compartment
  (Practitioner, Organization, ...); use a `user/` or `system/` scope for that.
- Tokens using SMART v2 granular scopes (`...?category=...`) get no access through them;
  grant plain `.rs` scopes instead.

### To 0.12.0

- The first start rebuilds the search index once (new built-in reference parameters; the
  log says `was built with different search parameters`). From now on this happens
  automatically whenever the parameter set changes — no manual `$reindex`.
- `_include` / `_revinclude` with an unknown or non-reference parameter, and chains deeper
  than 4 hops, are a 400 instead of returning nothing.
- With auth enabled, scrape `/metrics` with operator credentials.

### To 0.11.0 (security release)

- The binary now listens on `127.0.0.1` by default. If other machines connect to it, set
  `server.host: "0.0.0.0"` **and** `auth.enabled: true`. The Docker image is unchanged.
- With auth enabled, Subscriptions can't deliver to localhost or private networks unless
  `subscription.allow_private_endpoints: true`.
- App tokens can't run `$reindex` / `$demo`; patient-scoped tokens can't manage
  Subscriptions. Use operator credentials for administration.

### To 0.10.0

- The first start builds `search_index.fts.sqlite` (full text) for existing data.

### To 0.9.0

- Searches without `_count` return pages of 100. Clients that expected every result in one
  response must follow the Bundle's `next` link (or pass `_count`, up to 1000).

### To 0.8.0

- The search index gains a numeric column (migration v3); automatic.

### To 0.7.0

- New covering indexes are created on first start (migration v2); automatic.
- A `+` in a search value now means a space (dates excepted); send `%2B` for a literal `+`.
