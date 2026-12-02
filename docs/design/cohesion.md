# Cohesion: one app, every feature with a visible home

Status: slices 1 and 2 shipped (2026-12-01); the inventory below is the agreed
order of work. The rule for every change in this pass:

> A feature that only exists behind `:` is not a feature yet. Every capability
> has a visible, mouse-reachable place where a reader would look for it; the
> command palette and keys stay as accelerators over the same actions, never as
> the only entrance.

Nothing new is added in this pass. The work is moving what already exists into
one surface, and removing the places where two surfaces disagree.

## Shipped so far

* **Feed filter bar** (slice 2): `all`, `favorites`, `unread`, `media`, saved
  searches, `edit` and `save view` as visible chips above the list; the palette
  commands remain shortcuts. The per-facet removable chips stay for query, tag,
  author and date.
* **Settings split** (slice 2): appearance / archive / maintenance / media /
  about sections, scrolling, with the archive and maintenance commands as
  buttons and the cache under media. Palette entries stay as accelerators —
  the earlier plan to delete them was wrong: both surfaces run the same
  requests, and the `actions` list stays a complete index.

## Shipped in the first slice

* **`actions` in the footer** (every route): opens the full command list with
  the mouse. The palette (`:`) is the keyboard shortcut to the same list. This
  is the index of the app, always visible, never a hidden mode.
* **The wall is a route in the nav** (`gallery`) with its own band for order and
  columns; its features no longer need the palette.
* **Delete is a first-class action everywhere it makes sense** (feed, detail,
  wall), with a confirmation that names the post.
* **Archive changes refresh every view at once**; see
  [`../audit/2026-12-01-state-refresh.md`](../audit/2026-12-01-state-refresh.md).

## Inventory: where each palette command belongs

| Command | Today | Home it moves to |
|:---|:---|:---|
| feed, authors, topics, gallery, graph, calendar, import, history, settings | palette + nav | nav (done) |
| favorites, unread | palette | feed filter chips under the header, always visible |
| saved searches, save search, add tag filter | palette | feed filter row: saved searches as chips, "save this view" beside them |
| clear filter | palette | the filter chip row itself (an × on the active chip) |
| favorite, copy link, open on x, load media, retry media | keys + rail | the post rail on hover/focus (already), plus the detail header |
| edit note, tags, rename tag, prune tags | palette / `t` | the post rail and the tag sheet: rename and prune belong in the tag sheet, not the palette |
| trash, restore last deleted, empty trash | palette | Settings → Archive (with counts), and the delete confirmation's "undo" line |
| backup now, list backups, restore backup, check integrity | palette | Settings → Maintenance, each a button with its last result |
| repair media, cancel repair, check availability | palette | Settings → Media (with the progress line that already exists in the footer) |
| export | palette | a visible `export` action in Settings → Archive and in the selection bar |
| semantic search | palette (feature build) | the search field's mode toggle, beside the query |
| reload, cancel repair | palette | contextual: reload in the footer only while a view is stale; cancel on the progress row |

## Mouse-first rules

* No hover-only action: every rail action is also in the detail header and the
  actions list.
* Every overlay closes by clicking outside it (already true) and states what it
  will do with names, counts or a snippet.
* The footer is the permanent, quiet index: `actions` and `keys`. No new
  permanent hints.
* Filters are chips, not commands: a filter you cannot see is a filter you
  forget you applied.

## Next slices, in order

1. Feed filter chips (favorites, unread, media, saved searches, clear).
2. Settings split into Archive / Maintenance / Media, with the destructive
   actions behind their existing confirmations.
3. Tag sheet owns rename and prune; the palette row goes away.
4. Search field gains the semantic toggle (feature build only).
5. Remove the now-duplicated palette rows as each home lands; the actions list
   keeps everything reachable while the homes are built.

Each slice is proven the same way: data-layer integration test, headless
capture for the surface, and the 130-case matrix regenerated with a mechanical
diff check that only the intended text/nodes changed.
