# Handoff: Atrium TV — Media Center + Emulator Frontend

## Overview
Atrium TV is a 10-foot (television) interface that treats video library content and emulated
console games as equal peers in one navigation model. This bundle covers four screens:
a home hub, a movies library grid, a show detail page with an episode list, and a games
library with an inline detail/save-state panel.

Input model is a controller or IR remote: D-pad focus traversal, A to activate, B to go back.
There is no cursor, no hover-dependent affordance, and no text field that isn't reachable by
directional focus.

## About the Design Files
The files in this bundle are **design references created in HTML** — prototypes showing the
intended look and layout, not production code to copy directly. The task is to **recreate these
designs in the target codebase's existing environment** (React, Vue, SwiftUI, a native TV
toolkit, etc.) using its established patterns, focus-management primitives, and component
library. If no environment exists yet, choose the framework most appropriate for a TV app
(spatial-navigation support matters more than anything else here) and implement the designs there.

The HTML uses inline styles exclusively and a custom `<image-slot>` element as an artwork
placeholder. Neither is a design decision — both are artifacts of the prototyping environment.
Replace `<image-slot>` with the real artwork component, and translate inline styles into the
codebase's styling system.

## Fidelity
**High fidelity.** Colors, typography, spacing, and sizing are final and specified exactly below.
Recreate the UI to match. What is *not* specified: motion, focus-transition animation, and
scrolling physics — the prototype is static. Those are the implementer's call, with guidance in
the Interactions section.

---

## Design Tokens

### Color
| Role | Value | Notes |
|---|---|---|
| Page background | `#100e0f` | Warm near-black. Main content surface. |
| Chrome / rail background | `#0b0a0a` | Left nav rail, one step darker than the page. |
| Panel background | `#191617` | Games-library detail panel. |
| Accent | `#153185` | Deep navy. Solid fills only (primary buttons, active chips, logo mark). |
| Accent — focus ring | `#3d60c4` | Lighter tint of the accent. Focus outlines only. |
| Accent — on dark text | `#9db2e8` | Lighter tint. Accent-colored text, icons, and small labels. |
| Accent surface (active nav) | `rgba(21,49,133,.42)` | Fill for the selected nav item. |
| Accent surface border | `rgba(61,96,196,.75)` | 1px border on the selected nav item. |
| Accent surface (selected row) | `rgba(21,49,133,.38)` | Fill for the focused episode row. |
| Accent surface border (row) | `rgba(61,96,196,.8)` | 1px border on the focused episode row. |
| Accent surface (badge) | `rgba(21,49,133,.45)` | Fill behind the platform badge ("SNES"). |
| Text — primary | `#f2efee` | Titles, active labels. |
| Text — high | `#e2dedc` | Unfocused grid item titles. |
| Text — secondary | `#cfcac8` | Body copy on the fanart hero (needs more weight over imagery). |
| Text — body | `#b8b1af` | Body copy, metadata on solid ground. |
| Text — muted | `#8e8785` | Counts, inactive nav labels, sub-metadata. |
| Text — faint | `#6d6665` | Utility hints ("A–Z jump: press ▲"), footer icons. |
| Text — on accent | `#ffffff` | Required. The accent is too dark for dark ink. |
| Divider — hairline | `rgba(255,255,255,.06)` | Nav rail right border. |
| Divider — panel | `rgba(255,255,255,.07)` | Panel left border; also neutral row borders. |
| Neutral button fill | `rgba(255,255,255,.07)` | Secondary buttons, sort control. |
| Neutral button border | `rgba(255,255,255,.14)` | Paired with the above. |
| Neutral chip fill | `rgba(255,255,255,.06)` | Inactive filter chips. |
| Neutral chip border | `rgba(255,255,255,.12)` | Paired with the above. |
| Neutral row fill | `rgba(255,255,255,.035)` | Unfocused episode rows. |
| Metadata pill border | `rgba(255,255,255,.26)` | "4K HDR", "PG-13" outline pills on hero. |
| Metadata pill border (over art) | `rgba(255,255,255,.3)` | Same pill on the brighter show-detail hero. |
| Key-hint border | `rgba(255,255,255,.2)` | A/Y/B key caps in the footer. |
| Progress track | `rgba(0,0,0,.5)` | Behind resume bars. |
| Avatar fill | `#2a2527` | Profile circle, home hub. |
| Avatar border | `rgba(255,255,255,.14)` | |
| Image-slot placeholder | `#221e20` | Prototype only — artwork replaces it. |

**Accent discipline.** `#153185` is dark enough that it reads as a surface, not a highlight.
Three rules make it work on a near-black ground and must be preserved:
1. Text on an accent fill is always `#ffffff`, never the page ink.
2. Focus rings use `#3d60c4`, not `#153185` — at 10 feet the raw accent disappears into the background.
3. Accent-colored *text* uses `#9db2e8`. `#153185` as type on `#100e0f` is unreadable and is never used that way.

### Gradients
Hero legibility scrims, both required over fanart:
- Horizontal (home hub): `linear-gradient(90deg,#100e0f 8%,rgba(16,14,15,.85) 42%,rgba(16,14,15,0) 78%)`
- Vertical (home hub): `linear-gradient(0deg,#100e0f 2%,rgba(16,14,15,0) 45%)`
- Full-frame (show detail): `linear-gradient(0deg,#100e0f 30%,rgba(16,14,15,.35) 62%,rgba(16,14,15,.55) 100%)`

Both hero scrims are `pointer-events:none` overlays stacked above the artwork.

### Typography
Family: **Archivo** (Google Fonts), weights 400/500/600/700/800. Fallback `system-ui, sans-serif`.

| Token | Size | Weight | Letter-spacing | Used for |
|---|---|---|---|---|
| Display | 78px | 800 | -.02em | Home hub hero title (line-height 1.02) |
| Display S | 72px | 800 | -.02em | Show detail title (line-height 1.03) |
| Page title | 58px | 800 | -.02em | "Movies", "Games" |
| Panel title | 42px | 800 | -.015em | Games panel game title (line-height 1.05) |
| Rail heading | 32px | 700 | -.01em | "Recently added", "Pick up a game" |
| Episode title | 30px | 600/700 | — | Episode names (700 when focused) |
| Button | 26px | 700 | — | Primary/secondary button labels |
| Stat value | 26px | 700 | — | "14h 20m", "Yesterday" |
| Subtitle | 26px | 500/600 | .02em | Clock, library counts, screen labels |
| Body | 25px | 400 | — | Synopsis copy (line-height 1.5) |
| Metadata | 24px | 500 | — | Year / runtime / rating row |
| Chip | 23px | 500/700 | — | Filter chips (700 when active) |
| Card title | 23px | 500/600 | — | Poster and boxart titles (600 when focused) |
| Episode body | 22px | 400 | — | Episode synopsis (line-height 1.45) |
| Card meta | 20px | 500 | — | Year · runtime under cards |
| Pill | 20px | 500/700 | — | "4K HDR", "SNES" |
| Eyebrow | 20px | 700 | .18em | "CONTINUE WATCHING" |
| Section eyebrow | 21px | 700 | .14em | "SAVE STATES" |
| Save-state label | 19px | 500/600 | — | "Slot 1 · 9:12pm" |
| Nav label | 17px | 500/600 | — | Rail labels (600 when active) |

**Floor: 17px.** Nothing smaller. The 17px nav labels are the only text under 19px and they sit
beside a 34px icon that carries the meaning. Body copy never goes below 22px.

### Spacing
Base unit 4px; the scale in use is 6 / 8 / 10 / 12 / 14 / 16 / 18 / 20 / 22 / 26 / 28 / 30 / 32 /
34 / 36 / 38 / 40 / 44 / 48 / 52 / 56 / 72 / 80px.

Screen-level constants:
- Content gutter: **72px** (home hub rails, movies, games)
- Content gutter, no rail: **80px** (show detail)
- Top padding: **56px**
- Nav rail width: **148px**
- Games detail panel width: **560px**

### Radius
| Value | Used for |
|---|---|
| 4px | Small metadata pills ("4K HDR") |
| 5px / 6px | Key-hint caps; NEW badge; platform badge |
| 8px | Episode stills, save-state thumbnails |
| 10px | Posters, boxart, secondary controls, sort control |
| 12px | Primary buttons, logo mark, panel screenshot |
| 14px | Episode rows |
| 16px | Active nav item |
| 999px | Filter chips |
| 50% | Profile avatar |

### Focus
There are no shadows anywhere in this design. Focus is the entire elevation system.
- Cards (posters, boxart, save states): `outline: 4px solid #3d60c4; outline-offset: 5px`
  (save-state thumbnails: `3px` / offset `3px`; home hub posters: offset `4px`)
- Rows and nav items: accent surface fill + 1px accent border (no outline)
- Chips and buttons: solid `#153185` fill with `#ffffff` label

Outline rather than border keeps the card from reflowing when focus lands on it. Preserve that —
a border-based focus treatment will shift the whole grid.

---

## Screens / Views

### 1. Home hub
**Purpose.** Resume whatever was last in progress, in one button press, without choosing a
section first. Secondary job: surface newly added movies and recently played games.

**Layout.** Two columns: the 148px nav rail (fixed), and a flexible content column.
The content column is a vertical flex: a 600px-tall fanart hero (fixed), then the rails block
(`padding: 0 72px`, `margin-top: -8px`, `gap: 34px` between rails).

**Nav rail** (shared across screens 1, 2, 4). Background `#0b0a0a`, 1px right border
`rgba(255,255,255,.06)`, `padding: 44px 0`, centered, `gap: 52px` between groups.
- Logo mark: 52×52, radius 12px, `#153185` fill, "A" at 30px/800 in `#ffffff`.
- Four items in a column, `gap: 12px`. Each is 112px wide, `padding: 16px 0`, `gap: 8px`,
  a 34px stroked icon over a 17px label. Stroke width 1.7.
- Active item: radius 16px, fill `rgba(21,49,133,.42)`, 1px border `rgba(61,96,196,.75)`,
  icon and label `#9db2e8`, label weight 600.
- Inactive: no fill, icon and label `#8e8785`, label weight 500.
- Items: Home, Movies, Shows, Games. Icons are line-drawn: house; film strip (rect with
  vertical perforation lines and a horizontal centerline); TV set (rect with antenna V);
  gamepad (pill with a D-pad cross left, two dots right).
- Search (magnifier) and Settings (gear) sit at the bottom via `margin-top: auto`, 32px,
  `#6d6665`, `gap: 36px`, no labels.

**Hero.** Full-width, 600px. Artwork layer, then the two scrims from Design Tokens.
- Top right (`top: 40px; right: 56px`, `gap: 28px`): clock "Fri 9:42" at 26px/600, then a
  52px avatar circle.
- Content block (`left: 72px; bottom: 72px`, `max-width: 760px`, `gap: 22px`):
  eyebrow "CONTINUE WATCHING" (20px/700/.18em, `#9db2e8`) → title "Hollow Signal" (78px/800) →
  metadata row → synopsis → button row.
- Metadata row (`gap: 18px`, 24px/500, `#b8b1af`): `2024` · `1h 58m` · `4K HDR` pill ·
  `PG-13` pill. The dot separators are literal `•` glyphs in `#4d4746`. Pills are 20px,
  `padding: 2px 10px`, radius 4px, 1px border `rgba(255,255,255,.26)`.
- Synopsis: 25px/400, `#b8b1af`, line-height 1.5, `text-wrap: pretty`.
- Buttons (`gap: 20px`, `margin-top: 8px`):
  - Primary "Resume 41:20" — `#153185` fill, `#ffffff` label 26px/700, `padding: 18px 38px`,
    radius 12px, a 24px white play triangle at `gap: 14px`.
  - Secondary "Details" — `rgba(255,255,255,.08)` fill, 1px `rgba(255,255,255,.16)`,
    `padding: 18px 34px`, radius 12px, `#f2efee` 26px/600.

**Rails.** Each rail: a header row (`align-items: baseline`, `justify-content: space-between`,
`margin-bottom: 20px`) with a 32px/700 title and a 21px/500 `#8e8785` count on the right, then a
horizontal track at `gap: 26px`.
- *Recently added* — "Movies · 214". Seven poster cards, each 222px wide, `flex: none`,
  `gap: 14px`: a 322px-tall 2:3 poster (radius 10px) over a 23px title. Card 1 is focused
  (outline, title `#f2efee`/600); cards 2–6 are `#b8b1af`/500; card 7 is at `opacity: .5` to
  signal the track continues off-screen.
  Titles: Nightjar, Foxglove, Salt & Iron, Wintering, The Long Falling, Kestrel, Amber Room.
- *Pick up a game* — "6 platforms · 341 titles". Four 222×140 landscape boxart tiles, radius 10px,
  no titles. Deliberately different from the poster rail: a second rail of identical cards would
  read as one long list.

---

### 2. Movies library
**Purpose.** Browse and filter the whole movie collection.

**Layout.** Nav rail + content column (`padding: 56px 72px 0`, `gap: 40px`): header row,
filter row, poster grid.

**Header.** `align-items: flex-end`, space-between.
- Left (`gap: 22px`, baseline): "Movies" 58px/800 + "214 titles · 38 unwatched" 26px/500 `#8e8785`.
- Right: "Sort" label 22px/500 `#8e8785`, then a control — `rgba(255,255,255,.07)` fill,
  1px `rgba(255,255,255,.14)`, `padding: 12px 22px`, radius 10px, "Date added" 23px/600 + a
  20px chevron-down at `gap: 12px`.

**Filter row.** `gap: 16px`. Chips are `padding: 12px 28px`, radius 999px, 23px.
Active ("All"): `#153185` fill, `#ffffff`, 700. Inactive: `rgba(255,255,255,.06)` fill,
1px `rgba(255,255,255,.12)`, `#b8b1af`, 500. Chips: All, Unwatched, 4K, Genre, Decade, Collections.
Far right, `margin-left: auto`: "A–Z jump: press ▲" 21px/500 `#6d6665`.

**Grid.** `grid-template-columns: repeat(7, 1fr)`, `gap: 34px 30px`. Each cell (`gap: 14px`):
a `aspect-ratio: 2/3` poster (radius 10px), a 23px title, and a 20px/500 `#8e8785` meta line
pulled up with `margin-top: -8px` (year · runtime).

Three card states are shown and all three are needed:
- **Focused** (card 1, The Quiet Coast): outline ring; title `#f2efee`/600; a "NEW" badge at
  `top/right: 12px` — `#153185` fill, `#ffffff` 18px/700, `padding: 4px 10px`, radius 6px.
  *(18px is below the 19px floor but acceptable: it's a badge, not reading matter. If the target
  platform enforces a minimum, bump it to 20px and keep the padding.)*
- **In progress** (Hollow Signal): an 8px bar pinned to the poster's bottom edge —
  `rgba(0,0,0,.5)` track with a `#153185` fill at 62% width; meta line reads "2024 · 41m left".
- **Default**: title `#e2dedc`/500.

14 cells are populated (two rows of seven). The real grid scrolls; rows are identical.

---

### 3. Show detail & episodes
**Purpose.** Pick up a series at the right episode. The page opens on the season containing the
next unwatched episode, with that episode pre-focused.

**Layout.** No nav rail — this is a drill-down, and the breadcrumb plus B-to-back replaces it.
A 620px-tall fanart layer is absolutely positioned at the top, the full-frame scrim sits over it,
and a relative content column runs `padding: 56px 80px 0` above both.

**Vertical rhythm.** This screen is the tightest fit in the set: breadcrumb, then
`margin-top: 120px` to the title block, `margin-top: 36px` to the season chips,
`margin-top: 28px` to the episode list. Those three offsets are what let three episode rows land
inside 1080px. If you add a cast row, a rating, or a fourth episode, something above has to give.

**Breadcrumb row.** Space-between. Left (`gap: 16px`, 24px/600 `#cfcac8`): a 26px back chevron
(stroke 2.2), "Shows", a `#6d6665` slash, then "Northern Lines" in `#f2efee`.
Right: clock "Fri 9:42" 26px/600.

**Title block** (`gap: 20px`, `max-width: 860px`): title 72px/800 → metadata row → synopsis.
Metadata (`gap: 18px`, 24px/500 `#cfcac8`): `2022–2025` · `3 seasons · 24 episodes` ·
`TV-14` pill (border `rgba(255,255,255,.3)`) · **"4 unwatched" in `#9db2e8`/700** — the one
piece of state worth accenting on this screen.
Synopsis: 25px/400 `#cfcac8`, line-height 1.5, `max-width: 780px`.

**Season chips** (`gap: 18px`): a 23px/600 `#8e8785` "Season" label (`margin-right: 10px`), then
chips at `padding: 10px 26px`, radius 999px, 23px. Season 2 is active (`#153185` / `#ffffff` / 700);
1, 3, Specials are neutral. Note the tighter padding than the movies filter chips — these are
navigation within a page, not global filters.

**Episode rows** (`gap: 16px`). Each row: `padding: 20px 24px`, radius 14px,
`display: flex`, `gap: 28px`, `align-items: center`.
- 236×133 still, `flex: none`, radius 8px. On the in-progress episode it carries a 7px progress
  bar at the bottom (`rgba(0,0,0,.5)` track, `#153185` fill, 34%).
- Text block (`flex: 1; min-width: 0`, `gap: 10px`): a baseline row with the episode code
  (23px/700) and title (30px), then synopsis 22px/400 line-height 1.45, `text-wrap: pretty`.
- Right block, `flex: none`.

Two row states:
- **Focused** (S02E05 Ground Truth): fill `rgba(21,49,133,.38)`, 1px `rgba(61,96,196,.8)`;
  code `#9db2e8`; title weight 700; synopsis `#b8b1af`. Right block (`align-items: flex-end`,
  `gap: 12px`): "31m left" 22px/500 `#8e8785`, then a Resume button — `#153185`,
  `#ffffff` 23px/700, `padding: 14px 26px`, radius 10px, 20px play glyph.
- **Default**: fill `rgba(255,255,255,.035)`, 1px `rgba(255,255,255,.07)`; code `#8e8785`;
  title weight 600; synopsis `#8e8785`; right block is just a runtime ("48m", "44m").

The action button appears **only** on the focused row. Don't render it on all rows.

---

### 4. Games library
**Purpose.** Pick a game and get back into it at the exact save state, without leaving the grid.
The persistent right panel is the core of this screen: detail updates as focus moves through the
grid, so choosing a save state never costs a page transition.

**Layout.** Nav rail + content column (`padding: 56px 0 0 72px`, `gap: 36px`). The column holds a
header, a filter row, then a body row (`flex: 1`, `gap: 48px`) split into the grid and the panel.
Note the content column has **no right padding** — the panel runs to the frame edge.

**Header.** Same construction as Movies: "Games" 58px/800 + "341 titles · 6 systems";
right side is a "Recently played" sort control, identical styling. `padding-right: 72px`.

**Filter row.** `gap: 14px`, chips `padding: 12px 26px`. Active: "All systems".
Inactive: NES, SNES, Mega Drive, PlayStation, N64, Game Boy.

**Grid.** `flex: 1; min-width: 0`, `grid-template-columns: repeat(4, 1fr)`,
`gap: 32px 28px`, `align-content: start`. Each cell (`gap: 14px`): a `aspect-ratio: 3/4`
boxart tile (radius 10px), a 23px title, a 20px/500 `#8e8785` platform line at `margin-top: -8px`.
Card 1 (Cavern Knight, SNES) is focused. Eight cells shown.
Titles/platforms: Cavern Knight/SNES, Turbo Circuit 2/Mega Drive, Star Relay/PlayStation,
Mossgrove/Game Boy, Pixel Brawlers/N64, Deep Sector/PlayStation, Sunset Rally/SNES,
Lantern Isle/NES.

**Boxart is 3:4, not 2:3.** Game boxart is squarer than a movie poster. Using one aspect ratio for
both is the single most common way this design gets flattened — keep them distinct.

**Detail panel.** 560px, `flex: none`, background `#191617`, 1px left border
`rgba(255,255,255,.07)`, `padding: 40px 56px 0 40px`, `gap: 26px`. Top to bottom:
1. 246px-tall 16:9 screenshot, radius 12px.
2. Title block (`gap: 12px`): "Cavern Knight" 42px/800; then a row (`gap: 14px`, 22px/500
   `#b8b1af`) with a platform badge — `rgba(21,49,133,.45)` fill, `#9db2e8` 20px/700,
   radius 6px, `padding: 4px 12px` — then `1994` · `Platformer`.
3. Stats row (`gap: 44px`): two stacks (`gap: 6px`), each a 22px/500 `#8e8785` label over a
   26px/700 `#f2efee` value. "Played / 14h 20m", "Last session / Yesterday".
4. Actions (`gap: 16px`): primary full-width "Resume save state" — `#153185`, `#ffffff`
   26px/700, `padding: 18px 0`, radius 12px, centered, 24px play glyph. Below it, two equal
   secondary buttons at `gap: 16px` — "Start fresh" and "Core options", `rgba(255,255,255,.07)`
   fill, 1px `rgba(255,255,255,.14)`, `padding: 16px 0`, radius 12px, 23px/600.
5. Save states (`gap: 14px`): eyebrow "SAVE STATES" 21px/700/.14em `#8e8785`, then three equal
   columns at `gap: 14px`. Each: an 86px-tall thumbnail (radius 8px) over a 19px label.
   Slot 1 is selected — `outline: 3px solid #3d60c4; outline-offset: 3px`, label `#9db2e8`/600.
   Slots 2 and 3: label `#8e8785`/500. Labels: "Slot 1 · 9:12pm", "Slot 2 · Tue", "Slot 3 · Sun".
   **Thumbnails are live screen captures from the moment the state was written** — that's what
   makes slot choice possible without loading each one. They are not decorative.
6. Key hints, `margin-top: auto`, `padding-bottom: 30px`, `gap: 12px`, 20px/500 `#6d6665`:
   A Play · Y Shaders · B Back. Key caps are 1px `rgba(255,255,255,.2)`, radius 5px,
   `padding: 2px 8px`; each pair after the first has `margin-left: 14px` on the cap.

---

## Interactions & Behavior

**Focus model.** Exactly one element is focused per screen; the focused element is the only one
with an accent treatment. Implement spatial (directional) navigation: Left/Right moves within a
rail, row, or grid line; Up/Down moves between rails or grid rows; Up from the first content
element enters the nav rail; Down from the last returns.

- **A / Enter** activates. On a media card, activation opens detail. On a game card, activation
  starts the game at whatever save state the panel has selected — not a detail page.
- **B / Back / Escape** goes up one level. From a library screen it returns to the home hub.
- **Y** opens shader options on the games screen (hinted, not designed here).
- **Up** on the movies grid opens the A–Z jump affordance (hinted, not designed here).

**Scrolling.** Rails and grids scroll to keep the focused item in view — never a scrollbar, never
free scrolling independent of focus. Standard TV behavior is to keep the focused row anchored at a
fixed vertical position and move content beneath it. The prototype's partially-faded seventh poster
on the home hub communicates off-screen content; reproduce that cue however the platform prefers
(edge fade or partial tile), but do communicate it.

**Games panel binding.** Moving focus through the games grid updates the entire right panel:
screenshot, title, badge, year, genre, play stats, and save-state row. Debounce the update
(~150–200ms) so fast D-pad traversal doesn't thrash artwork loads, and keep the previous panel
content visible while the next loads — don't blank it.

**Transitions.** Unspecified by the prototype; recommended: focus ring and surface color at
120–150ms ease-out; hero and panel artwork cross-fade at 200–250ms; page transitions at 250ms.
Never animate layout (position or size) on focus — only color, outline, and opacity. On a TV,
scale-on-focus reads as instability and costs frames on low-power hardware.

**No hover states.** There is no pointer. If the target platform also supports a mouse, map hover
to the focused treatment rather than inventing a fourth state.

**Loading.** Artwork should fade in over the `#221e20`-equivalent placeholder tone. Never reflow a
grid as art arrives — reserve the aspect-ratio box first. Library counts in headers
("214 titles · 38 unwatched") should render from cached counts rather than blocking the screen.

**Missing artwork.** Every grid cell must survive a missing poster. Fall back to the placeholder
tone with the title set in the card's own type — the title already lives below the art, so the
fallback needs to read as intentional, not broken.

---

## State Management

Per-screen:
- `focusedIndex` (or a focus-node reference) per rail, grid, and row list — persisted per screen
  so returning from a detail page restores the previous focus rather than resetting to the first item.
- `activeFilter` — movies: All | Unwatched | 4K | Genre | Decade | Collections; games: All systems
  or a platform id.
- `sortMode` — movies: date added (shown); games: recently played (shown).
- `activeSeason` — show detail; defaults to the season holding the next unwatched episode.
- `selectedSaveSlot` — games panel; defaults to the most recent state.

Library data:
- Playback progress per movie and episode (percentage plus remaining time) drives both the poster
  progress bar and the "41m left" / "31m left" strings.
- Watched/unwatched flags drive the "38 unwatched" and "4 unwatched" counts and the NEW badge.
- Play time and last-session timestamp per game.
- Save-state metadata per game: slot, timestamp, thumbnail reference.

Fetching:
- Hero, rails, and counts on home-hub mount.
- Grid pages lazily as focus approaches the end of loaded content.
- Games panel detail keyed to the focused game, debounced as described above.

---

## Assets

**Nothing in this bundle ships.** Every image is a `<image-slot>` placeholder for the user to fill.

Artwork the real implementation needs, by role:
| Role | Aspect / size | Where |
|---|---|---|
| Fanart hero | 16:9, 600–620px tall at 1080p | Home hub, show detail |
| Movie poster | 2:3 | Home rail (222×322), movies grid |
| Game boxart | 3:4 | Games grid |
| Game boxart, landscape | 222×140 | Home hub games rail |
| Episode still | 236×133 (16:9) | Show detail rows |
| Game screenshot | 16:9, 246px tall | Games panel |
| Save-state thumbnail | ~16:9, 86px tall | Games panel — runtime capture, not scraped |

Icons are all inline SVG line art on a 24×24 viewBox at 1.7 stroke width (2.0–2.2 for chevrons),
rendered at 34px in the nav rail, 32px for rail footer icons, 20–26px inline. Play triangles are
solid fills, not strokes. Replace with the codebase's icon set at matching weight — the consistent
1.7 stroke is what holds the rail together visually.

**Font:** Archivo, from Google Fonts, weights 400–800. Self-host for a TV target; webfont fetches
on app launch are a visible cost on slow devices.

All copy in the prototype (titles, synopses, episode names) is invented placeholder content.
Replace it with real library data — but keep the *shape*: synopses are 1–2 sentences,
never truncated mid-word in the designed space.

---

## Files
- `Atrium TV.dc.html` — all four screens, laid out side by side on one canvas. Each screen is a
  1920×1080 frame with `overflow: hidden`, labelled with an id badge (1a home hub, 1b movies,
  1c show detail, 1d games) matching the section order in this README.
- `image-slot.js` — the prototype's artwork placeholder element. Prototyping scaffolding; do not port.

Open the HTML file directly in a browser. The canvas pans and zooms.
