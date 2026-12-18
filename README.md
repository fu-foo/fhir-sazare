# sazare

**A lightweight FHIR R4 server built with Rust**

*Lightweight, single-binary FHIR server powered by SQLite. No external database required.*

**Site:** [sazare.dev](https://sazare.dev/) · **Documentation:** [sazare.dev/docs](https://sazare.dev/docs/) · **What CI shows:** [sazare.dev/conformance](https://sazare.dev/conformance/)

![The sazare dashboard: resource counts, the search builder and recent activity](site/images/dashboard.png)

> **sazare** (細石 / さざれ) refers to small pebbles in Japanese — tiny stones that, as a poem from the *Kokin Wakashū* (905 AD) says, gather over time to form great rocks. This server starts small but aims to grow into something solid and reliable.

---

## Features

- **FHIR R4 (4.0.1)** compliant REST API
- **Zero external dependencies** — SQLite embedded, single binary deployment
- **Full CRUD** — Create, Read, Update, Delete for all resource types
- **Version history** — `vread` and `_history` support
- **Bundle** — Transaction (all-or-nothing) and Batch processing with `urn:uuid:` reference resolution
- **Search** — Parameter-based search, chain search (`subject:Patient.name=...`), reverse chain (`_has:Observation:subject:code=...`), `_include`, `_revinclude`, `_sort`, full text (`_content`, `_text` — Japanese included)
- **Conditional operations** — Conditional create (`If-None-Exist`), update, patch, and delete
- **Resource filtering** — `_summary` (5 modes) and `_elements` support
- **Validation** — Every write against the R4 definitions (elements, JSON types, required elements, primitive formats, one type per choice, no empty values) and declared profiles (US Core built in). CI compares it with the HL7 FHIR validator on the R4 examples, on copies broken on purpose (each way counted on [the conformance page](https://sazare.dev/conformance/)) and on every pair of narrative elements, through all ten write paths: on that corpus it refuses nothing the validator accepts, and every broken copy the validator refuses ([`ci/validator_compare.py`](ci/validator_compare.py); with the pinned validator release, and monthly with the newest). Declared profiles likewise, on the US Core 8.0.0 examples and copies broken where US Core is stricter than R4 — an element it requires left out, one it limits to one given twice, a code outside its value sets, a required slice left empty, a narrowed choice given another type, a pattern unmet, a forbidden element given, a reference pointed at a type it doesn't allow (accepted by both) ([`ci/profile_compare.py`](ci/profile_compare.py))
- **Any implementation guide** — Load an IG's package (profiles, search parameters, code systems) at startup with one script; tested in CI with JP Core (all 76 package examples validate, all 8 search parameters work) — see [`examples/ig/`](examples/ig/README.md)
- **US Core conformance** — Tested with US Core v7 and v8: their Inferno FHIR API test suites, run in CI (`examples/us-core-seed.json` for v7, `examples/us-core-v8-seed.json` for v8). Every test passes but those listed with an outside cause in [`ci/inferno_summary.py`](ci/inferno_summary.py) (`KNOWN`), matched by their messages; CI fails when one passes again or says anything its cause doesn't: the TLS test (it needs an HTTPS deployment). (From 2026-12-01 to 2026-12-07 the medication and Patient profile tests failed too, and the tests that follow from them skipped, because the terminology server the kit's validator asks refused its requests ([#136](https://github.com/fu-foo/fhir-sazare/issues/136)); they pass again.) The same job validates again what the run validated (the same resources against the same profiles), the seed's other resources, `GET /metadata` and the seed Bundle as sent, with the HL7 validator CI pins and no terminology server ([`ci/inferno_offline.py`](ci/inferno_offline.py)): no error. Without a terminology server the validator doesn't check a CodeableConcept that holds a code of the ten systems it leaves to one (SNOMED CT, LOINC, RxNorm, NDC, CVX, ICD-9-CM, ICD-10, ICD-10-CM, CPT, NDF-RT: `LEFT_TO_A_SERVER`, checked against the validator's jar in CI), at all (not its other codes, not its binding), so neither does this: `Medication.code` and `MedicationRequest.medicationCodeableConcept` among them. Each run's results: [the conformance page](https://sazare.dev/conformance/#us-core)
- **Custom search parameters** — Drop FHIR `SearchParameter` resources into a `searchparameters/` directory; their FHIRPath `expression` is compiled by a bounded evaluator (unsupported expressions are rejected at load, never mis-evaluated)
- **Bulk data** — NDJSON `$import`, and `$export` both synchronous and async (FHIR Bulk Data Access IG: `Prefer: respond-async` kick-off, status poll, manifest, `_type`/`_since`/`_outputFormat`)
- **Static app hosting** — Serve single-page apps that use the API, same-origin, at `/apps/<name>/`
- **Web dashboard** — Built-in console at `/`: browse resources, a search builder that shows the generated FHIR URL, one-click sample data — no build step, served from the binary
- **Audit logging** — All operations recorded to dedicated SQLite database
- **PATCH** — JSON Patch (RFC 6902)
- **$everything** — Patient compartment operation
- **Subscription** — REST-hook and WebSocket (R4 `bind`/`ping` at `/ws`) notifications on resource changes
- **Webhooks** — Lifecycle event hooks (`BundleCreated`, `TaskCompleted`) to configured endpoints
- **Authentication** — API key, Basic auth, JWT (HS256/RS256/JWK URL), SMART on FHIR scopes
- **Compartment access control** — Patient-scoped token restricts access to own data (another patient's resources are not there for it: no answer tells their ids exist) — see [Authorization](#authorization)
- **TLS/HTTPS** — Optional TLS via config
- **Graceful shutdown** — `sazare-server stop`, SIGTERM (Docker, systemd, launchd) or Ctrl+C
  under `run`: in-flight writes finish first

---

## Where sazare fits

sazare is for **learning FHIR, prototypes and PoCs, local development, and
small deployments** — places where a single binary with an embedded database
beats running a Java application server and an RDBMS. For large production
workloads, other FHIR versions or full terminology services, use a mature
server such as [HAPI FHIR](https://hapifhir.io/).

| | sazare | HAPI FHIR (JPA server) |
|---|---|---|
| Runtime | Single native binary (~20 MB), or Docker | Java application on the JVM, or Docker |
| Database | Embedded SQLite, nothing to set up | External RDBMS (e.g. PostgreSQL); H2 for development |
| FHIR versions | R4 (4.0.1) | DSTU2 – R5 |
| Search | Every R4 parameter of type string, token, date, reference, number and quantity for every R4 resource type; chain, `_has`, `_include`/`_revinclude`, custom SearchParameters (FHIRPath subset) | Full search, including full FHIRPath and more modifiers |
| Validation | Every write against the R4 definitions (elements, types, required elements, primitive formats, choices, empty values, narratives, required bindings, the codes of HL7's code systems), compared with the HL7 validator in CI; declared profiles: cardinality, types, extensions, required bindings by system and code (R4's and US Core's value sets, plus an IG's complete code systems from `terminology/`) | Full HL7 validator |
| Terminology | No `$expand` / `$validate-code` / `$lookup` | Terminology services |
| Conformance check | Inferno US Core v7/v8 FHIR API suites, run in CI: all pass but the tests listed with an outside cause (later US Core versions not yet tested) | Widely used reference implementation |

### Limitations

Know these before you rely on sazare:

- **FHIR R4 (4.0.1) only.** No R4B / R5.
- **Search:** every R4 parameter of type string, token, date, reference, number and
  quantity for every R4 resource type, with `:exact`, `:contains`, `:missing`,
  `:not` (on tokens, as R4 defines it) and a reference's type (`subject:Patient`); chains
  up to 4 hops; one level of
  `_has`. Quantities match their number with a system and code, or a code or unit, as
  written (no unit conversion). Not supported: `uri`/`composite` parameters, `_filter`,
  `_list`, `_query`, `_contained`, `_include:iterate`, nested `_has`,
  `:above`/`:below`/`:in`/`:text`/`:identifier`/`:of-type` modifiers, `:not` on other types
  than token, a modifier on the last parameter of `_has` (`_has:Observation:patient:code:not`), conditional reads (`If-Modified-Since`, `If-None-Match` answer the resource,
  not 304). What isn't supported
  is a 400 — an unknown parameter, modifier or `_` parameter, or a name with no `=value`,
  is never silently ignored (that would answer a broader search than the one asked). A
  parameter with an empty value (`family=`) is no parameter, as search.html says ("Empty
  parameters are not an error - they are just ignored"); a conditional interaction left
  with none is refused. A
  POST `_search` takes its parameters as a form (`application/x-www-form-urlencoded`) or
  in the URL; another body is a 415.
- **Custom SearchParameters** use a FHIRPath subset (paths, `|`, `ofType`/`as`,
  `extension()`, `where(a = 'x' and ...)`, `resolve() is`, `[n]`); others are rejected at load.
- **Validation** checks every write against the R4 definitions — known elements, JSON
  types, lists, required elements, primitive formats (dates that exist, integer ranges, the
  R4 regexes), one type per choice, no empty values, a reference's `type` agreeing with its
  URL, a code in the value set R4 binds `required` (Address.use, Narrative.status, a
  Condition's clinicalStatus by system and code, a core extension's value…; for MIME types,
  UCUM units and currencies, which R4 doesn't enumerate, only that a code is given; a
  version given there must be one the HL7 validator has), a code of the code system a
  coding names (or a quantity's), whatever the element's binding, for every complete
  code system the HL7 validator knows without a terminology server — HL7 Terminology's
  (THO 7.5.0), R4's and the extension packages', 1,278, generated from the packages, each
  from the copy the validator reads where several define it (compared with the validator:
  an unknown code of each system the R4 examples name, and, for each system defined more
  than once, an unknown code and every code its copies disagree on; the other systems'
  codes are generated, not each asked); a
  system it doesn't hold, such as LOINC or SNOMED CT, isn't checked, and a
  CodeableConcept with a coding of SNOMED CT, LOINC, RxNorm, NDC, CVX, ICD-9-CM, ICD-10,
  ICD-10-CM, CPT or NDF-RT isn't checked at all, a required binding included, as the validator
  without a terminology server doesn't — and
  declared (or default) profiles, with what each inherits — cardinality, the
  types a choice is narrowed to, fixed values and patterns, required slices (by value or
  pattern), forbidden elements, extensions, required bindings to complete code systems.
  Not compared: a coding's display (the validator refuses one that isn't the system's,
  in English; sazare accepts it, on purpose — the validator's own option makes it a
  warning, a display changes between releases of HL7 Terminology, and a display in
  another language is no error), and a version outside a required binding (the
  validator only warns).
  Not checked for a profile: its FHIRPath invariants (us-core-6, …), and the types a
  reference may point to (`targetProfile`; the HL7 validator doesn't judge them either
  without resolving the reference). A profile declared but not built in or loaded — another
  version, an unknown URL — is not checked, as the HL7 validator doesn't, and the write
  is accepted, but not silently: `Prefer: return=OperationOutcome` answers a warning
  that says so, a Bundle entry carries it in `response.outcome`, `$import` lists it by
  line, and the server logs each such profile once.
  Of the FHIRPath invariants, ele-1 (no empty values), ext-1 (an extension has a value or
  extensions, not both), txt-1 and txt-2 (a narrative's `<div>` is parsed as XML: one
  XHTML `<div>`, well-formed, with content, only the elements and attributes txt-1 allows —
  the HL7 validator's list — and no `javascript:`, `vbscript:` or `data:` link but `data:`
  images), with the validator's structure (no block inside running text, only inline
  content in a paragraph, list items in lists, table parts in tables, no link in a link); the others are not. **A narrative is
  checked, not sanitized:** txt-1 is a list of HTML 4 formatting, not a security policy —
  it allows `style` attributes (`background:url(…)`) and images (an `image/svg+xml` one
  can carry script), as the validator does. A client escapes or sanitizes a narrative
  before showing it.
  Decimals are stored with the precision they were sent with (`5.40` stays `5.40`); an
  exponent is written with its sign (`1.0e2` comes back as `1.0e+2`). It is not the
  full HL7 validator: no terminology service, no `$expand` / `$validate-code` / `$lookup`.
- **Scale:** one process with SQLite; writes go through a single index lock, so it does
  not scale horizontally or for highly concurrent writes. Benchmarked in CI on 60k
  resources (every search well under 100 ms) and measured on 10M: pages and
  patient-scoped searches stay in milliseconds, but an exact total over millions of
  matches takes seconds (`_total=none` skips it). Measure your own data with
  `bench/run.sh <patients> <obs-per-patient>` before relying on it.
- **Subscriptions:** R4 rest-hook and websocket, best-effort delivery (a few retries,
  no persistent queue). A current limit, not a promise: `/ws` reads credentials only from
  the `Authorization` header for now, which a browser's WebSocket API can't set, so from
  a browser page only the dashboard's own origin with Basic credentials can open it, not
  a SMART app with a bearer token. Another way may be added.
- **Auth:** API keys, Basic, JWT (HS256/RS256/JWKS) with SMART v1 and v2 scopes, SMART
  Backend Services. A built-in authorization server for user login (SMART App Launch;
  Authorization, below): a standalone launch or a launch from sazare's own launch page
  (an EHR launch), by a public app or one that signs its token requests, with refresh
  tokens, an `id_token` and token introspection. Its users and apps are in the
  configuration file: for registration by users, password reset or MFA, use an
  external IdP. SMART v2 granular scopes (`?category=...`) narrow what is read and found
  (US Core's, for Condition and Observation); they don't write.

---

## Quick Start — run a FHIR server in 30 seconds

Download one file, run it, and you're looking at live FHIR data. No Docker, no
JVM, no database, no config.

**On macOS or Linux, Homebrew is the smoothest path** — it also sidesteps the
macOS Gatekeeper warning below, because brew-installed binaries aren't
quarantined:

```bash
brew install fu-foo/tap/sazare
sazare-server start --demo --open
```

**On Windows, [Scoop](https://scoop.sh) is the smoothest path** — it likewise
sidesteps the SmartScreen warning below, because Scoop downloads aren't tagged
with the Mark-of-the-Web:

```powershell
scoop bucket add fu-foo https://github.com/fu-foo/scoop-bucket
scoop install sazare
sazare-server start --demo --open
```

**Otherwise, download the binary for your OS** from the
[latest release](https://github.com/fu-foo/fhir-sazare/releases/latest)
(macOS Intel/Apple Silicon, Linux x86-64/ARM64 — glibc 2.28 or newer: RHEL 8, Ubuntu 20.04 and later — Windows x86-64), then unpack and
run it with sample data:

```bash
# macOS / Linux (Apple Silicon shown — pick the asset matching your OS/arch)
tar xzf sazare-server-macos-arm64.tar.gz
./sazare-server start --demo --open
```

Each release also has `SHA256SUMS` (check a download with `sha256sum -c SHA256SUMS
--ignore-missing`).

```powershell
# Windows: unzip, then
.\sazare-server.exe start --demo --open
```

**Docker** (`linux/amd64`, `linux/arm64`): `docker compose up` with the bundled
[`docker-compose.yml`](docker-compose.yml), or

```bash
docker run -p 8080:8080 -v sazare-data:/data --log-opt max-size=50m --log-opt max-file=2 \
  ghcr.io/fu-foo/fhir-sazare:1.0
```

(The `--log-opt`s cap the log Docker keeps; `docker-compose.yml` sets the same.) Add
`-e TZ=Asia/Tokyo` (your zone) so that `meta.lastUpdated` is written in local time: a
container's zone is UTC otherwise (see Dates and time zones, below).

Tags: `latest` is the newest release, `1.0` the newest 1.0.x, `1.0.0` exactly that
release, `1` the newest 1.x, and `edge` the newest `main` (unreleased).

`start` runs the server in the background and returns once it is up;
`--demo` pre-loads a few sample patients with vitals, a condition, an encounter,
and a prescription; `--open` launches the built-in dashboard in your browser.
That's the whole setup. `sazare-server stop` stops it (cleanly — in-flight writes
finish), `sazare-server status` shows where it runs. See
[Running the server](#running-the-server).

It listens on port 8080. Is 8080 taken (another server, an editor's port forwarding)?
`start` says so; pick another with `--port`: `sazare-server start --demo --open --port 8090`.

> **macOS first run** (direct download only): the binary is unsigned, so
> Gatekeeper blocks it with an "unidentified developer" dialog. Clear the
> quarantine flag and run:
> ```bash
> xattr -d com.apple.quarantine ./sazare-server && ./sazare-server start --demo --open
> ```
> Or allow it via **System Settings → Privacy & Security → "Open Anyway"** (on
> macOS 15 Sequoia the old right-click → Open shortcut no longer works).
> Installing with `brew` avoids this entirely.

> **Windows first run** (direct download only): because the `.exe` is unsigned,
> Microsoft Defender SmartScreen shows a blue **"Windows protected your PC"**
> box, and the only obvious button is *Don't run*. This is the Windows
> equivalent of the macOS dialog above — it means "downloaded from the internet
> and not yet recognized", not "this is malware". Two ways through:
>
> - **Click through:** in the dialog, click **More info**, then the **Run
>   anyway** button that appears.
> - **Clear it once (PowerShell):** unblock the file so it never prompts again —
>   the counterpart to macOS's `xattr` command:
>   ```powershell
>   Unblock-File .\sazare-server.exe
>   .\sazare-server.exe start --demo --open
>   ```
>   (GUI equivalent: right-click the `.exe` → **Properties** → tick **Unblock**
>   at the bottom → **OK**.)
>
> Installing with `scoop` avoids this entirely. SmartScreen also stops warning
> on its own once a build earns download reputation; signing the Windows and
> macOS binaries is planned (Roadmap).

> **Linux**: no such gate — download, `chmod +x sazare-server` if needed, and run.

The server listens on `http://localhost:8080` (no authentication by default). The
dashboard has a one-click "Load sample data" button and a search builder.

### Try it from the command line

```bash
# CapabilityStatement
curl http://localhost:8080/metadata

# Create your first resource
curl -X POST http://localhost:8080/Patient \
  -H "Content-Type: application/fhir+json" \
  -d '{
    "resourceType": "Patient",
    "name": [{"family": "Doe", "given": ["Jane"]}],
    "gender": "female",
    "birthDate": "1990-01-01"
  }'

# Search for it
curl "http://localhost:8080/Patient?name=Doe"
```

### Sample data — make search *visible*

An empty server is hard to learn from: every query returns nothing. The richer
**demo cohort** is five legible patients (a diabetic, a hypertensive smoker, a
prenatal visit, a well-child vaccine schedule, an oncology work-up) with real
LOINC/SNOMED/RxNorm codes — enough that `_has`, `_include` and `$everything`
visibly *do something*. Load it either way:

```bash
# into a running server, over HTTP
bash examples/demo/load_demo.sh

# or at startup, only if the store is empty (great for Docker)
SAZARE_SEED_ON_EMPTY=examples/demo/cohort.json sazare-server start
```

Then try the queries that an empty server can't show you:

```bash
# every patient who has an HbA1c result (reverse chain)
curl "http://localhost:8080/Patient?_has:Observation:patient:code=4548-4"

# one patient's entire chart in a single call
curl "http://localhost:8080/Patient/demo-ann-davis/\$everything"
```

For a realistic *population* (pagination, `$export`, dashboards), generate one
with Synthea — see [`examples/demo/`](examples/demo/) for both the hero cohort
and the Synthea bulk-load path. (The built-in `--demo` flag and the dashboard's
"Load sample data" button use a tiny embedded two-patient set for a zero-file
taste.)

### Build from source (optional)

Prefer to build it yourself? You'll need **Rust 1.89+** (2024 edition):

```bash
git clone https://github.com/fu-foo/fhir-sazare.git
cd fhir-sazare
cargo build --locked --release
./target/release/sazare-server start --demo --open
```

---

## Running the server

```bash
sazare-server start [--config config.yaml] [--port N] [--demo] [--open]   # in the background; returns once it is up
sazare-server status                                          # running? URL, pid, log
sazare-server stop                                            # clean shutdown (in-flight writes finish)
sazare-server restart [same options as start]                 # stop and start, e.g. after a configuration change
sazare-server run [--config config.yaml]                      # in the foreground
sazare-server logs [-f]                                       # the background server's log
sazare-server backup <dir> [--config config.yaml]             # consistent copy of the databases
sazare-server check [--config config.yaml]                    # stored resources a write would refuse (read-only)
```

- **One server per data directory.** A second `start` reports the running one; a second
  `run` refuses to start. (`sazare.lock` in the data directory; the OS releases it however
  the process ends.)
- A background server logs to `<data_dir>/logs/sazare.log` (one previous file is kept
  after 50 MB). `stop` asks it to shut down through a loopback control port with a
  per-start token (`<data_dir>/sazare.run.json`, readable only by you); nothing extra is
  exposed on the server's own port.
- **Service managers** (Docker, systemd, launchd, `brew services`) use `run`, which stays
  in the foreground and stops on SIGTERM. The Docker image already does.
- `status` / `stop` / `logs` / `backup` find the server through the same configuration
  as `start` (see [Configuration](#configuration)); with an explicit `--config`, pass it to
  them too.
- `sazare-server logs` prints the end of the log; `logs -f` follows it.

### Starting at boot or login

Let the system's service manager run `sazare-server run`:

- **Homebrew** (macOS, Linux): `brew services start sazare` — starts at login and keeps it
  running.
- **systemd** (Linux), `~/.config/systemd/user/sazare.service`, then
  `systemctl --user enable --now sazare`:
  ```ini
  [Unit]
  Description=sazare FHIR server

  [Service]
  ExecStart=/usr/local/bin/sazare-server run
  Restart=on-failure

  [Install]
  WantedBy=default.target
  ```
- **launchd** (macOS without Homebrew), `~/Library/LaunchAgents/dev.sazare.plist`, then
  `launchctl load ~/Library/LaunchAgents/dev.sazare.plist`:
  ```xml
  <?xml version="1.0" encoding="UTF-8"?>
  <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
  <plist version="1.0"><dict>
    <key>Label</key><string>dev.sazare</string>
    <key>ProgramArguments</key><array><string>/usr/local/bin/sazare-server</string><string>run</string></array>
    <key>EnvironmentVariables</key><dict>
      <key>SAZARE_LOG_FILE</key><string>~/Library/Logs/sazare.log</string>
    </dict>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
  </dict></plist>
  ```
- **Windows**: a Task Scheduler task "At log on" running `sazare-server.exe start`, or
  from PowerShell:
  ```powershell
  $a = New-ScheduledTaskAction -Execute (Get-Command sazare-server.exe).Source -Argument start
  Register-ScheduledTask sazare -Action $a -Trigger (New-ScheduledTaskTrigger -AtLogOn)
  ```

With the user configuration file in place, none of these need a `--config`.

**Logs** stay bounded each way: `start` writes `logs/sazare.log` in the data directory
and turns it over at 50 MB (`sazare.log.1` keeps the one before); `run` writes to stdout,
for journald or Docker to keep (see the Docker options above). Set `SAZARE_LOG_FILE` to
have `run` write a file itself, turned over the same way — what the launchd example
does, and Homebrew's service (`$(brew --prefix)/var/log/sazare.log`).

## Configuration

sazare runs without any configuration (port 8080 on 127.0.0.1, auth off, data in the
user data directory). To configure it, start from the example:

```bash
cp config.example.yaml config.yaml
```

**Which file**: `--config <file>`, else `$SAZARE_CONFIG`, else `./config.yaml`, else the
user configuration file — `~/.config/sazare/config.yaml` (Linux),
`~/Library/Application Support/sazare/config.yaml` (macOS),
`%APPDATA%\sazare\config.yaml` (Windows). `start`, `stop`, `status`, `logs` and `backup`
all find the server through it, so with the user file they need no options at all.

**Paths** in the file (data, IG and apps directories, TLS and JWT key files) are relative
to the file, never to the directory sazare was started from. Environment variables
(`SAZARE_DATA_DIR`, `SAZARE_IG_DIR`, `SAZARE_APPS_DIR`, `SAZARE_HOST`, `SAZARE_PORT`)
override the file.

**Unknown keys are an error** — a typo such as `enable: true` under `auth:` stops the
server with the line, the key and the valid ones, instead of silently leaving auth off.

```yaml
server:
  host: "127.0.0.1"       # default: this machine only; "0.0.0.0" for the network (enable auth!)
  port: 8080
  max_request_mb: 64      # Max request body (Bundles, $import NDJSON); 413 above it

auth:
  enabled: true
  api_keys:               # sazare-server auth new-api-key my-client
    - name: "my-client"
      key_sha256: "1c7f60ea…"
  basic_auth:             # sazare-server auth hash-password admin
    - username: "admin"
      password_hash: "$argon2id$v=19$…"

storage:
  data_dir: "data"        # default: the user data directory (below)

ig:
  dir: "."                # holds profiles/, searchparameters/, terminology/ (default: this file's directory)

index:
  rebuild: background     # when the index must be rebuilt: background (default), blocking, manual

log:
  level: "info"           # trace, debug, info, warn, error

webhook:
  enabled: false
  endpoints:
    - url: "https://example.com/webhook"
      events: ["BundleCreated", "TaskCompleted"]

validation:
  default_profiles:       # for resources that declare no meta.profile
    Patient: "http://example.org/fhir/StructureDefinition/MyPatient"
  default_profile_mode: enforce   # or warn: accept, report violations
```

**Credentials** are stored hashed: `sazare-server auth new-api-key <name>` generates a
random key, shows it once and prints the `key_sha256` line; `sazare-server auth
hash-password <user>` asks for a password and prints an Argon2id `password_hash` (piped,
it reads the first line of stdin); `sazare-server auth hash-key <name>` does the same for
a key you already have, printing its `key_sha256`. With Docker: `docker run --rm -i --entrypoint
sazare-server ghcr.io/fu-foo/fhir-sazare:1.0 auth hash-password <user>` (the image of
your version; CI runs these commands in the image). A plain `key:` or
`password:` is refused at startup, with how to write it hashed.

**Data directory** when none is configured: `~/.local/share/sazare` (Linux, or
`$XDG_DATA_HOME/sazare`), `~/Library/Application Support/sazare/data` (macOS),
`%LOCALAPPDATA%\sazare\data` (Windows). The startup log states the configuration file,
data directory and IG directory in use.

`validation.default_profiles` validates resources that don't declare a
`meta.profile` against a profile per resource type — real-world data often
declares none, so declared-profile validation alone never runs on it. The
check runs on a copy; the stored resource is not modified. `enforce` rejects
violations exactly as if the profile were declared; `warn` accepts the
resource and reports the violations (`$validate`, the server log, and the write's
answer with `Prefer: return=OperationOutcome`), which
helps while migrating existing data. A resource that declares its own
profile is validated against that one only.

---

## Authorization

With `auth.enabled`, every request needs credentials (401 without), except `/health`,
`/metadata`, `/.well-known/smart-configuration`, `/token`, `/revoke`, `/jwks`, `/launch`, `/authorize` and its forms
(the authorization server's pages, below; 404 when it is off), `/$apps`, the favicon and
static apps. A JWT is verified against `auth.jwt` (its signature, `exp` and `nbf` with 60
seconds' leeway for clock skew, `iss`,
which must be there and be `issuer` when that is set, and `aud`, which must be there and
name `auth.jwt.audience`: set it, or sazare doesn't start). One key verifies tokens: `secret`
(HS256), `public_key_file` (an RSA, EC or Ed25519 public key or certificate, read at start)
or `jwk_url` (the identity provider's JWKS, the key its `kid` names; without a `kid`, only a
set of one key; a `kid` the keys held don't have makes sazare fetch them again, at most
once every 30 seconds, so publish a new key before signing with it). Setting two is refused. The algorithms a key verifies follow from its type
(and a JWK's `alg`), never from the token: an RSA key RS*/PS*, an EC key ES256/ES384, an
Ed25519 key EdDSA, a secret HS256; a JWK for another `use` than `sig`, or whose `key_ops`
leave out `verify`, verifies nothing. A token whose header names critical extensions
(`crit`) is refused (RFC 7515: sazare understands none), and a key the header carries (`jwk`)
is never used. When `jwk_url` can't be reached, the keys fetched are
used while younger than a day; a token they can't judge (a `kid` they don't have, or none
fetched) is answered 503, not 401, and isn't counted as a failed login (ten failed logins
from one address in a minute lock it out: 429). A string that isn't a JWT is judged without
the identity provider: 401, counted. `/token` (SMART
Backend Services, `auth.smart`) signs what it issues with `secret`, so it needs `secret`
set, and its URL (`auth.smart.token_endpoint`, or `auth.jwt.issuer` + `/token`), the `aud`
a client's assertion names: an absolute http(s) URL, or sazare doesn't start. A token it
issues lives `auth.smart.token_ttl_secs` seconds: 300 when unset, which is also the most
SMART advises (more is noted at start), and 3600 at most (more: sazare doesn't start); a
token issued can't be taken back before it expires. An assertion
is verified with the one key of the client's that its header's `kid` names (no `kid`, a
`kid` no key or more than one key has: refused), and a `jku` in the header must be the
`jwks_url` registered for the client. Keys fetched from a `jwks_url` are kept as long as
the response's `Cache-Control` allows (`max-age`; `no-store` or `no-cache`: fetched for
each assertion), five minutes at most and when it says nothing. An assertion
is taken once, and only if it expires within five minutes. Those taken are remembered in
memory, not across a restart, so after a start `/token` refuses every assertion that
expires within five minutes of the start: it could have been taken before
(`invalid_client`, with `Retry-After`; not counted as a failed login). A client whose
assertions live the full five minutes never meets this; one with shorter ones is refused
until five minutes after the start, less their life, and tries again.

`/.well-known/smart-configuration` (read without credentials) says what `/token` does
and nothing more: `client_credentials` with a signed assertion, the algorithms it
verifies, the scopes the clients may be granted (so anyone can read that list; left out
with no client), and `permission-v1`/`permission-v2`, the two scope syntaxes it reads
(granular scopes, `?category=…`, for a read and a search: above). Without the
authorization server (below) it leaves out
`code_challenge_methods_supported`, which SMART App Launch 2.2 lists as required: that is
PKCE for an authorization flow, and listing `S256` would claim one; with it, the document
has the authorization endpoint, `authorization_code`, `S256` and the capabilities of what
is built.
Without `auth.smart` it is 404. The CapabilityStatement names no OAuth endpoint (the
`oauth-uris` extension is not written yet); with `auth.smart` its security description names this configuration. With an external identity provider, SMART clients still look for the
configuration at this server's base: publish the provider's there yourself, e.g. a
reverse proxy serving its file at `<base>/.well-known/smart-configuration` (sazare
answers that path 404, so nothing clashes); what it says is yours to vouch for. CI checks
discovery against the exchange and the algorithms against what each key type verifies.

CI signs tokens with each kind of key and checks they are read alike, and that tokens
a key didn't sign as written are 401: `alg: none`, an HMAC made with a public key, another
key type's algorithm, another key of the type or curve, a `kid` naming another key, a key
in the header, claims changed after signing, `crit`, two or five parts, `exp` or `nbf`
past the leeway, `iss` or `aud` wrong or missing
([`token_kinds_test.rs`](sazare-server/tests/token_kinds_test.rs)).

| Credentials | May |
|---|---|
| An API key, a Basic user | Anything: they are operators |
| A JWT with `user/` or `system/` scopes | What its scopes grant, on any resource |
| A JWT with `patient/` scopes | What its scopes grant, within its `patient` (below) |

Scopes are SMART v1 (`read`, `write`, `*`) or v2 (`c`, `r`, `u`, `d`, `s` in that order:
`rs`, `cruds`…), on a type or `*`. A PUT that creates (nothing stored under the id, or a
conditional update matching nothing) is a create: it needs `c` as well as `u`, both from
`user/` or `system/` scopes. A PATCH reads what it changes (its operations depend on the
stored content, and it answers with the whole resource): it needs `r` as well as `u`. A
conditional interaction (create with `If-None-Exist` or `ifNoneExist`, update, patch, delete, a
conditional reference) matches by searching, so it needs `s` too: without it, nothing
would be found and a duplicate made. A scope with a query (`patient/Observation.rs?category=…`,
SMART v2 granular) narrows what is read and found of its type to what its query matches,
wherever that is: a read of a resource or of one version of it, a search of the type
(alone, or as a batch's entry), the resources a search brings by `_include` and
`_revinclude`, those `$everything` gathers, and the match of a conditional interaction.
It is a union: a token's scopes are joined as a union, each
scope reaching (the token's patient's resources, if it is a `patient/` scope) that match
(its query, if it has one), so `patient/Observation.rs?category=laboratory` beside
`user/Observation.rs?category=vital-signs` reads the patient's laboratory results and
anyone's vital signs. The search's total, pages and `_summary=count` are of what the token
reaches, and a read of a resource outside it is the 404 of an id that doesn't exist. The
query may hold token parameters of the type, each with one plain value (`code`,
`system|code`, `system|`, `|code`), joined by `&`: US Core's `category` scopes for
Condition and Observation are of this kind. A query with anything else (a modifier,
several values, a date or a reference, a chain, a result parameter) and a wildcard type
with a query grant nothing, and the 403 names the scope and why. A scope with a query
doesn't write (a create, update, patch or delete takes one without). A version is
judged by itself: one that matched is read though the current one doesn't, and an
instance's history shows the versions that matched and leaves the others out. A chained or `_has` parameter searches the type it goes through
(`Observation?subject:Patient.name=…` searches Patient,
`Practitioner?_has:Observation:performer:code=…` searches Observation): it needs that
type's `s` too (403 without, naming the type), and goes only through what the token
reaches of it, so with a patient's token only that patient's resources count; through a
type the token's scopes narrow with a query it is refused. The same holds for the criteria
of a conditional interaction. Some operations need more than a
type's scope: `/metrics`, `$reindex` and `$demo` an operator or a `system/*` scope that
writes; Bulk Data `$export` an operator or a `system/*` scope that reads; `$import` one
that creates and updates; the dashboard (`/`, `$browse`, `$status`) a Basic user.
A Subscription is a standing search whose matches are sent out (to a rest-hook's endpoint
as whole resources, to `/ws` as a ping), evaluated as the server for every patient's data:
writing one, or binding to one on `/ws`, takes the Subscription's own scope and, of the
type its criteria watch, `s` and `r` reaching every resource (a `user/` or `system/` scope
without a query), and `s` so of each type a chained or `_has` parameter in them goes
through (403 otherwise, naming the type). A Subscription stays as written when the token
that wrote it is gone or its scopes are narrowed: deleting it is the operator's.

A grant from `patient/` scopes reaches the token's patient only:

- Without a `patient` claim it reaches nothing (403).
- **Types in the patient compartment** (Patient, Observation, Condition…): the patient's
  own resources. Another patient's resource is not there for the token: reading,
  updating or patching it answers 404, as an id nobody has does; deleting it deletes
  nothing and answers 204, as a delete of nothing does (R4); searches, `_include`,
  `_revinclude`, chains, `_has`, totals, `$everything`, conditional interactions and
  Bundle entries leave it out. Sending a body for another patient — a create, or an
  update moving a resource to them — is 403.
- **A write names no patient but the token's.** Every reference to a Patient in the
  resource, in any element (not only the ones the compartment is read from:
  Observation.performer, Communication.recipient, an extension, a Patient's own links)
  and however written (`Patient/<id>`, an absolute URL ending so, with or without
  `/_history/<version>`), must be the token's patient. A reference is taken in R4's
  forms only (`Type/id` so written, `#id`, `urn:uuid:…`, `urn:oid:…`): one with
  anything else in it (`Patient/<id>/x`, a space, an id alone, a link that is no FHIR
  resource) is a 403, since a search might read it as another patient's. Creating a resource that names
  another, changing one into such, and changing or deleting a stored one that does (it
  is another patient's too: the token's to read, not to write) are 403, alone and as a
  Bundle entry. A reference that is a Patient and can't be told which is refused too: a
  contained Patient, one by identifier alone (give a reference by identifier its `type`
  when it is not a Patient), a conditional reference left unresolved.
- **Other types** (Practitioner, Organization, Location, Medication…): read and searched
  when the scope covers them, so a patient app can follow its references; never
  created, changed or deleted (403). Which types are the compartment's is R4's
  `CompartmentDefinition` for Patient, all 66 of them (and Task): none is an "other type"
  by being left out of a list. For some types sazare reads fewer elements than R4 does
  (an Observation is its `subject`'s, not also its `performer`'s): a patient's token
  reaches the resources about that patient.
- No Bulk Data, no Subscription changes, no `/ws`.
- What the token isn't told, the operator is: each refusal of another patient's resource
  (the 404s and the delete of nothing above, in a Bundle too) is an error in the audit
  log, with who, from where and on what.
- **A PUT updates, never creates**: on an id with nothing stored it answers 404, as on
  another patient's id — a conditional update matching nothing too; create with POST. (Clients choose PUT ids — a hospital's patient
  numbers among them — so a create there would tell which ids are someone's.) `user/` and
  `system/` scopes keep update-as-create, for a token with `c` as well as `u`: a PUT
  that would create is a create, and with `u` alone it is a 403 that says so.
- **`Patient.link` joins no two records for authorization.** sazare stores a link
  between two Patients as it stores any element. A token for one patient reaches
  nothing of the other, whatever the link's type (`replaced-by`, `seealso`, ...): what
  a patient's token reaches is the patient compartment of the one Patient it names.

CI checks this against a policy written from the SMART scopes, not from the code:
every token kind × interaction × target, searches, Bundles, conditional interactions,
operations, the dashboard, paths written otherwise and the audit entries
([`authz_matrix_test.rs`](sazare-server/tests/authz_matrix_test.rs)).

**The authorization server (SMART App Launch).** With
`auth.smart.authorization.enabled: true`, sazare has its own login and consent pages: an
app sends the user to `<issuer>/authorize`, the user logs in and says what the app may
do, and the app exchanges the code it gets back for an access token at `/token`. Off by
default, and without that line no route of it exists (404). **What it does: a
standalone launch and a launch from the EHR's side, by a public app or one that signs
its token requests, with refresh tokens, an `id_token` and token introspection**; no
app with a client secret.

What is claimed of it, and what checks each claim in CI:

- **Every requirement SMART App Launch 2.2 and US Core 8 make of a server that
  authorizes is accounted for**, row by row, in `ci/smart_requirements.tsv` (the lists
  Inferno's kits are built from): met by a test of sazare's that names the row, met by
  a test of Inferno's, the operator's (said at the end of this README), or not
  applicable with the capability it would go with. None is left open; a row once met
  can't go back unseen (the CI `generated` and `test` jobs).
- **Inferno's SMART App Launch kit** (STU 2.2 suite) passes, every test of these
  groups, against sazare over TLS: Standalone Launch, EHR Launch, Backend Services,
  Token Introspection (the CI job `us-core tokens`).
- **Inferno's US Core kit** (the v8 suite, with its SMART App Launch 2.0 option): the
  Standalone Launch and the EHR Launch pass; the US Core FHIR API group passes with a
  launch's token; Granular Scopes 1 and 2 pass, each with a launch of its own. **One
  test of an optional group doesn't pass, in each of the two granular launches**:
  the one that reads the resource the `fhirUser` claim names, with a token whose
  scopes are for Condition and Observation alone. In sazare `fhirUser` says who the
  user is and reading that resource takes a scope for its type (below); the same test
  passes in the launches whose token has one. Under the suite's SMART App Launch 2.2
  option, its Standalone Launch and its EHR Launch pass too (what the option changes
  is the launch; its scopes and its FHIR API groups are the 2.0 option's).
- **The pages** (login, consent, launch, grants) are walked through in Firefox and
  Chrome in CI: what only a browser enforces of them (the CI job
  `authorization-browser`).

Not claimed: ONC certification or Inferno's (g)(10) kit; the US Core v7 suite with
tokens (CI runs v8); the EHR launches of the two granular groups, and their launches
under the 2.2 option; Inferno as an app that signs its requests (sazare's own
tests hold that); Safari. And nothing of an identity provider: no registration by
users, no password reset, no MFA, no federation.

```yaml
auth:
  enabled: true
  jwt:
    issuer: "https://fhir.example"      # the URL this server is reached at: <issuer>/authorize
    audience: "https://fhir.example"    # its FHIR base URL: a request's `aud`
    secret: "…"                         # signs the access tokens (HS256)
  smart:
    authorization:
      enabled: true
      apps:
        - client_id: growth-chart
          name: "Growth Chart"          # shown at consent
          redirect_uris: ["https://apps.example/growth/callback"]
          launch_uri: "https://apps.example/growth/launch"   # to open it from <issuer>/launch
          allowed_scopes: ["launch", "launch/patient", "patient/*.rs", "offline_access"]
      users:
        - username: drsmith
          password_hash: "$argon2id$…"  # sazare-server auth hash-password drsmith
          fhir_user: "Practitioner/smith"
        - username: amy
          password_hash: "$argon2id$…"
          fhir_user: "Patient/amy"
      refresh_token_days: 30            # how long an offline_access grant lives (the default)
```

- **Apps** are public unless said otherwise: they authenticate by PKCE (`S256`,
  required of every request; there is no setting to turn it off) and by their
  `redirect_uri`, compared with a registered one as a whole string. An app that can
  keep a private key is registered with `auth: asymmetric` and its public keys
  (`jwks_url`, or `jwks` inline; one of the two), and then gets nothing at `/token`
  without an assertion signed with one of them (`client_assertion_type` and
  `client_assertion`, checked as a backend client's is: SMART's
  client-confidential-asymmetric), for a code and for a refresh alike; PKCE is required
  of it too. Its `client_id` alone, which anyone can read, exchanges and refreshes
  nothing. A grant belongs to the way its app authenticated when it was given: an app
  changed from `asymmetric` to public (or back) loses its grants at the next start.
  There is no client secret (`symmetric`). A `redirect_uri` is `https`, or `http` on a loopback
  address. An app's `allowed_scopes` cover narrower scopes: listed `patient/*.rs`, it
  may be granted `patient/Observation.rs`, or that with a query; never a scope of another
  context, another type, or with a permission the listed one lacks. A scope the API
  would give nothing for (a type that is no R4 type, a query it doesn't evaluate, a
  write with a query) is not offered when asked for, and listed for an app it stops
  the start.
- **Users** are in the configuration file only, as Basic users are, and are not Basic
  users: the password opens the login page, never the API or the dashboard. Copy the
  hash `auth hash-password` prints (the lines it prints around it are a Basic user's).
  `fhir_user` decides what a user can ever grant. A **patient user** (`Patient/<id>`)
  grants `patient/` scopes that read and search, for their own record alone. A
  **practitioner user** (`Practitioner/<id>`) grants `patient/` scopes for a patient
  they pick at consent (the first 200 Patients by id are offered) and `user/` scopes,
  which in sazare reach every patient. Nobody grants a `system/` scope.
- **Consent** is shown at every authorization, each scope a checkbox, so a part can be
  given; the token carries what was ticked, and `patient` for the patient picked.
- **A code** lives 60 seconds and is used once; shown a second time it gets nothing.
  **An access token** lives `auth.smart.token_ttl_secs` (300 by default) and can't be
  taken back before it expires.
- **A launch from the EHR's side** (SMART's EHR launch) starts at
  `<issuer>/launch`, the one screen of an EHR sazare has: a practitioner user signs
  in, picks a patient, an app that has a `launch_uri`, and one of that patient's
  encounters or none, and the browser is sent to the app's `launch_uri` with `iss`
  (the FHIR base URL) and `launch`. The app's authorization request names the launch;
  it is then for that patient, whom consent shows picked and offers no other, and the
  token response has `patient`, and `encounter` when one was picked, for a grant with
  the scope `launch` (or `launch/encounter` for the encounter). A launch is good for
  five minutes and for one request, of the app it was made for; only the user who made
  it goes on with it (anyone else signed in there: `access_denied`). **The page is for
  practitioner users.** A patient user is refused there (403) and starts from the app
  (a standalone launch), where the record is their own. Without a launch, `launch`
  and `launch/encounter` are not offered. The page lists the first 200 Patients by
  id and the first 200 of a patient's Encounters. sazare sends no `fhirContext`,
  `intent`, `tenant`, `need_patient_banner` or `smart_style_url`.
- **An `id_token`** (OpenID Connect) comes with the access token when `openid` was
  granted: a JWT signed RS256 that says who signed in (`sub`, the user's name here),
  for which app (`aud`, the `client_id`), by this server (`iss`, `auth.jwt.issuer`),
  with the request's `nonce` when it had one, and with `fhirUser`, the URL of the
  user's Patient or Practitioner on this server, when `fhirUser` was granted too. It
  lives as long as the access token; a refresh gives no new one. An app verifies it
  with the keys at `<issuer>/jwks`, which `<issuer>/.well-known/openid-configuration`
  and the SMART document (`issuer`, `jwks_uri`) name. `fhirUser` says who the user
  is; it doesn't let the app read that resource, which takes a scope for its type
  (`patient/Practitioner.rs`, or `user/Practitioner.rs`).
  - The key is an RSA key of this server's own, **`authz-key.pem` in the data
    directory**, made at the first start with the authorization server on (2048
    bits, for its owner alone). It signs `id_token`s and nothing else: an access
    token is signed with `auth.jwt.secret`, so neither stands in for the other. To
    use a key of your own, put it there before the first start (PKCS#8 PEM, RSA,
    2048 bits at least); a file that is there is never written over.
  - `sazare-server backup` copies the key. **With it a backup is a secret**, as the
    data directory is: whoever has the key can sign an `id_token` an app will take
    for this server's. Without it a restored server makes a new key, and apps that
    kept the old one refuse its `id_token`s until they fetch `/jwks` again.
- **A refresh token** comes with the access token when the app asked for
  `offline_access` or `online_access`, the scope is in its `allowed_scopes`, and the
  user left it ticked at consent. The app gets the next access token with it at `/token`
  (`grant_type=refresh_token`, its `client_id`, and a `scope` if it wants fewer scopes
  than were granted; never more). **Each one is used once**: the answer carries the
  refresh token that replaces it, and an old one shown again ends the grant, for
  whoever holds the newer one too (a copy and the app can't both go on). An app that
  sends the same refresh twice at once ends its own grant this way; the user consents
  again. A code shown a second time ends the grant it made as well.
  - `offline_access`: the grant ends `refresh_token_days` after the consent (30 by
    default, 1 to 365). A refresh doesn't move that end: the user is asked again when
    it comes.
  - `online_access`: the grant ends at the last moment of the login session the
    consent was given in (eight hours after the login), at a sign-out, and at a
    restart of the server (sessions are in memory). The thirty unused minutes after
    which these pages ask to sign in again don't end it: its user is in the app, not
    on these pages.
  - At a start, a grant whose user or app is no longer in the configuration, or whose
    user has another `fhir_user`, is revoked (the log says which).
  - **Its app ends it** by giving a refresh token of it up: `POST <issuer>/revoke`
    with `token` (RFC 7009; the well-known document's `revocation_endpoint`), the app
    authenticating as at `/token`. The answer is 200 whether the token was the app's
    or nobody's. An access token there is a 400 (`unsupported_token_type`): it can't
    be revoked, and a 200 would say it was.
  - **Its user ends it** at `<issuer>/authorize/grants`: a page, after login, of the
    access they have given that is still live (the app by name, what it may do, the
    patient, until when), each with a button, and a button to sign out. Signing out
    ends the session and the `online_access` grants given in it; one given in another
    browser's session is that session's.
  - **What ends a grant doesn't end its access token**: one already issued is taken
    by the API until it expires (`token_ttl_secs`, five minutes by default). Shorten
    that if it is too long for you. Token introspection (below) says such a token is
    inactive at once, to a caller that asks.
- **Token introspection** (RFC 7662): `POST <issuer>/introspect` with `token` in a
  form; the well-known document names it (`introspection_endpoint`). For an access
  token of this server's that is in its time and whose grant hasn't been ended:
  `active: true`, `scope`, `client_id`, `exp`, `iat`, `iss`, `sub`, the launch context
  the token response had (`patient`, `encounter`), and `fhirUser` for a token granted
  `openid` and `fhirUser`. For anything else (expired, changed, another server's,
  revoked, a refresh token, an `id_token`, text that is no token): `{"active":
  false}` and nothing more. **It is not open.** The caller is an operator (an API
  key or a Basic user), or a token of this server's with the scope `introspect`: a
  backend service whose `allowed_scopes` list it, or an app that lists it and was
  granted it at consent. `introspect` is sazare's own name for that scope (SMART
  asks for "an appropriately-scoped" token and names none); it lets a token ask, and
  reads no data. Such a caller is told of the tokens of any client. On a server with
  `auth.enabled: false` nobody is told apart, and so nobody is let in (401).
  - The grants are in `authz.sqlite` in the data directory, each refresh token as its
    SHA-256 only. The file is made at the first start with the authorization server
    on, and `sazare-server backup` copies it. Without it a restored server refuses
    every refresh token (users consent again), and nothing else is lost.
- **Login** is held back by address as Basic logins are, and by user name: after a
  failure the next attempt for that name is answered at once with a time to wait (1, 2,
  4 … 60 seconds). A password check is Argon2, CPU and memory by design: no more than
  four run at once, the login page's and Basic logins' together, and the rest wait their
  turn. A form sent to these pages is read up to 64 KiB. Sessions and codes are in
  memory: a restart ends them, and a user logs in again.
- **The pages** hold no script, can't be framed, and post only to this server. They set
  one cookie, the session's (`HttpOnly`, `SameSite=Lax`, `Secure` and the `__Host-`
  prefix when the issuer is `https`), and every form carries a token of its session.
  Sessions are in memory, ten thousand at most with nobody signed in and as many with
  somebody: requests in great number can't sign a user out, and can make someone who
  has not signed in yet start again from the app (put a rate limit before the pages
  where that matters).
- **Not with `apps.dir`, nor with `SAZARE_UI_DIR`**: a page served from `/apps/` or
  `/ui/` would share an origin with the login and consent pages, and its script could
  read their forms and post them. sazare doesn't start with either beside the
  authorization server. Serve those pages elsewhere.
- **Over plain HTTP** it works when configured so (a trial on one machine, a proxy that
  ends TLS in front), and says so at start when the issuer isn't a loopback address:
  passwords, codes and tokens then cross the network as they are. SMART requires TLS.

**Cross-origin requests (CORS)** are allowed from any origin, as FHIR clients in a
browser (SMART apps) are served from elsewhere. CORS stops a page from reading an answer,
not a request from being sent, and doesn't apply to a WebSocket at all (the page reads
what comes back), so what a browser sends on its own matters: the one cookie sazare sets
is the authorization server's session (above), which acts only with the token its forms
carry, and a bearer token or an API key is sent only by a client that puts it in the
header itself.
Basic credentials are the exception (a browser resends them once given), so a request
with Basic credentials, whatever its method, a WebSocket (`/ws`) included, is refused
(403) unless the browser marks it as from the dashboard's own origin (`Sec-Fetch-Site:
same-origin`) or typed by the user (`none`), or it comes from no browser at all. Another
site, another port of the same host or another subdomain is refused, but for a link
followed to one of the dashboard's pages (`/`, `$browse`, `/ui/…`: a top-level
navigation, `GET`), which shows the answer to the user, not to the page; a link to the
API (a read, a search, `$export`) is refused too. A browser that sends no `Sec-Fetch-Site` is judged by its `Origin`,
which must name this server's host. A UI served from another origin uses an API key or a
bearer token, not Basic credentials. To narrow who may call the API from a
browser, put a reverse proxy in front.

## API Endpoints

### Resource Operations

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/metadata` | CapabilityStatement |
| `POST` | `/{type}` | Create resource |
| `GET` | `/{type}/{id}` | Read resource |
| `PUT` | `/{type}/{id}` | Update resource (the body's `id` is the URL's) |
| `DELETE` | `/{type}/{id}` | Delete resource |
| `GET` | `/{type}/{id}/_history` | Version history |
| `GET` | `/{type}/{id}/_history/{vid}` | Read specific version |
| `PATCH` | `/{type}/{id}` | Patch resource (JSON Patch) |
| `PATCH` | `/{type}?params` | Conditional patch: the one match (none 404, several 412) |
| `GET` | `/{type}?params` | Search |
| `POST` | `/{type}/$validate` | Validate resource |
| `GET` | `/Patient/{id}/$everything` | Patient compartment |

### System Operations

| Method | Path | Description |
|--------|------|-------------|
| `POST` | `/` | Bundle (transaction / batch) |
| `GET` | `/$export` | System bulk export — sync NDJSON, or async with `Prefer: respond-async` |
| `GET` | `/Patient/$export` | Patient-compartment bulk export |
| `GET` | `/Group/{id}/$export` | Group-members' bulk export |
| `GET`/`DELETE` | `/$export-status/{job}` | Async export job status / cancel |
| `GET` | `/$export-file/{job}/{type}` | Download an async export NDJSON file |
| `POST` | `/$import` | Bulk import (NDJSON) |

### Dashboard

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/` | Web dashboard (browser) |
| `GET` | `/$status` | Server status JSON API |

### Static apps

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/$apps` | List hosted apps (JSON) |
| `GET` | `/apps/{name}/` | Serve an app's `index.html` |
| `GET` | `/apps/{name}/{path}` | Serve an app's files (SPA fallback) |

---

## Search

### Basic Search

Every R4 search parameter of type token, string, date, reference, number and quantity
is supported for every R4 resource type (listed in `GET /metadata`), plus
`_id`, `_lastUpdated`, `_tag`, `_profile`, `_security`, `_text` and `_content`. A
quantity is `[prefix]number|system|code` (`value-quantity=gt140|http://unitsofmeasure.org|mm[Hg]`),
`number||code` for a code or unit in any system, or just the number; units are not
converted. Composite and uri parameters are not yet.

**Dates and time zones:** a search value without an offset (a date, or a time without
one) is compared with each value's date and time **as written** (search.html: "Dates do
not have time zones, and time zones should not be considered"), as HAPI FHIR does:
`2026-01-01T08:00:00+09:00` is found by `date=2026-01-01` and `date=2026-01-01T08:00:00`,
not by `date=2025-12-31`. A search value with an offset (`Z`, `+09:00`) is a point in
time, compared with each value's point in time; a date-only value then is a UTC day
(search.html leaves that case open; listed in the search comparison's
`KNOWN_SPEC_READINGS`). Before 0.23 every date was compared in UTC.

sazare writes `meta.lastUpdated` with the host's offset (`2026-01-01T08:30:00.123456+09:00`;
the zone of the operating system, `TZ` in a container), so `_lastUpdated=2026-01-01` finds
the updates of that local day. A value written in UTC (`Z`) by another system is compared
as written, in UTC.

**"On a day" is `ge` and `le`, not `eq`:** `date=2013-02-01` is `eq`, "the range of the
search value fully contains the range of the target value" — a value inside that day. An
Encounter from 31 January to 3 February, or a medication schedule over those days, isn't
inside it; to find what is happening on 1 February, search
`date=ge2013-02-01&date=le2013-02-01` (or `date=ap2013-02-01`, overlap; HAPI FHIR answers
the `ge`/`le` form, not `ap` on dates).

**A resource with several values** (a blood pressure's two components, a RiskAssessment's
predictions) matches a prefix when any of its values does, `ne` too: 120/80 is `ne120`,
by its 80. "Has no value equal" has no form in R4: `:not` is a token's, and on a number,
date or quantity is a 400.

CI compares search with HAPI FHIR (`ci/search_compare.py`, `design/search-compare.md`):
the R4 examples loaded into both, searches for the parameters both list with values found
in the data, the ids of the matches over all pages (and in pages of 7), and a few
resources of its own with known answers. The values are searched as the data writes them
(a date as written, a Period by its start with `ge`, a number or quantity equal), and in
their other forms: a string with `:exact` and `:contains`, a token's code alone, its system
alone (`system|`) and `:not`, a reference with its type (`subject:Patient=id`), and every
parameter with `:missing`. From the references in the data: chains, typed and untyped,
`_has`, and `_include`/`_revinclude` (the included resources compared too); and `_sort` on
each sortable parameter, ascending and descending (the set with HAPI's, the order against
the values in the data; for strings the set only). Where the answer follows from the data
(a reference as written, `:missing` on meta or a reference, an include), both servers are
checked against it. A `|code` without a system and the prefixes other than the value as
written aren't compared yet (the prefixes are, apart, in the boundary corpus below). The same
runs on Synthea's patients too (a pinned release, seed and date; about 24,000 resources):
for five of them, their resources over every page, `_revinclude`, a chain, `_has` and a
date sort, each type that refers to them. Each
difference is listed with why — HAPI's, a reading of search.html where it says two things,
or a sazare defect still to fix (`KNOWN_SAZARE_DEFECTS`).

The range rules are checked apart, against a reference written from search.html
(`ci/search_reference.py`, its examples its first tests; where search.html says two
things, the reading is listed in `READINGS`): a boundary corpus (`ci/search_corpus.py`)
of dates at every precision with offsets, instants, open Periods, numbers and
quantities at their implied ranges, and strings with case, accents, punctuation and
CJK, Timings, integers, several values in one resource, searched with every prefix and string modifier — 2,154 searches, each of which
sazare must answer as the reference does. The reference was reviewed against search.html by
an AI in a separate session (Claude Opus, the same family as its author, sazare's code
unread, search.html read through a page-fetching tool's summaries and quotations); what it
found is fixed in the reference, and sazare agrees with the corrected one. Its readings
(`READINGS`) were each confirmed by the maintainer, one of them changed (`ne` on several
values).

```bash
# Search by parameter
curl "http://localhost:8080/Patient?name=Doe"

# With pagination (default page size 100, max 1000; follow the Bundle's next link)
curl "http://localhost:8080/Patient?_count=10&_offset=0"

# Sorting: comma-separated keys, '-' for descending
curl "http://localhost:8080/Observation?patient=123&_sort=-date"
curl "http://localhost:8080/Patient?_sort=family,birthdate"

# Leave Bundle.total out — and skip counting: the fast way to page through
# searches that match millions of resources
curl "http://localhost:8080/Observation?patient=123&_total=none"

# Summary and elements
curl "http://localhost:8080/Patient?_summary=true"
curl "http://localhost:8080/Patient?_elements=name,gender"
```

`_sort` accepts `_id`, `_lastUpdated` and any search parameter of the
resource type (built-in or custom). A resource with several values sorts by
its lowest value ascending and its highest descending; resources without a
value come last; ties fall back to the id, so paging is stable.

### Full-text search

```bash
# _content: anywhere in the resource; _text: the narrative only
curl "http://localhost:8080/Condition?_content=diabetes"
curl "http://localhost:8080/Observation?_content=heart%20rate"        # every term must occur
curl "http://localhost:8080/Observation?_content=%22heart%20rate%22"   # "quoted" = phrase
curl "http://localhost:8080/Patient?_text=Shaw"
```

Matching is case-insensitive **substring** matching (SQLite FTS5 with the
trigram tokenizer), so it also works for languages written without spaces
between words (Japanese, Chinese, …) — and `MRN42` also matches `MRN420`. Whitespace-separated
terms must all occur; commas separate alternatives (OR), as for any
parameter. Terms of three or more characters use the index; shorter ones
(e.g. a two-character surname) are still found, by a scan. An index built by
an older version gets its full text on the first start.

### Chain Search

Search by referenced resource attributes (multi-level up to 4 hops). A hop may name its
type (`subject:Patient.name`) or leave it out (`subject.name`) when only one of the types
it may refer to has the next parameter; when several do, the answer says which to name.

```bash
# Find Observations where the subject (Patient) has name "Doe"
curl "http://localhost:8080/Observation?subject.name=Doe"
curl "http://localhost:8080/Observation?subject:Patient.name=Doe"

# Multi-level: Conditions whose Encounter's subject (Patient) is named "Doe"
curl "http://localhost:8080/Condition?encounter:Encounter.subject:Patient.name=Doe"
```

### Reverse Chain (`_has`)

The mirror of chain search: filter resources by a property of other resources
that reference *them*. Form: `_has:{Type}:{reference-param}:{search-param}`.

```bash
# Patients that have an Observation with LOINC code 29463-7 (body weight)
curl "http://localhost:8080/Patient?_has:Observation:subject:code=29463-7"

# Composable with ordinary parameters (AND)
curl "http://localhost:8080/Patient?gender=male&_has:Observation:subject:code=29463-7"
```

### Custom search parameters

Define your own search parameters without rebuilding. Drop a FHIR
`SearchParameter` resource into a `searchparameters/` directory next to the
binary; its `expression` (FHIRPath) is compiled at startup by a bounded
evaluator, and the parameter then works like any built-in one. This is also how
an implementation guide's search params are supplied, alongside its profiles in
`profiles/`, with nothing baked into the core.
When the set of parameters changes (a file added or edited, or new built-ins
after an upgrade), the next start rebuilds the index automatically so existing
data is covered — in the background, while the server keeps answering from the previous
index (`GET /health` shows progress). `POST /$reindex` starts the same rebuild without a
restart.

```jsonc
// searchparameters/name-phonetic.json
{
  "resourceType": "SearchParameter",
  "code": "name-phonetic",
  "base": ["Patient"],
  "type": "string",
  "expression": "Patient.name.where(extension('http://hl7.org/fhir/StructureDefinition/iso21090-EN-representation').value.ofType(code)='SYL').text"
}
```

```bash
curl "http://localhost:8080/Patient?name-phonetic=Chen"
```

The evaluator covers path navigation, `|` unions, choice types (`as` /
`ofType`), `extension('url')`, `where(field = 'literal')`, reference type
filters (`where(resolve() is Patient)`) and `[n]` indexers — 1479 of the 1480
expressions in base R4 plus US Core 8.0.0. Results are indexed by type the
same way as built-in parameters (HumanName/Address parts for string, Period
ranges for date, bare ids for reference, booleans for token). Supported types
are `string`, `token`, `date`, `reference` and `number` (`gt`/`lt`/`ap`/… with
FHIR precision: `probability=0.8` matches [0.75, 0.85)). Expressions
outside the subset (e.g. `resolve()` navigation, boolean logic) are rejected at
load — never silently mis-evaluated into wrong results.

**Implementation guides**: `bash examples/ig/setup.sh <package-url>` downloads an
IG's package into `profiles/` and `searchparameters/` (and with `--terminology`,
its code systems into `terminology/`, so required bindings are validated). See
[`examples/ig/README.md`](examples/ig/README.md) for Docker, default profiles and
what is checked.

### Conditional Create

Prevent duplicate creation using search criteria:

```bash
curl -X POST http://localhost:8080/Patient \
  -H "Content-Type: application/json" \
  -H "If-None-Exist: identifier=http://example.org|12345" \
  -d '{"resourceType":"Patient","identifier":[{"system":"http://example.org","value":"12345"}]}'
```

---

## Bundle (Transaction / Batch)

### Transaction (All-or-Nothing)

All entries succeed or all are rolled back; a resource appears in a transaction once (two entries for one `Type/id` are a 400). Supports `urn:uuid:` reference resolution between entries.

```bash
curl -X POST http://localhost:8080/ \
  -H "Content-Type: application/json" \
  -d '{
    "resourceType": "Bundle",
    "type": "transaction",
    "entry": [
      {
        "fullUrl": "urn:uuid:patient-1",
        "resource": {
          "resourceType": "Patient",
          "name": [{"family": "Doe"}]
        },
        "request": {"method": "POST", "url": "Patient"}
      },
      {
        "fullUrl": "urn:uuid:obs-1",
        "resource": {
          "resourceType": "Observation",
          "status": "final",
          "code": {"coding": [{"system": "http://loinc.org", "code": "29463-7"}]},
          "subject": {"reference": "urn:uuid:patient-1"}
        },
        "request": {"method": "POST", "url": "Observation"}
      }
    ]
  }'
```

The `urn:uuid:patient-1` reference in the Observation is automatically resolved to the assigned Patient ID.

**Conditional references** (`"reference": "Patient?identifier=urn:mrn|42"`) resolve to the
one resource the search finds — in a transaction, a batch, a create, an update, a patch
or `$import`; none or several is a 412. They are searched as the caller (whose scope must
allow searching that type), **against what is stored before the Bundle runs**: the
entries are authorized with their references resolved, so resolution comes first. To
point at a resource created in the same transaction, use its `urn:uuid:` instead (R4
lists conditional references last in its processing order; that order is advice, and
sazare takes the one its authorization needs).

### Batch (Independent)

Each entry is processed independently. Failures in one entry do not affect others.

```bash
curl -X POST http://localhost:8080/ \
  -H "Content-Type: application/json" \
  -d '{
    "resourceType": "Bundle",
    "type": "batch",
    "entry": [
      {
        "resource": {"resourceType": "Patient", "name": [{"family": "Smith"}]},
        "request": {"method": "POST", "url": "Patient"}
      },
      {
        "resource": {"resourceType": "Patient", "name": [{"family": "Johnson"}]},
        "request": {"method": "POST", "url": "Patient"}
      }
    ]
  }'
```

---

## Bulk Data (NDJSON)

### Export

Synchronous (returns NDJSON directly):

```bash
# Export all resources
curl http://localhost:8080/\$export

# Export specific types
curl "http://localhost:8080/\$export?_type=Patient,Observation"
```

Asynchronous (FHIR Bulk Data Access IG — kick-off / poll / download):

```bash
# 1. Kick-off: returns 202 with a Content-Location status URL
#    System-level, or patient-level (/Patient/$export), or group-level
#    (/Group/{id}/$export — only the group's member patients' compartments)
curl -i "http://localhost:8080/\$export?_since=2024-01-01T00:00:00Z" \
  -H "Prefer: respond-async"

# 2. Poll the status URL: 202 while running, 200 with a manifest when done
curl http://localhost:8080/\$export-status/<job-id>
#    -> { "transactionTime": ..., "output": [{ "type": "Patient", "url": ... }], ... }

# 3. Download each NDJSON file from the manifest's output URLs
curl http://localhost:8080/\$export-file/<job-id>/Patient

# Cancel a job
curl -X DELETE http://localhost:8080/\$export-status/<job-id>
```

Supports `_type`, `_since`, and `_outputFormat` (NDJSON).

### Import

`$import` takes the NDJSON itself as the body (sazare's own operation, not the draft Bulk
Data Import IG's, which names files to fetch); each line is validated and stored, and the
answer is an OperationOutcome with the counts and the first 100 errors. It is not all or
nothing: the lines that pass are stored, those that don't are listed. Once its body is
received, an import runs to its end even when the client goes away (the log then says the
answer had no one to go to); a body cut short is refused, nothing imported. A stop of the
server gives it the same 30 s as other requests, then ends it at a batch's end and logs
the line it got to. In the answer, `errors` counts every line not imported (`created` +
`errors` is every line holding a resource). A refused line gets the issues a POST of it
would answer (the same codes and expressions), each said to be of its line: fix it, then
send it again. The lines a stop left are one issue of code `transient`: send them again
as they are. The status is 200 when anything was imported; with nothing imported, 400 if a
line was refused, 503 if only a stop left lines. `max_request_mb` caps one request's body; a larger file goes in parts.

```bash
# Import from NDJSON
curl -X POST http://localhost:8080/\$import \
  -H "Content-Type: application/x-ndjson" \
  -d '{"resourceType":"Patient","name":[{"family":"Doe"}]}
{"resourceType":"Patient","name":[{"family":"Smith"}]}'
```

---

## Static apps

sazare can host static web apps — typically single-page apps that use its FHIR API — at
`/apps/<name>/`. Because they are served from the same origin as the API, they need no
CORS setup. This is file hosting, not a plugin system: an app can't change what the server
does, and it reaches data only through the FHIR API and its authorization.

Nothing is served unless you configure a directory:

```yaml
apps:
  dir: "apps"    # each subdirectory is one app
```

or `SAZARE_APPS_DIR=./apps`. (The Docker image sets it to the bundled `/apps`.) Apps are
served without credentials, so the directory must not hold the data directory, the
config file, the TLS key or the log file: sazare refuses to start if it does, won't
`backup` into it (nor at all while `apps.dir` is set but missing), and doesn't serve any of them from an app. Put under `apps.dir` only
what may be served to anyone: a copy of a backup placed there by hand is served.

```
apps/
  my-app/           → served at /apps/my-app/
    index.html      # Entry point
    style.css
    app.js
```

- **SPA fallback** — paths that don't name a file return the app's `index.html`
- **Cache-Control** — `index.html` with `no-cache`; other files with `max-age=604800`
- **No authentication** for the files themselves; the app's API calls are authorized as usual
- **Safety** — app names are `[A-Za-z0-9_-]`; path traversal and symlinks are refused; apps
  live under `/apps/`, so they can never shadow a FHIR or server route
- **Listing** — `GET /$apps`

A sample app (`apps/sample-patient-register/`), a Patient registration form with a list,
is included: run with `SAZARE_APPS_DIR=apps` and open `/apps/sample-patient-register/`.

---

## Architecture

```
fhir-sazare/
  sazare-core/     # FHIR types, validation, search parameter parsing
  sazare-store/    # SQLite persistence (resources, search index, audit)
  sazare-authz/    # What issues tokens: the Backend Services token endpoint, the authorization flow
  sazare-server/   # Axum HTTP server, handlers, middleware
```

### Technology Stack

| Component | Technology |
|-----------|-----------|
| Language | Rust (2024 edition) |
| HTTP server | Axum 0.8 |
| Async runtime | Tokio |
| Database | SQLite (rusqlite, bundled) |
| Config | YAML (serde-saphyr) |
| JSON Patch | json-patch (RFC 6902) |

### Storage

Separate SQLite databases for clean separation of concerns:

- **`resources.sqlite`** — Resource data with version history
- **`search_index.sqlite`** — Search parameter index (after a rebuild, `search_index.gN.sqlite`: the newest generation is used)
- **`search_index.fts.sqlite`** — Full text for `_text` / `_content` (derived data, like the index; kept in its own file because FTS writes in the shared file made every write ~10× slower)
- **`audit.sqlite`** — Audit log entries (every request; `audit.retention_days` deletes
  the old ones, unset keeps them all)

### Upgrading

See [UPGRADING.md](UPGRADING.md) (back up, replace the binary, watch the first start)
and [CHANGELOG.md](CHANGELOG.md) for what changed in each version, including behavior
changes.

### Monitoring

`GET /metrics` serves Prometheus metrics: requests and latency by method,
route template and status (`sazare_http_requests_total`,
`sazare_http_request_duration_seconds`), stored resources by type
(`sazare_resources`), database file sizes (`sazare_database_size_bytes`), with
`auth.jwt.jwk_url` the age of the keys verifying tokens (`sazare_jwks_age_seconds`),
version and uptime. With auth enabled it needs operator credentials (an API
key, a Basic user or a `system/*.write` token), since it reveals data volumes:

```yaml
# prometheus.yml
scrape_configs:
  - job_name: sazare
    authorization: { credentials: "<api key>" }
    static_configs: [{ targets: ["sazare:8080"] }]
```

`GET /health` remains the unauthenticated liveness check.

### Backup and restore

`sazare-server backup <dir>` writes a consistent copy of the databases that hold data —
`resources.sqlite` and `audit.sqlite`, and where the authorization server has been on,
`authz.sqlite` (its grants and refresh tokens, hashed) and `authz-key.pem` (the private
key `id_token`s are signed with: with it, keep the backup as you keep the data directory)
— into `<dir>` and exits (the search index is
derived and rebuilt on restore, so it isn't copied). It is safe to run while the server is serving the same `data_dir`
(it uses SQLite `VACUUM INTO`, so the copy includes not-yet-checkpointed WAL
data and never tears). Existing files in `<dir>` are never overwritten.

```bash
sazare-server backup backups/$(date +%Y%m%d-%H%M%S) --config config.yaml
```

To restore, stop the server and copy `resources.sqlite` and `audit.sqlite` (and
`authz.sqlite` and `authz-key.pem`, if the backup has them)
back into `data_dir`, and delete the old `search_index*` files: they are derived data, and the server rebuilds them
from the resources on startup, so the index is guaranteed to match the restored resources even if the backup was
taken mid-write. The server answers at once and rebuilds the index in the background; searches are
complete once `GET /health` reports `"index": {"state": "ready"}`.

---

## Development

`--locked` is left out here, unlike the build above: adding a dependency updates
`Cargo.lock`, and CI checks the result with `--locked`.

```bash
# Run tests
cargo test

# Run with debug logging
RUST_LOG=debug cargo run -- run

# Run with custom config
cargo run -- run --config path/to/config.yaml
```

### Benchmark

`bench/run.sh` starts a throwaway server, `$import`s a synthetic dataset and
prints the median latency of a fixed set of searches (`bench/queries.txt`) as a
Markdown table. CI runs it on every push and fails if any query exceeds 500ms.

```bash
cargo build --locked --release
bench/run.sh 10000 5          # 10k Patients, 50k Observations
MAX_MS=500 bench/run.sh       # exit non-zero if a query is slower than 500ms
```

Reference numbers (10k Patients / 50k Observations, one desktop CPU): import
~5,000 resources/s; single-resource lookups and selective searches about 1 ms; the
broadest (an exact total over 50k matches) about 25 ms. At 10M resources, pages and
patient-scoped searches stay in milliseconds and the index is 6 GB (plus 9 GB of full
text); exact totals over millions of matches take seconds, `_total=none` skips them —
see the [design document](design/search-index-v2.md) for the numbers.

---

## Roadmap

**In 1.0** ([#11](https://github.com/fu-foo/fhir-sazare/issues/11))
- Done: search index v2 — integer keys and set operations inside SQLite, page-sized work
  at 10M resources, a tenth of the index size ([design](design/search-index-v2.md))
- Done: index rebuilds in the background — no startup wait after an upgrade
- Done: built-in search parameters derived from the R4 definitions
  ([#34](https://github.com/fu-foo/fhir-sazare/issues/34))
- Done: quantity search; patient compartments in the index
- Done: long-running operation — the index catches up with the store after a crash,
  `$export` streams, logs turn over
- Done: R4 conformance — every R4 resource type searchable, writes checked against the R4
  definitions (elements, types, required elements, primitive formats, choices, empty
  values), unsupported search syntax refused; security review
- Done: a built-in authorization server (SMART App Launch: standalone and EHR launch,
  refresh tokens, OpenID Connect, token introspection), every requirement accounted for
  ([design](design/smart-authorization.md))
- Done: the stability policy, what 1.0 promises ([STABILITY.md](STABILITY.md))
- Done: end-to-end and security reviews before the release

**After 1.0**
- Composite and uri search parameters; unit conversion for quantities (UCUM)
- FHIRPath: `or`, `exists()` in custom search parameters
- Topic-based Subscriptions on R4 (the R5 Subscriptions Backport IG)
- Signed binaries (macOS notarization, Windows code signing)

**FHIR versions**: sazare implements R4 (4.0.1), the version US Core, JP Core, IPS and
current regulation are built on. There are no plans for R4B or R5; the next version to
support is R6, once it is published and in use. Search parameters and the index are
designed so that a version is mostly data (which definitions are loaded), not code.

---

## Security

Report vulnerabilities privately — see [SECURITY.md](SECURITY.md), which also lists what
a deployment must take care of (authentication is off by default; TLS; the data
directory).

### What US Core asks of whoever runs the server

US Core's security page asks some things of a system that no server can do for the
people who run it. sazare doesn't claim them; whoever deploys it provides them:

- **A risk analysis and management regime** that conforms with HIPAA's security rules,
  where they apply.
- **One time source** for the machines involved (NTP), so that audit entries and
  clinical records share a time base: sazare stamps both with the clock of the machine
  it runs on.
- **Consent** as the state's, the locality's and the institution's policies require.
  sazare stores Consent resources as it stores any other; it doesn't enforce them.
- **Communications security** as FHIR's security page asks it of a production
  exchange: TLS for every connection that carries health data. sazare serves over TLS
  when given a certificate (`server.tls`) or sits behind a proxy that ends TLS; it
  also starts without either (a trial on one machine), and says so at start when the
  issuer of its login pages is plain `http` on another address than this machine's.
  What the README and sazare.dev claim is of a server over TLS.

### What SMART App Launch leaves to whoever runs the server

- **Whether a request needs a token at all.** SMART leaves to each FHIR service, by
  its own assessment of the risks, when a client must present an access token. In
  sazare that is one setting, `auth.enabled`: with it, every request to the API needs
  credentials (the exceptions are listed under Authorization); without it, none does.
  The default is off, for a trial on one machine: turning it on is the operator's
  decision, and so is which clients are registered.
- **The integrity of a client's registered keys.** A client's public keys given at
  registration (`jwks` on a backend client or an app) are in the configuration file,
  which sazare reads at start and never writes. They are as safe from being changed
  as that file is: keep it writable by the operator alone. Keys given by URL
  (`jwks_url`) are fetched over the address registered, and kept no longer than the
  response allows.

## Supporting

If you find this project useful, consider supporting its development:

[![GitHub Sponsors](https://img.shields.io/github/sponsors/fu-foo?style=for-the-badge&logo=github&label=Sponsor)](https://github.com/sponsors/fu-foo)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support-ff5e5b?style=for-the-badge&logo=ko-fi)](https://ko-fi.com/fufoo)

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Bundled FHIR profiles (US Core) are third-party artifacts redistributed under
CC0-1.0 — see [NOTICE.md](NOTICE.md) for provenance and attribution.

Copyright 2026 Kazunari Fukagawa
