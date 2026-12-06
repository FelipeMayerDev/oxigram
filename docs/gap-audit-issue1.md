Gap audit — experimental/egui-chat @ origin/main c672afa vs issue #1 (tdesktop 7.3.2 1:1) — refresh after PRs #113–#131

Read-only. Nothing built. Refresh of `docs/gap-audit-issue1.md` written at 92ce00c (PR #116); the previous audit's roadmap had been eaten by PRs #113–#131 (SVG+raster icon set, theme tokens, reference captures, chat-list/chrome, bubbles, playback, wallpaper set, info panel + header, emoji/sticker panel, settings sections, threads/replies + discussion, context menu completion, scheduled/pinned lists, selection mode, full-window lightbox, discussion original-post header, real-account drawer). Every EXISTS row cites code read at c672afa; MISSING rows were grepped (keywords at the end). Paths under `experimental/egui-chat/src/` unless stated. `~` before a line = approximate. Status vocabulary: **EXISTS** = first version in egui; **EXISTS-fidelity** = exists but diverges from tdesktop; **MISSING**. Calls and multi-account stay out of the ranking (issue #1 "Fora de escopo"). Declared skips from the PR bodies (#121–#131) are folded into the STILL MISSING columns and marked *(declared)*.

## Top remaining (ranked by impact vs effort)

1. **Send state: pending clock / failed "!"/ ticks in chat-list rows** — only menu icons Read/Unread exist; no per-row or per-bubble send state (`appearance.rs` ticks exist as icons only). Small effort, high "feels alive" impact *(declared: pending/failed marks)*.
2. **Group avatars in history + chat-list row leftovers** — `bubble.paint` still gets `sender_avatar = None` (`cache_chat.rs:19028`); no bold unread names, no "Rascunho:" label, ripples *(declared)*. Small effort, daily visibility.
3. **Poll voting + full reaction picker** — polls are read-only (`bubble.rs:192-283`); reaction picker is the allowed list only (`cache_chat.rs:10765`, `4292`); no who-reacted. Medium effort, high impact in groups *(declared: poll voting)*.
4. **Custom emoji + animated stickers** — glyph-only emoji, static sticker tiles (`bubble.rs:2232-2262`, `cache_chat.rs:6181-6243`); last big render gap *(declared: animated stickers/emoji vector)*. Medium-high effort, high impact.
5. **Seen by / views** — MISSING entirely *(declared)*. Medium effort (core), high impact in channels.
6. **Privacy & Security beyond passcode/blocked users** — no Last Seen, Profile Photo, Forwarded, Sessions, 2FA sections *(declared)*. High effort, high impact.
7. **Novo grupo / Novo canal creation flows** — drawer rows are disabled stubs (`cache_chat.rs:15147` region; no create `Request` in core) *(declared)*. Medium-high effort, blocks real use.
8. **Light theme** — dark only; drawer Night mode row renders the switch disabled (`cache_chat.rs:5349`) *(declared)*. Palette is fully tokenised, so medium effort.
9. **In-chat/global search fidelity** — no prev/next, filter chips, or in-bubble highlight in the search window (`cache_chat.rs:12601`); global search has only Chats/Messages tabs (`GlobalSearchTab` `cache_chat.rs:624`), no recents/date headers *(declared: extra tabs)*. Medium effort, medium impact.
10. **Composer/attach polish** — SendFilesBox is still a strip (`attachment_preview_box` `cache_chat.rs:124-241`), no drag hover overlay; no Spoiler/Pre buttons, text-only toolbar, no markdown input *(declared)*; free-text schedule date/time (`cache_chat.rs:12320-12326`) *(declared: calendar)*. Medium effort per item, medium impact.

Closed from the original top-10: **#1 threads/replies** (clickable chip + discussion open, PR #125; original-post header, #130), **#2 Info action buttons + media grid** (#122), **#3 header typing/⋯ menu/connection bar** (#122), **#6 document download + lightbox actions** (#120, #129), **#9 selection + context menu + scheduled/pinned lists** (#126, #127, #128) are closed. **#4 emoji panel**, **#5 playback**, **#7 settings sections**, **#8 chat-list fidelity**, **#10 rich text/icons** are largely closed, each with named leftovers below (vector emoji, round forms, My Account edit, folder-filter chips, custom emoji, pending marks).

Headline: nearly every row that was ❌/🟡 at 92ce00c now has a first version in egui. What remains is (a) fidelity of stock-egui-shaped pieces (search surfaces, attach flow, send state), (b) render features that need a new stack (custom emoji, animated stickers, round video/voice), and (c) the declared skips listed by PRs #121–#131, now folded into the tables.

## Design system (#2)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Color tokens | no tokens | EXISTS — `theme.rs:41` Palette (~120 roles, all tdesktop names) + additive `connecting_bar_bg`/`updating_bar_bg` (`theme.rs:104,107`), `emoji_skin_tones` `376`, `media_viewer_scrim/bar_bg` `382-385`, `selection_bar_*` `388-391`; `DEFAULT_THEME` `624`; `theme.json` hot reload (`theme.rs:910-935`) | Dark only — light theme *(declared)* |
| Layout metrics | 13px everywhere | EXISTS — `theme.rs:403` Metrics (st::-named fields: `menu_row_height`, `popup_radius`, `bubble_*`, `dialog_*`), `scaled()` `457`, `scale_factor` `520` | Calibrated against `st::` names, not against the measured 0.74 zoom; column limits live in `layout.rs:4-6` and the panel setup `cache_chat.rs:20963-21048` |
| Typography | 13px everywhere | EXISTS — `theme.rs:528` Typography, 17 roles per `st::`; Open Sans Regular+SemiBold registered in `appearance.rs:40-50` | No italic/medium font files (synthetic slant); `boxTextFont` 14 not tokenised |
| Icons | 5 hand-drawn | EXISTS — `icons.rs:9` enum (59 variants); `source()` `108-165` maps 28 tdesktop SVGs (PR #113) + upstream `@3x` PNG masks (PR #118); `rasterize` `199`, texture cache `169` | Hand-drawn fallback arms only `Animations` `291`, `LogOut` `298`, `Play` `303`, `Pause` `310`, `Fullscreen` `314`; `Icon::Wallpaper` has neither asset nor arm, so the header wallpaper button (`cache_chat.rs:18494`) paints no glyph; verified badge still hand-built (`appearance.rs:423`) |
| Interface scale | — | EXISTS — 12 stops 75–300 % (`theme.rs:8`), persisted via `Preferences.interface_scale` (`layout.rs:195`) | 75/85/93 % are not tdesktop stops |
| Tooltip/menu/popup style | — | EXISTS — `theme.rs:556` TooltipStyle, `573` PhotoMenuStyle; context-menu groups open hand-drawn secondary popups (`photo_menu.rs:159-230`) | Submenus are custom, not stock `SubMenu` (no arrow glyph, hover-open rules hand-rolled); menu width fixed |
| Scrollbars | egui default | EXISTS — Telegram-style overlay scrollbar app-wide: 10 pt on hover, thin idle rail (`appearance.rs:127-136`) | Idle-hide delay/animation not timed like tdesktop (`defaultScrollArea`) |

## Layout / Shell (#3)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| 3 columns | ❌ | EXISTS — `layout.rs:146-173`; list/info/history panels `cache_chat.rs:20961-21045`; Info width clamp 292..392 (`cache_chat.rs:20963-20966`) | Two-dialog-column mode; Info hard cap 392 (tdesktop caps wider) |
| Adaptive modes | ❌ | EXISTS — single column below 640 pt with back button (`layout.rs:151-157`); Info auto-hides when it doesn't fit | "Open chat in new window" |
| Column shadows | — | EXISTS — `windowShadowFg` 1 px separators between columns (`cache_chat.rs:21058-21067`); drawer scrim edge `15180` | Header bottom shadow not drawn |
| Window title/state | — | EXISTS — `update_window_title` `cache_chat.rs:8586-8603`; layout `Preferences` persisted (`layout.rs:181-208`) | Title format `"Title – (N)"` vs tdesktop `"(N) Title"`; archive state/active folder/selected chat not persisted; maximize not verified |
| Header bar | 39.4 pt | EXISTS — `metrics.top_bar_height`; typing status replaces subtitle (`cache_chat.rs:18434-18457`), member+online count `18312-18327`, verified badge `18416-18424`, ⋯ menu `18458-18477` | Header icon set diverges: wallpaper button + info toggle + menu, search only via the ⋯ menu ("Buscar", `cache_chat.rs:17170`) instead of tdesktop's search icon; menu keeps non-tdesktop sync/connect/autoplay items (`17219-17233`) |
| Connection status | ❌ | EXISTS — full-width bar above the header, amber connecting / grey updating with spinner (`cache_chat.rs:17235-17262`, call `17267`) | Proxy-specific states; label strings |
| Wallpaper | own wallpaper | EXISTS — 8 built-in backgrounds (`appearance.rs:232-237`), picker popup in the chat header (`cache_chat.rs:18484-18525`), `WALLPAPER_TILE/SCRIM` tokens (`theme.rs:11-14`), persisted index (`layout.rs:189`) | Per-chat wallpaper and blur *(declared)*; tdesktop's intensity slider (ours is a fixed scrim); picker lives in the header, not Settings→Chat background |
| Drawer | ❌ | EXISTS — `navigation_drawer` `cache_chat.rs:15147`; account header opens My Account (`15203-15230`); rows in tdesktop order: Novo grupo/canal (disabled stubs), Novo contato/Contatos, Mensagens salvas, Arquivados with unread badge (`15388-15411`), Night mode row with disabled switch (`drawer_night_mode_row` `5349`) | Novo grupo/canal creation flows MISSING (no core `Request`) *(declared)*; Novo contato only opens the contacts list (no add-contact form); Night mode inert |

## Chat list (#4)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Row | 🟡 basic | EXISTS-fidelity — `chats()` `cache_chat.rs:16516`; sender name peer-colored (`16921`, `appearance.rs:296`), SVG mention badge (`16967`), verified badge (`16848-16855`) | No bold unread name, no "Rascunho:" draft label, no send-state ticks, no ripples *(declared)*, no scam/bot tags, no forum/topic rows |
| Unread/mention badges | 🟡 | EXISTS — `widgets.rs:138` badge + `badge_width` `160`; mention badge drawn from upstream SVG (`cache_chat.rs:16967`) | Badge geometry still partly literal in `widgets.rs` |
| Mute/pin/verified | ❌ | EXISTS — mute icon, pin and verified in rows (`cache_chat.rs:16848-16855`, row menu `16990-17050` with Fixar/Desafixar toggle `17028` and Silenciar por submenu `17046`) | Row menu lacks Bloquear, Denunciar, Adicionar à pasta, notification-duration order parity; pins not re-sorted in `filter()` (`8562`) |
| Archived / Saved | 🟡 / — | EXISTS — archive row with unread badge (`cache_chat.rs:16628-16690`), archived view, Saved via `open_shortcut_chat(0)` from the drawer | Archive row has no chevron; no auto-archive setting |
| Folders | ❌ | EXISTS-fidelity — folder tabs with accent underline + unread pill (`cache_chat.rs:16604-16614`, `widgets.rs:169` tab), folder editor `15745`, muted-unaware unread count `2372-2382` | `folder_unread_count` ignores muted chats; the People/Groups/Channels fallback chips (`ChatListFilter` `cache_chat.rs:949-955`) are not tdesktop |
| Pins / mute / read state | ❌ | EXISTS — `Request::PinDialog/Mute/Read/Unread` wired from the row menu (`cache_chat.rs:16990-17050`) | See Mute/pin/verified row |
| Contacts | ❌ | EXISTS-fidelity — contacts page `cache_chat.rs:15974` (full-window `CentralPanel`, photo avatars, click-to-open) | Not a dialog-column window *(declared)*; no "Adicionar contato" flow |
| Local search | 🟡 | EXISTS-fidelity — title substring filter (`cache_chat.rs:8562-8580`), search field grows from the header icon (PR #117, `16537-16565`) | No username/phone match, no highlight, no clear button |
| Global search | ❌ | EXISTS-fidelity — `global_search_surface` `cache_chat.rs:16183`, Chats/Messages tabs (`624-628`), 300 ms debounce (`8385`) | No file/link/music/voice/GIF tabs *(declared)*, no recent searches, no date headers (`16433-16516`), English strings mixed in |

## History (#5)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Header | 🟡 | EXISTS — typing status, member count, verified badge, ⋯ menu with Mute/Unmute + duration submenu, Search, Clear history, Leave/Delete by kind (`cache_chat.rs:17123-17233`, `18312-18477`) | Menu bottom keeps sync/connect/autoplay items; header search is menu-only |
| Connection status | ❌ | EXISTS — full-width connecting/updating bar (`cache_chat.rs:17235-17262`) | Proxy states; English label |
| Header search | ❌ | EXISTS-fidelity — search window with results and jump-to-message (`cache_chat.rs:12601-12635`) | No prev/next navigation, filter chips, or in-bubble highlight; opened from the menu, not an expanding field |
| Text formatting | ❌ | EXISTS — `pre`/`quote` render as blocks with mono background + copy button (`rich_text.rs:210-251`, `397-398`; `bubble.rs:90` `copy_code`), mention color + `t.me` link (`rich_text.rs:375-411,521`), `bankCardNumber` mono `384`, spoiler rounded cover with shimmer (`bubble.rs:1819`) | Custom emoji MISSING *(declared)*; `mentionName`/hashtag colored but not clickable; no spoiler reveal animation; blockquote styling minimal; viewer shows spoilers revealed |
| Grouping/tail | 🟡 | EXISTS — grouped gaps + radii from Metrics (`theme.rs` `bubble_gap_grouped/bubble_gap`, `bubble.rs:1517-1534`) | Group sender avatars never shown — `bubble.paint(..., None, ...)` at `cache_chat.rs:19028` |
| Reply bar | 🟡 | EXISTS — reply bar with media thumbnail (`bubble.rs:32` `reply_thumb`, paint `2273` region), jump via `jump_to_replied` (`cache_chat.rs:8782`) | "Comments"/external-reply variants; target must be loaded |
| Reactions | text only | EXISTS-fidelity — pills use `msgIn/OutBgSelected` + `replyIn/OutBg` tokens (`bubble.rs:1662-1766`); picker from `allowed_reactions` (`cache_chat.rs:10765`, worker `4292`) | No full picker (all emoji/sticker/custom, paid ★), no who-reacted list; poll-style vote counts only |
| Photo / GIF | 🟡 | EXISTS — GIF badge + play/pause overlay (`bubble.rs:2273-2281`, `cache_chat.rs:19287-19301`, bubble button `5117`), video duration badge `2283`, YouTube/web play overlay `2297` | GIF decode capped 240 frames (`chat_playback.rs:35`); crop-fill only |
| Video | 🟡 | EXISTS-fidelity — controls with play/pause, seek, time, speed `VIDEO_SPEEDS` (`cache_chat.rs:4902,5028`), unmute + volume (`4924-4926`), fullscreen action + viewport state (`5048-5054`, `6715`) | GStreamer/Linux only; no PiP; no round video *(declared)* |
| Voice / audio | ❌ | EXISTS-fidelity — waveform bubble (`bubble.rs:424-590`), separate `VOICE_SPEEDS` 1–3× (`chat_playback.rs:65`), audio controls (`cache_chat.rs:5124`) | Rectangular bubble — no round voice *(declared)*; no cover art/performer; no music queue/mini-player *(declared)* |
| File/document | ❌ | EXISTS — `DocumentCard` with per-type icon color (`bubble.rs:99-186`); `Request::DownloadDocument` to Downloads/Oxigram with progress + cancel (`cache_chat.rs:4309-4320`, `draw_download_progress` `6800`, call `19115`) | No open-after-download; no download for other media kinds; export path fixed |
| Sticker | ❌ | EXISTS-fidelity — static sticker render (`bubble.rs:2232-2262`) | Animated tgs/webm previews *(declared)*; no pack/set name; not sent from picker sets |
| Album | ❌ | EXISTS — `album_end` grouping (`cache_chat.rs:916`) + per-cell paint (`bubble.rs:1199` region) | Square cells only — no tdesktop ratio layouts *(declared)*; one checkbox per album *(declared)* |
| Poll / contact / location / dice | ❌ | EXISTS-fidelity — `PollCard` (`bubble.rs:192-283`), `SpecialMediaCard` (`297-343`), poll composer window (`cache_chat.rs:12125`) | Polls read-only — no voting *(declared)*; contact/location are text tiles (no avatar/map); invoice MISSING |
| Service messages | ❌ | EXISTS — colored peer name + per-action icon (`bubble.rs:21` `service_icon`, name color `698-710`) | Icon matching keyed on English core strings (PR #119 note) |
| Day / unread / date pill / pinned bar / "@" button | ❌ | EXISTS — sticky + in-flow date pills with fade (`bubble.rs:2163`), unread divider, jump-to-latest (`cache_chat.rs:17272`), floating "@" mention button (`10596-10695`) | Pinned bar has no ×/thumbnail/chevrons (`17359-17428`); unread-divider labels when boundary unloaded |
| Load older | — | EXISTS-fidelity — "Mensagens anteriores" button (`cache_chat.rs:18892-18903`) | Manual, not infinite scroll |
| Context menu | ❌ | EXISTS — Fixar/Desafixar toggle (`photo_menu.rs:122-124`), Copiar group incl. "Copiar com formatação" (`159-190`, markers rebuilt `cache_chat.rs:864-912`), Excluir… para mim/para todos (`204-220`), Edit caption for own media (`cache_chat.rs:10808`) | Favorite ★ and Translate MISSING (no backend) *(declared)*; album caption edit skipped *(declared)*; admin delete of others' messages in basic groups |
| Selection mode | ❌ | EXISTS — selection bar with count + copy/forward/delete/close (`cache_chat.rs:13895-13983`), checkbox overlay per bubble, shift range select (`18707+`, test `selection_anchor`), `msgSelectOverlay` tint | Bar sits in the composer slot, not the header *(declared)*; no drag sweep select *(declared)*; per-album checkboxes *(declared)*; copy is plain text |
| Edit last message | ❌ | EXISTS-fidelity — text + own single-media captions (`Action::Edit` `cache_chat.rs:10808`) | Album captions skipped *(declared)* |
| Scheduled / pinned lists | ❌ | EXISTS — scheduled bar above composer (`cache_chat.rs:17570`) + window with per-row cancel (`12399`); `SharedMediaTab::Pinned` ("Fixadas") in the info tabs (`958-967`) | Scheduled edit MISSING *(declared)*; bar doesn't refresh on new scheduled sends (no `UiEvent`); Pinned tab has no cached fallback; jump only within loaded history |
| Threads/replies | ❌ | EXISTS — clickable "↩ N" chip (`bubble.rs:80` `comments_chip`, hover/click `cache_chat.rs:18707` region + `open_comments` `8757`), opens discussion with jump-highlight (`Request::Discussion` `1285`), original-post header card with "Ver no chat" (`discussion_header_bar` `17429`, `Request::DiscussionRoot` `1291`) | Header resolves late when the discussion chat isn't in the dialog list (PR #125 note) |
| Seen by / views | ❌ | — | MISSING *(declared)* |
| Link preview | 🟡 | EXISTS-fidelity — site/title/description + thumbnail (`bubble.rs:916-950`, thumb ratio `1120-1134`) | No large-media layout *(declared)*; `no_webpage` always set in core |
| Pending/failed state | ❌ | EXISTS-fidelity — Read/Unread menu icons only | No clock (pending), no failed "!", no ticks shown on outgoing bubbles or list rows *(declared)* |
| Inline keyboard | — | EXISTS-fidelity — buttons under bubble (`bubble.rs:82`, paint `2027`; `Request::PressButton`) | No switch-inline/login/game styles |

## Composer (#6)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Multiline field | 🟡 1-line | EXISTS — growing field, Ctrl+Enter send (`cache_chat.rs:~11600-11680`) | No Enter-vs-Ctrl+Enter setting |
| Clip menu + attachments | ❌ | EXISTS-fidelity — attach button `cache_chat.rs:11669`, `attachment_preview_box` `124-241` with album toggle (`302`), drag & drop | SendFilesBox is a strip: no per-file caption, reorder, or per-type file icons; no drag hover overlay; no recent-media grid |
| Emoji/Stickers/GIF panel | ❌ | EXISTS — 345 pt panel (`PICKER_WIDTH` `cache_chat.rs:532`), tdesktop tab slider with underline (`6334-6392`), skin-tone selector (`6394-6440`), recents persisted (18, `layout.rs:192`), server sticker sets as titled sections (`6181-6243`), saved GIFs grid | Vector/color emoji *(declared)*; animated sticker previews *(declared)*; online GIF search *(declared)*; panel footer set-navigation strip; add/remove pack buttons; `emojiPanMaxHeight` 640 cap |
| Voice recording | ❌ | EXISTS-fidelity — record/stop/cancel bar with live duration, preview waveform before send (`cache_chat.rs:11147-11195`) | No hold-to-record, live red waveform, slide lock/cancel, pause/resume |
| Autocomplete | ❌ | EXISTS — @, #, command, :emoji: triggers (`autocomplete_token` `cache_chat.rs:5632`, `autocomplete_sources` `5732`), keyboard navigation `11485-11495` | No avatars in mention rows *(declared)*; command descriptions hover-only; capped at 6 |
| Formatting | ❌ | EXISTS-fidelity — Bold/Italic/Underline/Strike/Code/Link toolbar + link dialog with URL field (`cache_chat.rs:~11510-11790`); copy-side round-trip of `**`/`__`/`~~`/`||`/backtick markers (`864-912`) | No Spoiler/Pre toolbar buttons (markers accepted on copy only); text buttons, not SVG icons; no markdown input *(declared)* |
| Scheduling | ❌ | EXISTS-fidelity — Schedule button (`12016`) + dialog (`ScheduleDialog` `1357`, window `12261`) | Free-text date/time fields (`12320-12326`); no calendar/suggested slots *(declared)*; text messages only |
| Send as | ❌ | EXISTS-fidelity — `composer_send_as` `cache_chat.rs:11200` | Channels only; ComboBox, not a tdesktop menu |
| Counter / reply strip / draft | — | EXISTS — reply preview strip (`composer_preview` `cache_chat.rs:1822`), per-chat drafts in memory (`6636`) | Drafts not persisted across restarts (no field in `Preferences` `layout.rs:181-208`); counter is fixture-driven |
| Bot menu / slow mode / reply-to-comments | ❌ | EXISTS-fidelity — bot commands via "/" autocomplete (`Request::BotCommands` worker `cache_chat.rs:4004-4011`, sources `5840`) | No ⌘ menu button in the composer; slow mode MISSING |

## Media (#7)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Lightbox | ❌ | EXISTS — full-window overlay with scrim (`cache_chat.rs:12846+`, tokens `theme.rs:382-385`); ⋮ menu: Save as, Copy image, Copy caption, Copy link, Forward, Rotate, Flip, Delete for me/everyone (`cache_chat.rs:~13090-13160`, `viewer_menu_row` `13652`); filmstrip over the whole loaded list, virtualised; rich-text caption with clickable links; info row (sender · time · size) | Fullscreen toggle *(declared)*; rotate/flip not persisted *(declared)*; spoiler captions revealed; no dedicated info dialog |
| Video controls | ❌ | EXISTS — see History (speed/unmute/volume/fullscreen) | Linux-only backend; PiP; round video |
| Audio/voice | ❌ | EXISTS-fidelity — playback speeds, seek; download to disk | Music queue/mini-player *(declared)*; album art/performer |
| Download progress / cancel | ❌ | EXISTS — `draw_download_progress` `cache_chat.rs:6800` (bar + Cancelar button), wired `19115`, worker `4309` | Photos/GIFs export separately; no open-after-save |
| Save file | ❌ | EXISTS — photo Save/Copy via `photo_menu` actions → `Request::ExportPhoto`; documents to Downloads/Oxigram | No Save-as path dialog; document "open" missing |
| Album grid | ❌ | EXISTS — square cells | Ratio layouts *(declared)*; per-cell badges |
| Shared media tabs (Info) | — | EXISTS — 7 tabs incl. Pinned (`cache_chat.rs:958-967`); Photos/GIFs render a 3-column tile grid with hover overlay + date (`shared_media_grid` `17782`); other tabs list rows; tiles navigate to the message | No pagination *(declared)*; no per-tab counts; no Video/Similar-channels tabs; music/voice rows are 52 px lists |
| Storage settings | — | EXISTS — Data and Storage section (total size + Clear, `cache_confirmation_window` `15099`) | Per-type sizes/limits, auto-download matrix *(declared)*; storage path |
| Avatar viewer | — | EXISTS — `profile_avatar_viewer` `cache_chat.rs:13697` | Upscaled cache thumbnails; no full-res fetch/zoom |

## Overlays (#8)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Info panel | ❌ | EXISTS — avatar/name/username/phone/invite link, tdesktop action row Mute/Search/More (`cache_chat.rs:18013-18032`), notification toggle, members with search + administrators (`18147+`), Photos/GIFs grid, Pinned tab | No Block/Edit/Leave/Report buttons (More reuses the chat menu); no Online/Recently member sections; members only for groups; non-tdesktop "Estado" block (`18245`) |
| Settings modal + nav | ❌ | EXISTS — single-column modal sliding between section list and page with back chevron (`cache_chat.rs:14082+`), tdesktop order with upstream icons (`settings_nav_items` `5396-5450`); Language (`14920`), Advanced with General/Connection/Shortcuts (`14998`), Folder Settings hand-off to the editor, About hand-off | No Stickers section (declared honest skip); Language page explains system-locale-only — no in-app switching *(declared)* |
| My Account | ❌ | EXISTS-fidelity — avatar + read-only detail rows (`cache_chat.rs:14367-14440`), opened from settings and the drawer header | No avatar/name/username/bio edit, no Change Number |
| Chat Settings | ❌ | EXISTS — interface scale, message text size, large emoji | Wallpaper picker not in Settings (lives in the chat header); no reactions/emoji/sticker size options; no dense list; no sample-chat preview |
| Privacy / Passcode | ❌ | EXISTS-fidelity — passcode forms + auto-lock (`cache_chat.rs:20502`, `9168-9273`), blocked users card (`8975`) + unblock confirmation (`9068`) | No Last Seen, Profile Photo, Calls, Forwarded, Sessions, 2FA sections *(declared: beyond passcode/blocked)* |
| Notifications | ❌ | EXISTS — desktop notifications with sender/preview/include-muted/mute-all toggles (`notifications.rs:18-48`, settings `cache_chat.rs` Notifications section) | Per-event toggles, sounds, counter, click-to-open *(declared)* |
| Data & Storage | ❌ | EXISTS — total size + clear cache | Per-type breakdown, path, auto-download *(declared)* |
| Proxy | ❌ | EXISTS — `proxy_settings_ui.rs:1-589` (SOCKS5/HTTP), reachable from Advanced | MTProto unsupported (core); no ping checker, share-by-link, edit flow |
| Shortcuts | ❌ | EXISTS — `shortcuts.rs` 29 actions + capture editor (`cache_chat.rs:13842-13983`) | tdesktop default set ~60; hint text literals |
| About | ❌ | EXISTS-fidelity — `about_dialog.rs` ("About Oxigram" `35`) | Oxigram-branded; layout differs from tdesktop |
| Confirm dialogs | ❌ generic | EXISTS — `confirmation_dialog.rs` reused (`cache_chat.rs:9073`); message delete carries `ConfirmDelete{revoke}` with adapted prompt (`12638-12680`) | `logout_confirmation` `15595` and `cache_confirmation_window` `15099` still hand-built |
| Connection overlay | ❌ | EXISTS — full-width bar (`cache_chat.rs:17235`) | Proxy states |

## System (#9)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Login phone/code/2FA/QR | ❌ | EXISTS-fidelity — phone screen `cache_chat.rs:19868`, code screen `20264` (single field `20320`), password screen `20385`, real QR login (`draw_qr_path` `19612`, `tick_qr_login` `19746`) | Code not 5 digit boxes; no "Keep me signed in", SMS/call fallback, Forgot password |
| Passcode | ❌ | EXISTS-fidelity — opaque lock screen with card (`passcode_screen` `20667`), auto-lock (`9450`) | Not the blurred-chat look; no Log out link |
| Tray | ❌ | EXISTS-fidelity — Open / notifications mute / Lock / Quit (`tray.rs:18-21`), `initialize_tray` `cache_chat.rs:8294` (--live) | No unread counter, Show/Hide, Next conversation; close-to-tray unconditional |
| Autostart | ❌ | EXISTS — autostart module (`main.rs:27-28`), settings card (`cache_chat.rs:14862`) | No "minimize to tray at startup" option |
| Window state/title | ❌ | EXISTS — `main.rs` persist + `layout.rs:82-129` restore; title `cache_chat.rs:8586` | Title format; maximize persistence not verified |
| Single instance | ❌ | — | MISSING (no `tg://` handling, no lock file) |
| Strings | — | — | pt-BR (chat/menus) and English (settings/search/status) mixed; no in-app language switch *(declared)* |

## Ranked remaining gaps (detail)

1. **Send state everywhere** — pending clock and failed "!" on outgoing bubbles, ticks on chat-list rows. Anchors: tick icons already exist (`Icon::Read/Unread` `icons.rs:122-123`), `read_outbox` is already threaded through `bubble.paint` (`cache_chat.rs:19030`); needs core send acknowledgements. *(declared: pending/failed marks)*
2. **Group avatars + row polish** — pass the sender texture at `cache_chat.rs:19028`; bold unread titles and a "Rascunho:" label in `dialog_title`/`dialog_preview_parts` (`5456-5470`); ripples *(declared)* are optional after that.
3. **Poll voting + reactions completion** — `PollCard` (`bubble.rs:192-283`) gains clickable options → a vote `Request`; reaction picker beyond the allowed list needs full/custom-emoji sets and a who-reacted fetch (`load_photo_reactions` `cache_chat.rs:10765`). *(declared: poll voting)*
4. **Custom emoji + animated stickers** — entity kind is already parsed (`rich_text.rs:375-385`); needs a vector-emoji/webp-tgs render path for `bubble.rs:2232-2262` and picker tiles `cache_chat.rs:6181-6243`. *(declared)*
5. **Seen by / views** — MISSING; channel post footer + views counter; core has no `MessageViews` fetch yet.
6. **Privacy & Security sections** — nav row exists (`cache_chat.rs:5413`); bodies beyond passcode/blocked need core visibility/session/password APIs. *(declared)*
7. **Novo grupo / Novo canal** — drawer stubs `cache_chat.rs:15147` region; requires new core create-chat/channel requests before any UI. *(declared)*
8. **Light theme** — Palette is a single `DEFAULT_THEME` (`theme.rs:624`); a light palette + Night-mode switch wiring (drawer row `5349` already renders the toggle). *(declared)*
9. **Search fidelity** — in-chat prev/next + in-bubble highlight on the window at `cache_chat.rs:12601`; global tabs/recents/date headers at `16183`. *(declared: extra tabs)*
10. **Composer/attach fidelity** — SendFilesBox modal with per-file captions/reorder (`attachment_preview_box` `cache_chat.rs:124-241`), Spoiler/Pre toolbar buttons + markdown input, calendar scheduling on `ScheduleDialog` (`1357`, `12261`).

Also noted: `Icon::Wallpaper` renders no glyph today (no upstream asset, no `draw` arm — `icons.rs:108-165,290-319`) while the header button works (`cache_chat.rs:18494`); a hand-drawn arm or PNG mask is a one-line-scale fix with visible payoff.

Not verified: maximize-state persistence, QR-login visual parity against a live capture, tdesktop 7.x folder rail/tab sets, `chat_playback` behavior on non-Linux.

Keywords tried for MISSING claims: `seen_by|MessageViews|MessageReadDate`, `invoice|paid`, `vote|Vote`, `who.?reacted|recent_reactions`, `custom_emoji`, `round_video|video_note|round voice`, `queue` (music), `slow_mode|slowmode`, `markdown|\*\*input`, `calendar|date_picker`, `avatar` (autocomplete rows), `Last Seen|Sessions|2FA|two-step`, `ripple`, `scam|fake`, `topic|forum`, `Rascunho|draft` (list label), `sender_avatar` call sites, `Fullscreen` (viewer), `single.?instance|SingleInstance|lock_file|tg://`, `create.*group|create.*channel|CreateChat|CreateChannel`, `Favorites|Translate`, `per.?chat wallpaper|blur`, `pagination`, `switch_inline|login_url`, plus the pt-BR set `Votar|Visualizações|Traduzir|Favorito|Novo grupo|Novo canal|Adicionar contato|Modo noturno|Tema claro`.
