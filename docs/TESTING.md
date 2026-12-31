# Testing and the development loop

DexDrop tests the way NSH recommends
([Testing and trace](https://nsh.dev/docs/testing-and-trace.md)): headless
first, on NSH's real engine, in seconds; the same tests through the
platform's own input on every target; device scripts only for what crosses
apps. **This is the primary way to test on every platform.** Keep this page
current whenever tests, selectors, CI jobs or timings change.

## The layers, fastest first

| Layer | Command | Time | Covers |
|---|---|---|---|
| Engine | `cargo test -p dexdrop-core -p dexdrop-net -p dexdrop-web --features dexdrop-net/test-relay,dexdrop-web/test-relay` | ~10 s | protocol, transfers, resume, security, invitation tokens closed by purpose (`invitation::tests::closing_what_was_shown_keeps_what_was_handed_over`) and spent once the user answers (`tokens_are_single_use`, `a_spent_invitation_is_refused`), discovery and radios fading what they lost (`a_hidden_device_leaves_bluetooth_range` after 8 s, `devices_found_before_discovery_stopped_fade` through `EngineConfig::discovered`), a device's addresses from its newest resolution (`engine::merge_tests`), a distance holding while the device stays (`proximity::tests`), free space reserved for accepted transfers (`accepted_transfers_reserve_their_space`, `EngineConfig::free_space`), one Wi-Fi network at a time (`direct::turn_tests`), the service's Wi-Fi locks only while a transfer connects or moves (`background::tests`), the relay, staying connected (ADR-014: a session whose link went silent taken over by the sender's new connection, `CuttingProxy::start_stale` leaving the receiver's side open; a file that cannot be written failing alone in one session; trusted devices accepted without asking until Settings turns it off; addresses ranked best first, `discovery::rank_tests`; the system's device name tidied, `engine::name_tests`), connecting (`outgoing::racing`: a device's addresses raced, its own networks' first, a dead address not holding up the live one), the platforms' direct links where a host can test them (`direct::android`'s answers from its Java bridge; `direct::linux`'s NetworkManager settings for an access point and a client, the host's address read from `AddressData`, nothing offered without NetworkManager; `direct::win`'s WLAN profile, XML-escaped, and the addresses that say the soft access point is up or the join has one; the Windows calls themselves are compiled and linted on CI's Windows runner, which has no Wi-Fi), a browser sending and receiving (`crates/dexdrop-web/tests/browser.rs`, over a local relay: the browser's client with a device's own invitation, once the device made it with its relay, the request saying `web` and the browser's key, the same verification number on both sides, two files byte-identical, one of them already there and answered by its hash instead of sent; a spent invitation refused; a device's transfer to a browser showing its `for_browser` invitation, the browser offered a folder's two files and taking them whole, the device naming the browser with the same number, the invitation spent after; a transfer still waiting for a browser cancelled, its invitation gone), Bluetooth (`tests/ble.rs`, loopback radios in a room of their own, no discovery and no address in common: the devices find each other, a send hands over an invitation for which the receiver starts hosting, and the file goes over that network, `PeerToPeer` on both ends; a hidden device leaves the others' Nearby and comes back; two devices that can both use Wi-Fi Aware hand over to an Aware service, which a QR invitation made meanwhile does not carry, and a sender without it gets the access point; a receiver that can only join (as an iPhone or a Mac) is hosted for by the sender, gets its invitation written back over Bluetooth, joins and takes the file, `PeerToPeer` on both ends with no browser invitation shown; `ble::tests::offers_go_back_to_the_device_that_asked_for_one`: the host-for-me answer's key, an offer with a real invitation (a 48-character name, four IPv6 addresses, a relay, a network) fitted under 512 bytes, whole only at its last byte, opened only with the key asked for; `ble::tests`: cards and requests round-trip; a handover answer opens only for its requester and from the device it expects, a changed byte or another device's answer is refused, nothing of the invitation travels in the clear, and it fits a GATT value; loopback radios see and answer each other; `ble::linux::tests`: BlueZ's handover characteristic takes a request written in two parts, hands it to the engine, and gives its answer, read from an offset, only to the device that asked; closeness (ADR-019): a device held close becomes the closest and is listed first, two held about as close are both close and neither the closest, a device found over Bluetooth and Wi-Fi Aware is listed once with both, a device found over Wi-Fi Aware alone is sent to over it; `ble::tests`: Android's poll lines (signal readings placed on the process clock), cards fitted to Aware's 255 bytes keeping the peer ID, `Multi` routing handovers and answers to the radio they came from; leaving Receive while a handover's request waits closes Receive's own invitation and code but neither the handed-over token nor the network, and the file still goes over it (`leaving_receive_keeps_the_link_a_handover_started`); a network a handover asked for that cannot start goes Starting → Off, never Failed, so Receive does not show it (`a_handover_that_cannot_host_shows_no_failure_on_receive`); connecting (ADR-020): a device listed on the network at an address where nothing answers is asked over Bluetooth and sent to over the link it hands over (`a_device_listed_but_not_answering_is_asked_over_bluetooth`, `EngineConfig::listed`); two devices sending to each other at once host one group between them and both transfers complete (`two_phones_sending_to_each_other_share_one_group`); a link slow to start (`direct::Loopback::host_delay`) is answered without it past the hosting budget, the sender retries and is answered with it once up (`a_link_slow_to_start_is_answered_without_it_in_time`); Cancel while asking over Bluetooth ends at once, before the link is up (`cancel_while_connecting_stops_at_once`); a pause while connecting is kept and the session pauses once accepted (`pause_while_connecting_is_kept`), the side that paused or cancelled reading what the other still sends until it hangs up, so no TCP reset (on Windows) loses the Pause (`session::tests::a_sender_that_pauses_lets_the_receiver_hang_up_first`); an offer lost on the way (`ble::Loopback::lose_offers`) is made again (`an_offer_lost_on_the_way_is_made_again`); an idle Wi-Fi Aware link gives way to a group for a device without Aware (`an_idle_aware_link_gives_way_to_a_group_for_a_device_without_aware`); `ble::tests::a_device_is_reached_by_the_handle_it_was_seen_by_last`; `outgoing::racing::links_addresses_are_shared_by_devices_in_turn`; `discovery::tests::links_made_for_one_transfer_are_not_the_devices_networks`; `invitation::tests::code_attempts_count_by_sender_and_in_all`; a radio that cannot start tells the app why, the diagnostics carry it with the radio's line, and once it can start the app is told it looks (`a_radio_that_cannot_start_says_why`); `ble::tests::multi_says_which_radio_runs`; `ble::tests::multi_says_when_all_its_radios_are_off` (each radio's switch stays inside `Multi`; the engine hears when the last one turns off and when one is on again, so Settings no longer says "looking" with both off); Wi-Fi Aware that will not publish on the receiver falls back to a Wi-Fi Direct group, the file still `PeerToPeer`, and the diagnostics carry each transfer's `route`, the direct link's `last_failure` (and the last five, newest first, in `failures`, so a later join does not hide an earlier hosting failure) and what it can do (`can_host`, `can_join`, `can_aware`, `unavailable`) (`wifi_aware_that_cannot_host_falls_back_to_wifi_direct`); `dexdrop_core::proximity`: held close for 400 ms, carried past, leaving only below −60 dBm, one odd reading ignored, the 10 dB margin, stale readings, measured distances), the direct link (`tests/direct.rs`, the loopback link for the radio: a transfer over the network the receiver hosts with nothing else in common, both ends saying `PeerToPeer`; a device taking what a sender's invitation offers (`Command::Take`), sending to such an invitation refused, taking a receiver's refused; the sender hosting, its waiting invitation then carrying the network, the receiver joining it to take the files, `PeerToPeer` on both ends; hosting kept while a transfer uses it after the invitations close; Receive's code and invitation made anew as they run out (`receive_renews_its_code_and_invitation`, `invitation_ttl` of 2 s); a start right after a stop waits for the stop and keeps the new network (`a_start_right_after_a_stop_keeps_the_new_link`); a link just joined that refuses its first dials (`direct::Loopback::refuse_dials`) is dialed again, joined once (`a_link_that_refuses_at_first_is_dialed_again`); a network that cannot start says why; nothing hosted without a link; invitations read across versions), the link a local connection takes (`link`: only an address scoped to `awdl0` is device-to-device; on the macOS runners the listener reads back `SO_RECV_ANYIF`, `engine::listener_tests`; Bonjour's flags include peer-to-peer Wi-Fi), picked copies deleted once nothing selects or sends them (a send group's when its selection is cleared); referenced items (docs/FILE_SELECTION.md) streamed from a provider that is not a file, uneven reads, nothing read to offer, pause and resume (`tests/assets.rs`); the Android bridge's lines and permissions (`src/assets.rs`), an APK sent in place under its name; `direct::android`'s Wi-Fi Aware answers (a link-local service, a data path's network, address and interface); an Android phone's group name marks it for joining as a Wi-Fi Direct client (`android_groups_say_so`) |
| UI headless, media browser | `cargo test -p dexdrop-app --test library` | ~7 s | Send's media browser on Android (ADR-009) against a stand-in provider registered as `android-media`: photos chosen and added as references, nothing opened; a library of 5000 listed a page at a time (under 200 tiles exist); Videos, search, Large files (one listing per category change); the permission card before listing (`DEXDROP_MEDIA_ACCESS=none`); the grid the screen's full width on a phone (the first column at the left edge, the fourth at the right), the search at the margin, the album chips starting at it; `screenshots_of_the_browser` draws six screens into `target/shots/library` (or `DEXDROP_SHOTS`); a video added from the library is a tile on Send (*Play clip3.mp4*) with its frame and the play mark; `loading_looks_like_what_comes` holds the stand-in's first page: Photos a grid of square tiles the screen's width, Audio rows (`library-loading`, "Loading pictures" / "Loading files"), pictures in `0-loading-photos` and `0-loading-audio` |
| UI headless, iPhone | `cargo test -p dexdrop-app --test ui` | ~6 s | flows on NSH's engine (`nsh_testing::Headless`, a 390 × 844 iPhone by default; `DEXDROP_DIRECT_LINK=none`, so a Linux computer's own Wi-Fi offers no direct link); the tab already shown, pressed again, goes back to its root from a page above it and, at the root, scrolls its own page to the top, animated, as the system's tab bars do (`reselecting_a_tab_at_its_root_scrolls_it_to_the_top`, read from the `ScrollTo` commands sent); Diagnostics in NSH's `Dialog` (`role:dialog[Diagnostics]`), closed by Escape, which is the dialog's alone while it shows; Home with nobody found after 8 s (the manual clock) offering *Show my code* and *Enter a code*, a code typed there kept while files are chosen and Send's button reading `Send to K7P2-QX9M` |
| UI headless, Android | `cargo test -p dexdrop-app --test android` | ~2 s | Android layouts and features: `EngineConfig::environment` set to Android at 320 × 640: Send's choices in thumb reach (`send_offers_its_choices_in_thumb_reach`: Send is pushed, so the tab bar has left; a row each at the foot of the screen, at least 48 pt, the heading clear of them; once a file is chosen, four side by side above Choose device, which reaches into the strip the bar has on a root and takes a press there: the bar's wrapper lets it go; the file's row shows its size once read), a selection of 130 files laid out in the page (120 rows, the rest counted, below Choose device's bar), Send in the icon's blue; the system's picker closed without a choice leaves nothing chosen and no "loading" (`a_cancelled_pick_leaves_nothing_behind`) |
| UI headless, toasts | `cargo test -p dexdrop-app --test toasts` | ~2 s | NSH's toast stack: an alert, timed out by the manager on the manual clock, Escape dismisses the newest before going back; on an Android phone and an iPhone a toast raised on Receive and still up back on Home floats above Send and Receive (`ui::foot_bar`), and Send takes the press (`a_phones_toast_floats_above_the_pages_own_bar`: NSH 0.9's tests refuse a press through a cover, `ERR_NSH_TEST_COVERED`, which found toasts over Home's buttons in `tests/nfc.rs`) |
| UI headless, keyboard and long presses | `cargo test -p dexdrop-app --test keys` | ~3 s | Home's S / ↑ and R / ↓; Escape and ← back, → forward again (and forgotten once another page opens), Cmd+[ / Cmd+] on the Mac-sized app; context menus: a past transfer removed by a right click, a device forgotten by a long press, and the same menu by Tab and Shift+F10 on Linux, each through the system's alert (`answer_dialogs_myself`); Clear History asks, Cancel keeps it |
| UI headless, pushed pages | `cargo test -p dexdrop-app --test pages` | ~2 s | phones (iPhone 390 × 844 with a 34 pt home indicator, Android 360 × 760 with 24 dp of navigation): Home's Send above the tab bar; Send, pushed, its Choose device at the foot above the inset only, past where the bar is on a root, and a press there reaching the page (`pushed_pages_have_the_whole_height_on_phones`). Headless keeps no system bar: the e2e pictures `send-pushed` and `receive-pushed` show it leaving |
| UI headless, Receive and the code sheet | `cargo test -p dexdrop-app --test passes` | ~15 s | Receive on an iPhone (390 × 844, safe area 47 / 34) and an Android phone (360 × 760), light and dark: the pass card, the code and the three round icon buttons (`copy-invitation`, `copy-link`, `take-open`, named "Copy invitation", "Copy browser link", "Take from their QR") above the home indicator without scrolling, each at least 56 pt across on one row; *Their QR* opens its sheet of rows and Close puts it away (`take-close`); with nobody found, the words (`looking`), *My code* (`show-code`) and *Enter a code* (`enter-code`) sit under the radar, not inside it, above Send; Home's *Enter a code* is a sheet over Home whose field (`code-entry`) takes keys typed at once, Paste (`code-paste`) inside its end, the whole code going on to choosing files; Close and back put it away; pictures in `target/shots/passes`; the QR code (`receive-qr`) as wide as the card (the phone's width less 16 pt margins and the card's 24 pt) |
| UI headless, layout promises | `cargo test -p dexdrop-app --test design` | ~4 s | Send and Receive within a thumb's reach above the tab bar, above the tabs a narrow Windows window draws (and Receive opens), Home's header (icon and name), "Nearby" and the radar centered on iPhone, Android and Mac, the radar still with less motion (no `radar-motion`; this device in its middle) and turning without, History's and Settings' titles centered, illustrations in the empty states and the first launch, Android's tabs the system's (none drawn by the app, Send and Receive clear of its 64 dp; Settings opens), Android's bar the system's own at the bottom edge, the window's width (`android_tab_bar_is_the_systems_at_the_bottom`; NSH 0.8.0 gave a press on a tab to the page under it, 0.8.1 to the bar, and the emulator check presses the tabs); the bar's `items` and `background` as mounted (`the_tab_bars_icons_and_color_are_the_platforms`): on Android the app's own SVG icons and no system drawable, the bar in the pages' background (NSH 0.9's, light `#f6f7f9` and dark `#0a0a0c`), on an iPhone SF Symbols with their filled forms while selected and no background, Home's "Nearby" at its row's width, the status pill as wide as its words and centered, the radar on the page with no card, no Recent on Home (`home_centers_its_status_pill_and_shows_no_card_or_recent`), the desktops' own title bar (a narrow Mac window) and none on a phone, a picked copy deleted when taken out of the selection, where received files go (Mac, iPhone), the segmented filter as a toggle group outside iOS, each segment with its icon, History's list edge to edge on iPhone and Android (its heading at the 16 pt margin) and a card inside the page on a Mac; a Mac's Home has no header (`brand` absent, the logo and name in the sidebar, `sidebar-brand`), Nearby near the page's top and centered in the pages column (`pages`, right of `sidebar`); a picked video is a tile (*Play clip.mp4*); a computer's open dialog closed without a choice, for files and for a folder, chooses nothing, and the next choice works (`a_cancelled_open_dialog_chooses_nothing`); the Design Guides' rules of NSH 0.10, read from the mounted batches: a page's body fades its content over 12 pt under the app's own header on a Mac and not at all on Android, never at its foot (`pages_fade_out_under_the_apps_own_header`, each scroll view's `fadingEdgeLength`), and the hint files dragged over a Mac window show (`drop-hint`, after a file drag enters `drop-target`) blurs the page behind it, 20 pt (`the_drop_hint_is_frosted`, its `backdropFilter`) |
| UI headless, Send's Recent | `cargo test -p dexdrop-app --test recent` | ~3 s | a computer's newest files as rows (from `DEXDROP_RECENT_DIRS` headless; a tap adds, another takes out); no Recent and no photo prompt on Android or iPhone (`phones_show_no_recent_and_ask_for_no_photos`, ADR-008) |
| UI headless, camera | `cargo test -p dexdrop-app --test camera` | ~4 s | Scan QR (FR-024): absent without a camera; with `nsh_extra::camera::set_backend` answering a photo of a QR invitation, the invitation is read and sent to at once (the code page closes); a code sends on its eighth character, not before; an invitation typed by hand goes to its device once whole, its `DEXDROP1` start (eight characters a code could have) never taken for a code (`an_invitation_typed_by_hand_is_not_a_code`) |
| UI headless, the screen closed | `cargo test -p dexdrop-app --test background` | ~2 s | Android with the engine kept for the process (`DEXDROP_KEEP_ENGINE`, docs/BACKGROUND.md): a file sent to another device (an engine in the test) whose screen closes before the other side accepts arrives byte-identical; the screen opened again attaches to the same engine and shows it done in History (`mod+2`: Android's tabs are the system's); Settings › This phone (`background-receive`) on by default, off saved |
| UI headless, Home's radar | `cargo test -p dexdrop-app --test radar` | ~100 s (an app whose sends are still connecting takes about a minute to close, as in `choose`) | an Android phone (360 × 760) with three devices in Bluetooth range (loopback radios, their signal set with `set_rssi`), light and dark: held close, heard well and heard faintly put them on the radar's three rings (their distance from the middle, `radar-device`), this device in the middle (`me`), each listed (`device`); one moving away glides out to the outer ring; choosing two shows Cancel (`cancel-chosen`) and Send (`send-chosen`, "Send to 2 devices") as round buttons at least 48 pt on one row inside the screen, *2 chosen* between them; a send to both shows them on the progress page's radar, each on the middle ring (`group-device`), with *All devices* along the edge and the figures (Devices 0/2, Size); pictures in `target/shots/radar` |
| UI headless, choosing devices on Home | `cargo test -p dexdrop-app --test choose` | ~75 s (the app closing with its sends still connecting) | a phone with two devices in Bluetooth range (loopback radios in the test, `DEXDROP_BLE=loopback` in the app): a long press starts choosing (the device "chosen", Send and Receive replaced by Cancel and "Send to 1 device"), taps add and take out, Cancel ends it; two chosen, then a picked file, and Send's "Send to 2 devices" sends one group ("Sent to 0 of 2") |
| UI headless, bringing devices close | `cargo test -p dexdrop-app --test close` | ~22 s | ADR-019 on an Android phone with Pixel in Bluetooth range and Tab over Wi-Fi Aware (loopback radios, `DEXDROP_BLE=loopback`, `DEXDROP_AWARE=loopback`; the tests take turns, the radios sharing one room per process), on the manual clock: a file chosen and Pixel held close (`set_rssi(-40)`), the banner "Sending to Pixel" with Cancel while both devices stay listed and Pixel's row says "Close by", not sent at 2 s, the transfer page at 3.5 s and the handover request at Pixel; Cancel keeps the file, and Pixel is offered again only once moved away and back; Pixel no longer the closest for a moment (Tab passing as close) keeps the countdown, longer than 400 ms withdraws it, and it is offered again once the closest (`a_moment_away_does_not_call_the_send_off`: the radios' news is waited for with the app's clock standing still, `wait_until` with a zero timeout, so the countdown moves only as the test says); two devices as close both marked, neither offered; the setting off only marks; without files Home's bubble says "close by"; Send's rows say "Bluetooth" and "Wi-Fi Aware"; the countdown's bar empties on the UI thread (`the_countdown_runs_natively`: stepped a frame at a time for 2 s, the app sends only the seconds screen readers hear, 2 mount items, against 76 when the bar was a signal written every 50 ms) |
| UI headless, Bluetooth's state | `cargo test -p dexdrop-app --test bluetooth` | ~1 s | an Android phone on Settings (ADR-018): a loopback radio that runs reads "Bluetooth: looking for devices nearby" (`bluetooth-status`) and Export diagnostics shows `"bluetooth": {"state": "looking", "radio": "loopback=started…"}`; one that cannot start (`DEXDROP_BLE=refusing:<why>`) shows its reason; a hidden device reads "Bluetooth: off while this device is hidden" |
| UI headless, radios turned on | `cargo test -p dexdrop-app --test radios` | ~7 s | ADR-021 with a fake of the engine's radios (`dexdrop_net::radios::set_backend`): an Android phone with Bluetooth and Wi-Fi off gets the system's prompts, Bluetooth then Wi-Fi, each waited for until the app is back in front (the lifecycle set Inactive then Active; the fake's call that asks returns only once the prompt has shown, as on a quick phone, so a prompt seen before the call returns is still waited for), and no alert of the app's; a radio said no to is not asked again in front, nor by Receive, but is after the background and from Home's *Turn on Bluetooth* (`turn-on`); a Linux computer asks once with *Turn On Bluetooth and Wi-Fi?*, *Not Now* leaves the button, *Turn On* turns both on; an iPhone whose radios are missing or the system's own is never asked. The engine's parts (`radios::tests`): Android's answers and `networksetup`'s read |
| UI headless, several devices | `cargo test -p dexdrop-app --test multi` | ~3 s | a Mac-sized app knowing two devices: files dropped, each device tapped, the list staying, the group's progress; files dropped on Home, on History and on Send all reach Send (one drop target around the window); on mobile data (`set_environment`, `Environment::network` expensive) sending over the internet asks first, Cancel sends nothing, Wi-Fi does not ask (FR-072) |
| UI headless, live scanning | `cargo test -p dexdrop-app --test scan` | ~4 s | Scan QR live (docs/SCANNING.md) with `dexdrop_scan::set_backend` answering through a fake that sees codes in turn: a menu's code passed over and the invitation after it sending at once (`scan-qr`); a cancel leaving the page as it was; a refused camera saying how to allow it; Receive's Scan QR (`take-scan`) taking a sender's invitation |
| UI headless, files handed over | `cargo test -p dexdrop-app --test opened` | ~2 s | files shared to DexDrop (Android's share sheet, Open With): `Root::url_schemes(["file"])` as `nsh` sets it from `fileTypes`, then `open_with_url("file://…")` while running and `Headless::start_with_link` at launch; they join Send's selection (FR-035) |
| UI headless, tapping phones | `cargo test -p dexdrop-app --test nfc` | ~18 s | NFC (ADR-015, docs/NFC.md) with `dexdrop_nfc::set_backend` answering through a fake whose card and reader speak the real exchange (`dexdrop_core::nfc`): nothing without NFC; an Android phone shares an invitation on Home, nothing in the background (`setEnvironment` lifecycle), again in front and after Receive closes its own (`tap-share`); Send with a file reads by itself (`tap-send`) and shares nothing meanwhile; *Sending to an iPhone?* (`tap-to-iphone`) shares a sender's invitation; touching another phone (an engine in the test) sends with no device to choose, accepted and byte-identical; Receive's Tap phones (`take-tap`) waits in its sheet (`tap-waiting`) until Cancel (`tap-cancel`); an iPhone shares nothing, says *Hold near to send* and sends with *Scan an Android phone* (`tap-read`); a phone sharing nothing, then a phone that is itself sending, each get their sentence while the file stays chosen and reading goes on, and no page shows technical text; an interrupted read leaves the phone readable meanwhile and reads again; NFC switched off and on while Send is in front shows `tap-settings`, opens settings, and `tap-send` returns; an iPhone's *Scan their phone* on a phone offering nothing says *isn't offering files*; pictures in `target/shots/nfc` (`send-tap-not-ready`, `send-tap-off`, `take-tap-not-offering` among them). The app's plain-words rule (`app/src/errors.rs`) has unit tests in `cargo test -p dexdrop-app --lib`, as has the theme (`the_theme_reads_whole`: every color of `theme.json` reads, and dark keeps ADR-027's near-black, off-white text and hairlines) |
| UI headless, the request's sheet | `cargo test -p dexdrop-app --test request` | ~8 s | ADR-028 on a small Android phone (360 × 760), light and dark, with an engine as the sender: one photo is a card (`request-item`) with the sender's picture (`request-preview`) and its whole name (`request-name`), "wants to send a file · …"; a photo, a text and a folder are a list (`request-items`) of three rows, one picture, the folder's "2 files · 10 B", "wants to send 2 files and a folder · …", a long name's box ending before its size (the pictures draw the whole line: the headless renderer does not cut text), Accept on screen without scrolling; pictures in `target/shots/request` (the headless renderer draws no raster images: the picture's square shows empty) |
| Engine, a browser on this network | `cargo test -p dexdrop-net --features test-relay --test webshare` | <1 s | ADR-029 with the test as the browser (HTTP/1.1 over a socket): the page gzipped; a host name refused (421); not let in, nothing listed (403), then "Chrome on Windows" until allowed; a whole download and one from an offset (`Range`, 206) byte-identical, every file sent completing one outgoing transfer; an upload offer as a request (`Route::LocalBrowser`), a PUT before the answer refused, accepted with "keep both" and never trusted (the answer kept for a page that asks after it came, as `dexdrop share --yes` answers), declined with nothing kept; Stop closes the port. `dexdrop-webbundle`'s unit tests embed a fixture page with `DEXDROP_WEB_BUNDLE` set and check each file gzipped from its path |
| UI headless, sharing with a browser | `cargo test -p dexdrop-app --test webshare` | ~11 s | ADR-029 on a Mac (1040 × 720) with a stand-in page (`set_web_page_for_tests`) and the test as the browser: Send › a file › `send-to-local-browser` opens the sheet with the address (`webshare-url`) and a QR code (`webshare-qr`); the browser asks, "Chrome on Windows wants to connect" (`webshare-asking`), Allow (`webshare-allow`); a download byte-identical; an upload's request sheet with no number and no Trust, over the share's sheet (its Accept pressable: NSH 0.9 refuses a press through a cover), accepted and saved; Stop (`webshare-stop`) closes the port. Then Receive on an Android phone in dark (`receive-local-browser`), receiving only. Pictures in `target/shots/webshare` |
| UI headless, the page a device serves | `cargo test -p dexdrop-app --test web_local` | ~4 s | ADR-029's page as the web build opened at `http://192.168.1.23:8080/` with a stand-in device (`web_local::use_local`): the internet page's head (`brand`, `web-browser`), not its radar; waiting to be let in (`local-waiting`), the files (`local-files`) each downloaded (`local-download-0`) or all (`local-download-all`), files chosen (`local-choose`, `local-chosen`) sent (`local-send`), "Sent."; 390 × 760 light and 1280 × 800 dark, pictures in `target/shots/web-local` |
| UI headless, taking an invitation | `cargo test -p dexdrop-app --test take` | ~5 s | phase 5 on an Android-sized screen: an engine in the test shows an invitation (`Target::Browser`); a receiver's invitation pasted on Receive (`take-paste`) says to use Send; the sender's pasted, its offer arrives as a request naming it with *Trust this device* shown (not behind Options), accepted, and the file lands byte-identical while the sender names the phone; pictures in `target/shots/take` |
| UI headless, direct link | `cargo test -p dexdrop-app --test direct` | ~6 s | Receive on an Android-sized screen with `DEXDROP_DIRECT_LINK=loopback`: "Start a direct link", on with its band, stopped; then Send › Show an invitation, where the same control hosts it and the copied invitation then carries the network (phase 5), cancelled; pictures of both states in `target/shots/direct` (or `DEXDROP_SHOTS`); `tests/ui.rs` checks no direct link shows without one |
| UI headless, text | `cargo test -p dexdrop-app --test text` | ~2 s | Send › Text on a Mac-sized window (typed and pasted text joins the selection as `Meeting at 5.txt`) and on a 320 × 640 Android phone (the link under the heading opens the page); the naming and the received text to copy are unit tests in `pages::send` and `pages::transfer` |
| UI headless, the browser's page | `cargo test -p dexdrop-app --test web` | ~10 s | the web build's page (FR-083, ADR-012), shown where the app runs on the web (`EngineConfig::environment` `Os::Web`), with a link of the test's own in place of Iroh (`web::use_link`): opened from a device's link to take its files (`Headless::start_at_page`), it receives with no tap; Send opens *What to send* (`web-choose`, `web-text`), two files chosen bring up *Invitation*, and Paste (`web-paste`, the clipboard) sends them at once, the spent invitation cleared; Receive opens *Invitation*, a typed device's invitation (Return) names the device (*To* it, `web-device-mark` orbiting), the verification number while the device asks, and Cancel back with everything kept (390 × 760); a refusal says why and keeps the files; text that is no invitation, or one without a relay, says what to do in the sheet, which stays; written text goes as a `.txt` file; a device's invitation to send to a browser receives at once, then each received file is saved, or all (`Link::save`), and Done brings Home back; more than a browser holds says so; served from an address where no device answers `/dexdrop/hello`, it stays the internet page; a partly typed invitation is not taken before Return (only Paste or a whole paste accepts by itself); sending, the radar gives way to the progress ring in place, one shared pair (`the_radar_gives_way_to_the_progress_ring_in_place`, `web-hero-sending` moved: see *Shared transitions* below; the fake's "Steady" device stops at half); on every screen (`the_page_is_the_apps_home_on_every_screen`, light and dark): the brand, the radar and the browser's capsule, Send and Receive side by side at least 56 pt tall on a phone, the sheets' field ≥ 44 pt and Paste ≥ 40, the tiles side by side, nothing cut at 320 × 640, the column centered and the actions at most 520 pt wide at 1280; pictures in `target/shots/web` (or `DEXDROP_SHOTS`); the page reads as a document (`the_page_reads_as_a_document_for_search_engines`: `brand` a first-level heading and `web-title` a second, `web-summary` a `<p>`, the column `<main>`, `web-footer` a `<footer>` whose `privacy` and `source` links carry their `href`s, read from the mount items, and the root window's title `web::TITLE`, the same as `deploy/web/finish.py`'s); the browser's name from its user agent, an invitation in the page's address and the kept key are unit tests in `web` |
| UI headless, sending to a browser | `cargo test -p dexdrop-app --test browser` | ~6 s | end to end on a local Iroh relay (`DEXDROP_RELAY_URL`, `DEXDROP_INSECURE_RELAY` with dexdrop-net's `test-relay` from the dev-dependencies): a file chosen, Next, "Show an invitation" (`send-to-browser`), the transfer page's invitation at once, then the one a browser can open once the device knows its relay (the page says so), copied; the test as the browser (`dexdrop_web`) opens it and takes the file byte-identical while the page names the browser; a picture in `target/shots/browser` |
| UI headless, menu-bar extra | `cargo test -p dexdrop-app --test tray` | ~2 s | Settings › This computer on a Mac-sized window: the switch sets DexDrop's tray icon with its menu (read from the app's `SetTray` desktop commands) and removes it; with it on, closing the main window leaves the app running with its icon; off, closing quits (`Headless::quit`); the icon's title and tooltip from what moves are a unit test in `tray`; a press on the icon (its `click` event dispatched with the icon's frame, as a platform reports it) opens the panel (window `tray-panel`, `panel`) centred under an icon at the top of the screen and above one at its foot, 6 pt away; Open (`panel-open`) shows the window and closes it; with the window closed, Receive (`panel-receive`) opens it at Receive; on Linux (no frame) a press opens the window |
| UI headless, pasting | `cargo test -p dexdrop-app --test paste` | ~10 s | ADR-022: Cmd/Ctrl+V on Home with files on the clipboard (`dexdrop_app::set_clipboard_for_tests`, as headless cannot fake the system's files and images) opens Send with them chosen, once each; a PNG is saved as "Pasted image <date> at <time>.png" and chosen (Windows); an empty clipboard says so; with the code sheet's field focused the key is the field's |
| UI headless, a computer's presence | `cargo test -p dexdrop-app --test desktop` | ~80 s (an app quitting with a send still connecting) | ADR-022 on a Mac: Open at login (`open-at-login`) reads and sets a fake login item (`EngineConfig::login_item`), a refusal puts it back with a toast; the global key registers `mod+alt+shift+d`, its press (the platform's event dispatched) opens Send in a window opened again, Off unregisters it, another key refused says "In use by another app" (`shortcut`); the system's quit requests are asked for, and with a send running a quit request asks, Cancel sends `CancelQuitRequest` and the app stays, Quit quits |
| UI headless, sounds | `cargo test -p dexdrop-app --test sounds` | ~6 s | ADR-023 on a Mac, end to end with an engine sending: a request plays a chime as it arrives and a finished transfer another (NSH's fake speaker, `audio_calls`); with `"sounds":false` nothing plays |
| UI headless, playing a song | `cargo test -p dexdrop-app --test viewer` | ~2 s | ADR-023 on a Mac: a pasted song's row plays it (*Play song.mp3*) in the viewer: Play and Pause (`audio-play`, the fake player's `open`, `resume`, `pause`), the position dragged three quarters along seeks there (`audio-seek`, `drag` on the thumb named *Position*), `end_audio` ends it at 1:00 |
| Engine, Universal Clipboard | `cargo test -p dexdrop-net --test clipboard` | ~4 s | ADR-024 between two engines that trust each other: on a network in common a text and a 600 KB image over one kept connection, a copy read twice goes once, the newest replaces one not yet sent, a device that turned it off (or Universal Clipboard off) refuses; with only loopback Bluetooth a short text goes over it, a long one does not, what came in does not go back, the reply comes |
| Engine, My Devices | `cargo test -p dexdrop-net --test mydevices` | ~1 s | ADR-026 between two engines with no file sent: both see the same number, Not now refuses, Add makes each the other's (trusted, accepted without asking, Universal Clipboard on), kept links both ways (the device asked reaches the asking one where it listens), the clipboard both ways, a file accepted without asking, asked again answered at once, Remove drops the link |
| UI headless, My Devices | `cargo test -p dexdrop-app --test mydevices` | ~18 s | ADR-026 on a Mac (viewport the window's own 1040 × 720, as a sheet is laid out in the viewport) with an engine as the phone: "Add Pixel as your device?" with Pixel's number (`pair-number`), Not now (`pair-decline`), Add (`pair-accept`); Home's My devices (`my-devices`, `my-device`) says Connected; Pixel's copy on the Mac's clipboard; Settings › Add a device (`add-my-device`) looks nearby, a code no device shows says why (`add-code`, `add-code-go`, `add-failed`); Remove asked first. Pictures in `target/shots/mine` |
| UI headless, Universal Clipboard | `cargo test -p dexdrop-app --test clipboard --test clipboard_phone` | ~7 s | ADR-024: a Mac and an engine ("Pixel"): Pixel's link lands on the Mac's clipboard with "Link copied from Pixel." and the toast's Open (`toast-open`) opens it outside the app (`opened_urls`) and dismisses it, a picture in `target/shots/clipboard/link-toast`, the Mac's copy (its fake change counter moved, `set_clipboard_count_for_tests`) goes to Pixel with no button, Settings shows the switch and Images too (`clipboard`, `clipboard-images`), Trusted devices › Share clipboard off refuses Pixel's next copy; an iPhone offers *Send what you copied* (`clipboard-send`) when the counter moves and sends on the tap; Android's Settings has no Images too |
| UI headless, History side by side | `cargo test -p dexdrop-app --test split` | ~2 s | ADR-023: a 1280 pt Mac window shows History's split view (`history-split`), *Choose a transfer* (`history-choose`), a press shows its details beside the list, left of them, the row marked selected; an 800 pt window pushes them |
| UI headless, iOS bar buttons | `cargo test -p dexdrop-app --test header` | ~2 s | ADR-023 on an iPhone: the screens' configurations (mount items) carry History's More (`history-more`, *Clear History*) and a past transfer's (`past-more`, *Remove from History*); dispatching their ids asks first; no page Clear button on iOS; a Mac has its Clear and no bar items |
| UI headless, shared transitions | `cargo test -p dexdrop-app --test transitions` | ~5 s | a transfer's page (`docs/animation`, "Shared elements"): a sender engine at 200 KB/s (64 KB chunks, so its cap paces) offers 600 KB, the app takes it on Receive, opens it from Home's running transfer and sees the percentage (`transfer-percent`), then the outcome (`transfer-outcome`) take its place as one shared pair, starting where the number was |
| UI headless, device settings | `cargo test -p dexdrop-app --test device` | ~3 s | the user's 12/24-hour clock, large text: `EngineConfig::environment` (`locale_settings`, `font_scale`) and `set_environment`; Settings › System settings where `Environment::app_settings` says the system has DexDrop's page, none elsewhere |
| Performance budgets | `cargo test -p dexdrop-app --test perf` | ~3 s | mount items per step (an observer of the batches) and NSH 0.9's work counts (`Headless::work_counts`: views laid out anew, texts measured anew; the same on every machine): idle screens send nothing and lay out and measure nothing (0 of each on every tab, at most 20 layouts and 4 measures allowed), long lists cost what short ones do (opening a history of 2000 lays out and measures at most twice what 20 do, plus 100 layouts and 50 measures; 639 and 53 against 533 and 45), tabs are not rebuilt, opening the rename field sends at most 50 mount items (48 on NSH 0.9, 16 of them the rows below moving) |
| Every platform, real app | `cd app && nsh test e2e/app.test.ts --target <linux\|macos\|windows\|ios\|android>` | 2–6 s a test once built (CI: Windows ~2 s, macOS 3–6 s, Linux under Xvfb ~27 s); building the development host takes 3–7 min on CI, ~0.5 s when reused; each test's opening of the app is allowed 90 s, as the first on a simulator just booted starts it cold | the development host through the platform's input, with the same `id:` selectors; Home's picture in light and dark (`app.screenshot`, `open({ colorScheme })`), and Send and Receive pushed (`send-pushed`, `receive-pushed`: the system's tab bar gone, the page at full height) into `app/e2e-shots/` (CI moves them into each target's `shots-<target>/` in its artifact) |
| A real browser, CI | `nsh test e2e/web.test.ts --target web` in `app/` (NSH's test runner in headless Chrome; `--browser <path>` for another Chrome). The two checks over the internet need two CLIs' invitations in `e2e/invitations.ts` (CI writes them; never commit them); `--filter "the page opens"` needs no device | the page's build, about 9 minutes from nothing on 4 cores, then 15 s | the page opens; then the page's Rust in headless Chrome, live network, two CLIs over n0's relays: one receives (`dexdrop receive --yes --invite`, which says "A browser can use it too." once its invitation carries its relay) and the check presses Send, writes text, and pastes its invitation in the sheet that comes up (from the clipboard, as a person would), which sends; the other sends (`dexdrop send browser <file>`, printing the invitation for a browser) and the check receives its file; elements by test id, no sleeps; CI then checks `Hello from a browser.txt` in the first CLI's folder, that the second ended well (the check presses Receive and pastes its invitation) and that both printed a verification number (the page shows it only while the device asks, too briefly for a wait: run 145) (`web-check` artifact: the CLIs' logs, `e2e-web.log`, which says what a failed check saw on screen, and `e2e-web.xml`) |
| Cross-app, CI | `scripts/{android-emu,ios-sim,macos-ui}-check.sh` (agent-device) | 5–30 min | system pickers, the CLI as the other device, discovery over the network, the share sheet; Pause from the app (what was in flight lands, a 4 MiB chunk at a time; settled is no change over 6 s, longer than one chunk at the 1 MB/s cap, then the received size must hold for 6 s more) |

The iOS provider (`crates/dexdrop-photos`) and the engine's Apple code
(`-p dexdrop-net`, the direct link's joiners and CoreBluetooth's radio; `--target
aarch64-apple-darwin` with `CC_aarch64_apple_darwin` for the Mac's)
type-check on Linux too,
with a stand-in SDK for the C builds of `ring` and `blake3` (a
`TargetConditionals.h`, `assert.h` and `string.h` of a few lines in
`$SDK/usr/include`):

```sh
SDKROOT=$SDK CC_aarch64_apple_ios=clang \
  CFLAGS_aarch64_apple_ios="-target arm64-apple-ios15 -ffreestanding" \
  cargo clippy -p dexdrop-photos --target aarch64-apple-ios
```

The engine's Windows code (the direct link, `ble/win.rs`) type-checks on
Linux the same way, with `clang-cl` for `ring` and two more stand-in
headers (`stdlib.h` declaring `abort`, `_byteswap_ulong` and
`_byteswap_uint64`; `string.h` taking `size_t` from `<stddef.h>`); CI's
Windows runner compiles it for real:

```sh
rustup target add x86_64-pc-windows-msvc
CC_x86_64_pc_windows_msvc=clang-cl AR_x86_64_pc_windows_msvc=llvm-lib \
  CFLAGS_x86_64_pc_windows_msvc="/imsvc $SDK/usr/include" \
  cargo clippy -p dexdrop-net --target x86_64-pc-windows-msvc
```

Or with `x86_64-pc-windows-gnullvm` and a C compiler that writes empty
objects (`CC_x86_64_pc_windows_gnullvm`, `AR_x86_64_pc_windows_gnullvm`
pointing to scripts that create their `-o` file and archive), as nothing
links. Windows' radio and direct link are not run anywhere but on a PC:
the watcher's and the advertisement's restarts (ADR-018, the third run)
are checked by hand, Bluetooth turned off and on with DexDrop open.

The NFC and scanner crates (`crates/dexdrop-nfc`, docs/NFC.md;
`crates/dexdrop-scan`, docs/SCANNING.md) are checked the same way for both
phones; its C-free code needs only the stand-ins above for
`ring` and `blake3` through `dexdrop-core` (or a C compiler that writes
empty objects, since nothing links):

```sh
cargo clippy -p dexdrop-nfc -p dexdrop-scan --target aarch64-apple-ios -- -D warnings
cargo clippy -p dexdrop-nfc -p dexdrop-scan --target aarch64-linux-android -- -D warnings
```

Their Java (`crates/dexdrop-nfc/android`, `crates/dexdrop-scan/android`)
builds with `scripts/build-aar.sh nfc` and `scripts/build-aar.sh scan`,
which also link the manifest and resources with aapt2 against the
platform.

### Pictures of headless screens

NSH's headless engine lays the app out but draws nothing (`screenshot()`
needs `--target`). `app/tests/common/shot.rs` draws what it laid out: a
`Camera` attached right after `Headless::start` records the mounted styles
(background, radius, border, opacity, tint), images and screen configs;
`shoot` writes the screen as SVG and PNG (resvg, 2×, the system's fonts):
each view's frame and style, the app's SVG icons tinted, picture files,
text at its size, weight and color in its laid-out lines, the system's
header bar from the screen's config. Not drawn: shadows, blur, transforms
(a rotated icon shows unrotated; the sliding selections show at their
first place), gradients, native controls' own drawing; text is shaped by
resvg, not the platform. The media browser is drawn in light and in dark
(`EngineConfig::environment.color_scheme`), for the Design Guides'
finishing checklist: `docs/screenshots/headless/` and its `dark/`
(`cargo test -p dexdrop-app --test library screenshots`). The browser's
page is drawn on a phone and on a wide desktop, light and dark, with its
steps (`cargo test -p dexdrop-app --test web`, into `target/shots/web`;
`the_page_is_the_apps_home_on_every_screen` also checks the hero buttons
and the sheets' targets on a phone, nothing cut at 320 pt and the one
centered column on a wide window): `docs/screenshots/web/` and its `dark/`.

Run the headless layers before every push (about 25 s together):

```sh
cargo test --workspace --features dexdrop-net/test-relay
```

## Writing tests

1. **Headless first.** A UI change gets a headless test in `app/tests`
   (Rust, `nsh_testing::Headless`). It runs in seconds on any machine and
   fails with the texts on screen.
2. **Emulate the platform, not a device.** For a layout or feature that
   depends on the platform, set `config.environment.os`,
   `environment.platform` and `viewport` (see `tests/android.rs`). CI's
   emulator once took 30 minutes to report Send's tiles stacked on a small
   phone; `tests/android.rs` reports it in 1.4 s.
3. **One file for every platform.** A flow worth seeing on real platforms
   goes in `app/e2e/app.test.ts` (TypeScript, `nsh/test`); the same file
   runs on Linux, Windows, macOS, the iOS simulator and the Android
   emulator. Each `open` is a fresh engine and storage (`beforeEach`).
4. **Device scripts last.** agent-device scripts only for what NSH's runner
   cannot reach: other apps (document pickers, the share sheet), a second
   device (the CLI), real network discovery.

### Selectors

Prefer, in order: `id:` (a test id) › `role:button[Label]` › `label:` ›
`text:`. Test ids hold across platforms, wording and languages; on iOS they
are the `accessibilityIdentifier`, on Android the view id, so agent-device,
XCUITest and Espresso can use them too. Set them with `.test_id("…")`,
kebab-case:

| Id | Control |
|---|---|
| `send`, `receive` | Home's two actions |
| `pick-photos`, `pick-videos`, `pick-files`, `pick-apps`, `pick-folder` | Send's tiles (`pick-files` on every platform, though computers say "Choose files") |
| `next` | "Choose device" / "Send to …" |
| `accept`, `decline` | the incoming request |
| `pause`, `resume`, `retry`, `stop`, `done` | a transfer's controls (`stop` asks Cancel / Stop) |
| `send-to-all`, `see-progress` | the device list (several devices) |
| `brand`, `radar`, `radar-motion`, `me`, `radar-device` | Home's centered header (the app's icon and name); the radar (Home's and a send to several devices'), its sweep and waves (absent with reduced motion), this device in its middle, a nearby device's avatar on it |
| `tab-bar` | the tabs the app draws (narrow windows on desktops and the web) |
| `native-tab-bar` | Phones: the system's tab bar (`UITabBar`, Material's on Android); a pushed page hides it |
| `header-title` | a tab's centered title (History, Settings) |
| `art-history`, `art-trusted`, `art-drop`, `art-devices`, `art-done`, `art-failed`, `art-waiting`, `art-apps` | the illustrations |
| `kinds`, `recent` | Send's choices (phones: the dock at the foot of the screen; computers: the row at the top) and its Recent section (computers) |
| `scan-qr` | *Enter a code*'s "Scan QR" (phones with a camera: live where `dexdrop-scan` is, else a photo) |
| `code-entry`, `code-paste`, `code-picture`, `code-close` | the *Enter a code* sheet: its field (focused as it opens), Paste inside the field, QR picture, Close |
| `library`, `library-search`, `library-sort`, `select-all`, `library-summary`, `library-add`, `allow-media` | the media browser (ADR-009): the page, its search and order, Select all, the count and size at the foot, Add, the permission card's button |
| `pause-all`, `resume-all` | a group's progress |
| `copy-invitation`, `copy-link` | Receive's round icon buttons: Copy invitation (the invitation's text), Copy browser link (the web page's link to it) |
| `pick-text`, `text-entry`, `paste-text`, `add-text` | Send's Text choice (a link on phones) and its page: the field, Paste, Add to send |
| `copy-text` | A finished incoming transfer of one text file: Copy text |
| `system-settings`, `open-settings` | Settings › System settings; Open Settings beside a refused permission (Home, the media browser) |
| `direct-link` | Receive and a shown invitation: the direct-link row's Start (labelled "Start a direct link") and Retry ("Try again") |
| `direct-link-on` | Receive: the direct link is on |
| `direct-link-stop` | Receive: stop the direct link |
| `background-receive` | Settings › This phone (Android): Receive when DexDrop is closed (Android's own switch: headless checks it shows) |
| `clear-history` | History's Clear (asks first) |
| `menu-bar` | Settings › This computer: Keep in the menu bar (notification area, panel); its switch is pressed by its label |
| `open-at-login`, `shortcut` | Settings › This computer: Open at login; Shortcut to send (Off and two keys, segmented) |
| `sounds` | Settings › Receiving: Sounds |
| `audio-play`, `audio-seek`, `audio-position` | the viewer's song: Play/Pause, its position (the thumb named *Position*), the time played |
| `clipboard`, `clipboard-images` | Settings › Universal Clipboard: the switch (*Copy here, paste there*) and Images too (not on Android); each trusted device's switch is *Share clipboard* (by label) |
| `my-devices`, `my-device` | Home's *My devices* group and each device in it (labelled "Send to <name>") |
| `add-my-device` | Settings › My devices › *Add a device* |
| `add-nearby`, `add-code`, `add-code-go`, `add-failed`, `add-close` | the *Add a device* sheet: a nearby device, the code field and its Add, why it was not added, Close |
| `add-number`, `add-cancel`, `add-done` | the same sheet while the other device confirms (the number) and once added |
| `pair-number`, `pair-clipboard`, `pair-decline`, `pair-accept` | the question on the device asked: the number, Share clipboard, Not now, Add |
| `toast-open` | Open at the end of a toast for a link that came on the clipboard (ADR-024) |
| `send-to-local-browser`, `receive-local-browser`, `webshare-url`, `webshare-copy`, `webshare-qr`, `webshare-asking`, `webshare-allow`, `webshare-deny`, `webshare-make-network`, `webshare-network`, `webshare-internet`, `webshare-stop`, `webshare-close` | sharing with a browser on this network (ADR-029): the rows that start it, the sheet's address, Copy and QR code, a browser asking with Allow / Not now, making a network and the one made, the internet instead, Stop and close |
| `local-waiting`, `local-files`, `local-download-<i>`, `local-download-all`, `local-choose`, `local-chosen`, `local-sending`, `local-send` | the page a device serves (ADR-029): waiting to be let in, the files and their downloads, the files chosen to send, how sending goes, Send |
| `request-item`, `request-name`, `request-items`, `request-preview` | the request's sheet: an item (the card, or a row of the list), the single item's name, the list, an item's picture |
| `clipboard-send` | Home on iPhones and iPads: *Send what you copied*, while something new is on the clipboard |
| `history-split`, `history-choose` | History's split view on a wide window; its line while nothing is chosen |
| `history-more`, `past-more`, `transfer-more`, `transfer-pause`, `transfer-resume` | iOS bar buttons (keys of `header_right_items`) |
| `panel`, `panel-status`, `panel-open`, `panel-send`, `panel-receive`, `panel-device`, `panel-looking` | the menu-bar panel (window id `tray-panel`): its content, status line, Open, Send Files…, Receive, a nearby device, the empty line |
| `brand`, `web-browser`, `web-me`, `web-device-mark` | the browser's page: the app's name, the capsule naming this browser, this browser's avatar in the radar, the device's face orbiting it |
| `web-title`, `web-change`, `web-invitation`, `web-invitation-error`, `web-paste`, `web-invite-close` | the browser's page: its heading (*Send and receive*, *To* the device), Change the device; the *Invitation* sheet's field, what is wrong with it, Paste, Close |
| `web-summary`, `web-footer`, `privacy`, `source` | the browser's page: the line under its heading, its footer, the footer's links to the privacy policy and to DexDrop on GitHub |
| `web-choose`, `web-text`, `web-text-entry`, `web-add-text`, `web-add-close`, `web-files`, `web-remove-<n>`, `web-add-more`, `web-send` | the browser's page: the *What to send* sheet's Files and Text tiles, the text's field, Add, Close; the chosen files' group, a file's remove button, Add more; Send |
| `web-receive`, `web-receiving`, `web-received`, `web-save-<n>`, `web-save-all` | the browser's page receiving: Receive (opens *Invitation*), the progress, what arrived, a file's Save (with more than one), Save all / Save |
| `send-to-browser`, `browser-invitation`, `copy-browser-link`, `copy-browser-invitation`, `browser-waiting`, `cancel-browser` | Send's devices: "Show an invitation"; the transfer page while no one opened it: its heading, Copy link (only once a browser can open it), Copy invitation, waiting, Cancel; its direct link uses Receive's ids |
| `take-open`, `take-close` | Receive's *Take from their QR* icon button, and its sheet's Close |
| `take-scan`, `take-tap`, `take-paste`, `take-picture` | the *Take from their QR* sheet's rows: Scan QR (with a camera), Tap phones (NFC; *Scan their phone* on an iPhone), Paste invitation, Choose a QR picture |
| `tap-send`, `tap-read`, `tap-to-iphone` | Send with files chosen: Tap to send (where the device reads NFC; *Hold near to send* on an iPhone), an iPhone's *Scan an Android phone*, Android's *Sending to an iPhone?* |
| `tap-share`, `tap-off`, `tap-settings` | Receive and a shown invitation: the line under the QR code saying a phone held to this one reads it (Android); the *Tap phones · NFC is off* row, and its *Turn on* (labelled "NFC settings"; Receive, a shown invitation, Send) |
| `tap-waiting`, `tap-cancel` | The sheet while Tap phones waits (Android): its heading, Cancel |
| `receive-code` | Receive's code |
| `show-code`, `enter-code` | Home with nobody found: Show my code (Receive), Enter a code |
| `turn-on` | Home under the radar while Bluetooth or Wi-Fi is off: *Turn on Bluetooth* (*Wi-Fi*, or both) |
| `trust` | the incoming request's Trust this device (on by default) |
| `code-send` | the *Enter a code* sheet's Send (it takes a sender's invitation instead, with nothing chosen) |
| `web-connecting`, `web-sas`, `web-waiting`, `web-sending`, `web-cancel`, `web-done`, `web-failed`, `web-again` | the browser's page while sending: reaching the device, the verification number, waiting for it to accept, the progress, Cancel, sent, not sent, Done / Try again |
| `slow-link` | the transfer page's slow-Wi-Fi hint |
| `transfer-percent`, `transfer-outcome` | the transfer page's middle: the percentage, then how it ended (one shared pair) |
| `web-hero-home`, `web-hero-connecting`, `web-hero-waiting`, `web-hero-sending`, `web-hero-receiving`, `web-hero-done`, `web-hero-received`, `web-hero-failed` | the browser's page: its picture on Home and on each step (radar, progress ring, outcome), one shared pair from step to step |
| `sidebar-brand`, `narrow-bar`, `sidebar-bar`, `page-bar` | the sidebar's name; the desktops' own title bar (narrow window; over the sidebar and the pages) |
| `sidebar`, `pages` | a wide window's sidebar, and the pages column right of it |
| `receive-qr` | Receive's QR code (as wide as its card) |
| `drop-target`, `drop-hint` | the window's one target for files dropped anywhere in it; the frosted hint it shows while files are dragged over it (outside Send) |
| `apps-loading`, `recent-loading`, `library-loading` | skeletons in the shape of what loads: Apps' heading and rows, Send's Recent files rows (computers), the media browser's tiles or rows |
| `status`, `looking`, `devices`, `device`, `close-by`, `cancel-chosen`, `send-chosen`, `group-device`, `group-summary` | Home's status pill, the words under the radar while looking, the list of nearby devices, one device's row, its *Close by*, Cancel and "Send to N devices" (round icon buttons) while choosing; a send to several devices: a device on its radar, *Sent to N of M* |
| `close-by`, `device-row`, `close-send-banner`, `close-cancel`, `close-send-setting` | Home's "Close by" mark on a device's bubble; one of Send's device rows (its detail says "Close by" and how the device was found); the banner "Sending to … Held close" and its Cancel (ADR-019); Settings' "Send to a device held close" |
| `bluetooth-status` | Settings: what Bluetooth does, under "Visible to nearby devices" (looking, hidden, or why it cannot start) |
| `change-avatar`, `rename`, `save-to`, `save-to-downloads` | Settings |
| `local-network-continue` | the first-launch local-network explanation (macOS, iOS) |

Add an id when a test needs a control; add it to this table.

### Shared transitions

A view keyed with `ui::shared_bounds` is one end of a shared pair
(docs/animation, "Shared elements"): when it comes in the update
its pair leaves, NSH starts it at the frame the other showed at and sends
that frame, then its own, under a `LayoutAnimation` with its
`sharedTransition` (`ui::motion::shared`). `tests/common/shared.rs`
watches the batches for that (`Moves::watch`; its `moved(test_id)` finds
the view by the test id its `ViewProps` carry). Three things it showed
while this was built, worth knowing before adding another pair:

- NSH moves a pair only when its two frames differ. Two ends drawn in the
  same frame (Home's Send and Receive giving way to the choice's actions)
  get nothing: the old view goes and the new one shows at once.
- The runs of a `dynamic` give each unnamed element the old element of
  its kind, keeping its view: nothing leaves, so nothing pairs.
  `ui::shared_bounds` takes an `end` (`Element::key`) to name each end
  differently. A `when` and its `otherwise` need none since NSH 0.12: they
  make views with a shared key anew.
- Views pushed onto a stack never pair with the page below
  (iOS's `zoomTransition` aside).

Each test also failed with the key taken away (and the transfer page's
with both ends named alike) before it passed.

### Notes for `nsh test`

- **First launch on Apple platforms** shows the local-network explanation
  over Home, once the engine has started. `e2e/app.test.ts` waits for the
  engine (Home's "Visible as …" line, a `text:/…/` regex selector), then
  presses `id:local-network-continue` if it is there, as a person would.
- **Line tables only, for every dev build** (`.cargo/config.toml`
  `[profile.dev] debug = "line-tables-only"`, which NSH's generated
  workspace reads too). Panics keep their file and line; test binaries and
  NSH's development hosts are about a third of their size with full debug
  info (each app test binary was ~1.1 GB, and ~30 of them filled a 50 GB
  disk); and one setting for `nsh check`, `nsh test` and `cargo test`
  lets them reuse each other's builds, where a per-step override rebuilt
  everything for a changed profile. Android's e2e alone goes further
  (`CARGO_PROFILE_DEV_DEBUG=0` in `scripts/android-checks.sh`): with full
  debug info its host came to 3.7 GB and the emulator refused it
  (INSUFFICIENT_STORAGE, 5 GB free); with none it is 752 MB.
- **Desktop runs declare a window.** Since NSH 0.7.0 a Rust root on the
  desktops shows nothing until it declares `window()`; headless runs as
  macOS or Windows (`tests/design.rs`, `tests/multi.rs`) caught it
  (an empty screen) before any platform run.
- **A computer's window opens at its own size.** Since NSH 0.12.0 a
  headless run as macOS, Windows or Linux opens the app's window at its
  `default_size` (1040 × 720), whatever `EngineConfig::viewport` says; a
  test of another size starts with `window::start`
  (`app/tests/common/window.rs`), which sets the viewport after the first
  render. Phones and browsers take the viewport as it is.
- **What slides in is not on screen yet.** Since NSH 0.12.0 selectors
  match what is drawn, a sheet's animation included, and `wait_for` looks
  again only when the app renders or its time is up. Where nothing renders
  after a sheet, that is the whole timeout (20 s in `tests/request.rs`),
  and a part further down may still be missing: wait with
  `shown::appears` (`app/tests/common/shown.rs`), which looks after each
  frame (`Headless::next_change`), for each part the test reads.
- **Environment variables do not reach the app** under `nsh test` unless
  `nsh.json` declares them in `capabilities.process.env`, and declaring any
  capability makes NSH refuse everything undeclared. DexDrop declares none,
  so `DEXDROP_NO_DISCOVERY` works in the headless tests (same process) but
  not in `nsh test`: the e2e suite runs with discovery on.

### Speed

- **Never sleep.** Wait for what should appear (`wait_for`, `waitFor`,
  `wait_until` with a condition on the screen), not for time; to check
  that nothing more happens, `settle()` (the engine says when it is idle).
  Waits for what the engine writes from its own threads are regex
  selectors too (`tests/ui.rs`: `text:/ · [^ ]{4}-…$/` for a device ID),
  not polling loops; `tests/perf.rs` runs on the manual clock, so its
  pauses move the clock rather than sleep.
- **Manual clock for timers.** `config.clock = Clock::manual(..)` and
  `app.fast_forward(..)` / `run_for(..)` run the app's timers at once
  (`tests/perf.rs`: an idle test went from ~15 s to ~1 s).
- **Count, don't time.** `app.observe` sees each step's mount batch; the
  counts are deterministic, timings on shared machines are not. Budgets
  live in `tests/perf.rs` (and the hold-close countdown's in
  `tests/close.rs`, beside its loopback radios). A step that moves the
  manual clock at once runs every timer due in one turn and commits once:
  to count what a device commits per tick, step a frame at a time
  (`fast_forward(1000 / 60 ms)` in a loop). Steps also run a native
  animation that ends by itself to its end at once (NSH's testing guide,
  "Controlling time"); one that loops runs along with the clock. Timings need `--release` and the minimum of
  several runs (`dexdrop bench`; `--to N` sends to N receivers at once).
- **Filter.** `cargo test -p dexdrop-app <name>`, `nsh test … --filter <name>`.
- **Reuse builds.** `nsh test` builds the development host once and reuses
  it (~0.5 s on later runs). `--jobs N` (NSH 0.7.0) runs test files side by
  side; DexDrop has one e2e file, so it gains nothing yet.

## The development loop

- `cargo test …` headless after each change (seconds).
- `cd app && nsh test e2e/app.test.ts --target linux` to see it on a real
  platform; `xvfb-run -a` where there is no display.
- `nsh run --target linux` (or `ios`, `android`) rebuilds and restarts on
  Rust changes (no hot reload for Rust; state starts fresh).
- native-sim (`.github/workflows/native-sim.yml`) streams the iOS
  simulator build to a browser for manual checks.
- Play videos (`.github/workflows/play-videos.yml`, run by hand, or by a branch push that changes it) records
  the videos Google Play's permission declarations ask for on an emulator
  (`scripts/play-videos.sh`, agent-device, the CLI inside the emulator as
  "My laptop"), from a CI run's APK; artifact `play-videos`. Beside them,
  not for Play, the transfer page's shared transition as a person sees it
  (`transfer-result.mp4`, and `transfer-result-slow.mp4` with Android's
  animator 5× slower); Run workflow's `only: transition` records those
  alone. CI's plan runs nothing for these two files.

## CI

**macOS and iOS are off** (11 December 2026): DexDrop ships on Android and
Windows for now and its owner has no Apple devices, so no run builds or
checks them unless it names them: `[ci apple]` in a commit message, or
Run workflow with `apple`. `all`, a push to `main`, a tag and changed
Apple code leave them out (`scripts/ci-plan.sh`). That skips Package
macOS and iOS simulator, App e2e (macOS, iOS simulator) and the engine
tests on `macos-15` (with the iOS lint), the macOS runners' 50, 31 and
14 minutes. Apple code still compiles where other targets do not stop
it, but nothing checks it: build Apple again before relying on it.

**Releases.** A push to `main` builds everything but Apple; when the
packages (Android, Windows, Linux, and Apple in a run that builds it)
built and passed their checks, the
**Release** job publishes `v<version>-build.<run>` (`app/nsh.json`'s
version, the run's build number) as the latest release: the APK, the
Windows installer and portable zip, the Mac app zipped with `ditto`
(permissions and signature kept) when the run built it, the Linux app,
the command line for each and `SHA256SUMS.txt`. A `v*` tag publishes a release under its own
name. A package whose checks fail publishes nothing. The
`native-sim-build` release is the simulator app for native-sim sessions,
a pre-release that is never the latest.

**Google Play** (docs/PLAY.md). With the keystore's secrets set, the
Android job also writes the App Bundle (`dexdrop-android-play` artifact,
with its native debug symbols) on `main`, `v*` tags and when Run workflow
names a Play track, and beside it the other stores' APK, arm64-v8a and
armeabi-v7a only (`dexdrop-android-stores`, docs/STORES.md); the **Google Play** job uploads it with `nsh publish
android`, after the Android job and its emulator checks passed, on every
`v*` tag (to `PLAY_TRACK`, internal by default) and on Run workflow's
`play` choice. Without `PLAY_SERVICE_ACCOUNT_JSON` it says so and does
nothing.

A run does only what it needs. Its first job, **Plan**
(`scripts/ci-plan.sh`, whose rules check themselves first with
`--self-test`), decides which jobs run and says why in the run's summary:

- **Everything** (but Apple, above) on a push to `main`, on a `v*` tag, on every pull request, and when the
  workflow, `Cargo.lock`, `Cargo.toml`, `app/nsh.json`, `app/Cargo.toml`,
  `app/e2e/` or a path no rule knows changes.
- **Run workflow** (Actions › CI): choose `platforms` (`android`, `apple`,
  `windows`, `linux`, `web`, `engine`, `app`, `all`) and `checks`; with
  checks off only that package is built and uploaded (its artifact; for
  Android about 40 minutes since its libraries are built with fat LTO,
  docs/PACKAGING.md "Size"); `play` names a Google Play track to upload the
  checked App Bundle to (`android` or `all`, checks on).
- **A commit message tag**, in the subject line or on a line of its own
  (a tag quoted inside a sentence is not one): `[ci android]`,
  `[ci apple windows]`, `[ci all]` (without Apple), `[ci none]`; `build` in it skips the
  checks (`[ci android build]`). GitHub's `[skip ci]` skips the run.
- **Otherwise the files changed** since the branch's last successful
  run (so a run cancelled by the next push is not skipped; else since the
  last push, and since `main` for a new branch): docs alone run nothing; engine crates run the
  engine tests (Linux and Windows) and the app UI tests; app code runs the app UI
  tests; a platform's own code runs its package and checks (Android: the
  Java bridges, `jvm.rs`, `apps.rs`, `assets.rs`, `nsd.rs`,
  `app/src/android.rs`, `scripts/android-*`; Apple: `dexdrop-photos`; both phones: `dexdrop-nfc`, `dexdrop-scan`, `scripts/build-aar.sh`; Apple also
  `bonjour.rs`, the iOS and macOS check scripts; `desktop-check.py`: the
  three desktops; each platform's own Bluetooth and direct-link modules,
  `src/ble/*` and `src/direct/*` named `win.rs`, `linux.rs`, `apple.rs`,
  `android.rs`, and `ble/aware.rs`), and so does any changed Rust line
  under `cfg(target_os = …)` / `target_arch = "wasm32"`.

A newer push to a branch cancels its push run still going. Manual runs
(Run workflow) are a group of their own, so asking for one package does
not cancel the push's run.

Artifacts are per platform (`dexdrop-android`, `dexdrop-windows-x86_64`,
`dexdrop-linux-x86_64`, `dexdrop-macos-arm64-unsigned`,
`dexdrop-ios-simulator`, `dexdrop-web`): a run uploads those it built.

| Job | NSH | Then |
|---|---|---|
| Engine tests (Linux, Windows, macOS) | `cargo test` of the engine crates; on Linux also two CLIs, one taking the other's invitation (`send browser`, `receive --from`) and comparing the file; on macOS also `cargo clippy -p dexdrop-net --target aarch64-apple-ios -- -D warnings` (the iPhone's direct link joiner) and `cargo clippy -p dexdrop-nfc -p dexdrop-scan --target aarch64-apple-ios -- -D warnings` (Core NFC, the live scanner) | the transfer benchmark |
| App UI tests (Linux) | `cargo fmt --all --check`, `cargo clippy -p dexdrop-app -p dexdrop-photos -p dexdrop-nfc -p dexdrop-scan --all-targets -- -D warnings` (NSH's loop for a Rust app), `cargo test -p dexdrop-app -p dexdrop-nfc -p dexdrop-scan` (iPhone, Android, performance, tapping phones, live scanning) | — |
| Package Linux | `nsh check` (cargo check --all-targets, then the e2e test's TypeScript), `nsh test e2e/app.test.ts --target linux` under Xvfb (X11), then again on Wayland (a headless Weston, `GDK_BACKEND=wayland`, `DISPLAY` unset; `e2e-linux-wayland.xml`, `shots-linux-wayland/`, `weston.log`; on NSH 0.9.0 it found the root laid out at 390 x 844 in a 1040 x 720 window, fixed in 0.12.0) | desktop check |
| Package Windows | `nsh test … --target windows` | the installer's Send to shortcut (installed silently, checked, uninstalled), desktop check |
| Package macOS and iOS | — (the e2e runs in its own job, below) | desktop check, agent-device macOS and iOS checks (publishing the simulator build for native-sim may fail, as GitHub's API did in run 92, without skipping them; the macOS check answers the runner's own local-network prompt before the Open panel); the iOS check also fails an app whose `Info.plist` lacks `NSPhotoLibraryUsageDescription`, then grants the simulator's photos, adds a photo of its own (`scripts/fixtures/dexdrop-check.jpg`, `simctl addmedia`) and chooses them in the media browser; the simctl grant does not reach PhotoKit on the iOS 26 simulator, so the check taps the browser's Allow access and answers PhotoKit's prompt with Allow Full Access (`08-photos-prompt`), the flow users see; it then taps its own photo and Add 1 item (`08-library-added`; CI run 104 listed 7 items with PhotoKit's thumbnails) (then Files: `note.bin` picked in the document picker's open mode from On My iPhone › DexDrop, added to Send, and one note.bin in the app's container, i.e. no copy; `09-doc-picker`, `09-doc-added`, best effort, warnings only; a Photos prompt still showing from the step before, as in CI run 107 where it came after 20 s, is answered first, and the check waits up to 60 s for it) (`08-library` shows what Photos opened; a warning, not a failure, naming whether the browser asked for access, listed nothing or did not open) |
| App e2e (macOS, iOS simulator) | `nsh test … --target macos`, then `--target ios`, on a runner of its own beside packaging (45 min each): `nsh test` builds the app again for NSH's development host, which after an hour of packaging on the same runner did not finish within 25 and 30 min (run 91, NSH 0.7.0); on its own runner it takes 25.7 min on macOS and 22.8 min for the iOS simulator, building included (run 92, no cache yet); its own runner also keeps the e2e's local-network prompt away from the agent-device checks | — |
| Package Android | the packaged APK's manifest read back with `aapt2` (no `REQUEST_INSTALL_PACKAGES`, the launcher `<queries>`, the camera apps' `<queries>`, the share sheet's `SEND_MULTIPLE` filter, `FOREGROUND_SERVICE_DATA_SYNC` and `TransferService`, the launcher icon, the Java bridges' classes in the dex, `AssetsBridge`, `PickerActivity` and `DirectLinkBridge` included; the service's `connectedDevice` and `dataSync` types, `FOREGROUND_SERVICE_CONNECTED_DEVICE` and the notifications' `TransferActions` receiver (docs/BACKGROUND.md); tapping phones' `ApduService` bound with `BIND_NFC_SERVICE` for `HOST_APDU_SERVICE`, `NFC`, `android.hardware.nfc.hce` not required, and DexDrop's application ID in its resource (docs/NFC.md); the live scanner's `ScannerActivity` and `ScanBridge`, the camera not required (docs/SCANNING.md); the direct link's Wi-Fi permissions, with `NEARBY_WIFI_DEVICES` never for location and fine location only up to Android 12 (from `android/direct-link.aar`); the granular `READ_MEDIA_*` and never `MANAGE_EXTERNAL_STORAGE`, ADR-009), then `scripts/android-checks.sh` (the agent-device part presses History, Settings and Share on the system's tab bar and waits for each page's own words ("Files you send and receive show up here", "Visible to nearby devices", "Visible as"), not the tab's label, which is on the bar whether the page changed or not (it passed while no tab switched); before sending with Receive's code it notes when the app had to register its advertisement again because Android had not published the replacement with the code open (`NsdBridge.reassert`; before it, run 47306908352 failed this step twice with "No nearby device is showing a code", the registration never confirmed after Android's mDNS sockets restarted during the relaunch); it also checks the identity key is in the Android Keystore, reading the app's storage with the emulator image's `su` since the APK is not debuggable, and an older install's identity (made by the CLI, its key in the file) written over the app's moves into the Keystore when the app starts again, keeping its certificate, `TransferService` runs in the foreground while sending, and with nothing moving (*Ready to receive*, docs/BACKGROUND.md); with DexDrop's task removed as a swipe in Recents does (`am stack remove`, else Home), its process and service run on, the CLI sends it 1.5 MB by name, received intact with no screen, the end the background driver's notification (`dexdrop-done`, waited for up to 15 s, required; Home is checked to leave DexDrop not resumed), and DexDrop opens again (`09c-reopened`), the installed app requests `READ_MEDIA_IMAGES` and not `MANAGE_EXTERNAL_STORAGE` (`dumpsys package`), Receive's direct link started where the emulator image offers Wi-Fi Direct (the nearby-devices prompt allowed), on or saying why, without a crash, or noted as not offered (`08a-receive-direct`), and a photo pushed into MediaStore (`scripts/fixtures/dexdrop-check.jpg`, a real JPEG so the system makes its thumbnail) is chosen in the media browser and added with no copy in the app's own storage (`/data/data/<pkg>`, `Android/data/<pkg>`; `14-library`, `15-library-added`), a frozen emulator app's "isn't responding" dialog over the launch (run 120, Pixel Launcher) is answered with Wait and DexDrop brought back once, and the app did not crash: a crash fails the check with the exception from logcat's crash buffer, as run 90's `ForegroundServiceDidNotStartInTimeException` did): `nsh test … --target android` on the emulator, then the agent-device check whatever the first did (the step fails if either did; free space and the host APK's size go in `device-storage.txt`; `launcher.png` shows the launcher's app list with the adaptive icon) | agent-device emulator check |
| Deploy web page (Vercel) | — | after Package web on a push: its site to Vercel with `VERCEL_TOKEN` (`main` to production, other branches to a preview, the address in the run's summary); a notice and nothing else without the secret |
| Package web | the wasm-bindgen CLI of the version NSH links (0.2.129, pinned in `app/Cargo.toml`), `nsh package --target web`; its `dexdrop-web` artifact is also the page the app packages embed (Package Linux, Android, Windows and Apple wait for this job and set `DEXDROP_WEB_BUNDLE`, ADR-029; without it, when the plan skips it, they package without the page) | — |
| Web page in a browser | — | after Package web: the CLI built with the page inside; `app/e2e/web.test.ts` (NSH's test runner, the runner's Chrome), which builds the page first, then runs against two CLIs over the internet | the text the browser sent, checked in the receiving CLI's folder; the sending CLI's file taken by the browser |

JUnit reports (`--junit`) go in each job's check artifact
(`desktop-check-*`, `e2e-apple`, `android-check`, `web-check`).

**Build caches.** `nsh package`, `nsh check` and `nsh test` build in the
app's own `app/target` (docs/cli: `CARGO_TARGET_DIR` defaults to the
app's `target/`), so every job that runs them caches it beside the
workspace's `target` (`Swatinem/rust-cache` `workspaces: . -> target`,
`app -> target`); before, each NSH build in CI started cold (run 151:
`nsh package` 8 to 36 min a target). With one dev profile setting for
every step (`.cargo/config.toml`), the e2e's development host reuses what
`nsh check` built. The web job no longer builds `dexdrop-web` for wasm on
its own: `nsh package` builds it, in its own target directory.

Measured in CI run 64: on Linux the e2e step takes 4.7 min (2.8 min
building the development host, 3 tests at ~27 s under Xvfb), on Windows
7 min (6.8 min building, 3 tests at ~2 s), on macOS 4.5 min (4.2 min
building, 3–6 s a test). Run 65, after the agent-device checks: macOS
11 min (10.7 min building, 2.5–10 s a test), iOS simulator 11.7 min
(10.6 min building, 7–10 s a test). On Android `nsh test` builds the development
host for all three ABIs (~10 min), installs it in 6 s and runs the three
tests in 2.6–4.2 s each (run 67). Run 67's e2e steps: Linux 7.5 min,
Windows 8.8 min, macOS 12 min.

Run 69 (b2ae85c) was the first with every job green, the e2e suite on all
five targets included. Its e2e steps: Linux 14 min (a slow runner; 4.7–7.5
min before), Windows 7 min, macOS 11.7 min, iOS simulator 6.6 min,
Android 7.3 min (3.1–3.4 s a test), then the Android agent-device check in
92 s. Build times dominate everywhere; the tests themselves take seconds.

**CI caches** (10 December 2026). The caches stopped hitting: run 288 on
`main` (7e50e8f) restored none, and the branch run before it one (Package
Android). A run of every job saved 17.8 GB of `rust-cache` (Package
Android 3.5, Linux 3.2, Windows 2.6, App e2e Apple 2.1, Package Apple 1.4,
App UI tests 1.1, Package web 1.0, Engine tests 0.8–0.9 each, Web page in
a browser 0.35), and every branch run saved its own as well. A repository
keeps 10 GB free (more is a paid repository setting, Settings › Actions),
and GitHub evicts the oldest past it, so each run evicted what the next
needed and every NSH build started cold: the e2e's development host took
23 min on Windows, 14 on Linux, 11 for Android's x86_64, 9 each on macOS
and the iOS simulator (its crates come at `opt-level = 3` even in a debug
build: NSH's generated workspace sets `[profile.dev.package."*"]`), and
`nsh package` 9–23 min, against 2.8 min for the Linux host in run 64,
when the cache hit. So:

- Only `main` saves (`save-if`); branch and tag runs restore `main`'s.
- Only the jobs CI waits longest for save: Package web (every package job
  waits for it), Linux, Android, Windows and Apple (when a run builds it). Engine tests, App UI
  tests, Web page in a browser and App e2e Apple do not (`save-if: false`):
  they finish well before the packaging jobs. With a larger limit, saving
  them is one line each.
- NSH's describe build (`app/target/describe`, 2.8 GB on disk, 0.66 GB
  compressed; its own `describe` profile, without debug info) is deleted
  before the cache is saved: it rebuilds in 2–5 min.
- The e2e stays a debug build. In NSH 0.9.0 `nsh test --release` built the
  crates in debug again (9 min on 4 cores) and then in the `release`
  profile, not the package's `runner`; 0.12.0 changed how it builds
  (#8813), which has not been measured here.

NSH itself comes from `native-shell/setup-nsh` (NSH's documented action,
pinned to its v1.0.0 commit) at `NSH_VERSION`, with `cache: false`: the
download takes 3–6 s, less than a cache restore, and the cache space goes
to Cargo. Android's job asks it for the `android` component.
