# Features

eterea imports X bookmarks from CSV, JSON or an X archive `.zip` directly, keeps
them in SQLite, and reads the archive with a GPU-drawn desktop shell. Everything
below runs against the local archive: there is no account, no sync and no
server. Keys named in the list are the defaults from the
[shortcut sheet](../README.md#shortcuts); the command palette (`:`) exposes the
same actions.

- Imports CSV, JSON and X archive exports, one file or many, by picker or drop.
  Preview before write; a duplicate tweet URL is not re-inserted, but a richer
  source still backfills media, quotes, links, tags and the account's current
  name and avatar for it.
- Searches text, names, handles and tags over SQLite FTS5. The feed, and with it
  every search result, pages in as you scroll, so the whole archive is reachable
  rather than a demo cap. Author and topic lists filter and page the same way,
  with an inline filter field (`/` while the list is open). The search field
  accepts a small additive syntax: `"a phrase"`, `-excluded`, `OR` (or `|`
  between terms), and `field:value` for `text:`/`body:`, `note:`, `author:`,
  `tag:`, `quote:`, `alt:` and `link:`/`url:`. A bare term is a prefix match;
  common English stopwords are not required when other terms are present, and a
  query of three or more bare terms finds posts that miss one of them, with
  full matches ranked first. Two-word queries still require both terms, and
  quoted phrases and field filters are always required.
- Loads avatars and media automatically for the visible archive, at the best
  rendition, and decodes photos at their on-screen size instead of full
  resolution. A byte budget keeps the decoded working set bounded while
  scrolling (the lightbox asks for original pixels only when zoomed in), so a
  long session stays flat instead of pinning every image it has ever shown.
  Portraits resolve per account: the
  newest known avatar is shown everywhere, with older renditions as fallbacks
  when X has deleted the current one. Images and video files are cached
  outside SQLite; the cache can be measured and cleared in settings. The media
  queue retries keys that arrive while it is full instead of dropping them.
- Renders X media carousels up to 20 items, with a lightbox across the whole set.
  Tweet and quote URLs are removed from the reading surface; external links keep
  their display URL and quotes show as cards.
- Plays progressive MP4 video from the persistent cache with `ffmpeg`, with
  `ffplay` audio when unmuted. Sound starts off; `m` toggles it. Sound and
  picture stay on one timeline across pause, resume and loops, and leaving the
  video (back to the feed, closing the lightbox, another post) stops both.
- Edits tags and deletes posts from the viewer. Marks read or unread, selects a
  page or the whole matching archive, and applies tags, deletion, read or unread
  to the selection.
- Keeps the last five import, delete and tag actions in History. The newest can
  be undone from its exact before-state; older actions stay visible with detail.
- Repairs missing media and quotes on demand: posts imported from a text-only
  export can be filled in from the public embed payload X serves for embedded
  posts (media list, quoted post, expanded links, hashtags, current author
  name/avatar). Opt-in via the `repair media` palette command; the footer shows
  a slim progress bar, `cancel` (or the palette's `cancel repair`) stops it, and
  `esc` keeps doing normal navigation. Deleted and protected posts are skipped,
  media bytes still fill the normal cache when shown, and the pass remembers the
  posts it has checked (schema v8): running it again visits only unchecked posts
  and reports "nothing to repair" when there are none.
- Exports the archive, the current filter or the selection as CSV or JSON, with
  round-trippable nested data.
- Keeps quotes, favorites, media metadata, an interactive tag graph with persisted
  colors, and a calendar month.
- Imports honestly: the X archive `.zip` is read entry by entry, real progress
  shows while files are read and posts saved, `esc` cancels before the write,
  each file in a batch is reported separately (parse failures do not abort the
  rest), and the dry-run duplicate estimate uses exactly the insert's rules.
- Reconstructs threads when the export carries conversation ids (X API v2
  `conversation_id`) and shows the whole thread in detail, oldest first, with the
  opened post highlighted. Archives imported from text-only CSVs carry no
  conversation ids, so the thread view appears only for sources that included
  them (X API v2/archive JSON); filling them in for older archives would need the
  official API with your token, which eterea does not implement.
- Opens media in a lightbox with a `n / m` count, pointer and mouse-back paging,
  wheel/`+`/`-`/`0` zoom from fit to 3×, and video scrubbing with `,`/`.` (±5s,
  restart-at-offset) with a live position/duration readout.
- Loads media only for rows that are actually visible (scrolling loads more) and
  resumes interrupted video downloads with HTTP ranges instead of restarting.
- Shows saved images as a colour wall (`gallery` in the nav and the palette): a
  model-free pass decodes a thumbnail of each image and stores a chroma-weighted
  hue in Lab. The hue-ordered list is one stream packed into columns, so scrolling
  walks the spectrum; a spectrum rail on the right edge seeks anywhere in it
  and reads out the hue under the pointer. Tiles keep their real aspect ratio (recorded from the decode
  when the import carried none); five columns by default, 3-8 from the band's
  ruler or `[`/`]`, and three orders (hue up, hue down, lightness) from the
  band or `s`, both persisted. `j k h l` move, `↑ ↓` scroll by a page, `f`
  opens an image filter that ranks the wall's own pictures (type, enter keeps,
  esc clears; a chip shows the active query), Enter opens the post with its
  media in the lightbox, and back returns to the same scroll and selection.
  Tiles are served from a bounded wall-thumbnail store, so a screen is ready in
  about a millisecond instead of decoding post-sized sources.
  `eterea-cli media-index` fills the palettes from already-cached images;
  `--fetch` opts into downloading the rest, and `media-thumbs` prebuilds the
  wall thumbnails from the vault.
- Shows a filter bar above the feed: all, favorites, unread, media and each
  saved search as a chip, with `save view` when anything is filtered; the
  active filter is underlined and pressing it again clears it. Compose query,
  tags, author, date, read/favorite and media facets into one predicate, save
  it under a name, and remove individual facets from the chip line.
- Groups settings into appearance, archive, maintenance, media and about:
  backup now/list/restore, export, trash (open, restore last deleted, empty),
  integrity check, reload, cache, repair media and availability check are all
  mouse-reachable buttons, with the palette as a shortcut over the same
  commands.
- Flags posts that X reports as gone: a quiet “no longer available on x” line in
  the feed and detail (with an explanation that the tweet was deleted, protected
  or its account no longer exists). The opt-in `check availability` pass fills
  those flags and can be cancelled; a later successful check clears them.
- Highlights search terms in the feed body with a pale lavender mark, and opens
  the trash (`trash`) to list recoverable deletes by author with selective
  restore or a two-step empty; restoring a backup asks for confirmation.
- Curates tags in the tag sheet (`t`, or `tags` in the actions list): pressing a
  tag renames it everywhere it is used (merging into an existing tag folds both
  together, with autocomplete), `×` removes it from the post, and
  `prune unused tags (n)` removes tags no post uses. Per-tag colours can be reset
  to their seeded colour from the graph's colour panel.
- Suggests tags while the tag sheet is open, and never applies one on its own:
  body hashtags the post does not carry come first (accent), then tags of the
  posts closest to it in the text index (muted, weighted by similarity). A press
  adds exactly that tag; the suggestion disappears once used. Settings →
  maintenance → `hashtags | bridge into tags` (palette `sync hashtags`) turns
  every body hashtag in the archive into a tag in one idempotent pass, reusing
  existing names case-insensitively and rebuilding the search document.
- Searches images by description in semantic builds: the query is embedded with
  SigLIP 2 and fused with the keyword and text-vector rankings, so a post can
  surface by what its image shows even when no word matches, and a card whose
  image rank beats both text ranks says `matched by image`. The ~394 MB export
  is a one-time install: `eterea-cli model-install` (or
  `scripts/install-semantic-model.sh`) downloads the three pinned SigLIP files
  and the three EmbeddingGemma text-tower files with SHA-256 checks, and
  Settings offers the same install per model (`search model`, `text model`)
  when one is missing. The image index is built with `eterea-cli media-embed
  --fetch`; a missing export silently skips its ranking instead of breaking
  the feed.
- Keeps images offline: every image the app fetches is stored permanently in a
  vault beside the archive, never evicted, so the feed, detail and wall still
  render without a network. The bounded cache stays a fast layer and its `clear`
  never touches the vault. `eterea-cli media-vault --fetch` preloads the rest of
  the archive (`--adopt-cache` moves the old cache in, `--verify` re-reads every
  entry), and Settings → media shows `offline  N images · size` with a two-step
  clear. The vault covers images, avatars and video posters; video playback keeps
  its separate bounded cache.
- Lets you read in order: `cmd-n` / `next unread` opens the next unread post and
  marks the current one read; when the view runs out it switches to the unread
  filter and starts again.
- Keeps private notes: `n` (or `edit note`) opens a note editor for the selected
  post; notes appear in the detail view, search across them, and round-trip
  through CSV/JSON exports.
- Makes deletes recoverable: every delete keeps a full snapshot in a bounded
  trash (`restore last deleted` in the palette), and undo (`u`) walks back
  through recent actions instead of stopping at one.
- Protects the archive: a consistent copy is written before every migration
  pass (the newest five rotate), `backup now` makes a manual copy, a palette
  `check integrity` runs SQLite's integrity and foreign-key checks, and
  `restore backup` validates a chosen copy byte-for-byte before replacing the
  live archive page-wise.
- Browses the archive on a calendar: month grid with a selected-week rule and
  per-day marks, a year overview of twelve month plates whose dots shade with
  saved-post density, `‹ ›` month chevrons, `[`/`]`, `t` for today and `y` for
  the year view.
- Remembers the window's size and position, refuses a second instance on the
  same profile, writes `settings.json` atomically, and shows the database path,
  backup count, tool availability and a retry for media that hit a transient
  network failure.
- `g g` / `G` jump to the top/end of the feed, a visible `filtered: …` line
  says when a filter is on and offers `clear`, and `retry media` re-requests
  images that failed for network reasons.
- Switches between system, light and dark appearance, three text sizes, automatic
  or on-demand media, and system or reduced motion. Preferences persist.

The evidence behind these claims is the workspace test suite and the
[`headless UI matrix`](verification/ui-harness.md); it is runtime validation,
not proof. Feature depth is also listed as a backlog in the
[2026-11-17 critical audit](audit/2026-11-17-critical-audit.md).
