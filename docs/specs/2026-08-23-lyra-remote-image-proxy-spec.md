# Lyra Remote-Image Proxy (Anti-Tracking) — Phase Spec

**Date:** 2026-08-23
**Status:** Implemented with sandboxed web rendering (separate track from the [OpenGPG spec](./2026-08-23-lyra-opengpg-spec.md))
**Scope:** Stop email tracking pixels and sender-side fingerprinting by controlling how remote images in HTML mail are loaded.

---

## Why

HTML mail routinely embeds 1×1 tracking pixels and remote images. Loading them directly leaks to the sender: that/when the mail was opened, client IP, user agent, screen hints, and re-open timing. Lyra sanitizes stored HTML and applies user privacy settings when serving message detail.

## Goals

- **Default: no remote fetch happens just because a message is rendered.**
- Proxy remote images through the backend — **senders see only the Lyra server's IP and a generic server user-agent, never the user's device**.
- Cache proxied images so re-opening a message never re-contacts the sender.
- Per-message "load remote content" escape hatch, plus a global mode setting.
- List and search responses include snippets and null body fields. Fetch full
  HTML via `GET /api/v1/messages/{message_id}`. The backend rewrites image tags
  and returns the effective `remoteImagePolicy`. A missing policy defaults to
  `block`. The `remoteContentBlocked` flag reports placeholder replacement only.
- The sandboxed web reader applies a CSP before sender markup. All modes permit
  inline styling, data images and blob attachments. Proxy mode permits same-origin
  images. Only `direct` permits external HTTP(S) images, including CSS backgrounds.
  A per-view permission stays local to the reader. Other clients must enforce
  equivalent resource restrictions.

## Non-goals (this phase)

- No general web proxying — images only (content-type enforced).
- No link rewriting/unshortening (separate future concern).
- No proxy rewriting for CSS backgrounds. External backgrounds stay blocked in proxy mode.
- External stylesheets and font downloads remain disabled in the web reader.

## Design

### Modes (per-user setting, default `block`)

| Mode | Behavior |
|------|----------|
| `block` | Every remote `http(s)` image src replaced with a neutral placeholder (`<span data-lyra-blocked-img>` with alt text). Banner above the message: **“Remote content was hidden”** with two actions — **“Show remote content”** (this message only, via `?remote_content=allow`) and **“Always show remote content from {sender}”** (adds the sender to the allow-list). |
| `proxy` | Remote srcs rewritten to `/api/v1/proxy/<original-url>`; first render triggers a backend fetch, cached afterwards. |

Setting stored via the existing kv/settings seam; API: `GET/PATCH /api/v1/settings/privacy` → `{ "remoteImages": "block" | "proxy", "remoteContentAllowlist": ["sender@example.com", …] }`.

### Per-sender allow-list

- “Always show remote content from {sender}” stores the message’s primary `From` email address (lowercased, exact match) in the kv/settings seam alongside the mode.
- Allow-listed senders **skip blocking only — they do not skip the privacy layer**: once M2 exists their images still load via `/api/v1/proxy/…` in `proxy` mode (server IP/UA only); in M1 (no proxy yet) they load directly, matching Thunderbird’s behavior.
- API: `POST /api/v1/settings/privacy/allow-sender { "sender": "…" }` and `DELETE /api/v1/settings/privacy/allow-sender/{sender}`; both are idempotent and reflected in `GET /api/v1/settings/privacy`.
- Serve-time rewriting resolves allow-list membership from the message row’s `from` address before choosing placeholder vs load.
- Manage/delete entries: Settings → Privacy list (M3).
- i18n (en/zh): banner title, “Show remote content”, “Always show remote content from {sender}”, settings labels.

### Serve-time rewriting

- Single choke point: a new `rewrite_remote_images(html, mode)` applied in `message_response_from_row` / message-serve paths in `sync/http.rs` — after `persist_body_html` sanitization, never at ingest (stored HTML stays pristine except sanitization).
- `<img>` only. Also rewrite `srcset`/`sizes` pairs if present (or drop `srcset` — decision in M1).

### Proxy endpoint `GET /api/v1/proxy/{original-url…}` (decided shape)

The rewritten src keeps the original URL visible in the path, e.g.

```
https://lyra.example.com/api/v1/proxy/https://tracker.example.com/pixel.gif%3Fid%3Dabc
```

Encoding rules at rewrite time (Lyra generates these URLs, so it controls correctness):
- scheme + host + path kept readable (slashes intact);
- `?` → `%3F` and `#` → `%23` so the original query/fragment survive as path data (otherwise the browser would treat them as the proxy request's own query);
- `sig` query param appended: short-lived HMAC signature over the target URL (per-user media secret, ~24 h TTL). Auth is bearer-token only in Lyra and `<img>` cannot send headers, so `sig` is the credential for image requests. The sender only ever sees the Lyra server fetch — no user IP, UA, or session data leaves the server.

Handling:

1. Verify `sig`; reject tampered/expired signatures (404, static placeholder).
2. Compute cache key `sha256(url)`.
3. Cache hit → stream from `data/media-cache/{aa}/{hash}` with `Cache-Control: private, max-age=31536000, immutable`.
4. Cache miss → fetch upstream:
   - Use `media::guarded_get` at every hop, including up to three redirects. Filter with `netsec::is_blocked_addr` and pin the remaining addresses on the client. Preserve the original hostname for TLS. Disable system proxy discovery to avoid a second DNS lookup.
   - No cookies, no Referer; fixed generic User-Agent (`Lyra/1.0`); 10 s timeout; 10 MB size cap (streaming abort).
   - Accept only `image/*` responses; sniff bytes as a second check.
5. Store to cache, then stream to the client.

Cache eviction: LRU by atime, capped at a configurable size (default 512 MB); eviction is cosmetic (miss just refetches).

### Tracking-pixel heuristics (advisory only)

During rewrite, flag images with explicit dimensions ≤ 4×4 px (`data-lyra-pixel="1"`). After fetch, tiny payloads (≤100 bytes or GIF/PNG ≤4×4) set response header `X-Lyra-Pixel: 1`. Reading pane shows a subtle advisory badge; never auto-blocks.

## Phases

### M1 — Block by default + manual load (no proxy yet)
- `rewrite_remote_images` placeholder mode; `?remote_content=allow` bypass on message endpoints.
- Per-sender allow-list: kv persistence, allow/forbid API, `From`-match in the rewriter.
- Frontend: blocked-content banner in `mail-display.tsx` with the two actions (Thunderbird-style, per-message, not per-app prompt spam); i18n en/zh.
- Optional but cheap here: rewrite `cid:` inline images to the existing attachment download endpoint so inline attachments render (flagged as future work in `sanitize.rs` today).
- CSP note (historical M1): early reader used a sandboxed iframe `img-src`;
  current web UI renders in-page — privacy remains server rewrite + DOMPurify.

### M2 — Proxy + cache
- `media` module: URL encode/decode + `sig` HMAC, per-user media secret, cache store + LRU eviction.
- `GET /api/v1/proxy/{url}` with all fetch guards above; reuse `netsec`.
- `proxy` mode rewriting; setting + `PATCH /api/v1/settings/privacy`.
- Tests: SSRF refusal (private/loopback resolved hosts), redirect guard, non-image content-type rejection, cache-hit never refetches (mock upstream with hit counter), bad/expired `sig` → 404 placeholder, query-string round-trip (`?`/`#` survive the path encoding).

### M3 — Refinements
- Pixel heuristics + UI badge. **done** (CHE-60)
- Allow-list management UI: Settings → Privacy shows stored senders with remove buttons; optional domain-level entries (`@jetbrains.com`) — decide here.
- Cache stats in settings page (size, clear-cache button).

## Schema / storage

- No new tables for M1–M2 (settings via existing kv seam; cache on disk).
- New migration only if we later persist per-sender allow-lists in SQL (prefer kv until then).

## Security rules

- Proxy endpoint must never become an open relay: `sig` required (no valid signature → 404), image content-type enforced on response, SSRF filter on all hops, size/timeout caps, no request header forwarding.
- No logging of full proxy URLs (log cache-key hash only); media secret rotates on credential reset.
- Upstream fetch errors return a static placeholder image — no error text that oracles upstream state.
- The allow-list matches `From`, which is **spoofable**: it is a convenience control, not a security boundary. Allow-listed content still passes sanitization, and (from M2) still loads via the proxy.

## Resolved decisions

1. **Endpoint shape:** path-based `/api/v1/proxy/<original-url>` with short-lived `sig` param (bearer-only auth can't ride on `<img>` requests). Senders see only the Lyra server, never the user's client. ✔

## Open questions

1. Should `proxy` mode also apply to links' favicons/previews later, or stay images-only forever? (Leaning: images-only.)
2. Strip known tracking query params (`utm_*`, `mc_*`, …) before hashing the cache key — small win, mild cache-coherence risk; decide in M2.
3. Interaction with OpenGPG-encrypted mail: decrypted bodies (OpenGPG spec P2) must pass through the same rewrite — single choke point makes this automatic if rewrite lives in the message-response builder.

## Verification

- Unit tests for rewriting (both modes, `srcset`, `cid:`), token roundtrip, cache key stability.
- Integration test with a mock HTTP server: assert zero upstream hits when `block`, exactly one hit across repeated renders in `proxy`.
- Manual check with a real tracked newsletter (e.g. typical marketing mail) in both modes.
- `make check` green.
