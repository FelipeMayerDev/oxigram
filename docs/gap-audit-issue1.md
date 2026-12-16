Gap audit — experimental/egui-chat @ origin/main 65fa88b vs issue #1 (tdesktop 7.3.2 1:1) — refresh #2 after PRs #133–#150

Read-only. Nothing built. Second refresh of `docs/gap-audit-issue1.md` (written at 92ce00c / PR #116, first refreshed at beceeeb / PR #132); the previous top-10 roadmap was cleared by PRs #133–#150 (send states, sender avatars + row polish, search fidelity, poll voting + reaction picker, privacy & security sections, composer polish, native test fixes, create group/channel, views counter, shell polish, animated stickers via rlottie, album ratios + round voice, light theme, idle repaints + theme-safe colors, link preview large layout, animated custom emoji, webm spike, animated webm stickers via libav). Every EXISTS row cites code read/grepped at 65fa88b; MISSING rows were grepped (keywords at the end). Paths under `experimental/egui-chat/src/` unless stated. `~` before a line = approximate. Status vocabulary: **EXISTS** = first version in egui; **EXISTS-fidelity** = exists but diverges from tdesktop; **MISSING**. Calls and multi-account stay out of the ranking (issue #1 "Fora de escopo"). Declared skips from PR bodies are folded into STILL MISSING and marked *(declared)*. `gh pr list --state open` is empty at 65fa88b (no PRs currently in flight).

## Top remaining (ranked by impact vs effort)

1. **Lightbox fullscreen + media-info dialog + rotate/flip persistence** — `media_viewer` (`cache_chat.rs:16230`) has ⋮ menu + zoom/pan, but lacks a fullscreen toggle *(declared)*, a dedicated media-info dialog, and persisted rotate/flip (`flipped` resets on navigation `8031-8055`) *(declared)*. Small-medium effort, high daily polish.
2. **Music queue / mini-player + album art/performer** — audio/voice bubbles have speeds & seek and round voice is shipped (`bubble.rs:954,1085`), but there is no music queue, persistent mini-player bar, or cover art/performer metadata *(declared)*. Medium effort, high impact for media chats.
3. **Storage breakdown + auto-download matrix** — Data & Storage only shows total size + Clear (`cache_confirmation_window` `cache_chat.rs:18518`); no per-type breakdown (photos/videos/files/stickers), storage path, or auto-download rules *(declared)*. Medium effort, high utility.
4. **Who-reacted list + sticker-set management + paid/custom reactions** — expanded reaction picker (`photo_menu.rs:354-409`) and animated `.tgs`/`.webm` stickers (`sticker_anim.rs`, `webm_decode.rs`) are shipped, but there is no who-reacted user list, no custom-emoji/paid ★ reactions, and no add/remove/reorder sticker pack management or Settings→Stickers section. Medium effort, high group-chat impact.
5. **Contacts dialog-column window + add-contact flow** — Contacts is still a full-window `CentralPanel` (`contacts_page` `cache_chat.rs:19407`) instead of a dialog-column modal *(declared)*, and "Novo contato" only opens the list with no add-contact form. Small-medium effort, closes a core drawer flow.
6. **Notification click-to-open + per-event toggles + tray unread counter** — `DesktopNotifier` (`notifications.rs:18-45`) now plays sound, but lacks click-to-open chat, per-event toggles *(declared)*, and tray/window unread badge counter (`tray.rs`). Medium effort, high desktop-integration impact.
7. **Chat-list & search leftovers** — `folder_unread_count` (`cache_chat.rs:3010`) still counts muted chats; global search (`19616`) lacks GIF tab, recent searches, and date headers; row menu lacks Bloquear/Denunciar/Adicionar à pasta; in-chat search (`15941`) opens from ⋯ menu with no filter chips; `ChatListFilter` (`1074`) fallback chips are non-tdesktop. Small-medium effort, high daily polish.
8. **Composer leftovers (persisted drafts, drag hover overlay, online GIF search, vector emoji, bot ⌘/slow mode)** — `drafts` (`cache_chat.rs:7894`) are still in-memory only (not in `Preferences` `layout.rs:193`); no drag-hover drop overlay, no online GIF search *(declared)*, no vector/color emoji *(declared)*, no bot ⌘ menu button or slow-mode countdown. Medium effort, high composer polish.
9. **Seen-by user list + video PiP + round video** — channel `views` counter is shipped (`bubble.rs:1660`), but small-group "Seen by" user list (`MessageReadDate`) is missing, and video lacks PiP and round video notes (`video_note`) *(declared)*. Medium-high effort.
10. **My Account edit + Profile Avatar full-res + Single instance (`tg://`) + string unification** — My Account (`cache_chat.rs:17520` region) is read-only (no name/username/bio/avatar edit); `profile_avatar_viewer` (`17085`) upscales cache thumbnails; no single-instance lock/`tg://` handler; pt-BR and English strings remain mixed *(declared)*. Medium-high effort.

Closed from the previous top-10 (#132): **all 10 items** — **#1 send states** (pending clock, failed "!" + retry, ticks in bubbles & list rows, PR #133), **#2 group avatars + row polish** (sender avatars, bold unread, `"Rascunho:"` draft label, PR #134), **#3 poll voting + reaction picker** (`Request::PollVote` + expanded reaction panel, PR #136), **#4 custom emoji + animated stickers** (`.tgs` via `rlottie` PR #143, animated custom emoji PR #148, `.webm` stickers via `libav` PR #150), **#5 seen by / views** (`views` counter + `online::message_views`, PR #141), **#6 privacy & security sections** (`PrivacyPane` LastSeen/ProfilePhoto/Calls/Forwards/Sessions/CloudPassword, PR #137), **#7 Novo grupo / Novo canal** (`group_creator_window` / `channel_creator_window`, PR #140), **#8 light theme** (`LIGHT_THEME` + Night mode switch wired, PR #145), **#9 search fidelity** (in-chat prev/next + in-bubble highlight + global Files/Links/Music/Voice tabs, PR #135), **#10 composer/attach polish** (`SendFilesBox` modal, Spoiler/Pre buttons + markdown input, calendar scheduling, PR #138), plus **shell polish** (notification sound, scrollbar idle-hide, header bottom shadow, PR #142), **album ratios + round voice** (PR #144), and **link preview large layout** (PR #147).

Headline: the entire PR #132 top-10 roadmap is closed. What remains is (a) secondary media/playback surfaces (lightbox fullscreen/info, music queue/mini-player, storage breakdown), (b) social/pack metadata (who-reacted, sticker-set management, seen-by user list, add-contact dialog), and (c) desktop/string polish (notification click-to-open, persisted drafts, pt-BR/EN unification).

## Design system (#2)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Color tokens | no tokens | EXISTS — `theme.rs:38` Palette (~120 roles, all tdesktop names) + `connecting_bar_bg` (`101`), `emoji_skin_tones` `373`, `media_viewer_scrim` `379`, `selection_bar_bg/fg` `385-388`; `DEFAULT_THEME` `670`; `LIGHT_THEME` `918`; `set_night_mode` `1164`; `theme.json` hot reload (`1225-1266`) | Custom theme import/editor beyond `theme.json` night palette |
| Layout metrics | 13px everywhere | EXISTS — `theme.rs:449` Metrics (st::-named fields: `menu_row_height`, `popup_radius`, `bubble_*`, `dialog_*`), `scaled()` `503`, `scale_factor` `566` | Calibrated against `st::` names, not against the measured 0.74 zoom; column limits live in `layout.rs` and panel setup |
| Typography | 13px everywhere | EXISTS — `theme.rs:574` Typography, 17 roles per `st::`; Open Sans Regular+SemiBold registered in `appearance.rs:41-45` | No italic/medium font files (synthetic slant); `boxTextFont` 14 not tokenised |
| Icons | 5 hand-drawn | EXISTS — `icons.rs:9` enum; `source()` `110` maps tdesktop SVGs + upstream `@3x` PNG masks; `rasterize` `200`, `draw()` `261` | Hand-drawn fallback arms only `Animations` `292`, `LogOut` `316`, `Play` `321`, `Pause` `328`, `Fullscreen` `332`; `Icon::Wallpaper` (`73`) has neither asset nor arm, so the header wallpaper button (`cache_chat.rs:22090`) paints no glyph; verified badge still hand-built (`appearance.rs:490`) |
| Interface scale | — | EXISTS — 12 stops 75–300 %, persisted via `Preferences.interface_scale` (`layout.rs:209`) | 75/85/93 % are not tdesktop stops |
| Tooltip/menu/popup style | — | EXISTS — `theme.rs:602` TooltipStyle, `619` PhotoMenuStyle; context-menu groups open secondary popups with submenu arrow (`photo_menu.rs:531`) | Submenus are custom, not stock `SubMenu` (hover-open rules hand-rolled); menu width fixed |
| Scrollbars | egui default | EXISTS — Telegram-style overlay scrollbar app-wide: 10 pt on hover, thin idle rail (`appearance.rs:131-134`) + `install_scrollbar_idle_hide` fade-in/out (`appearance.rs:144,167-207`) | Exact tdesktop idle-hide delay tuning |

## Layout / Shell (#3)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| 3 columns | ❌ | EXISTS — `layout.rs:158-168`; list/info/history panels; Info width clamp | Two-dialog-column mode; Info hard cap (tdesktop caps wider) |
| Adaptive modes | ❌ | EXISTS — single column below 640 pt with back button (`layout.rs:158-168`); Info auto-hides when it doesn't fit | "Open chat in new window" |
| Column shadows | — | EXISTS — `shell_shadow_fg` 1 px separators between columns + `draw_header_shadow` (`cache_chat.rs:24701,24743,24841`) | — |
| Window title/state | — | EXISTS — `update_window_title` `cache_chat.rs:10265`; layout `Preferences` persisted (`layout.rs:193-209`) | Title format `"Title – (N)"` vs tdesktop `"(N) Title"`; archive state/active folder/selected chat not persisted; maximize not verified |
| Header bar | 39.4 pt | EXISTS — `metrics.top_bar_height`; typing status replaces subtitle, member+online count, verified badge, ⋯ menu | Header icon set diverges: wallpaper button (`22090`) + info toggle + menu, search only via ⋯ menu ("Buscar") instead of tdesktop's search icon; menu keeps non-tdesktop sync/connect/autoplay items |
| Connection status | ❌ | EXISTS — full-width bar above header, amber connecting / grey updating with spinner | Proxy-specific states; label strings |
| Wallpaper | own wallpaper | EXISTS — 8 built-in backgrounds (`appearance.rs:259`), picker popup in chat header, `WALLPAPER_TILE/SCRIM` tokens, persisted index | Per-chat wallpaper and blur *(declared)*; tdesktop's intensity slider (ours is a fixed scrim); picker lives in header, not Settings→Chat background |
| Drawer | ❌ | EXISTS — `navigation_drawer` `cache_chat.rs:18566`; account header opens My Account; Novo grupo (`groups::create_group` `4908`) + Novo canal (`channel_creator_window` `15451`, `Request::CreateChannel` `15545`); Contatos, Mensagens salvas, Arquivados; Night mode row wired (`drawer_night_mode_row` `6538`, `18885`) | Novo contato only opens the contacts list (no add-contact form) |

## Chat list (#4)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Row | 🟡 basic | EXISTS — `chats()` `cache_chat.rs:19997`; sender name peer-colored, SVG mention badge, verified badge, bold unread name, `"Rascunho:"` draft label (`20490-20501`), send-state ticks | No ripples *(declared)*, no scam/bot tags, no forum/topic rows |
| Unread/mention badges | 🟡 | EXISTS — `widgets.rs:138` badge + `badge_width` `160`; mention badge drawn from upstream SVG | Badge geometry still partly literal in `widgets.rs` |
| Mute/pin/verified | ❌ | EXISTS — mute icon, pin and verified in rows, row menu with Fixar/Desafixar toggle and Silenciar por submenu | Row menu lacks Bloquear, Denunciar, Adicionar à pasta, notification-duration order parity; pins not re-sorted in `filter()` (`10218`) |
| Archived / Saved | 🟡 / — | EXISTS — archive row with unread badge, archived view, Saved via shortcut from drawer | Archive row has no chevron; no auto-archive setting |
| Folders | ❌ | EXISTS-fidelity — folder tabs with accent underline + unread pill (`widgets.rs:169` tab, `cache_chat.rs:20170`), folder editor, `folder_unread_count` (`3010`) | `folder_unread_count` ignores muted chats; People/Groups/Channels fallback chips (`ChatListFilter` `1074`) are not tdesktop |
| Pins / mute / read state | ❌ | EXISTS — `Request::PinDialog/Mute/Read/Unread` (`1308-1309,5633-5640`) wired from row menu (`20587-20595`) | See Mute/pin/verified row |
| Contacts | ❌ | EXISTS-fidelity — contacts page `cache_chat.rs:19407` (full-window `CentralPanel`, photo avatars, click-to-open) | Not a dialog-column window *(declared)*; no "Adicionar contato" flow |
| Local search | 🟡 | EXISTS-fidelity — title substring filter (`cache_chat.rs:10218`), search field grows from header icon | No username/phone match, no highlight, no clear button |
| Global search | ❌ | EXISTS-fidelity — `global_search_surface` `cache_chat.rs:19616`, 6 tabs: Chats/Messages/Files/Links/Music/Voice (`GlobalSearchTab` `702-743,19725-19730`), 300 ms debounce | No GIF tab, no recent searches, no date headers, English strings mixed in |

## History (#5)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Header | 🟡 | EXISTS — typing status, member count, verified badge, ⋯ menu with Mute/Unmute + duration submenu, Search, Clear history, Leave/Delete by kind | Menu bottom keeps sync/connect/autoplay items; header search is menu-only |
| Connection status | ❌ | EXISTS — full-width connecting/updating bar | Proxy states; English label |
| Header search | ❌ | EXISTS-fidelity — search window (`cache_chat.rs:15941-16024`) with `"N de M"` counter, prev/next chevrons (`15970-15975`), jump-to-message, and in-bubble highlight (`search_highlight_state` `10566,22379`) | No filter chips; opened from ⋯ menu, not an expanding header field |
| Text formatting | ❌ | EXISTS — `pre`/`quote` blocks with mono background + copy button (`rich_text.rs:221-252`, `bubble.rs:115` `copy_code`), mention color + `t.me` link (`rich_text.rs:397,544`), `bankCardNumber` mono `395`, spoiler rounded cover with shimmer (`bubble.rs:2668`), animated custom emoji (`paint_custom_emoji` `bubble.rs:2650,3435`, `sticker_anim::emoji_frame` `3469`) | `mentionName`/hashtag colored but not clickable; no spoiler reveal animation; blockquote styling minimal; viewer shows spoilers revealed |
| Grouping/tail | 🟡 | EXISTS — grouped gaps + radii from Metrics, group sender avatars passed to `bubble.paint` (`cache_chat.rs:22600,22660`, `bubble.rs:2279`) | — |
| Reply bar | 🟡 | EXISTS — reply bar with media thumbnail (`bubble.rs:42` `reply_thumb`, paint `2414-2435`), jump via `jump_to_replied` (`cache_chat.rs:10463`) | "Comments"/external-reply variants; target must be loaded |
| Reactions | text only | EXISTS-fidelity — pills use `msgIn/OutBgSelected` + `replyIn/OutBg` tokens (`bubble.rs:1601-1618,2968-2993`); quick row + expanded "More reactions" panel (`photo_menu.rs:354-409`) | No custom-emoji/paid ★ reactions, no who-reacted user list |
| Photo / GIF | 🟡 | EXISTS — GIF badge + play/pause overlay, video duration badge, YouTube/web play overlay | GIF decode capped 240 frames (`chat_playback.rs:35`); crop-fill only |
| Video | 🟡 | EXISTS-fidelity — controls with play/pause, seek, time, speed `VIDEO_SPEEDS`, unmute + volume, fullscreen action + viewport state (`cache_chat.rs:22991,23193-23227`) | GStreamer/Linux only; no PiP; no round video *(declared)* |
| Voice / audio | ❌ | EXISTS-fidelity — waveform bubble + round voice bubble (`paint_round_voice` `bubble.rs:954,1085`), separate `VOICE_SPEEDS` 1–3× (`chat_playback.rs`), audio controls | No cover art/performer; no music queue/mini-player *(declared)* |
| File/document | ❌ | EXISTS — `DocumentCard` (`bubble.rs:188`) with per-type icon color; `Request::DownloadDocument` to Downloads/Rustgram with progress + cancel (`draw_download_progress` `cache_chat.rs:8080`) | No open-after-download; no download for other media kinds; export path fixed |
| Sticker | ❌ | EXISTS-fidelity — static + animated `.tgs` (`rlottie`, `sticker_anim.rs:631`) and `.webm` (`webm_decode::StickerDecoder`, `sticker_anim.rs:726`) sticker render (`sticker_anim::bubble_frame` `bubble.rs:2314,2496`) | No pack/set name tooltip/click; not added/removed from bubble |
| Album | ❌ | EXISTS — `album_end` grouping (`cache_chat.rs:22422`) + tdesktop ratio layouts (`album_layout_two/three/four/complex` `bubble.rs:595-771`) | One checkbox per album *(declared)* |
| Poll / contact / location / dice | ❌ | EXISTS-fidelity — `PollCard` (`bubble.rs:269`) with clickable voting (`Request::PollVote` `cache_chat.rs:1429,5599,22933`), `SpecialMediaCard` (`458`), poll composer window | Contact/location are text tiles (no avatar/map); invoice MISSING |
| Service messages | ❌ | EXISTS — colored peer name + per-action icon (`bubble.rs:3380` `service_icon`) | Icon matching keyed on English core strings |
| Day / unread / date pill / pinned bar / "@" button | ❌ | EXISTS — sticky + in-flow date pills with fade, unread divider, jump-to-latest, floating "@" mention button, `pinned_bar` (`cache_chat.rs:20954`) | Pinned bar has no ×/thumbnail/chevrons; unread-divider labels when boundary unloaded |
| Load older | — | EXISTS-fidelity — "Mensagens anteriores" button | Manual, not infinite scroll |
| Context menu | ❌ | EXISTS — Fixar/Desafixar (`photo_menu.rs:132`), Copiar group incl. "Copiar com formatação" (`167-192`), Excluir… para mim/para todos (`212-226`), Edit caption for own media | Favorite ★ and Translate MISSING (no backend) *(declared)*; album caption edit skipped *(declared)*; admin delete of others' messages in basic groups |
| Selection mode | ❌ | EXISTS — selection bar (`cache_chat.rs:17283`) with count + copy/forward/delete/close, checkbox overlay per bubble, shift range select, `msgSelectOverlay` tint | Bar sits in composer slot, not header *(declared)*; no drag sweep select *(declared)*; per-album checkboxes *(declared)*; copy is plain text |
| Edit last message | ❌ | EXISTS-fidelity — text + own single-media captions | Album captions skipped *(declared)* |
| Scheduled / pinned lists | ❌ | EXISTS — `scheduled_bar` (`cache_chat.rs:21165`) + window with per-row cancel; `SharedMediaTab::Pinned` ("Fixadas") in info tabs (`1083`) | Scheduled edit MISSING *(declared)*; bar doesn't refresh on new scheduled sends; Pinned tab has no cached fallback; jump only within loaded history |
| Threads/replies | ❌ | EXISTS — clickable "↩ N" chip (`bubble.rs:105` `comments_chip`, `open_comments` `cache_chat.rs:10438`), opens discussion with jump-highlight (`Request::Discussion` `5572`), `discussion_header_bar` (`21024`, `Request::DiscussionRoot` `5582`) | Header resolves late when discussion chat isn't in dialog list |
| Seen by / views | ❌ | EXISTS-fidelity — channel post views counter (`bubble.rs:59,1660,2331,3000`, `online::message_views` `cache_chat.rs:5069`) | Small-group "Seen by" user list (`MessageReadDate`) MISSING |
| Link preview | 🟡 | EXISTS — site/title/description + compact and large-media layouts (`preview_large` `bubble.rs:56,1439,2578,2938`) | `no_webpage` / live fetch edge cases |
| Pending/failed state | ❌ | EXISTS — pending clock, failed "!" + retry (`retry_failed_send` `cache_chat.rs:23260`), and read/unread ticks on outgoing bubbles & list rows (`send_state` `bubble.rs:1633,2383,3059`, `cache_chat.rs:2754-2811`) | — |
| Inline keyboard | — | EXISTS-fidelity — buttons under bubble (`Request::PressButton` `cache_chat.rs:1369,5344,22920`) | No switch-inline/login/game styles |

## Composer (#6)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Multiline field | 🟡 1-line | EXISTS — growing field (`cache_chat.rs:22279`), Ctrl+Enter send | No Enter-vs-Ctrl+Enter setting |
| Clip menu + attachments | ❌ | EXISTS-fidelity — `send_files_box` modal (`cache_chat.rs:14783`) with per-file thumbnails/captions (`1335`), reorder, album/compress toggles, drag & drop | No drag hover overlay; no recent-media grid |
| Emoji/Stickers/GIF panel | ❌ | EXISTS — 345 pt panel (`PICKER_WIDTH` `cache_chat.rs:610`), tdesktop tab slider, `emoji_skin_tones`, recents persisted, server sticker sets (`5246`) with animated `.tgs`/`.webm` previews (`sticker_anim::panel_frame` `7523`), custom emoji, saved GIFs grid | Vector/color emoji *(declared)*; online GIF search *(declared)*; panel footer set-navigation strip; add/remove/manage pack buttons; `emojiPanMaxHeight` 640 cap |
| Voice recording | ❌ | EXISTS-fidelity — record/stop/cancel bar with live duration, `Request::PrepareVoice` (`1290,5123`), preview waveform before send | No hold-to-record, live red waveform, slide lock/cancel, pause/resume |
| Autocomplete | ❌ | EXISTS — @, #, command, :emoji: triggers (`autocomplete_token` `cache_chat.rs:6851`, `autocomplete_sources` `6951`), keyboard navigation | No avatars in mention rows *(declared)*; command descriptions hover-only; capped at 6 |
| Formatting | ❌ | EXISTS — Bold/Italic/Underline/Strike/Code/Spoiler/Pre/Link toolbar (`ComposerFormat::Spoiler/Pre` `cache_chat.rs:158,172`, `composer_format.rs:4`), live markdown input (`consume_input_markers` `composer_format.rs:321`), wire round-trip (`markdown_text` `427`) | Text buttons, not SVG icons |
| Scheduling | ❌ | EXISTS-fidelity — Schedule button + `ScheduleDialog` (`cache_chat.rs:1625`) with quick slots (`1657`) and `schedule_calendar` date picker (`1698`) | Text messages only (no media scheduling) |
| Send as | ❌ | EXISTS-fidelity — `composer_send_as` `cache_chat.rs:13750` | Channels only; ComboBox, not a tdesktop menu |
| Counter / reply strip / draft | — | EXISTS — `composer_preview` (`cache_chat.rs:2287`), per-chat `drafts` in memory (`7894`) | Drafts not persisted across restarts (no field in `Preferences` `layout.rs:193`); counter is fixture-driven |
| Bot menu / slow mode / reply-to-comments | ❌ | EXISTS-fidelity — bot commands via "/" autocomplete | No ⌘ menu button in composer; slow mode MISSING |

## Media (#7)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Lightbox | ❌ | EXISTS — full-window overlay with scrim (`cache_chat.rs:16230+`); ⋮ menu (`viewer_menu_row` `17040`): Save as, Copy image, Copy caption, Copy link, Forward, Rotate, Flip, Delete for me/everyone; virtualised filmstrip; rich-text caption with clickable links; info row | Fullscreen toggle *(declared)*; rotate/flip not persisted (`8031-8055`) *(declared)*; spoiler captions revealed; no dedicated media-info dialog |
| Video controls | ❌ | EXISTS — speed/unmute/volume/fullscreen (`cache_chat.rs:22991,23193`) | Linux-only backend; PiP; round video *(declared)* |
| Audio/voice | ❌ | EXISTS-fidelity — playback speeds, seek; download to disk | Music queue/mini-player *(declared)*; album art/performer |
| Download progress / cancel | ❌ | EXISTS — `draw_download_progress` `cache_chat.rs:8080` (bar + Cancelar button) | Photos/GIFs export separately; no open-after-save |
| Save file | ❌ | EXISTS — photo Save/Copy via `photo_menu` actions → `Request::ExportPhoto`; documents to Downloads/Rustgram | No Save-as path dialog; document "open" missing |
| Album grid | ❌ | EXISTS — tdesktop ratio layouts (`bubble.rs:595-771`) | Per-cell badges |
| Shared media tabs (Info) | — | EXISTS — 7 tabs incl. Pinned (`SharedMediaTab` `cache_chat.rs:1083`); Photos/GIFs 3-column tile grid (`shared_media_grid` `21377`) | No pagination *(declared)*; no per-tab counts; no Video/Similar-channels tabs; music/voice rows are 52 px lists |
| Storage settings | — | EXISTS — Data and Storage section (total size + Clear, `cache_confirmation_window` `cache_chat.rs:18518`) | Per-type sizes/limits, auto-download matrix *(declared)*; storage path |
| Avatar viewer | — | EXISTS — `profile_avatar_viewer` `cache_chat.rs:17085` | Upscaled cache thumbnails; no full-res fetch/zoom |

## Overlays (#8)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Info panel | ❌ | EXISTS — `info_panel` (`cache_chat.rs:21445`): avatar/name/username/phone/invite link, Mute/Search/More action row, notification toggle, members with search + administrators, Photos/GIFs grid, Pinned tab | No Block/Edit/Leave/Report buttons (More reuses chat menu); no Online/Recently member sections; members only for groups |
| Settings modal + nav | ❌ | EXISTS — single-column modal (`settings_nav_items` `cache_chat.rs:6605`), Language, Advanced (General/Connection/Shortcuts), Folder Settings hand-off, About hand-off | No Stickers section *(declared)*; Language page explains system-locale-only — no in-app switching *(declared)* |
| My Account | ❌ | EXISTS-fidelity — avatar + read-only detail rows (`cache_chat.rs:17520` region), opened from settings and drawer header | No avatar/name/username/bio edit, no Change Number |
| Chat Settings | ❌ | EXISTS — interface scale, message text size, large emoji | Wallpaper picker not in Settings (lives in chat header); no reactions/emoji/sticker size options; no dense list; no sample-chat preview |
| Privacy / Passcode | ❌ | EXISTS — passcode forms + auto-lock, blocked users card + unblock, `PrivacyPane` (`cache_chat.rs:1822,10909-11151`, `core/src/privacy.rs`): Last Seen, Profile Photo, Calls, Forwarded, Sessions, Cloud Password (2FA) | — |
| Notifications | ❌ | EXISTS — desktop notifications with sender/preview/include-muted/mute-all toggles + sound playback (`notifications.rs:18-45`, `NotificationPreferences` `cache_chat.rs:1233,4306,4568`) | Per-event toggles, unread counter, click-to-open *(declared)* |
| Data & Storage | ❌ | EXISTS — total size + clear cache (`18518`) | Per-type breakdown, path, auto-download *(declared)* |
| Proxy | ❌ | EXISTS — `proxy_settings_ui.rs:1-589` (SOCKS5/HTTP), reachable from Advanced | MTProto unsupported (core); no ping checker, share-by-link, edit flow |
| Shortcuts | ❌ | EXISTS — `shortcuts.rs` 29 actions + capture editor | tdesktop default set ~60; hint text literals |
| About | ❌ | EXISTS-fidelity — `about_dialog.rs` ("About Rustgram" `35`) | Rustgram-branded; layout differs from tdesktop |
| Confirm dialogs | ❌ generic | EXISTS — `confirmation_dialog.rs` reused; message delete carries `ConfirmDelete{revoke}` | `logout_confirmation` `19028` and `cache_confirmation_window` `18518` still hand-built |
| Connection overlay | ❌ | EXISTS — full-width bar | Proxy states |

## System (#9)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Login phone/code/2FA/QR | ❌ | EXISTS-fidelity — phone screen, `login_code_screen` `cache_chat.rs:23927`, `login_password_screen` `24048`, real QR login (`draw_qr_path` `23275`, `tick_qr_login` `23409`) | Code not 5 digit boxes; no "Keep me signed in", SMS/call fallback, Forgot password |
| Passcode | ❌ | EXISTS-fidelity — opaque lock screen (`passcode_screen` `cache_chat.rs:24330`), auto-lock | Not the blurred-chat look; no Log out link |
| Tray | ❌ | EXISTS-fidelity — Open / notifications mute / Lock / Quit (`tray.rs:18-21`, `24451`) | No unread counter, Show/Hide, Next conversation; close-to-tray unconditional |
| Autostart | ❌ | EXISTS — autostart module (`main.rs`), settings card | No "minimize to tray at startup" option |
| Window state/title | ❌ | EXISTS — `main.rs` persist + `layout.rs` restore; `update_window_title` `cache_chat.rs:10265` | Title format `"Title – (N)"` vs `"(N) Title"`; maximize persistence not verified |
| Single instance | ❌ | — | MISSING (no `tg://` handling, no lock file) |
| Strings | — | — | pt-BR (chat/menus) and English (settings/search/status) mixed; no in-app language switch *(declared)* |

Not verified: maximize-state persistence, QR-login visual parity against a live capture, tdesktop 7.x folder rail/tab sets, `chat_playback` behavior on non-Linux.

Keywords tried for MISSING claims: `who_reacted|recent_reactions`, `sticker_set|install_sticker`, `music_queue|mini_player`, `auto_download|storage_breakdown`, `add_contact`, `media_info|lightbox_fullscreen`, `MessageReadDate`, `invoice|paid`, `round_video|video_note`, `slow_mode|slowmode`, `avatar` (autocomplete rows), `ripple`, `scam|fake`, `topic|forum`, `single.?instance|SingleInstance|lock_file|tg://`, `Favorites|Translate`, `per.?chat wallpaper|blur`, `pagination`, `switch_inline|login_url`, `drag.*hover|drop_overlay`, `NotificationClick|notify_click`.
