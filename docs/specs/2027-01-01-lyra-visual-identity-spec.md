# Lyra visual identity and mail layout

This spec updates the brand, palette, sign-in and reading experience in the [v2 design](../superpowers/specs/2026-08-24-lyra-redesign-v2-design.md). See [DESIGN.md](../../DESIGN.md) for shared conventions.

## Identity

Three nested strokes form the initial L. The [master SVG](../../frontend/public/favicon.svg) is used directly for the favicon and in-app mark. Set the wordmark in bold Inter Tight. Keep sign-in focused on this signature, field labels and the action. Use a single column at all widths.

For installed icons, render the SVG on warm paper (`#f7f5ef`) at 192 and 512 px. Center a 148 px rendering on the 180 px Apple icon and a 370 px rendering on the 512 px maskable icon. Bump the shell cache version in `frontend/public/sw.js` when changing these assets.

## Mail

- Desktop starts with a full-width list. Search, application links and sync controls stay in the header. The sidebar holds Compose, unified folders, account trees and the account picker.
- Show a single line per conversation with columns for sender, subject and preview, attachment status and date. Keep thread counts beside the sender. Use blue dots and stronger type for unread mail. A gold star indicates any starred message. Identify the account when multiple accounts share the view.
- Selecting a checkbox, extending a range or selecting all visible conversations keeps the full-width reader closed. Use the column header area for bulk actions. Opening a row replaces the list with the reader. Back returns to the same list and scroll position.
- The reading pane button beside the filters toggles the resizable three-pane view. Store the choice in `lyra.readingPane` locally. Preserve split sizes under `lyra-mail` and two-pane sizes under `lyra-mail-wide`. Below 1024 px, use a navigation drawer and switch between list and reader. Both narrow lists use stacked messages with day headings.
- Give each thread one subject above the sender. Show the actual sender image when available. Omit the recipient line when the message has no To address.
- Keep archive, trash, move and snooze visible. Provide labeled reply, reply all and forward actions below the message and in the toolbar when the reader is at least 740 px wide.
- Use 15 px sans-serif text for plain mail and as a fallback inside the isolated HTML document. Preserve line breaks and wrap long strings. Respect sender styling in HTML messages.
