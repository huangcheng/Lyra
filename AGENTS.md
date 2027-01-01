# Lyra — Agent Guidance

These instructions apply to the entire repository.

**`AGENTS.md` is a living document.** When the repo’s layout, stack, commands, or conventions change, update this file in the same change (or immediately after). Stale agent guidance is a defect.

## Open-source hygiene (public repo)

Lyra is intended to be **open source**. Treat the tree as public forever.

- **Never commit** secrets, tokens, API keys, credentials, private emails, or `.env` values.
- **Never commit** private project-management data: issue tracker URLs, workspace/org names, private issue IDs, board links, or agent/run URLs from internal tools.
- Keep task tracking **outside** the public tree (or only in local-ignored paths). Commits and docs describe *what* changed, not private ticket links.
- Prefer example.com / placeholders in docs and tests; no real mail accounts or hostnames that identify private infra.
- Before committing, scan the diff for accidental PII, tokens, and tracker references.
- **Secret-leak enforcement** is automated via gitleaks (see below). Install pre-commit hooks before contributing.

### Secret-leak enforcement (gitleaks)

| Tool | Purpose |
|------|---------|
| `.gitleaks.toml` | Config: default rules + custom `linear.app` URL deny + AWS/key patterns |
| `.pre-commit-config.yaml` | Pre-commit hook (gitleaks runs on every commit) |
| `scripts/secretscan.sh` | Standalone full-history scanner |
| `make secretscan` | Entry point for full-history scan |

**Quick start (contributors):**
```bash
brew install gitleaks          # or: https://github.com/gitleaks/gitleaks#installing
pip install pre-commit         # or: brew install pre-commit
make pre-commit-install        # activate gitleaks (pre-commit + commit-msg hooks)
pre-commit run --all-files     # verify hooks without committing
make secretscan                # run a one-off full-history scan
```

Pre-commit runs **gitleaks only**; `make check` covers format, lint, and full-history secret scan.

Every commit is automatically scanned. CI should also run `make secretscan` on the full history.

---

## Living update checklist

Update `AGENTS.md` (and the linked spec if needed) when any of these land:

- [x] New top-level packages / crates / apps, or a renamed layout  
- [x] Locked stack choice added, replaced, or version-pinned in practice  
- [x] Standard scripts: `make fmt`, `make lint`, `make check`, `make secretscan`  
- [x] Secret-scan tooling: `.gitleaks.toml`, `.pre-commit-config.yaml`, `scripts/secretscan.sh`, `Makefile`  
- [x] New doc under `docs/product/` or `docs/specs/` that agents must read for common tasks  
- [x] Engineering rule learned from a bug or review (promote into standards, summarize here)

Detail lives in specs; this file stays short and accurate.

---

## Product truth

| When | Read |
|------|------|
| Scoping features, v1 boundaries, non-goals | `docs/product/2026-08-20-lyra-v1-product-spec.md` |
| **v1 finish line** — remaining scope, acceptance criteria, deferred list | `docs/product/2026-08-27-lyra-v1-completion-plan.md` |
| Far-horizon multi-client order (API → desktop → mobile) | `docs/product/2026-08-20-lyra-multi-client-roadmap.md` |
| Post-v1 AI assist (BYOK; draft → categorize → spam → calendar) | `docs/product/2026-08-21-lyra-ai-assist-roadmap.md` |
| Clean/robust code, deep modules, state roles, verification | `docs/specs/2026-08-20-lyra-engineering-standards.md` |
| HTTP API surface (`/api/v1`, errors, web client boundary, v2 policy) | `docs/specs/2026-08-26-lyra-http-api-surface.md` |
| OpenAPI contract for `/api/v1` | `docs/openapi/api-v1.yaml` |
| Data model, three-database schema, migrations | `docs/specs/2026-08-20-lyra-data-model-spec.md` |
| Sync engine, protocols, auto-config | `docs/specs/2026-08-20-lyra-sync-and-protocols-spec.md` |
| Plugin kernel, workers, jobs/snooze, Redis kv | `docs/specs/2026-08-22-lyra-plugin-kernel-spec.md` |
| OpenGPG keys, decrypt/verify, sign/encrypt (phased; OpenPGP wire format, GnuPG interop) | `docs/specs/2026-08-23-lyra-opengpg-spec.md` |
| Remote-image proxy / anti-tracking (phased) | `docs/specs/2026-08-23-lyra-remote-image-proxy-spec.md` |
| Other design/tech decisions | `docs/specs/YYYY-MM-DD-<topic>-spec.md` as added |
| **Current UI and brand** (L monogram, full-width inbox, optional reading pane) | `docs/specs/2027-01-01-lyra-visual-identity-spec.md` |
| Product UI (redesign v2: folder-tree mail, standalone dashboard/settings) | `docs/superpowers/specs/2026-08-24-lyra-redesign-v2-design.md` |
| **PIM subsystems** — Calendar/Contacts Thunderbird-style shell, then ICS subscriptions | `docs/superpowers/specs/2026-09-04-lyra-pim-subsystems-design.md` |
| **PIM credentials** — app password for CardDAV/CalDAV (bearer mail), then calendar read-completeness | `docs/superpowers/specs/2026-09-04-lyra-pim-credentials-design.md` |
| **Web Push** — closed-app new-mail notifications (VAPID, kv subscriptions, sync-event fan-out) | `docs/superpowers/specs/2026-09-07-lyra-web-push-design.md` |
| **Backup export/import** — full-instance age-encrypted archive, job-based, additive merge | `docs/superpowers/specs/2026-09-08-lyra-backup-export-import-design.md` |
| Mail sidebar Favorites (Apple Mail–style; local views, expandable All Inboxes + Starred) | `docs/superpowers/specs/2026-09-03-lyra-favorites-sidebar-design.md` |
| UI audit & polish plan (focus rings, target sizes, type floor, bundle split) | `docs/product/2026-09-10-lyra-ui-audit-polish-plan.md` |
| **Full-project audit** (backend, frontend, security, API/docs, tests/CI — 2026-09-20 and 2027-01-01 follow-up) | `docs/product/2026-09-20-lyra-full-project-audit.md` |
| **OpenTelemetry traces** — opt-in OTLP export, sync/job span tree | `docs/specs/2026-09-11-lyra-otel-observability-spec.md` |
| **AI assist** — BYOK settings, LLM dialect seam, draft/reply suggest | `docs/specs/2026-09-08-lyra-ai-byok-spec.md` |
| **AI assistant suite** — chat widget, tools (search/read/list), spam assist modes, calendar-from-email, confirm-first actions | `docs/specs/2026-09-08-lyra-ai-assistant-spec.md` |

Lyra is a **self-hosted mail client** (not a mail server). Prefer **JMAP**, fall back to **IMAP**. Honor v1 non-goals (no collaboration suite, no SaaS, no multi-user UX yet). Ship a **client-agnostic `/api/v1`**; native apps are far-horizon only.

---

## Project map (keep current)

```
Lyra/
  README.md                     ← quick start + links (Docker / make / docs)
  AGENTS.md
  Makefile                      ← fmt / lint / check / secretscan
  PRODUCT.md / DESIGN.md / DESIGN.json  ← brand + visual system; read before UI work
  docs/
    design-references/          ← archived external design references
    product/                    ← product spec + far-horizon roadmaps (multi-client, AI assist)
    specs/                      ← data model, sync, engineering standards
    openapi/api-v1.yaml
  frontend/                     ← Vite + React (see frontend/README.md)
    src/
      components/               ← shadcn/ui + mail, route layouts and lazy-loaded rich editor
      stores/                   ← Zustand (mail data, UI state)
      machines/                 ← XState (auth flow)
      lib/                      ← `/api/v1` client, session restore, mappers
      rxjs/                     ← RxJS (SSE sync event stream)
      i18n/                     ← en + zh translations
  backend/                      ← Rust + Axum (see backend/README.md)
    src/
      main.rs                   ← health + version routes, SPA, entry point
      config.rs                 ← env-based configuration (`LYRA_MASTER_KEY` required)
      auth/                     ← username/password + optional TOTP, bearer sessions
      storage.rs                ← storage seam (sea-orm 2.0 pool; SQLite + PostgreSQL + MySQL by DATABASE_URL; migrations)
      entities/                 ← SeaORM entity per table (schema truth for data-layer code)
      sync/                     ← sync HTTP, IMAP/JMAP loops, JMAP seam (jmap_client.rs), persist transactions
      imap.rs / smtp.rs
      ai/                        ← AI assist (BYOK): settings, LLM dialect adapters + tools, assistant chat, spam/calendar assists
      oauth/                    ← Microsoft + Yandex mail OAuth (PKCE) + XOAUTH2
      push/                     ← Web Push (RFC 8030/8291/8292): fan-out on sync events, kv subscriptions
      backup/                   ← Backup export/import: age-encrypted `.lyra` archives, artifact registry, chunked import uploads, additive merge
      jobs.rs / scheduler.rs / kernel/
    migrations/
      sqlite/                   ← SQLite migration SQL files
      postgres/                 ← PostgreSQL migration SQL files
      mysql/                    ← MySQL migration SQL files (via scripts/port-mysql-migrations.py)
  deploy/                       ← Docker Compose / HTTPS / install script notes
  scripts/
    migrate-new.sh / migrate-check.sh  ← scaffold and validate migrations for all three databases
    port-mysql-migrations.py    ← generate missing or scaffolded MySQL files from SQLite
    secretscan.sh               ← gitleaks scanner
```

| Area | Path | Notes |
|------|------|--------|
| Intro / quick start | `README.md` | Docker Compose, make targets, doc index |
| Web UI | `frontend/` | React, TanStack Router, Tailwind + shadcn mail, en/zh i18n; typed `api()` client |
| API + sync | `backend/` | Rust + Axum; `/api/v1`; health + version unversioned |
| Deploy | `deploy/README.md` | Postgres override, HTTPS, install script |
| Tests | `backend/` + `frontend/` | Binary crate: `cargo test --bin lyra_backend` (not `--lib`); frontend vitest (`npm test`). SQL seams get `postgres_live` and relevant `mysql_live` roundtrips; new frontend form logic goes in `src/lib/` with colocated tests |
| DB | `backend/migrations/` | sqlx; SQLite + PostgreSQL + MySQL; auto-migrate on startup |

### Lint & format

| Command | What it does |
|---------|----------------|
| `make fmt` | Prettier (frontend) + `cargo fmt` (backend) |
| `make lint` | oxlint + tsc (frontend) + clippy `-D warnings` (backend) |
| `make test` | vitest (frontend) + `cargo test` SQLite suite (backend) |
| `make check` | migration validation + format check + lint + tests (including strict OpenAPI YAML and i18n checks) + secret scan |
| `make migration name=add_example` / `make migration-check` | Scaffold all six files, then check matching filenames, numbering and unfinished stubs |
| `cd frontend && npm run build` | Production bundle with route and editor code splitting |
| `cargo test --bin lyra_backend -- postgres_live --ignored` | live-PostgreSQL seam roundtrips (needs `LYRA_TEST_DATABASE_URL`; CI runs them) |
| `cargo test --bin lyra_backend -- mysql_live --ignored` | live-MySQL seam roundtrips (needs `LYRA_TEST_MYSQL_URL`; CI runs them) |
| `cd frontend && npm run check` | frontend only |
| `cd backend && cargo clippy --all-targets --all-features -- -D warnings` | backend only |
| `cd backend && cargo test --bin lyra_backend` | backend unit tests |

---

## Stack (locked for v1)

| Layer | Choice |
|-------|--------|
| Frontend | React, TanStack Router, shadcn mail as the product UI; compose = Plate.js (v53) rich editor |
| i18n | English + Chinese (zh) |
| Client state | Zustand (data) · XState (flows) · RxJS (async / recovery) |
| Backend | Rust + Axum |
| JMAP client | `jmap-client` 0.4.2 (Stalwart Labs; `async` + `aws_lc_rs` features, WebSocket off — brings reqwest 0.13 alongside 0.12) |
| DB | SQLite, PostgreSQL, **and** MySQL (8.0.13+ / 8.4) — MySQL mirrors the SQLite dialect shapes (TEXT timestamps/JSON, VARCHAR(36) ids, FULLTEXT ngram search) |
| Auth | Username/password + optional TOTP |
| Deploy | Docker Compose (recommended) + install script |

---

## Always-on engineering (summary)

Full rules: `docs/specs/2026-08-20-lyra-engineering-standards.md`.

- **Deep modules** at real seams; hide protocols, SQL, and crypto.
- **Protocol adapters** (IMAP, JMAP, SMTP, POP3) MUST follow their RFC/JMAP specs — wire vs display, capability negotiation, opaque cursors; checklist in sync spec §13.
- Keep sync idempotent and resumable. Compare IMAP UIDs within their UIDVALIDITY epoch. Emit `mail_committed` after inserts commit. Push can queue a follow-up during sync. Fallback polls use `SYNC_POLL_SECS` (default 60). Use typed errors and never log secrets.
- Handlers thin; schema parity across SQLite, PostgreSQL and MySQL; single-user now, multi-user-ready data shape.
- **HTTP API is the UI surface** (`/api/v1`); web is a peer client — no web-only backend shortcuts.
- Keep browser paths in `frontend/src/router.tsx` and `backend/src/main.rs` (`frontend_routes`) in sync. Test direct navigation against the production router.
- CI runs `make check` on Ubuntu 24.04 for GnuPG interoperability until the newer runner includes the libgcrypt fix for GnuPG T8094. Keep the imported-key decryption test enabled.
- Use `media::guarded_get` for untrusted public media and calendar feeds. A caught worker panic fails the job without automatically replaying a send.
- Mail lists and search return snippets. Fetch detail by ID for processed bodies and honor `remoteImagePolicy` in renderers, including CSS resources.
- Tests at module seams; format/lint before done (`make fmt` / `make lint` / `make check`).
- Match existing patterns; ask before replacing a locked stack choice.
- **Secrets never in tree** — gitleaks enforced via pre-commit + `make secretscan`.

---

## Execution

- Prefer **local** development and agent runs against a local checkout.
- GitHub is the public source of truth; mirrors elsewhere are optional.
- Do not document or commit private personal tooling, workflows, or tracker identifiers.

---

## Docs convention

| Kind | Location |
|------|----------|
| Product / version scope | `docs/product/YYYY-MM-DD-….md` |
| Design & technical specs | `docs/specs/YYYY-MM-DD-<topic>-spec.md` |

Decisions made in chat belong in the right doc before the thread ends — not only in conversation history.
