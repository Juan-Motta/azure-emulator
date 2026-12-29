# Azemu portal design

Azemu is a local resource explorer. A user should be able to identify the active service, find a resource, inspect its data and act on it without relearning the interface. Keep the compact hierarchy of an Azure console. Use the content, not decoration, to distinguish screens.

This is the design contract for the portal explorers and future services. Use the [regression checks](#regression-checks) when changing shared controls. They verify specific behaviors, not full WCAG compliance.

## Start with the existing shell

1. Use the [shared layout](index.html): top bar → service navigation → breadcrumb → resource title → commands → optional query or filters → data → pagination.
2. Reuse [the stylesheet](styles.css), [controls and dialogs](ui.js), [navigation and paging](app.js) and [translation helpers](i18n.js). Extend the existing pattern when the task is the same.
3. Show only services that are enabled. Derive status, counts and endpoints from actual responses. A new service needs an icon, a resource list and actions, not a separate dashboard.

### Visual hierarchy

| Area | Rule |
| --- | --- |
| Header | One solid blue, 56 px high. Product on the left; local context, language, theme and Connections on the right. No promotional copy or extra action bar. |
| Navigation | 250 px at desktop widths. Show account context, services, the active service's resource tree and local endpoints. Keep the active service visible. |
| Selection | Use a quiet tinted background, semibold text and `aria-current="page"`. Indent children by 28 px and use a lighter surface for the current child. **No left stripes, inset bars, tree rails, connector lines or decorative dots.** Keyboard focus is a separate, visible outline. |
| Main area | One heading and one working surface. Use the breadcrumb for location, the heading for the current resource, and the data grid for comparison. Do not repeat the title in a card. |
| Commands | One primary action per task. Creation on the left, related actions beside it, search on the right. Keep Refresh and Reset secondary. Hide actions that do not apply. Disable actions that are temporarily unavailable. |
| Details | Inspect or edit in a single right-hand dialog. Show the resource name and relevant identity fields, then inputs, validation and actions. No nested dialogs or stacked floating panels. |
| Footer | Count on the left, Previous and Next on the right. Say “on this page” when the total is unknown. Never imply that a peek is the queue length. |

## Visual language

Use semantic CSS variables, not screen-specific color copies. [The root tokens](styles.css) are the source of truth for values; change both themes together. Do not duplicate a parallel palette in JavaScript.

| Role | Tokens or scale |
| --- | --- |
| Surfaces | `--canvas` behind the workspace, `--paper` for the working area and dialog, `--nav` for quiet headers, code and filter groups. |
| Text and states | `--text` for content, `--sub` for context, `--blue` for links and actions, `--deep` for emphasis and focus. Use `--selected` and `--hover` separately. |
| Controls | `--top` for the header and `--brand` for primary actions. Use `--field` for input boundaries, not `--rule`, which is for separators. Reserve danger colors for destructive actions and errors. Use text or an icon as well as color. |
| Type | Segoe UI with system fallbacks. Body 14 px/1.5, table text and navigation details 13 px, secondary metadata 12 px, section titles 19 px, page title 26 px (23 px compact). Use sentence case. Reserve monospace for code, JSON, identifiers and ports. |
| Spacing | Start with 4, 8, 12, 16 and 24 px. Align related text and controls. Desktop main gutters 28 px; compact gutters 15 or 10 px. Preserve room for Spanish labels before truncating text. |
| Shape and depth | Controls use `--radius` (8 px), the main surface and desktop dialog use `--panel` (15 px). Use a subtle shadow for elevation, not for selection. A field, cell, label or icon does not need its own card. |
| Icons | Reuse the inline SVG symbols. Use 18 px line icons for commands, 21 px service glyphs in navigation and 34 px beside the title. Keep the same symbol for the same operation. Hide decorative SVGs from assistive technology. |

**Restraint test:** if removing a visual element changes neither the information, the available action nor the current state, remove it. Avoid gradients on chrome, glass effects, glowing borders, decorative badges, oversized headings, emoji controls, repeated cards, fake metrics and marketing-style empty states. The moving highlight on loading rows is a functional exception, not a surface style.

## Lists, editors and data integrity

- Use a semantic table for comparable resources. Keep headers aligned with cells, the primary identity first and actions last. Target 42 px headers and 48 px rows; allow growth for content and zoom. Make the primary identifier a real button or link, not a click handler on the row.
- Keep the smallest set of fields that **uniquely identifies** the target. Show a blob path, queue message identity, both Table keys, Cosmos ID and typed partition key, or a Service Bus topic and subscription. Distinguish active and dead-letter views. Two identical IDs in different partitions must be distinguishable in action names and confirmations.
- Keep row actions available without hover. Order actions consistently: inspect/edit, download or copy, then delete. Do not color the entire toolbar red. Confirm destructive operations with the target and consequence, including cascading deletion.
- Preserve whitespace, Unicode, types, large integers and raw values when viewing or copying. Render untrusted text as text, never HTML. Ellipsis is for previews only; make the full value available. Do not expose credentials by default.
- Keep custom SQL results read-only. Do not infer edit identity from a projection. Use the original ETag, parent identity or receipt where required. On conflict, retain the draft and offer a clear recovery path. Never silently retry against a replacement resource.

## Interaction states and motion

| State | Expected behavior |
| --- | --- |
| Loading | Mark the active request busy and provide localized status text. Keep the toolbar and table headings stable. After 180 ms show five neutral, non-interactive placeholder rows below the header. Hide them from the accessibility tree. Do not delay real results to finish an animation. |
| Ready | Only the current view may replace rows or clear busy state. Do not steal focus on a background response. Never use a timer to simulate progress. |
| Empty | Distinguish a new collection, no filter matches and a page with more data. Explain the next action in one sentence. If a continuation exists, keep Next available even on an empty page. |
| Error | Remove the skeleton, identify the affected task and describe recovery. Keep useful protocol codes. Announce the error once. Preserve entered values and place focus where recovery starts. |
| Saving | Prevent duplicate submission. Do not show success until the service confirms it. On success return focus to the invoking control, updated row or nearest logical alternative. |

Use opacity and small transforms only: hover about 140 ms, navigation and list entry 160–170 ms, dialog entry 200 ms. No bounce, staggered rows, looping decorative motion or animated layout dimensions. The 1.45 s shimmer runs only while loading. Under `prefers-reduced-motion: reduce`, show static placeholders after the same delay and remove movement and fades. Focus indicators appear immediately.

## Themes, language and accessibility

- **System** follows the OS live. **Light** and **Dark** override it. Theme changes must not reload data or clear edits. Persist only the preference in `azemu.theme`. Check text, controls, hover, selection, errors, disabled states, focus and dialogs in both schemes.
- **English / Español:** respect `azemu.language` before browser language. Select Spanish for Spanish locales, otherwise English. Set the document language. Preferences are local to the browser origin, including the port. A storage restriction must not prevent browsing.
- Translate static text, placeholders and accessible names explicitly. Use the local translator for dynamic UI copy. Translate complete messages where word order or plural forms change. Never translate resource names, user properties, messages, SQL, connection strings or protocol codes. Never use translated text as an internal selector or identity.
- Switching languages must preserve the current route and unsent work, or ask before discarding a draft. Do not persist document bodies or SQL in preference storage.
- Use native controls and visible labels. Every icon-only action needs a localized accessible name. Preserve logical Tab order, a visible 2 px focus outline and Escape to close menus and dialogs. Keep focus inside an open modal. Restore focus after changes to the DOM, not before replacing the target.
- Target [WCAG 2.2 AA](https://www.w3.org/TR/WCAG22/): text contrast at least 4.5:1 (3:1 for large text), and 3:1 for essential control outlines and indicators against adjacent colors. Measure actual rendered pairs, including hover and dark filter panels. Do not rely on shadows or placeholder text to identify fields.

## Responsive behavior

| Width | Adaptation |
| --- | --- |
| Above 960 px | Persistent navigation, full header, inline filters where space allows. |
| 960 px and below | Navigation opens from the menu. Focus the active service and return focus to the menu on Escape. Hide redundant header context first. |
| 620 px and below | Wrap controls, use full-width filters and full-screen dialogs. Compact language and theme controls retain accessible names. Keep identity and actions; hide secondary columns only when details remain reachable. |
| 420 px and below | Tighten gutters rather than reducing type or touch targets. Below 360 px Connections can become icon-only. |

At 320 CSS px and browser zoom, no page-level horizontal scrolling or clipped commands. A genuinely wide table may scroll **within the grid**. Preserve access to both keys and destructive actions. Use at least 24 × 24 CSS px targets, with 36–40 px preferred for frequent actions.

## Before merging a visual change

- [ ] Compare the same task across Blob, Queue, Table, Cosmos and Service Bus. Check long names, repeated IDs across partitions, empty results, errors and confirmations.
- [ ] Exercise English and Spanish, both explicit themes and a live system theme change. Verify reload, unsent input and copy fidelity.
- [ ] Check desktop, 320/390 px mobile, keyboard-only use, focus recovery, reduced motion, slow and failed responses, and the absence of selection stripes.
- [ ] Run the [portal checks](README.md#development) with and without Cosmos and Service Bus. Use the existing benchmark for changes to rendering or data loading. Compare equivalent fixtures; DOM-ready time is not animation completion.
- [ ] Prefer CSS and the existing modules. No remote fonts, runtime UI dependencies, polling for visual effects or per-row animation timers.

## Regression checks

Run the [Chromium scenarios](tests/portal.cjs) with and without Cosmos and Service Bus as described in [Development](README.md#development). Use a fresh profile and synthetic data.

| Exercise | Expected result |
| --- | --- |
| Type a prefix, Table keys or a SQL statement without submitting it. Switch English → Spanish → English. | Language and accessible labels change in place. The route, account and draft stay intact. The view may fetch the applied query again, but the draft must not enter requests, history or preference storage. |
| Switch language after another client empties the last page of documents or entities. | Return to page one with the unapplied SQL or row filter intact. |
| Submit duplicate or stale Cosmos data with the keyboard. Correct the JSON and save a valid edit. | A 409 or 412 retains the draft and focuses the editor. After save, focus returns to the refreshed list if the user has not already moved on. Enter reopens the row. |
| Open two documents named `order-1` in different partitions. | The visible ID stays unchanged. Open, Edit and Delete have distinct accessible names including the typed key. Verify both languages and the confirmation target. |
| Check the shared field border against both the input surface and the filter panel. | Minimum 3:1 on each side. Measured light: 3.72:1 and 3.53:1. Dark: 5.42:1 and 4.77:1. Recheck both pairs after palette changes. |
