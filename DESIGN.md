---
version: alpha
name: Lyra
description: A self-hosted mail client with a quiet inbox and an uncluttered reading pane.
colors:
  ink: "#1c2838"
  primary: "#0b6183"
  paper: "#ffffff"
  sidebar: "#f4f7fa"
  selected: "#dcecf5"
  border: "#dfe5eb"
  muted-foreground: "#586879"
  unread: "#117ca7"
  ok: "#1f8a65"
  destructive: "#cf2d56"
---

# Lyra design guide

The inbox should make it easy to scan many messages. The reader should give one message room. Preserve the user's pane sizes and scroll position when switching between the two.

## Identity

![Lyra monogram](frontend/public/favicon.svg)

Use the vermilion L on its own for the favicon and beside the wordmark in navigation. Sign-in uses a single column with the wordmark and outlined fields. Keep the interface free of background illustrations.

## Typography

Use Inter Tight for the wordmark, folder title and message subject. Use Inter for controls, the list and plain text. Use tabular numerals for timestamps. Chinese text uses system sans-serif fallbacks. Preserve sender formatting in HTML mail.

## Surfaces and controls

Use [the CSS tokens](frontend/src/index.css) for both themes. Keep the folder sidebar cool gray and use blue for active folders, unread dots and focus. Pair unread dots with heavier text and an accessible label. Reserve amber for stars in the message list.

The desktop inbox has aligned sender, subject, attachment and date columns. Checkboxes select conversations independently of the reader. The optional reading pane and mobile use stacked rows with day headings. Preserve list scroll when opening and closing a message.

Keep buttons lightly outlined and underline the active mail filter. Give keyboard focus a visible edge and localize accessible names. Honor reduced motion. Wrap long subjects and unbroken strings in the reader. Truncate only in compact lists.

## Review

Check the sign-in, empty inbox, message list, single message and thread in both themes, English and Chinese. Include a narrow phone, a resized reader and a keyboard-only pass through the drawer. Use sample mail and avoid private data in screenshots.

[Visual identity and assets](docs/specs/2027-01-01-lyra-visual-identity-spec.md) · [Component examples](DESIGN.json) · [Archived external design reference](docs/design-references/cursor.md)
