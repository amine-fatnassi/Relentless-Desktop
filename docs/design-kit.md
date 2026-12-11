# Relentless design kit

The source of truth for the interface. Every value below is a token in `native/ui/base.slint` (`Theme`), so a change
there changes the whole app. Built from the three reference screens (Home, Library, Now Playing), measured on a
1672 x 941 capture and converted to logical pixels at a 1440 px wide window (scale 0.861).
A visual version with swatches and wireframes is in [`design-kit.html`](design-kit.html).

## 1. Principles

1. **Dark first, green on black.** One accent, used for the thing you can act on or the thing that is playing.
2. **Three columns plus a player bar.** Navigation left, content centre, the player and queue right, transport along the bottom.
3. **Soft and round.** Big radii, pill buttons, covers as the main decoration. No hard borders; 1 px hairlines only.
4. **Quiet at rest.** Nothing animates unless music is playing, so the app still idles at about 0% CPU.
5. **Never draw a control that does nothing.** Hearts, cast and notification icons from the mock-ups are left out until there is a feature behind them.

## 2. Colour tokens

| Token | Dark | Light | Use |
|---|---|---|---|
| `bg` | `#0d1011` | `#f3f6f5` | Window and page background |
| `bar` | `#0d0f10` | `#ffffff` | Player bar, top bar |
| `surface` | `#14181a` | `#ffffff` | Cards, settings rows, search field |
| `surface-alt` | `#1b2124` | `#e7eeeb` | Hover, chips, hint keys |
| `sidebar-top` / `sidebar-bottom` | `#0d0e0f` / `#0b2520` | `#eef3f1` / `#d9efe4` | Sidebar gradient (top to bottom) |
| `panel-top` / `panel-bottom` | `#0e211c` / `#131518` | `#e2f3ea` / `#f6f9f8` | Right-hand player panel gradient |
| `green` | `#2fdc88` | `#1fc474` | Play, progress, active chip |
| `green-hover` | `#26c677` | `#19ad66` | Pressed or hovered green |
| `green-text` | `#4be39b` | `#0e7c44` | Green text and icons |
| `green-soft` | `#2fdc8826` | `#1fc47422` | Current row, active nav fill |
| `on-green` | `#04130c` | `#04130c` | Text and icons on green |
| `ink` | `#f2f5f4` | `#101a17` | Main text |
| `muted` | `#99a5a2` | `#5a6b66` | Secondary text |
| `border` | `#1f2629` | `#dce4e0` | Hairlines |
| `border-strong` | `#2d353a` | `#bccac4` | Chips, outlined buttons |
| `red` | `#f87171` | `#dc2626` | Destructive actions |
| `white-button` | `#fafafa` | `#101a17` | The big play/pause in the right panel and full player |

## 3. Type

Segoe UI throughout (ships with Windows, covers Arabic, Latin and CJK).

| Role | Size / weight | Used for |
|---|---|---|
| Hero | 46 / 800 | Home banner title |
| Page title | 32 / 700 | "Your Library", Settings |
| Display | 22 / 700 | Now playing title in the full player |
| Section | 20 / 700 | "Recently played", "Queue" |
| Panel title | 18 / 700 | Right-hand panel song title |
| Body strong | 14 / 600 | Card titles, row titles, nav |
| Body | 14 / 400 | Settings hints, paragraphs |
| Caption | 12-13 / 400 | Artists, durations, times |
| Overline | 12 / 700, uppercase | Tab labels |

## 4. Shape, spacing, size

| Token | Value |
|---|---|
| Radius: hero, panel, full-player cards | 22 |
| Radius: cards, covers (large) | 14 |
| Radius: settings rows, dialogs, menus | 14 |
| Radius: nav item, rows | 14 / 12 |
| Radius: small covers | 8 |
| Radius: buttons, chips, search, badges | full (pill) |
| Spacing scale | 4, 8, 12, 16, 24, 32 |
| Page padding | 24 left and right |
| Card | 168 art, 182 step, 14 gap |
| Row | 52 high, 40 cover |
| Nav item | 46 high |
| Chip / button | 38 high |
| Top bar | 56 high |
| Player bar | 74 high |
| Sidebar | 232 wide (72 collapsed) |
| Right panel | 284 wide including 8 margins (268 card) |
| Window | 1440 x 860 default, 900 x 600 minimum |

## 5. Layout

```
+--------+---------------------------------------------+-------------+
| logo   |  search (Ctrl+K)              theme  _ [] x |             |
+--------+----------------------------------------+    |  Now        |
| Home   |                                        |    |  playing    |
| Search |   page: hero, shelves, grids, lists    |    |  cover      |
| Library|                                        |    |  title      |
| Downl. |                                        |    |  progress   |
| Stats  |                                        |    |  controls   |
|        |                                        |    |  Queue      |
| profile|                                        |    |  rows       |
+--------+----------------------------------------+----+-------------+
| cover title        ---- progress ----       volume  queue  expand   |
+-------------------------------------------------------------------+
```

Breakpoints (window width):

| Width | Behaviour |
|---|---|
| 1200 and up | Full layout: sidebar, content, right panel |
| 1000 to 1199 | Right panel hidden; the queue button on the player bar opens the full player on Up Next |
| below 1000 | Sidebar collapses to icons (72); profile card becomes an avatar |

Pages without a screen in the mock-ups (Search, Downloads, Stats, Settings, album, playlist and artist pages) use
the same parts: page title and subtitle top left, page actions top right, chips for tabs, cards and rows below.

## 6. Components

**Nav item.** 46 high, radius 14, icon 22 + label 14/600, 14 left padding. Active: `green-soft` fill, 1 px
`green` border at 60%, icon in `green-text`. Hover: `surface-alt`. Downloads carries a count badge (pill, `surface-alt`).

**Profile card.** 64 high, radius 16, 12 margin, 4% white fill. Avatar 40 round, name 14/600, handle 12 muted, gear
button opens Settings. Signed out it reads "Sign in" and opens the sign-in window.

**Search field.** 40 high, full radius, `surface` fill, search icon, hint 14 muted, right-aligned key hint chip
(`Ctrl + K` in the top bar, `Ctrl + F` in a page). Focus: 1 px `green` border.

**Primary button.** 42 high pill, `green` fill, `on-green` text 14/700, optional leading icon. **Secondary:** pill,
`surface-alt` fill, 1 px `border-strong`. **Round icon button:** 38, `surface-alt` fill.

**Chip.** 38 high pill, `surface-alt` fill, 1 px `border-strong`, optional icon. Active: `green` fill, `on-green` text.

**Card.** Art 168 square (radius 14, circle for artists), title 14/600, subtitle 13 muted. Hover shows a 40 px green
play button bottom right of the art. Carousels have round arrow buttons in the section header.

**Song row.** 52 high, radius 12, cover 40, title 14/600, artist 12 muted, duration right, menu on hover.
Current: `green-soft` fill, `green-text` title, equalizer glyph at the right edge (static bars, no animation).

**Hero banner.** 220 high, radius 22, 1 px `border`, art fills it, a left-to-right dark gradient keeps text readable.
Overline pill ("Now Playing" or "Jump back in"), 46/800 title, artist, **Play Now** + round more button, dots and arrows right.

**Right panel (Now playing).** Gradient card, radius 22, 16 padding: cover 140 (radius 14), title 18/700, artist,
progress, times, transport (shuffle, previous, 52 white play/pause, next, repeat), then "Queue" and rows.

**Player bar.** 74 high. Left: cover 52, title, artist, more. Centre: one progress line with the transport
cluster sitting on it, times under the ends. Right: volume, queue, expand.

**Full player.** Replaces the content and right panel; sidebar and player bar stay. Left card (radius 22): cover with
"Now Playing" pill and collapse button, title, artist, progress, transport. Right card: tabs Up Next, Lyrics, Related
with a green underline; rows are numbered with durations.

**Setting row.** Card (radius 14, `surface`, 1 px `border`), title 14/600, hint 13 muted, control right. Switch 44 x 24,
green when on. Groups are headed by a 20/700 section title.

**Toast.** Pill, `ink` fill, centred above the player bar. **Menu / dialog.** `surface`, radius 14, 1 px `border-strong`.

## 7. States the mock-ups don't show

| State | Design |
|---|---|
| Nothing playing | No right panel, no bar contents (the bar is hidden); Home hero shows the first recently played song |
| Signed out | Profile card becomes "Sign in"; Library shows its sign-in prompt in an empty-state card |
| Offline | A slim notice under the top bar; Downloads opens first when the setting is on |
| Light theme | Same layout with the light tokens above; the sidebar and panel gradients go pale green |
| Loading | Rounded placeholder blocks in `surface-alt` |

## 8. Motion and performance

No animation at rest. The equalizer glyph is a static image. Gradients are Slint gradients (cheap in the software
renderer); there are no blurs or shadows. The wave lines in the sidebar are one small vector path.
