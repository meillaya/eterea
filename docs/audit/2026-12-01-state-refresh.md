# Audit: archive mutations versus what the screen shows

Date: 2026-12-01. Status: **fixed and proven**. Triggered by a reported bug:
"after deleting a post it still appears in the feed/gallery/graph/calendar
unless I restart".

## What was wrong

The shell kept several snapshots of the archive (`posts`, the wall, the graph,
the calendar, author/topic pages, stats, the newest month) and refreshed them
from each mutation handler by hand. That worked for the two views someone had
tested at the time (feed, graph/calendar) and silently missed everything added
later. Measured before the fix:

| Mutation | feed | wall | graph | calendar | authors/topics | stats |
|:---|:---|:---|:---|:---|:---|:---|
| delete one post | reload (forced to feed) | **stale** | reload | reload | **stale** | **stale** |
| bulk delete | reload (forced to feed) | **stale** | reload | reload | **stale** | **stale** |
| delete from the wall | wrong target | **stale** | reload | reload | **stale** | **stale** |
| import | **not refreshed** | **stale** | reload | reload | **stale** | **stale** |
| tag edit / rename / prune | local only | n/a | reload | reload | **stale** | **stale** |
| favourite / read | local only | n/a | n/a | n/a | **stale** | **stale** |
| restore trash / undo / backup restore | **not refreshed** | **stale** | **stale** | **stale** | **stale** | **stale** |
| repair media / availability | **not refreshed** | **stale** | n/a | n/a | n/a | n/a |

Three specific defects were behind the report:

1. **The wall was never invalidated.** It was added after the refresh rules and
   no handler knew about it.
2. **`d` was bound in the detail route only.** From the feed or the wall the key
   did nothing (the wall then reported "nothing to delete"), and the confirm
   panel said only "delete this post?" with no context.
3. **Delete forced `route = Feed`.** Deleting from the wall or a detail opened
   from the wall threw the reader out of the wall, and the in-memory page could
   still hold the deleted row.

## The fix

One owner of invalidation, `State::forget_derived`, and four intent methods that
every mutating response calls exactly one of:

| Method | Meaning | Derived caches | Route on screen |
|:---|:---|:---|:---|
| `archive_removed` | rows deleted (the feed pruned its own page) | all dropped | reloads unless feed |
| `archive_added` | rows added (import, restore, undo, backup) | all dropped | reloads from the top |
| `archive_edited` | a row changed (tags, note, favourite, read) | graph/aggregates dropped, wall kept | reloads graph/calendar only |
| `archive_media_changed` | media repaired | all dropped | wall reloads |

`forget_derived` drops the wall (remembering the selected media id so the same
tile is reselected), the graph, the calendar and its month cache, author and
topic pages, stats and the cached newest month. Only the route on screen asks
for data again, so an off-screen view costs nothing.

Delete now stays where the reader is (`leave_detail` steps out of a detail whose
post is gone, and only if it was open), `d` works in feed, detail and wall, and
the confirmation names the post (`@handle · date — opening words`).

## Proof

* **Data layer**: `services::app::tests::deleting_a_post_removes_it_from_every_derived_view`
  deletes a post from a three-post archive and asserts the wall, feed total,
  graph tag count and calendar day count all drop.
* **UI layer, shell scripted** (real 12,270-tile archive):
  * feed → detail → `d` → confirm: the bookmark row and its media rows are
    gone from SQLite, the route returns to the feed, and the post's text is
    absent from the captured tree.
  * wall → `d` → confirm: the bookmark and media are gone, the wall stays on
    screen, and the analysed count drops by exactly the post's media count
    (12,270 → 12,269).
* **Regression**: full test suite, clippy, and the 130-case headless UI matrix.
