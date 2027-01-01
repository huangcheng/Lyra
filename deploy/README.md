# Deploying Lyra

## Recommended: Docker Compose

Lyra refuses to start without a master key. Create `.env` at the repo root
(see `.env.example`; the file is gitignored):

```bash
cp .env.example .env
printf 'LYRA_MASTER_KEY=%s\n' "$(openssl rand -base64 32)" >> .env
```

| Variable | Required | Purpose |
|----------|----------|---------|
| `LYRA_MASTER_KEY` | **yes** (32+ bytes) | Master key for the per-user DEK hierarchy; all stored mail-account passwords and TOTP secrets are encrypted under it. Loss = unrecoverable credentials (re-add accounts). |
| `SYNC_POLL_SECS` | no (default 60) | Fallback poll interval in seconds for active accounts. IMAP IDLE watches INBOX and JMAP EventSource can trigger earlier syncs. Increase this interval if a provider limits requests. |
| `LYRA_CAPTCHA_PROVIDER` | no | `none` (default), `turnstile`, `hcaptcha`, `recaptcha`, or `recaptcha-v3`. Optional login/bootstrap captcha. |
| `LYRA_CAPTCHA_SITE_KEY` / `LYRA_CAPTCHA_SECRET` | when a provider is set | Site key + secret for the chosen provider. The host must reach the provider's verify API (skip for LAN-only/offline). |

Captcha can also be managed at runtime in Settings → Security → Login
Captcha (per-provider key pairs, secrets encrypted under the master key);
a saved setting overrides these env vars.

Then:

```bash
docker compose up --build -d
curl -s http://127.0.0.1:3000/health
```

Data persists in the `lyra-data` volume (`/data` in the container → SQLite by default).

### Delayed incoming mail

Open **Sync details** beside the refresh button and check the account's last successful sync. For a failed sync, look under **Settings → Accounts → View error log**. Repeated failures increase the retry delay to a maximum of one hour.

If a page reload reveals mail that was already synced, check that the reverse proxy passes `/api/v1/sync/events` through without buffering. The stream sends keepalive comments even when the inbox is idle. If only mail filed outside INBOX is delayed, check the fallback poll interval. IMAP IDLE watches INBOX only. Each poll starts a job when the account is eligible, so the interval does not guarantee a delivery deadline.

### SQLite vs PostgreSQL

- **SQLite (default):** simplest single-box install. `DATABASE_URL=sqlite:/data/lyra.db`
- **PostgreSQL:** recommended for production instances. Add to `.env`:

  ```bash
  PW=$(openssl rand -hex 24)
  printf 'POSTGRES_PASSWORD=%s\nDATABASE_URL=postgres://lyra:%s@postgres:5432/lyra\n' "$PW" "$PW" >> .env
  ```

  Then drop a `docker-compose.override.yml` next to the compose file (server-local,
  not committed — keeps the checkout clean for `git pull`):

  ```yaml
  services:
    postgres:
      image: postgres:16-alpine
      environment:
        POSTGRES_USER: lyra
        POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD in .env}
        POSTGRES_DB: lyra
      volumes:
        - lyra-pg:/var/lib/postgresql/data
      healthcheck:
        test: ["CMD-SHELL", "pg_isready -U lyra -d lyra"]
        interval: 5s
        timeout: 3s
        retries: 10
      restart: unless-stopped

    lyra:
      environment:
        DATABASE_URL: ${DATABASE_URL:?set DATABASE_URL in .env}
      depends_on:
        postgres:
          condition: service_healthy

  volumes:
    lyra-pg:
  ```

  `docker compose up -d` starts Postgres, waits for readiness, and Lyra runs
  the Postgres migrations on boot. Switching from an existing SQLite install
  starts a **fresh database** (re-create the user, re-add mail accounts); the
  SQLite volume is untouched — removing the override and resetting
  `DATABASE_URL` rolls back to it.

The same migrations run on both backends.

### Login captcha (optional)

A captcha can protect login and first-time bootstrap on public hosts.
Supported providers: Cloudflare Turnstile, hCaptcha, Google reCAPTCHA v2
(checkbox) and v3 (invisible, score-based). Off by default — set in `.env`
(see `.env.example`):

```bash
LYRA_CAPTCHA_PROVIDER=turnstile
LYRA_CAPTCHA_SITE_KEY=your-site-key
LYRA_CAPTCHA_SECRET=your-secret
```

Both the **browser** and the **Lyra server** need outbound HTTPS to the
provider's endpoints. Pure LAN or offline installs should leave captcha
disabled (`LYRA_CAPTCHA_PROVIDER=none` or unset). Settings → Security →
Login Captcha can manage providers at runtime and overrides the env config.

### HTTPS

Lyra does not terminate TLS itself — put a reverse proxy in front of port 3000.
**Do not expose the app plain-HTTP on the public internet**: sessions are bearer
tokens, and mail account credentials are only encrypted at rest after they
reach the server.

#### Option A — Caddy (automatic certificates)

`Caddyfile`:

```caddyfile
mail.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

Caddy obtains and renews Let's Encrypt certificates automatically. Point your
domain's DNS at the box, install Caddy, done. Set
`LYRA_PUBLIC_URL=https://mail.example.com` in Lyra's `.env` so OAuth redirects
and absolute URLs match.

#### Option B — nginx + certbot

```bash
sudo certbot --nginx -d mail.example.com
```

```nginx
server {
    server_name mail.example.com;
    listen 443 ssl http2;
    ssl_certificate     /etc/letsencrypt/live/mail.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/mail.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;

        # SSE (sync event stream at /api/v1/sync/events): disable buffering
        # and raise read timeouts, or events stall behind the proxy.
        proxy_buffering off;
        proxy_read_timeout 3600s;
    }
}
server {
    listen 80;
    server_name mail.example.com;
    return 301 https://$host$request_uri;
}
```

#### Notes

- Both examples must proxy **upgraded/streamed** responses untouched — the SSE
  endpoint is long-lived; buffering proxies will appear to "hang" sync updates.
- Keep `LYRA_PUBLIC_URL` set to the public HTTPS URL (required at boot).
- Sessions are bearer tokens in kv (memory or Redis). They are not
  cookie-signed; `SESSION_SECRET` is unused.

## Alternative: install script (Linux + systemd)

```bash
cd backend && cargo build --release && cd ..
sudo ./scripts/install.sh
```

See the unit `lyra.service` and `/etc/lyra.env`.

macOS/Windows: use Docker Compose.

## Outbound connectivity

Remote media, BIMI evidence and ICS subscriptions connect directly to validated public addresses. These requests bypass system HTTP proxy settings so the host cannot be resolved again by an intermediary. Deployments that require an egress proxy should expect these features to be unavailable when direct connections are blocked.
