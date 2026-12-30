# DexDrop design

The app's design standards, kept with its code as NSH's Design Guides ask
(`.agents/skills/nsh-design-guides`). Pages are built only from the `ui`
layer (`src/ui/`); a look the layer lacks becomes a variant there first.

## Thesis

One task: get files from this device to another one, privately. Every
screen shows what is moving where. The app is quiet black and white on
the platform's own grouped surfaces. Color is kept for the main action
(the app icon's blue), for status, and for the hues that tell what a file
is or where it comes from.

## Targets

| Family | Platforms | Fit |
|---|---|---|
| Mobile | iOS, Android | The system's tab bar on both, never one the app draws: iOS's `UITabBar` in the app's colors, SF Symbols filled while their tab is selected; Android's Material 3 Expressive bar (64 dp) in the pages' background, which NSH 0.9 gives it from the theme, with the app's own SVG icons (`TabIcon::svg`, `assets/icons`), never the system's drawables. A press on its items is the bar's (NSH 0.8.1). The bar shows on the tab roots only: a page pushed in a tab hides it (`hides_bottom_bar_when_pushed`) and has the whole height, its own bars at the foot above the home indicator or the navigation (`ui::page_bottom`). Pressing the tab already shown goes back to its root, and at the root scrolls the page to its top, animated, as both systems do. Sheets come up from the bottom. Back goes back. Hit targets are 44 pt on iOS and 48 dp on Android (`ui::hit`); chips are drawn 40 pt tall and reach it above and below. Lists run the screen's full width (`ui::bleed`): the media grid (bigger tiles), the media, History and Apps rows (pressable edge to edge, their content inset 16 pt), and rows that scroll sideways (album chips: `ui::side_scroll`, the first item at the margin). Home's nearby devices are on a radar (`ui::radar_field`) centered under their heading, this device in the middle, and listed under it edge to edge. Words in a box as wide as they measure end in a thin space (`ui::fit`): Android measures with its own layout but the width comes back rounded, and a line a pixel short lost its last letter ("DexDro"). Headings, fields and buttons keep the page's 16 pt margin. The system's switch and segmented control. |
| Desktop | macOS, Windows, Linux | The app's own title bar (`ui::window_bar`), a sidebar when wide (the app's logo and name at its top, `sidebar-brand`; Home then has no header of its own, so the radar and the devices have the window's height), a drawn tab bar when narrow (Home's header the logo and name, centered). Compact pointer controls (36 pt), tooltips on icon-only buttons. Hover washes. Keyboard shortcuts (`mod+1..3`, `mod+o`, ↑ Send and ↓ Receive on Home, Escape and ← back, → forward, the platform's Cmd+[ / Cmd+] or Alt+← / Alt+→, Shift+F10 for context menus). The window is declared `main`, 1040 × 720 at first, at least 360 × 560. |
| Web | Any browser | One page, the apps' Home (`web.rs`, ADR-012): no tabs and no engine, as a browser finds no devices. The brand centered with the browser's name in Home's status capsule; the radar with this browser's avatar in its middle and the device, once there is one, orbiting it; one heading (*Send and receive*, or *To* the device with *Encrypted end to end* and Change); the chosen files as a group with Add more; Send and Receive as Home's hero buttons floating at the bottom on the page's color. Choosing what to send (Files or Text) and the invitation (a field with Paste inside it) are bottom sheets (`ui::panel_sheet`), a card above the bottom on a wide window. A transfer's steps take the heading's place on the page, without cards. One column at most 520 pt wide, centered. A phone or tablet gets mobile targets (44 pt, `ui::hit` unless NSH's desktop idiom, a mouse and a wide window), the safe areas pad the page. The head (`deploy/web/finish.py`) gives the browser the page's colors and a loading screen with the icon, as the launch screens. |

## Tokens

The colors come from `theme.json`. Code reads them through `theme()` and
`ui::tokens` and never writes a raw color.

- **shadcn roles:** `background`, `foreground`, `card`, `primary`,
  `muted`, `accent`, `border`, `ring`, `destructive`, `sidebar`, …
- **Status:** `success`, `warning` (with `destructive`) through
  `ui::Tone`.
- **Main action:** `primary-from` → `primary-to` (the icon's blue gradient)
  and `primary-hover`.
- **Over color and media:** `on-color` (text on a colored fill),
  `scrim`, `media-backdrop`, `media-chip`, `media-chip-light`, `on-media`,
  `on-media-muted`.
- **What a file is:** `kind-*` (photo, video, music, archive, pdf, doc,
  text, sheet, table, slides, code, web, markdown, font, book, disk,
  vector, database, calendar, contact, android, apple, windows, linux,
  package, folder, file). Each has a light value and a lighter dark value,
  so a mark keeps at least 3:1 on its card.
- **Where it comes from:** `source-photos`, `source-videos`,
  `source-files`, `source-apps`, `source-folder` (Apple's system colors).
- **OS marks:** `os-windows`, `os-android`, `os-linux`.
- **QR code:** `qr-dark` on `qr-light`, the same in both appearances, so
  scanners read it.
- **Dark (ADR-027):** a calm near-black. The page `#0A0A0C`, cards
  `#141418`, raised surfaces (`popover`) `#1E1E24`, fills on a card
  (`muted`) `#222228`; text the soft off-white `#E6E6EA` and quieter
  `#9A9AA4`, never pure white. Depth comes from lightness and a hairline,
  not shadows: every raised surface calls `.edge()` (`ui::Edge`), a 1 pt
  line inside its edge in `edge` (white at 6 % in dark, none in light).
  Dividers are `border` (white at 8 %). The blue stays for actions.

Documented exceptions: the avatar gradients (`ui::AVATAR`) are data. A
device chooses one by index and tells its peers, so they stay with the
avatar code. Every stop keeps its white initial above 3:1.

| Scale | Values |
|---|---|
| Spacing (`ui::space`) | 4, 8, 12, 16, 24, 32 |
| Type (`ui::size`) | caption 12, small 14, body 16, heading 17, section 18, title 22, headline 28, display 34, figure 44. Nothing reads below 12. |
| Radius (`ui::radius`, `theme.json` `radius-*`) | xs 4 (marks), sm 8, md 12 (controls, thumbnails), lg 16 (groups, cards), xl 20 (tiles, fields), 2xl 24 (dialogs, sheets, the QR code), full (capsules, circles). Shapes drawn in proportion (an app icon's squircle, a circle `side / 2`) keep their geometry. |
| Motion (`ui::motion`) | instant 120 ms (hover, color), fast 180 ms (press, a control's state), base 240 ms (sliding, swapping, a progress fill), slow 360 ms (a dialog or sheet opening), slower 500 ms. Soft settle `cubic-bezier(0.22, 1, 0.36, 1)` for presses. Distances 4 / 8 / 16 pt. Press scales 0.97 (buttons, rows, tiles) and 0.95 (icon buttons, tabs). Loops: spin 800, pulse 1400, ping 2400, the radar's sweep 4000. Shared transitions (`motion::shared`): a spring of slow's response, damping 0.9 (the radar's glide without its overshoot, as the two ends differ). |
| Surfaces (the Design Guides, NSH 0.10) | A see-through surface that content lies under is frosted: its translucent fill blurs what is behind it (`backdrop_blur`, 20 pt; the drop hint, a 92% card). Washes inside a surface (hover, selection, tints) stay plain alpha. A scroll view's edge with no line beside it fades its content over `ui::SCROLL_FADE` (12 pt, `fadingEdgeLength`) rather than cutting it: a page's body under the app's own header on the desktops and the web; iOS's and Android's system headers keep their own. |

Reduced motion: NSH makes transitions instant and skips motions. The app
also drops press scales (`ui::controls::pressed`), jumps the segmented
selection, keeps the radar's rings still (no sweep, devices jump to their rings), and pulses instead of spinning.

## The `ui` layer

| Module | Components |
|---|---|
| `tokens` | the scales above, semantic colors, `Tone`, `Source` |
| `layout` | `hit`, `mobile`, tab-bar heights, `above_tab_bar`, `page_bottom`, `tab_bar_shown`, `floating_bottom`, `content_width`, `own_title_bar`, `window_bar` |
| `icons` | `Icon` (one stroke SVG family, `assets/icons`; `Nfc` for tapping phones), `icon`, `glyph`, `file_badge`, `kind_glyph`, `soft_glyph`, `os_badge`, `source_badge` |
| `text` | `title`, `body`, `strong`, `muted`, `section` |
| `controls` | `pressable` (ring and eased states), `btn`, `icon_btn`, `btn_then`, `hero_btn`, `round_btn`, `captioned_btn`, `action_tile` (two equal actions in a sheet, icon over caption, 72 pt), `icon_action` + `icon_action_live` + `icon_row` (a few actions as round icons alone, 56 pt, named by their label and tooltip, so no words overflow: Receive's and an invitation's copies, choosing several devices), `small_btn` (a row's trailing capsule, 34 pt drawn, a finger's hit), `link_btn`, `chip`, `field`, `search_field` + `search_bar`, `progress`, `tick`, `toggle`, `switch_row`, `segmented`, `sliding_selection`, `ring` |
| `surfaces` | `group`, `flat_group`, `bleed` (a list edge to edge on phones), `side_scroll` (a sideways row to the screen's edges on phones), `tile`, `pass` (one centered card for what the other device scans, an avatar on its top edge), `row`, `nav_row`, `option_row` (a choice with a status line and a small action), `action_row` (a sheet's choice), `separator`, `stats` (a few figures on a card, value over name), `pill`, `dot`, `art`, `empty` |
| `people` | `face`, `avatar`, `far_avatar`, `badge_disc`, `route_label`, `via_label` (how a device was found), `CLOSE_BY` |
| `indicators` | `progress_ring`, `countdown_bar` (a bar emptying on the UI thread), `radar`, `spinner`, `skeleton`, `skeleton_rows`, `qr` |
| `radar` | `radar_field` (rings on the page's own background, a turning sweep while it looks, the middle and what orbits it), `orbiting` (an item on a ring, gliding to a new place on a spring), `Orbit`, `ORBITS`, `ORBITER`, `spread`, `ring_room`, `radar_side`, `edge_progress` (how far a send to several devices has gone, along the edge), `orbiter_progress` (a device's own progress round its avatar) |
| `dialogs` | `ask`, `confirm` (the system's alerts), `sheet` (`nsh_base::sheet`), `panel_sheet` (a short task in a sheet: handle, title and Close; the scrim and a swipe down close it too), `dialog` and `cover` (`nsh_base::dialog`), `context_menu` + `Action` (`nsh_base::context_menu`), `tooltip` (`nsh_base::tooltip`) |

Each control wraps its `nsh_base` counterpart: `button`, `input`,
`progress`, `switch`, `toggle_group` + `toggle`, `sheet`, `dialog`, and
`alert_dialog`. The phones use the native switch and the iOS segmented
control. Controls take variants (`Primary`, `Secondary`, `Plain`,
`Destructive`), sizes and states, never colors or radii.

### States

| State | Look |
|---|---|
| Hover | A wash: the variant's fill one step deeper, or `muted` at 50% on rows, in `instant`. Pictures fade to 92%. |
| Pressed | Scale 0.97 (0.95 for icon buttons and tabs) on the soft settle, and a deeper wash. |
| Focus | A 2 pt `ring` outline on keyboard focus (`focus_visible`). Fields and search bars ring their border. |
| Selected | Filled chips and ticks, tinted tabs, the sliding segment, and `selected` for screen readers. |
| Disabled | 40% opacity, with no hover and no press. |
| Loading | A skeleton in the shape of what comes (`ui::skeleton_of`): the page's own layout drawn in bones (`ui::bone`, `ui::text_bone`) — the same group, separators, picture size and corners, name and detail lines of varied length, and the tick where rows have one (`ui::RowShape`, `ui::skeleton_rows`), square tiles in the grid's columns (`ui::skeleton_tiles`), a QR code's corner marks (`ui::skeleton_qr`) — pulsing as one block, one element to screen readers ("Loading apps", a progress bar with no value); a spinner when the shape is unknown, and a progress bar or ring when the amount is known. |

## Motion inventory

Each screen's state changes, the tool and tokens for each, and what
reduced motion does. Every press scale goes through `ui::pressed` (none
with reduced motion). Looping indicators (the radar's ping, the spinner,
skeletons) ask for 30 frames a second (`motion::LOOP_FPS`), so the screen
may refresh less often while they are all that moves. Each line was checked in the headless engine, where
the styles and motions are mounted. A screenshot on a device is the
remaining check.

### Shell (tabs, sidebar, overlays)

| Change | Motion | Reduced |
|---|---|---|
| Tab or sidebar item: hover and press | Wash `instant`; tab press 0.95 `fast` | Wash only |
| Current tab changes | Phones: the system's bar moves its own selection (UIKit's on iOS, Material 3's indicator on Android). Elsewhere one selection slides to it (`ui::sliding_selection`, `base`, ease-in-out): the pill along a narrow window's drawn bar, the sidebar's background down the list; tints fade `fast` | Phones: the system's; elsewhere jumps |
| The tab already shown, pressed again | Above its root: the native stack pops to it. At its root: the page scrolls to its top, animated by the platform's scroll view | The platform's |
| Context menu (Forget, Remove) | Grows from where it opens, from 0.97 and transparent, `slow`; leaves in `base`; a sheet at the bottom on phones | Appears at once |
| Page pushed or popped | The native stack's transition; on phones the system's tab bar leaves with a push from a tab's root and comes back with the pop (iOS: it follows the swipe back) | Platform's |
| Toast arrives and leaves | Per the device (`is_desktop()`, a phone's browser too), as the Design Guides' table has it: on phones and tablets a capsule across the width above the tab bar (above the home indicator on a pushed page, which has none) and above the bar at the shown page's foot (Home's Send and Receive, Send's Next, the media browser's Add: `ui::foot_bar`), never over it, rising in and swiped down; on desktops a card in the bottom corner, swiped sideways. Slides 16 pt from its edge and fades `fast`; leaves to 0.95. Its clock runs only while toasts show | Instant |
| Tooltip (Look again) | Fades in `fast` on the desktops while the pointer rests, or with the focus | Appears at once |
| Window title bar | None (the desktops' own bar is drawn by the app; it does not move) | — |
| Diagnostics dialog | `ui::dialog`: the modal fades, the card rises (FadeInUp) | Appears at once |
| Local-network cover | `ui::cover`: it fades, the content rises | Appears at once |
| History badge count changes | No motion (a count) | — |
| A device held close, files chosen (ADR-019) | A medium haptic; the banner rises in (FadeInUp) where toasts show (across the width above the tab bar on phones, the bottom corner on desktops): "Sending to … Held close", Cancel, and a bar emptying over 3 s, linearly, on the UI thread (`ui::countdown_bar`, an animated value: no commit per frame; screen readers hear the seconds left); the device not the closest for a moment, the bar holds where it is for up to 400 ms rather than leave; it leaves when sent, cancelled (Cancel, Escape) or withdrawn | Appears at once; the bar steps once a second |

### Home

| Change | Motion | Reduced |
|---|---|---|
| Send / Receive: hover and press | Gradient deepens `instant`; scale 0.97 `fast`, soft settle | Deepens only |
| Status pill ("Visible as …", as wide as its words, centered): visible or hidden | Dot and words change color `fast`; the pill takes the new words' width | Instant |
| Layout | The radar (`ui::radar_field`, as wide as the page up to 340 pt and 38% of the window's height), on the page's own background with no disc of color: this device's avatar in the middle; around it three rings, the inner one dashed: held close (ADR-019), heard well (in the room, `Reach::Strong`), further (heard faintly or found on the network only). Under it the nearby devices as rows (avatar, name, how close or how found, a chevron), then Your devices | — |
| The radar turns | A light sweep goes round once every 4 s (`KeyframeAnimation` Spin on the UI thread, 30 fps) while nobody is there; no waves or rippling rings | Still rings, no sweep |
| Looking, then nobody found (8 s) or the network keeps devices apart | Under the radar, never inside it: *Looking for devices…*, then the reason and two small capsules, *My code* and *Enter code* (named "Show my code" and "Enter a code"), so they are on the first screen above Send and Receive; Open Settings under the radar when the system blocks the local network | Instant |
| Bluetooth or Wi-Fi off | Under the radar, above the words: one gradient capsule, *Turn on Bluetooth* (*Wi-Fi*, or both), shown once the app has asked and the user said no, hidden while it asks; pressing it asks again, the system's way (ADR-021). The prompts are the system's: Android's dialog and panel, a computer's alert | Instant |
| A device appears | Its avatar zooms in (ZoomIn) at its place on its ring, spread from the others there; its row comes in with the list | Appears at once |
| A device comes closer or moves away | Its avatar glides to its new ring on a spring (`animate_layout`, `LayoutTransition::spring`, response `slow`, damping 0.78); held close, its ring turns the accent color and its row says *Close by* in it | Jumps |
| Long press on a device (on the radar or its row): choosing several | A selection haptic; the chosen get a primary ring and a check badge on the radar and a tick in their rows; Send and Receive give way to three things that fit any width: Cancel (a round X), *N chosen*, and Send (a round gradient button named "Send to N devices") | Instant |
| Device row: hover and press | Wash `instant`; press wash | Same |

### Send

| Change | Motion | Reduced |
|---|---|---|
| Source tiles: press | Scale 0.97 `fast`; pictures fade to 92% on hover | No scale |
| A file is added or removed | Selection row or tile appears and leaves with its list | Instant |
| Photos and videos chosen | Tiles of their pictures: a video's is a frame of it (the library's thumbnail, or the system's thumbnailer for a file, `dexdrop_net::poster`; its kind until made), with the play mark (`ui::play_mark`) at its foot, clear of the remove button; pressing it plays it | The picture appears when made |
| Recent files loading (computers) | File rows as they will be (picture, name, size and when, tick) in the section's group (`recent-loading`) | Still |
| *Enter a code* (Home, *Use a code*) | `ui::panel_sheet` slides up over the page while the scrim fades, its field focused, so the keyboard comes up with it and lifts the sheet on its own curve; Close, the scrim, a swipe down and back slide it down. Paste sits inside the field's end; Scan QR and QR picture are two tiles under it | Appears at once |
| Code field focus | Border becomes `ring` in `instant` | Instant |
| Text page: Add to send | Back to Send, the text's file row appears with the selection | Instant |
| Device list: send progress | `ui::progress` fill eases `base` | Instant |
| Sent / waiting | Glyph changes color (`soft_glyph`) | Instant |
| A device comes close (ADR-019) | Its row moves to the top with its list; its detail starts "Close by", then says how it was found ("On this network", "Bluetooth", "Wi-Fi Aware") | Instant |
| Scan QR (*Enter a code*; Receive's *Their QR*) | The scanner covers the screen as the platform presents a full-screen page (iOS's modal rise, Android's activity), the camera live under a dimmed viewfinder (Android) with a line of help and Cancel; it closes by itself once it sees an invitation, and the page moves on as a typed code does | Platform's |
| Files chosen (phones that read NFC) | *Tap to send* sits above the selection, still: Android reads while it shows, with no motion of its own; a phone read sends at once, and the page gives way to the transfer as Send does | — |
| *Scan an Android phone*, *Scan their phone* (iPhone; *Hold near to send* above them, in Apple's NFC words) | iOS's own sheet | Platform's |

### The browser's page

| Change | Motion | Reduced |
|---|---|---|
| Send / Receive / Save all / Cancel / Done: hover and press | Home's hero button: deepens `instant`; scale 0.97 `fast`, soft settle | Deepens only |
| Other buttons: hover and press | `ui` washes `instant`; scale 0.97 `fast` | Washes only |
| No device yet | The radar's sweep turns round this browser's avatar | Still rings |
| A device's invitation pasted | The sheet slides down with its scrim; the device's face takes its orbit (`ui::orbiting`), the sweep stops; the heading becomes *To* the device | Sheet and face appear at once |
| Send with nothing chosen, Add more | *What to send* slides up from the bottom over a scrim (a card rising on a wide window); swiped down, the scrim or Close dismisses it | Fades |
| Files or text added, no device yet | *What to send* slides down and *Invitation* slides up | Fades |
| Receive, Change | *Invitation* slides up, the field focused on a computer | Fades |
| Unusable text | The reason shows under the field, with the alert mark | Instant |
| Field focus | Border becomes `ring` in `instant` | Instant |
| A file chosen or removed | Its row appears or leaves with the group; the count beside Files changes | Instant |
| Send or Receive starts | The heading and files give way to the step: its words rise in (FadeInUp), its picture does not. The picture (reaching: the radar sweeping round the device; the number to compare under the radar; the progress ring; the outcome) is one shared pair from step to step (`ui::shared_bounds`, `motion::shared`), across the column: the radar stays where it is from Home to reaching and waiting; the progress ring takes its place, the radar fading out and the ring in where each is drawn while the space shrinks to the ring's. The bottom button becomes Cancel | Appears at once |
| Progress | `ui::progress_ring` draws round to the percentage in its middle, each update | Same (a value) |
| Waiting for the other side | A small spinner beside the words | Pulses |
| Done, failed or received | The apps' illustration pops in (ZoomIn): as tall as the ring before it, so their shared pair does not move (NSH moves a pair only when its frames differ); the bottom button becomes Done, Try again, or Done and Save all | Appears at once |
| Page loading (before the app runs) | NSH's spinner in the primary color under the icon | Still |

### Sending to a browser (the apps)

| Change | Motion | Reduced |
|---|---|---|
| Layout | Receive's pass card (`ui::pass`): the avatar, the name, *Waiting for it to be opened…* with a spinner, the QR code and two lines of help; under it Copy browser link (filled, when a browser can open it) and Copy invitation as round icon buttons (`ui::icon_action`, named and with tooltips), the direct-link group, and Cancel | — |
| A browser opens the invitation | The invitation card gives way to the transfer's progress | Instant |

### Sharing with a browser on this network (ADR-029)

| Change | Motion | Reduced |
|---|---|---|
| Opened (Send's or Receive's "A browser on this network") | `ui::panel_sheet` slides up while the scrim fades; a spinner until the engine has its port | Appears at once |
| Layout | A browser asking first, as a card on `muted` (globe glyph, "Chrome on Windows wants to connect", its address and what it can do, Not now / Allow); "On the computer, open this in a browser:" and the address in bold headline type with Copy (round, tooltip) and a 96 pt QR code for a phone; the network made, as a card (Wi-Fi QR code, its name, password), or "No Wi-Fi in common? Make one"; "Connected: …" with a green dot; the unencrypted note in caption type; the internet instead (Send); Stop sharing | — |
| A browser asks, is allowed | Its card appears and goes in place (no motion of its own) | Same |

### The page a device serves (ADR-029)

| Change | Motion | Reduced |
|---|---|---|
| Layout | The internet page's head (the brand, and this browser on Home's status capsule), without its radar, then waiting ("Waiting for Studio", the waiting art) until let in; then "Connected to Studio on this network", "From Studio" with each file (kind glyph, name, size, Download as a small secondary capsule) and Download all, "Send to Studio" with the files chosen, Choose files and Send; how sending goes in a line under them. One column at most 520 pt (the internet page's), centered | — |
| Download | The browser's own download; a toast for Download all | Same |

### Library (media browser)

| Change | Motion | Reduced |
|---|---|---|
| Category segmented control | Each category with its icon (photo, video, music, disk) before its name (`ui::segmented_icons`; iOS's own `UISegmentedControl` shows the names, as an icon there takes the name's place; NSH has no native one elsewhere). One selection slides `base`, ease-in-out | Jumps |
| Videos | The library's own frame of each, the play mark (`ui::play_mark`) in the middle, its length at the foot | — |
| Album chip: on or off | Fill and text color `fast`; press 0.97 | Color only |
| Picture chosen | Tick fills `fast`; the light wash and ring appear | Instant |
| First page loading | Photos and Videos: a grid of square tiles in the grid's columns, edge to edge, as many as the screen shows; Audio and Large: rows (picture, name, line, tick) with the list's separators (`library-loading`); the whole block pulses | Still |
| Thumbnails loading | The tile pulses where its picture will be, then the picture draws over it | Still |
| Search field focus | Border becomes `ring` in `instant` | Instant |
| Add bar appears | Rises with the selection count | Instant |

### Apps (Android)

| Change | Motion | Reduced |
|---|---|---|
| Row: hover and press | Wash | Same |
| App ticked | Tick fills `fast` | Instant |
| List loading | "Your apps" as it will show, its count a bone, and app rows (icon with the app icon's corners, name, version line, tick) in the list's own group, edge to edge on phones, separated as the list is (`apps-loading`; "Loading apps" to screen readers) | Still |

### Receive

| Change | Motion | Reduced |
|---|---|---|
| Layout | One pass card fits the screen without scrolling (`ui::pass`): this device's avatar on its top edge, its name, a status dot and *Ready to receive*, the QR code as wide as the card (`receive-qr`: the phone's width less the page's and the card's margins), the code under it and one line saying what to do. Under it three round icon buttons, centered (`ui::icon_action`: Copy invitation, filled; Copy browser link; Take from their QR), named by their labels and tooltips, then one group for the ways to reach a device not on this Wi‑Fi (the direct link; NFC when it is off) | — |
| QR code loading | A square of the QR code's size with its three corner marks, pulsing, until the invitation is made (`ui::skeleton_qr`) | Still |
| Code refreshes | Text changes in place (a value) | — |
| Copy invitation, Copy browser link, Take from their QR: press | Scale 0.95, a deeper wash | Wash only |
| Their QR | `ui::panel_sheet` with its choices as rows (Scan QR, Tap phones, Paste invitation, Choose a QR picture); a choice slides it down, then runs | Appears at once |
| Direct link: off → starting → on (or why not) | One row of the group: its glyph's tone, words and small action (Start, Stop, Retry) swap in place; a spinner while it starts. Only the user's own start says why it failed; a link a handover started shows on while up, and its failure stays in the diagnostics (ADR-020) | The spinner stays still |
| Take from their QR: Tap phones (Android) | `ui::sheet` slides up while the scrim fades; the radar pings round the NFC mark; Cancel and back slide it down. iOS shows its own sheet | Appears at once; still circles |
| Shared by tapping (Android): on, or NFC off | The line under the QR code (NFC mark and words), or the group's *Tap phones · NFC is off* row with *Turn on*, swaps in place when the app comes back from the system's settings | — |

### Incoming request (sheet)

| Change | Motion | Reduced |
|---|---|---|
| Request arrives | `ui::sheet` slides up from the bottom while the scrim fades | Appears at once |
| What comes (ADR-028) | Still, part of the sheet: one item a card on `muted` (its picture 56 pt in a rounded square, or its kind's glyph; the name in semibold, two lines; its size), several a list on `muted` (36 pt picture or kind, the name ending in "…" before its size) that scrolls past about three and a half rows on phones (220 pt on computers); "and 12 more" past fifty | — |
| Trust this device | Shown with the request, on (accepting trusts the device: its next transfers need no answer) | — |
| Options open | Options group (what to do with a file already there) appears below | Instant |
| Accept, Decline: press | Scale 0.97 | — |
| Answered or cancelled | Sheet slides down, the scrim fades out | Instant |

### Transfer (progress)

| Change | Motion | Reduced |
|---|---|---|
| Progress | Ring redraws per tick; bars ease `base` | Bars jump |
| Finished or failed | The percentage gives way to the result in place, one shared pair (`ui::shared_bounds`, `motion::shared`), each a row across the ring: the result rises into place from where the number was, its frame growing from the number's (Android clips it to that frame, so it is revealed from the bottom up; recorded on the emulator, `transfer-result-slow.mp4`), and the number goes at once (the crossfade's fade-out of the old view does not show on Android). Opened on a finished transfer, the result is simply there | Appears |
| Pause / Resume / Stop: hover and press | Wash, scale 0.95 | No scale |
| Pause ↔ Resume | The new control grows in (ZoomIn): a glyph swap | Instant |
| iOS bar buttons | Pause or Resume and More (Stop Transfer) as UIKit's own buttons beside the title (Liquid Glass on iOS 26); the page's controls stay in thumb reach | Platform's |
| Several devices: layout | Home's radar: the files (a paperplane on the gradient) in the middle, each device on the middle ring with its own progress round its avatar (`ui::orbiter_progress`; a check when its files arrived, an X when they did not), how far all of them have gone along the edge (`ui::edge_progress`, "All devices"). Under it *Sent to N of M*, the figures (`ui::stats`: Devices, Size, Speed), each device's row (avatar, name, state, a thin bar) and Pause all or Resume all | — |
| Several devices: progress | The arcs redraw per tick; the sweep turns while any device is connecting or receiving | Still rings |

### History

| Change | Motion | Reduced |
|---|---|---|
| Row: hover and press | Wash | Same |
| Running row's ring | Redraws with progress | — |
| Entry removed | Leaves with its list | Instant |
| Wide window (960 pt and wider) | NSH's split view: the list as the first column (resizable, 320 pt to start), the details of the transfer chosen beside it (*Choose a transfer to see its details.* until one is); the chosen row in the primary wash, selected to screen readers; its lines end in "…" in the narrow column | Instant |
| iOS | More (`ellipsis.circle`) in the navigation bar, UIKit's own, with Clear History; a past transfer's More with Remove from History | Platform's |

### Settings and profile

| Change | Motion | Reduced |
|---|---|---|
| Bluetooth's state changes (under "Visible to nearby devices") | Its words change; no motion | — |
| Switch | The native one on phones; on desktops the thumb slides and the track colors in 150 ms; it moves at once, before the engine saves | Instant |
| Name field focus | Border becomes `ring` in `instant` | Instant |
| Avatar color or emoji chosen | Choice shadow and check appear; press 0.95 | No scale |
| Confirmations (reset identity, forget) | The system's alert | Platform's |
| Sounds (Receiving) | A switch: a chime for a request and for a finished transfer, played in front; the notification's in the background | — |
| This computer (desktops) | Keep in the menu bar, Open at login (switches; the login item's state read from the system), Shortcut to send (Off and two keys as a segmented control under its title; "In use by another app: choose another" in the destructive color when refused) | — |

### My Devices (ADR-026)

| Change | Motion | Reduced |
|---|---|---|
| Home | *My devices* above Nearby while there are any: a group of rows (avatar, name, how it is connected, a status dot green while connected); a press sends to it as a nearby device's does. Known devices that are not mine keep *Recent devices* | Rows appear and go without motion |
| Settings › My devices | The same rows with Remove (the system's alert asks first), then *Add a device* (`Plus`); a caption says what my devices do | — |
| Add a device (panel sheet) | Nearby devices not mine yet, or *Looking for your devices nearby…* with a spinner; a code field with Add; why the last attempt failed in the destructive color. Then *Connecting to X…* (spinner), then *Confirm on X* with the number large in tabular figures and Cancel, then the done picture, "X is one of your devices" and Done. Each step replaces the last in place | Same, no spinner turn |
| Asked (bottom card, as an incoming transfer's) | The device's avatar, "Add X as your device?", the number, "Check that X shows the same number.", a warning line when over the internet, Share clipboard, Not now and Add side by side | Platform's sheet |

### Universal Clipboard (ADR-024)

| Change | Motion | Reduced |
|---|---|---|
| Settings › Universal Clipboard | A group: *Copy here, paste there* (switch, `Copy` glyph), then *Images too* (switch, `Photo` glyph) once it is on (not on Android); a caption under it says what goes, how, and each platform's limit | — |
| Trusted devices | Each device gets *Share clipboard* under *Accept without asking* while Universal Clipboard is on | Instant |
| An item arrives | A toast: "Copied from Mac." ("Link copied…", "Image copied…"), on computers only while the window shows; nothing else moves (the clipboard is the result). A link's toast has the link glyph and **Open** at its end (a small secondary capsule, `toast-open`; tooltip "Open github.com"), stays 8 s, and leaves as it opens the link | Same |
| Home on iPhones and iPads | *Send what you copied* (a navigation row in a group, `Copy` glyph, "To your devices") under the status while something new is on the clipboard; it appears and goes as rows do, without motion; the tap sends and says so in a toast | Same |

### Viewer: a song

| Change | Motion | Reduced |
|---|---|---|
| Layout | On the media backdrop: the music mark in a 132 pt chip, the seek bar (a thin rail, the played part in the primary color, a 16 pt round thumb) with the time played and the length under it, a 64 pt round Play/Pause; the file's row under the stage as for videos | — |
| Play ↔ Pause | The button's glyph changes | Same |
| Playing | The thumb and the time move with the player's progress (NSH reports it about four times a second); dragging holds them until let go | Same |

### Menu-bar panel (desktops)

| Change | Motion | Reduced |
|---|---|---|
| Layout | A popup window 340 × 460 pt by the icon (under it in the menu bar, above it on the taskbar): the logo and name with the status dot and line, a small *Open*; *Now* (3 transfers with their ring) and *Nearby* (5 devices, avatar, name, how found) in flat groups, *Looking for devices…* when none; *Send Files…* (primary) and *Receive* side by side at the foot | — |
| Opens and closes | The system's popup window appearing; Escape and a click elsewhere close it | Platform's |
| Rows: hover and press | Wash | Same |

## Accessibility and keyboard

Every control is a button, toggle, switch, input or tab. Each has a name,
and live values are part of its label (the status line and the device
chip say whether the device is visible). Tab reaches every control, and
the ring shows where the focus is.

On the web the page is one column read top to bottom: the brand is the
page's header, the browser's capsule reads "This browser: …", the
heading names the task, the sheets are titled (What to send, Invitation)
and each has Close, the field is labelled Invitation, every icon button
has its name (Paste, Remove, Save with the file's name), the verification number reads as "Verification number" and the
digits, and the progress ring says its percentage. Status never rests on
color alone: the unusable invitation has the alert mark and words, the
chosen device its name and "Encrypted end to end".

Escape has one owner. The request's sheet declines, a dialog closes, the
toasts dismiss the newest, and only when nothing is over the page does
Escape go back (`shell::escape_goes_back`). Arrow keys move inside the
segmented control.

Actions that a long press or a right click offers (Forget a known device
on Home, Remove a past transfer) are context menus (`ui::context_menu` on
`nsh_base::context_menu`), so Shift+F10 or the Menu key on the focused item
opens them too (VoiceOver's "show menu" on macOS), and the arrows and Return
choose. Everything that removes something asks first: Forget, Remove,
Clear History, Reset identity, Stop a transfer, Replace files.

## Checks

- Headless tests in `app/tests` drive the real UI:
  - `design.rs`: hit targets, drawn tabs, widths.
  - `ui.rs`: the dialog and Escape.
  - `perf.rs`: mount-item budgets.
- Headless pictures, light and dark: `docs/screenshots/headless`.
- Real platforms, light and dark: Home from `app/e2e/app.test.ts` into
  each CI target's `shots-<target>/`.
- Devices: `scripts/*-check.sh` and `app/e2e/app.test.ts`.
