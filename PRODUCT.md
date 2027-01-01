# Product

## Register

product

## Users

Self-hosters and privacy-conscious individuals who run Lyra on their own hardware (Docker Compose). Single-user today, multi-user-ready data shape. They connect real mail accounts (Fastmail, Outlook, any IMAP/JMAP provider) and work daily in the full-width inbox or with an optional reading pane. Bilingual: English and Chinese.

## Product Purpose

Lyra is a self-hosted mail **client** (not a mail server). Prefer JMAP, fall back to IMAP; send via SMTP. Everything the UI does goes through a client-agnostic `/api/v1`. Success looks like: a calm, fast, trustworthy daily mail home that you host yourself, with sync that is idempotent, resumable, and never leaks secrets.

## Brand Personality

Quiet, precise, crafted. No hype, no decoration without purpose. Three vermilion strokes form an L beside the Lyra wordmark. The tagline is “Mail you host yourself.”

## Anti-references

- Stock shadcn/ui mail example look (the v1 UI, judged too generic)
- Indigo/purple-blue SaaS palettes, gradient text, glassmorphism, glow
- Solid black or brand-colored CTA buttons
- Hero-metric dashboard templates and identical icon-card grids
- Nested cards, drop shadows, colored side-stripe borders

## Design Principles

- **Make status clear.** Use blue for unread mail and active folders, amber for stars, green for sync health and red for destructive actions.
- **Restraint is the brand.** Separate regions with fine rules. Use simple, lightly outlined buttons for primary actions.
- **Mail is home.** Dashboard and Settings are standalone destinations sharing one slim-nav shell; neither carries the mail sidebar.
- **Both themes, both languages.** Every screen ships in light + dark and en + zh; status colors stay constant across themes.
- **Hide the protocol.** IMAP/JMAP/OAuth complexity surfaces only where the user asks for it (Settings), never in the reading flow.

## Accessibility & Inclusion

WCAG AA contrast minimum. Visible focus indicators, logical tab order, 44px touch targets, `prefers-reduced-motion` respected. Chinese renders via system font fallbacks with equal care to metrics and truncation.
