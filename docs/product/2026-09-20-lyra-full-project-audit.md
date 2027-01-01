# Lyra full-project audit — 2026-09-20

Whole-repo audit: backend (Rust/Axum), frontend (React/Vite), security & privacy,
API/docs consistency, tests & CI. Method: five parallel read-only source audits
plus `gitleaks` full history (531 commits, clean), `cargo audit`, `npm audit`,
and CI run logs. Every finding cites `path:line`; claims needing a live DB are
marked unverified.

Complements the UI-only audit (`2026-09-10-lyra-ui-audit-polish-plan.md`); this
one covers everything else.

## Follow-up review on 2027-01-01

The findings below this section describe the September snapshot. File locations and CI status refer to that revision. This follow-up records local verification.

### Fixed and checked

- **Database and search (C1, H1, H2, H4)**. Added MySQL migration 0027 with a full text mailer column. Migration checks and scaffolding cover all three dialects. PostgreSQL and SQLite share escaped LIKE search for international text and fallback. PostgreSQL uses dialect-specific binding and casts the sender JSON to text.
- **API and translations (C2, H5)**. Restored a single account path, documented missing writes, and corrected mismatched requests and responses. Tests check YAML parsing, component references, route parameters and translation keys.
- **Mail privacy**. The list and search APIs return snippets and leave bodies empty. The reader and reply actions fetch processed detail. Frame policy applies before sender CSS. Remote media and subscription requests use validated addresses for each connection. Calendar feed limits apply during download and gzip expansion.
- **Incoming mail**. Reconcile IMAP UIDs against the full mailbox listing, including gaps below the saved cursor. Push during a running sync can queue a follow-up. Scheduled poll deadlines use the timer tick. The web client refreshes on committed batches and recovers after a dropped or silent stream.
- **Reliability**. Added time limits to account probes. A caught worker panic fails the job and releases the sync slot. Database and credential errors have public-safe responses. AI tools omit raw storage errors.
- **Web client**. Updated branding, authentication, navigation, inbox and reader in [both themes](../specs/2027-01-01-lyra-visual-identity-spec.md). Fixed editor localization, dialog state, unread announcements and subscription dialog accessibility. Splitting routes and the editor reduced the main JS file from about 3.19 MB to 1.56 MB before compression. CI now builds the frontend.

### Local verification

- `make check` passed with 651 backend and 329 frontend tests. Gitleaks scanned 531 commits and found no leaks. The working changes were scanned separately.
- 27 backend tests were opt-in. The PostgreSQL 17 suite (17), MySQL 8.4 suite (5) and Redis roundtrip (1) passed separately. The external calendar feed, telemetry sink, hosted AI and error-reporting tests were skipped.
- Production build and desktop and mobile browser checks used synthetic mail. Checked both themes, English and Chinese authentication, keyboard focus return, full-width bulk selection, search, the reply dialog and the split and narrow reader layouts. An open inbox displayed new mail and updated its unread count after a simulated batch event with the completion event withheld. Hosted CI, delivery to real accounts and a production deployment were outside this verification.

### Still open

- `npm audit` dropped from 37 to 9 findings (5 high, 4 moderate, 0 critical). The remaining chain goes through `react-cmdk`. Evaluate an upstream update or replacement with command palette tests before forcing a version change.
- The local `cargo audit --no-fetch` advisory snapshot still flags `rsa` 0.9.10 and `rkyv` 0.7.46 in the lockfile. The local target's dependency tree did not show an active path to `rkyv`. Recheck the deployment target.
- The production build still warns about large chunks and the compiler runtime directive. Further work includes HTTP handler coverage (H3), stale job recovery after abrupt process loss, and deployment image testing.

## Original executive summary

- **2 Critical, 5 High, 14 Medium, ~12 Low** findings.
- The architecture is healthy: sync persistence is genuinely transactional and
  idempotent, error masking is mostly disciplined, XSS defense-in-depth is real
  (ammonia + DOMPurify + sandboxed iframe + CSP), auth/crypto are strong
  (Argon2id, CSPRNG tokens, DEK/KEK hierarchy), and the test suite is large and
  seam-placed (~669 backend + 315 frontend tests).
- The failures are **process failures**: `main` has been red in CI for ~9 days
  (a missing MySQL migration breaking all MySQL mail sync, plus a prettier
  violation), and the tooling that should have caught it only knows two of the
  three database dialects.
- Overall grade: B+ code, C+ operational hygiene. Top fixes are small.

Top 5:
1. MySQL migrations stop at 0026 — `message.mailer` (0027) missing while code
   writes it unconditionally; CI red since 2026-09-11. [C1]
2. `migrate-check.sh` / `migrate-new.sh` only handle sqlite+postgres — the
   blind spot that shipped C1. [H4]
3. OpenAPI has a duplicate `/api/v1/accounts` key; the real POST definition is
   shadowed for any strict parser. [C2]
4. PostgreSQL CJK search is broken two ways (`?` placeholders + JSONB `ILIKE`)
   with zero live coverage. [H1]
5. Frontend renders the raw key `calendar.eventTitleField` as the New Event
   dialog label (missing from both dictionaries). [H5]

## Critical

**C1 — MySQL missing migration 0027; every message upsert fails on MySQL.**
`backend/migrations/mysql/` stops at `0026_ai_spam_mode`; sqlite/postgres have
`0027_message_mailer.up.sql`. The column is unconditional in code: entity
`backend/src/entities/message.rs:58`, message-list SELECT
`backend/src/sync/queries.rs:212`, insert column list `sync/store.rs:1381`,
upsert conflict clause `store.rs:1596`. Introduced by `cd3540c` (2026-09-11)
which added sqlite+postgres files only. CI run 34920057325 confirms:
`mytest::mysql_live::message_upsert_roundtrip` fails with
`Unknown column 'mailer' in 'field list'`, as does
`backup::import::mysql_live::import_merge_roundtrip`. Net effect: MySQL
deployments cannot sync or import mail.
Fix: port 0027 to MySQL (`scripts/port-mysql-migrations.py`), fix the gate
(H4), and treat red main as stop-the-line.

**C2 — Duplicate `/api/v1/accounts` key in the OpenAPI contract.**
`docs/openapi/api-v1.yaml:237` (full GET+POST) and `:1021` (a two-response
stub). YAML parsers keep the last occurrence, so `POST /api/v1/accounts`
disappears from the contract and strict validators reject the file. The stub's
prose is also wrong (says PATCH on `/accounts/{id}`; the real method is PUT).
Fix: delete the stub at :1021.

## High

**H1 — PostgreSQL CJK search broken two ways.** `backend/src/search/mod.rs:343-398`
(`postgres_like_search_message_ids`): the SQL uses `?` bind placeholders but
tags `DbBackend::Postgres` (sqlx PG requires `$N` — every other PG statement in
the repo uses `$N`), and `from_address ILIKE ?` operates on a JSONB column
without `CAST(... AS text)` — the exact error the engineering standards warn
about. Dispatch: any non-ASCII query on Postgres (`search/mod.rs:201-211`).
The `postgres_live` test only exercises ASCII → FTS path, so this branch is
uncovered.
Fix: `$N` placeholders + `as_text_col` cast; add a non-ASCII `postgres_live`
case.

**H2 — Same JSONB-`ILIKE` bug in the PG LIKE fallback.**
`backend/src/sync/queries.rs:566-577` (`search_like_fallback`):
`COALESCE(m.from_address, '') ILIKE` on a JSONB column when FTS is unavailable
on PG; also binds `%{q}%` with no `ESCAPE` (the SQLite CJK path escapes).
Fix: reuse the `as_text_col` pattern from `sync/store.rs:1017`.

**H3 — HTTP handler layers with zero tests.** `opengpg/http.rs` (621 lines, 16
handlers), `oauth/http.rs` (476, 5), `ai/http.rs` (288, 9),
`pim_subscriptions.rs` (411, 6), `sync/imap_loop.rs` (409 — incl. the
desync-guard `session_may_be_poisoned`). The seam between protocol parsing and
persistence is exactly where "tests at module seams" is not honored. Several
SQL-bearing seams also lack the `postgres_live` roundtrip the CI comment
claims is universal (`auth/db.rs`, `accounts.rs`, `opengpg/store.rs`,
`oauth/tokens.rs`, `pim.rs`, `stats.rs`).

**H4 — Migration tooling has a MySQL blind spot.** `scripts/migrate-check.sh`
loops only `sqlite postgres` ("both dialects paired"); `scripts/migrate-new.sh`
scaffolds only those two; nothing re-runs `port-mysql-migrations.py` to detect
generator drift. This is how C1 shipped.
Fix: extend both scripts to mysql; add a CI step that regenerates and diffs.

**H5 — Missing i18n key renders raw key to users.**
`frontend/src/components/calendar-page.tsx:1260` uses
`t(locale, 'calendar.eventTitleField')`; both dictionaries define only
`eventTitle`/`eventTitle2` (the latter orphaned). Every New Event dialog shows
the literal key as the field label, en and zh alike.
Fix: point the code at `eventTitle2` (rename it `eventTitleField`) and delete
the orphan.

## Medium

### Backend
- **Panicking job strands in `running` forever** — `jobs.rs:851-880`: reclaim
  runs once at startup; job tasks are bare `tokio::spawn` without
  `catch_unwind`. A panic in a send/backup/plugin job leaves it `running`
  until restart. Add catch_unwind + periodic reclaim.
- **Internal error text reaches HTTP clients** via `AuthError::Crypto` /
  `SyncError::Crypto` (`auth/types.rs:155-163`, `sync/http.rs:891,995`),
  contradicting the enum's own "only fixed message strings reach the client"
  comment. No secrets, but schema/engine detail leaks.
- **DB error text is shipped to the BYOK LLM provider** — `ai/tools.rs:178,210`
  serialize `e.to_string()` into tool results sent to the user-configured
  endpoint.
- **Account autodetect TCP probes have no timeout** — `accounts.rs:1452-1464`,
  up to 8 sequential connects × OS timeout (~75 s) each; sibling probes set
  timeouts.
- **Sync filesystem walk on the async runtime** — `media.rs:504-506` cache
  eviction uses blocking `read_dir` in a request path (backup does
  `spawn_blocking` correctly).
- **Identical `orm_err` helper copy-pasted into 19 files** — against the "one
  owner per concern" rule.
- **God files vs the ~500-line spec guidance** — `sync/http.rs` 3876,
  `backup/import.rs` 3504, `sync/jmap_client.rs` 2711, `sync/store.rs` 2448.

### Security & privacy
- **Remote-image "block" bypassable via CSS `url()`** — `privacy.rs` rewrites
  only `<img src>`; `<style>`/`style=` survive sanitization, DOMPurify doesn't
  sanitize CSS, and CSP allows remote `img-src`. A sender's
  `background-image:url(...)` fires even in block mode. Fix path: proxy/block
  CSS url() references or tighten CSP for the mail iframe.
- **SSRF guard DNS TOCTOU** — `media.rs:266-295` validates resolved IPs, then
  reqwest re-resolves. Affects image proxy, ICS fetch (`ics.rs:193`), avatars.
  Robust fix: resolve-then-connect-to-validated-IP connector.
- **Global CSP middleware clobbers per-route CSP** — `main.rs:99-110`
  unconditionally `insert`s the SPA CSP, overwriting the avatar SVG's
  `script-src 'none'` (`avatars.rs:353-360`). Practical exploitability low
  (SPA CSP blocks inline script), but the stated guarantee is void.
- **Dependency advisories (verified live)** — `rustls 0.23.43` →
  RUSTSEC-2026-0285 (fix ≥0.23.45); `rkyv 0.7.46` → RUSTSEC-2026-0235 (via
  sqlx-postgres); `@platejs/core 53.3.9` → GHSA-qrfj-mgw8-j9c6 (fix ≥53.3.11,
  compose-editor path). `rsa 0.9.10` Marvin (RUSTSEC-2023-0071, no fix; likely
  unused path — unverified). `chacha20 0.10.1` yanked (transitive).
- Low: non-constant-time HMAC compare (`media.rs:194-200`); Web Push SSRF
  surface (`push/http.rs:94-103`); username-enumeration timing oracle
  (`auth/handlers.rs:242-259`); session token in localStorage (standard SPA
  tradeoff — document the decision); `probe_jmap_support` skips the address
  filter (`accounts.rs:1150-1174`); OAuth callback `detail` not URL-encoded
  (`oauth/http.rs:439-441`); BIMI VMC revocation fails open (`bimi.rs:253-271`).

### Frontend
- **Systematic English leakage in zh mode** — compose toolbar aria-labels
  hardcoded (`rich-text-editor.tsx:281-373`); shared Dialog close
  `aria-label="Close"` (`ui/dialog.tsx:61`); `(no subject)` baked into the data
  mapper (`lib/mail-api.ts:170`, dead `|| '—'` fallback downstream);
  locale-less date-fns `format()` in the reading pane (`message-card.tsx:231,274`,
  `mail-display.tsx:790-820`, `conversation-context-menu.tsx:361`); an
  invisible second localization channel via `locale === 'zh'` ternaries in
  `lib/notifications.ts`, `lib/event-notifications.ts`, `lib/account-form.ts`,
  `lib/assistant-actions.ts`.
- **~38 orphaned i18n keys** (dead in both locales; the parity test can't see
  usage) — incl. `settings.security.changePasswordError/disableTotpError`,
  which look like intended error fallbacks never wired.
- **Unread state on mail rows is visual-only** — amber dot is `aria-hidden`,
  no text alternative in the row's accessible name (`mail-list.tsx:638-677`).
- **Hand-rolled ICS "Add subscription" modal lacks dialog semantics** —
  `calendar-page.tsx:1141-1174`: no `role="dialog"`/`aria-modal`, no Escape,
  no focus trap (the same file's AddEventDialog uses the radix primitive).
- Low: dead code (`secondary-page.tsx`, `formatMailDate`, deprecated
  re-exports, 2 unused oauth helpers); 6 `any` in `settings-page.tsx`; 8
  oxlint warnings; TOTP enrollment ships a `<pre>` otpauth URI instead of a QR
  code (`totp-enroll.tsx:99` admits it); locale duplicated across auth/ui
  stores, one copy stale; login-page language switch silently reverts after
  login.

### API & docs
- **Three implemented, frontend-used endpoints absent from OpenAPI** —
  `POST /contacts` (`pim.rs:32`), `POST /calendars/{id}/events` (`pim.rs:45`),
  `POST /accounts/{id}/pim/discover` (`pim.rs:38`).
- **`PATCH /folders/{id}` documents a body the server rejects** —
  `api-v1.yaml:1053-1061` says `{role}`; the server wants
  `{roleOverride, clearRoleOverride}` (`sync/http.rs:290-334`).
- **Documented-but-unimplemented params silently ignored** — `limit`/`offset`
  on `GET /messages`, `accountId` on `GET /folders`.
- **Bootstrap status drift** — YAML says 200, server returns 201.
- **AGENTS.md staleness** — `auth.rs` is now a directory; "SQLite + PostgreSQL"
  wording misses MySQL in 3 spots; scripts/ map incomplete; engineering
  standards still say "dual-DB".
- Low: undocumented `labels` on `PATCH /messages/{id}`, `remote_content=allow`
  on GET message, search params; `{*target}` is not valid OpenAPI templating;
  oauth tag omits Yandex; `/version` is in fact fetched by the SPA (Sentry
  bootstrap).

### Tests & CI
- **`main` red ~9 days on two jobs** — `backend tests (mysql)` since
  2026-09-11 (C1); `make check` since 2026-09-15 (prettier drift in
  `stores/mail.ts`; fixed locally, uncommitted at audit time).
- **No cargo caching in CI** — 4 jobs compile the full tree from scratch
  (5–8 min runs).
- **The deploy artifact is never built in CI** — no `docker build` job.
- **`vite build` never runs in CI** — bundling failures would slip through.
- Low: actions pinned to mutable tags not SHAs; gitleaks version skew (CI
  8.24.2 vs pre-commit 8.30.1); CI uses postgres:17 while docs recommend 16;
  `check` and `test` jobs duplicate the suites; Redis kv roundtrip never runs;
  MSRV (1.94) untested; README omits MySQL in 3 spots.

## What's working (keep)

- Sync persistence: IMAP batch persist is one transaction including cursor
  advance; JMAP commits state only after safety-net validation; UIDVALIDITY
  change → clear+resync; job claiming is CAS; job errors pass a whitelist
  sanitizer + secret-scrubbing regexes.
- Zero user-input-driven panics in non-test code (every expect/panic audited).
- XSS: ammonia at persist + DOMPurify at render + sandboxed iframe without
  allow-scripts + CSP `frame-ancestors/base-uri/form-action 'none'`; no
  `dangerouslySetInnerHTML` anywhere.
- Secrets: gitleaks clean across all history; real OAuth secrets correctly
  untracked; backup import hardened (UUID paths, zip-slip rejection, size
  caps, 0600/0700).
- Error envelope conforms to the HTTP surface spec across all 11 error impls;
  no documented-but-unimplemented endpoints.
- Frontend: i18n key parity (726/726) enforced by test; effect hygiene strong;
  lint/format/typecheck green; UI-audit fixes visibly landed.
- Deploy: non-root container, localhost-bound compose, HTTPS-required docs.

## Plan by priority

**Stop-the-line (today)**
1. Port migration 0027 to MySQL + extend `migrate-check.sh`/`migrate-new.sh`
   to all three dialects (C1, H4). Commit the pending `stores/mail.ts`
   prettier fix. Get main green.
2. Delete the duplicate `/api/v1/accounts` stub (C2).
3. Fix the `calendar.eventTitleField` key (H5).

**This sprint**
4. PG CJK search fix + non-ASCII live test (H1); LIKE-fallback cast (H2).
5. Dependency bumps: rustls ≥0.23.45, @platejs/core ≥53.3.11, rkyv via sqlx.
6. CSS `url()` tracking bypass + CSP middleware `insert`→`append` (security M1, M3).
7. OpenAPI: document the 3 missing POSTs, fix PATCH /folders body, bootstrap 201.
8. i18n: kill the ternary channel, wire orphaned error keys, localize toolbar
   aria-labels + Dialog close + `(no subject)` + reading-pane dates.

**Next sprint**
9. Job panic safety: catch_unwind + periodic reclaim; jobs-table retention.
10. Handler-layer tests for opengpg/oauth/ai/pim_subscriptions; imap_loop seam tests.
11. CI: cargo cache, docker build job, vite build, action SHA pinning,
    gitleaks version alignment, Redis service for the kv roundtrip.
12. Error-text hygiene: Crypto variants → fixed client messages; LLM tool
    results sanitized.
13. Frontend a11y: unread state in row accessible names; ICS modal → radix Dialog.
14. Doc sweep: AGENTS.md MySQL staleness, README, engineering-standards
    "dual-DB" → three dialects.
