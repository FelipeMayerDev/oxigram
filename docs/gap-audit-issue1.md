Gap audit — experimental/egui-chat @ origin/main 92ce00c vs issue #1 (tdesktop 7.3.2 1:1)

Read-only. Nothing built, nothing committed, no PR. Every EXISTS row cites code that was read; MISSING rows were grepped (keywords listed at the end). "not verified" = code not opened. Paths under `experimental/egui-chat/src/` unless stated. `~` before a line = approximate. Calls and multi-account are excluded from the ranking (issue #1 "Fora de escopo").

Headline: of the ❌ items in the old issue table, almost everything now has a first version in egui. What remains is mostly (a) fidelity of components that exist as stock-egui versions, (b) a few whole features: threads/replies view, Info action buttons, full Settings sections, document download, scheduled/pinned lists, custom emoji.

## Design system (#2)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Color tokens | no tokens | `theme.rs:35-357` Palette with tdesktop role names; `theme.json` hot-reload (`cache_chat.rs:17331`) | Dark only, no light theme. Drawer/online dot bypass palette (`cache_chat.rs:531-537`). Ripple colors defined but no ripple animation |
| Layout metrics | 13px everywhere | `theme.rs:365-405` Metrics (32 fields), scale at `theme.rs:486` | Row 45.9 pt vs 46.25 target, avatar 34 vs 35, bar 40 vs 39.4, search pill 25.9 vs 24; calibrated by empirical 0.74 zoom (`theme.rs:423-484`) rather than `st::` units. Column limits duplicated in `layout.rs:3-5` and `cache_chat.rs:17608` |
| Typography | 13px everywhere | `theme.rs:491-509` 17 roles; Open Sans Regular+SemiBold (`appearance.rs:33-50`) | No italic/medium font files (italic is synthetic slant). `boxTextFont` 14 not tokenised |
| Icons | 5 hand-drawn | `icons.rs:11-73` 58-variant enum; 28 from tdesktop SVGs (`icons.rs:89-121`, `assets/telegram-desktop-icons/`) | 30 still hand-drawn strokes (`icons.rs:213-445`): Search, Back, More, Pin, Archive, Group, Channel, Mic, Reply, Forward, Copy, Delete, Select… Archived/Saved avatars and verified badge hand-built (`appearance.rs:251-311,338-347`) |
| Interface scale | — | 12 stops 75–300 % (`theme.rs:8`), persisted (`layout.rs:189`) | 75/85/93 % are not tdesktop stops |
| Tooltip/menu/popup style | — | `appearance.rs:70-72,138-168`, `theme.rs:511-538`; `widgets.rs:12-133` | Submenu = stock egui `menu_button`, no arrow; fixed menu width; many raw `.on_hover_text` call sites |
| Scrollbars | egui default | history bar themed (`cache_chat.rs:15705-15721`) | List still egui floating bar width 5 (`appearance.rs:122-132`); not `defaultScrollArea` (10, round 2, hide 1000 ms) |

## Layout / Shell (#3)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| 3 columns | ❌ | `layout.rs:146-173` Small/Medium/Big; panels `cache_chat.rs:17540-17630`; list 350 / Info 238 pt (`theme.rs:392-393`) | Two-dialog-column mode; Info max width hard-capped 392 |
| Adaptive modes | ❌ | below 640 pt single column with back button (`cache_chat.rs:17575`); Info hidden below 962 pt | No "open chat in new window" |
| Column shadows/separators | — | none | `windowShadowFg` shadow between columns and header shadow not drawn (`cache_chat.rs:17585-17615` fill-only frames) |
| Window title/state | — | title `cache_chat.rs:7289-7306`; `persist_window` `main.rs:519`; prefs `cache_chat.rs:17643-17667` | Title format differs ("Title – (N)" vs "(N) Title"); archive state/active folder/selected chat not persisted |
| Header bar | 39.4 pt | `top_bar_height` `cache_chat.rs:13874-13878`; hamburger `13879-13890` | Search is a pill, not icon + expanding field with cancel |
| Wallpaper | own wallpaper | single `assets/pattern.png` at alpha 26 (`appearance.rs:178-205`), toggle `cache_chat.rs:14556` | No pattern library, color/generated backgrounds, intensity, per-chat wallpaper, blur |
| Drawer | ❌ | slide-in 250 pt + scrim (`cache_chat.rs:12607-12946`), rows `4669-4732` | Header is demo text "Maya Silva · Demonstração" (`12660-12695`); "Novo grupo/canal" disabled stubs (`12700-12726`); no Novo contato, no Night mode switch; hardcoded colours/42 pt rows (`532-537`) |

## Chat list (#4)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Row | 🟡 basic | `cache_chat.rs:14040-14340` virtualised | Sender name not peer-coloured (`4812-4815`), no bold name for unread, no ripple, no forum/topic rows, no scam/bot tags, no send-state ticks, no "Rascunho:" label (`dialogs_draft_fg` token unused) |
| Unread/mention badges | 🟡 | `widgets.rs:138-173`; mention `cache_chat.rs:14245-14283` | Mention drawn as text "@" not SVG; badge literals not metrics |
| Mute/pin/verified | ❌ | `cache_chat.rs:14195-14236` | Order pin→mute differs; verified is hand-drawn; pin rows not sorted by UI (`filter()` `7265-7287`) |
| Archived / Saved | 🟡 / — | archive row `14034-14084`, archived view `13891-13900`; Saved avatar `appearance.rs:287-311` | Archive row has no unread count/chevron; no auto-archive setting |
| Folders | ❌ | tabs `13950-14020`, editor `13103-13308`, nav `7308-7323`, unread `2132-2140` | Rendered as `selectable_label` chips, not tdesktop tabs with underline + unread bubble; fallback People/Groups/Channels chips are not tdesktop; muted-aware count missing |
| Pins / mute / read state | ❌ | `14255-14345`; `Request::Pin/Mute/Read/Unread` | Row menu lacks Bloquear, Denunciar, Adicionar à pasta, notification submenu; order differs |
| Contacts | ❌ | `13326-13533` | Full-window CentralPanel instead of dialog column; not 62-base rows; no "Adicionar contato" |
| Local search | 🟡 | title substring (`7265-7287`) | No username/phone match, no highlight, no clear button |
| Global search | ❌ | `13535-13868`, tabs Chats/Messages (`541-546`), 300 ms debounce | Only 2 tabs (no file/link/music/voice/GIF tabs), no recent searches, no date headers, English strings |

## History (#5)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Header | 🟡 | `cache_chat.rs:15206-15288` | No typing line (typing exists only in list, `8920-8938`), no member count, no verified badge; menu has only sync/connect/autoplay |
| Connection status | ❌ | spinner + "Connecting…/Updating…" subtitle (`15236-15262`) | Not the full-width bar; no proxy states; English |
| Header search | ❌ | button `15411-15423`, window `10814-10865` | No prev/next, filter chips, in-bubble highlight |
| Text formatting | ❌ | bold/italic/underline/strike/code/pre/spoiler/link `rich_text.rs:278-323` | `pre` is inline mono, no code block/copy button; spoiler flat (no shimmer, reveals one span not whole message); mentions not clickable, no `mentionBg`; hashtags not clickable; custom emoji, blockquote, bank card entity MISSING (`rich_text.rs:278-281`) |
| Grouping/tail | 🟡 | `bubble.rs:661-676`, radii `1445-1471` | Single `bubble_gap`, no first/last compact spacing; `paint()` always called with `sender_avatar = None` (`cache_chat.rs:15790`) |
| Reply bar | 🟡 | `bubble.rs:764-814,1544-1563`; `cache_chat.rs:15879-15907` | No thumbnail of replied media; "Comments"/external reply variants absent; target must be loaded |
| Reactions | text only | pills `bubble.rs:1807-1834`; picker `photo_menu.rs:142-232`; toggle `15938-15958` | Pill colors hardcoded (`bubble.rs:1817-1822`); picker = allowed list only (no full/sticker/custom emoji, no paid ★, no who-reacted list) |
| Photo / GIF | 🟡 | `bubble.rs:1497-1524,1998-2094`; autoplay `15764-15771` | Crop-fill only; no GIF badge/pause overlay; GIF decode capped 240 frames / 24 MB (`chat_playback.rs:36-45`) |
| Video | 🟡 | controls `cache_chat.rs:4449-4549` (Linux only) | Text "▶/Ⅱ" + stock Slider + ComboBox; always muted (`chat_playback.rs:84`); no fullscreen/PiP/volume/round video |
| Voice / audio | ❌ | `bubble.rs:405-590`, `cache_chat.rs:4551-4607`, `chat_playback.rs:71-188` | Rectangular bubble (no round voice), speed shared with `VIDEO_SPEEDS`, no cover art/performer, no next/prev |
| File/document | ❌ | `DocumentCard` `bubble.rs:99-178`; progress `cache_chat.rs:5763-5811` | No download request for documents (progress only for `ExportPhoto`/`Clip`), no cancel, no open, no per-type icon |
| Sticker | ❌ | `bubble.rs:2004-2032` | Static; tgs/webm show "Prévia animada indisponível"; no pack name |
| Album | ❌ | `album_end` `cache_chat.rs:764-798`; `bubble.rs:55-67,1199` | Square cells only; no tdesktop ratio layouts, per-cell badges |
| Poll / contact / location / dice | ❌ | `PollCard` `bubble.rs:180-283`; `SpecialMediaCard` `298-343` | Poll read-only (no vote/bars); contact/location are text tiles (no avatar, no map); invoice MISSING |
| Service messages | ❌ | `bubble.rs:673-718,1405-1424` | Plain pill; no colored names, icons, or "Discussion started" header |
| Day / unread / date pill / pinned bar / new-messages button | ❌ | `bubble.rs:1941-1994`; `cache_chat.rs:14482-14628,15427-15489` | No fade curve on date pill; unread divider shows debug-style labels when boundary unloaded (`15463-15489`); pinned bar no ×/thumbnail/chevrons; no mention "@" floating button (`Icon::MentionAt` unused) |
| Load older | — | button `cache_chat.rs:15448-15456` | Manual, not infinite scroll |
| Context menu | ❌ | `photo_menu.rs:50-140`; built `cache_chat.rs:16063-16090` | Missing Favorite, Unpin toggle (always pins `9255`), Edit caption, Translate, Delete for-me/everyone, Copy submenus |
| Selection mode | ❌ | `cache_chat.rs:11505-11532,16022-16036` | Plain composer bar; no top-bar count + icons, range/drag select, checkbox overlay; copy is plain text |
| Edit last message | ❌ | `Action::Edit` `9248`; `Request::Edit` `10488` | Text only (no captions/albums) |
| Scheduled / pinned lists | ❌ | send-side `ScheduleDialog` `1171`, window `10678-10810`; `Request::Pinned` `4036` consumed `7375` | No scheduled-messages view; no pinned list / Pinned tab (`SharedMediaTab` `806-814`) |
| Threads/replies | ❌ | "↩ N" meta text `bubble.rs:961-963` | Not clickable; no thread view, discussion header, View-in-chat |
| Seen by / views | ❌ | — | MISSING |
| Link preview | 🟡 | `bubble.rs:878-902,1774-1805` | No large-media layout; no_webpage always set (`core/src/chats.rs:335`) |
| Pending/failed state | ❌ | ticks `appearance.rs:350-373` | No clock, no failed "!" |
| Inline keyboard | — | `bubble.rs:1850-1887`; `cache_chat.rs:15961-15990` | No switch-inline/login/game styles |

## Composer (#6)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Multiline field | 🟡 1-line | `cache_chat.rs:~10195-10215` (grows to 6 lines) | No Enter-vs-Ctrl+Enter setting |
| Clip menu + attachments | ❌ | clip `~10010-10040`; `attachment_preview_box` `124-241` (album toggle, send-as-photo); drop `9985-10000` | SendFilesBox is a strip, not modal: no per-file caption, reorder, file icons; no drag hover overlay; no recent-media grid |
| Emoji/Stickers/GIF panel | ❌ | `PickerState::show` `5181-5725`; tabs `719-739` | Font glyphs not vector emoji; no skin tones/recents; stickers static (no animated preview, set headers, add-pack); GIFs local only (no online search); panel is a 356 px Popup not tdesktop panel |
| Voice recording | ❌ | `voice_bar` `9573-9624`; `9475-9533` | No hold-to-record, live red waveform, slide lock/cancel, pause/resume |
| Autocomplete | ❌ | `4869-5096`, popup `~10255-10330` (@, #, command, :emoji:) | No avatars in mention rows; command descriptions hover-only; 6 cap |
| Formatting | ❌ | `composer_format.rs:4-11` (Bold/Italic/Underline/Strike/Code/Link); toolbar `~9945-10025` | No Spoiler, no Pre; text buttons not SVG icons; no markdown input (`**`, `~~`, ```` || ````, ```` ``` ````); link dialog has no text field |
| Scheduling | ❌ | button `~10390`; window `10678-10810` | Free-text date/time, no calendar + suggested slots; text messages only; no scheduled list |
| Send as | ❌ | `composer_send_as` `9626-9745` | Channels only, ComboBox not tdesktop menu |
| Counter / reply strip / draft | — | `~10235-10255`; `composer_preview` `1582`; `stash_message` `9145` | Typing not shown in chat header; drafts not persisted across restarts (not verified) |
| Bot menu button / slow mode / reply-to-comments | ❌ | `Icon::BotCommands` defined only (`icons.rs:309`) | All three MISSING (no `slow_mode`, no `comments` in composer) |

## Media (#7)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Lightbox | ❌ | `media_viewer` `cache_chat.rs:11053-11309` (zoom 1–6×, pan, fit); filmstrip `11215-11265`; caption `11270-11276` | `egui::Modal` sized to content, not full-window overlay; no rotate/flip, fullscreen, ⋮ menu, save/forward/delete; filmstrip only ±2 neighbours; caption plain text |
| Video controls | ❌ | `4449-4549`, `chat_playback.rs:71` | See History; Linux only, muted |
| Audio/voice | ❌ | `bubble.rs:469-589`, `chat_playback.rs:99` | No music queue/mini-player, album art |
| Download progress / cancel | ❌ | `5763-5811` | Text + spinner, no bar, no cancel; documents not downloadable |
| Save file | ❌ | photo `photo_menu.rs:81` → `ExportPhoto` `3939`; `native/src/files.rs:176-280` | Document save/open MISSING |
| Album grid | ❌ | `bubble.rs:55-67` | Square only |
| Shared media tabs (Info) | — | `820-872`, `14630-14764`, `load_shared_media` `7381` | 52 px list for every tab (no photo grid), no Video/Similar channels, no counts, no viewer from list |
| Storage settings | — | `12534-12605` | Total size + Clear only; no per-type sizes/limits, no auto-download matrix |
| Avatar viewer | — | `profile_avatar_viewer` `11311-11350` | Upscaled 96×96 cache; no full-res fetch, zoom |

## Overlays (#8)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Info panel | ❌ | `info_panel` `cache_chat.rs:14766-15112`: avatar, name, presence (`14922-14950`), notifications toggle (`14922-14936`), invite link (`14912-14918`), shared media, members with search (`15018-15100`) | No action-button block (mute/block/edit/leave/report/send message) — the `profile/*.svg` icons are vendored but not drawn; no member avatars/Online/Recently sections, groups only; no mute/custom picker from panel; non-tdesktop "Estado" block (`15102-15112`) |
| Settings modal + nav | ❌ | `settings_window` `11631-11870`: 8 rows | Nav set/order differ; no icons. Missing sections: Folder settings (editor exists at `13100`), Advanced, Language. General = autostart only (`12073-12104`) |
| My Account | ❌ | `11994-12070` read-only rows | No avatar/name/username/bio edit, no Change Number |
| Chat Settings | ❌ | `12399-12529` (scale, text size, large emoji) | No wallpaper picker in settings, reactions/emoji/sticker sizes, dense list, sample chat preview |
| Privacy / Passcode | ❌ | `12106-12200`; forms `7793-8033`; blocked users `7600` | No Last Seen, Profile Photo, Calls, Forwarded, Sessions, 2FA cloud password |
| Notifications | ❌ | `12351-12400`; `notifications.rs:23-50` | No per-event toggles, sounds, counter, click-to-open |
| Data & Storage | ❌ | `12201-12298` | No per-type breakdown, path, auto-download |
| Proxy | ❌ | `cache_chat/proxy_settings_ui.rs:1-589` (SOCKS5/HTTP) | MTProto unsupported (core); no ping checker, share-by-link, edit |
| Shortcuts | ❌ | `shortcuts.rs:4-29,140-174` (29 actions); editor `11400-11534` | tdesktop default set ~60; hints are literals (`widgets.rs:55`) |
| About | ❌ | `about_dialog.rs:21-140` | Oxigram-branded; layout differs from tdesktop |
| Confirm dialogs | ❌ generic | `confirmation_dialog.rs:23-91` used by `13018` | "Also delete for" checkbox never passed (`checkbox: None` at `13080`); `logout_confirmation` `12954` and `cache_confirmation_window` `12559` still hand-built |
| Connection overlay | ❌ | `15262-15290` header subtitle | Not the full-width bar |

## System (#9)

| Feature | Issue #1 said | EXISTS now | STILL MISSING |
|---|---|---|---|
| Login phone/code/2FA/QR | ❌ | `16430`, `16826-16935`, `16938-16993`, `16689` (`draw_qr_path` `16174`, `tick_qr_login` `16308`) | Code = single 12-char field, not 5 digit boxes; no "Keep me signed in", SMS/call fallback, Forgot password |
| Passcode | ❌ | `passcode_screen` `17229-17315`; `update_auto_lock` `8072`; settings `12106-12156` | Full opaque panel, not blurred chat + small card; no Log out link |
| Tray | ❌ | `tray.rs:174-204` (Open / notifications / Lock / Quit); `initialize_tray` `6997` (--live only) | No unread counter, Show/Hide, Next conversation; close-to-tray unconditional (`17345-17355`) |
| Autostart | ❌ | `main.rs:29`, `cache_chat.rs:12086` | No "minimize to tray at startup" |
| Window state/title | ❌ | `main.rs:519`, `layout.rs:82-127`; title `7289-7305` | Title format; maximize state not verified |
| Single instance | ❌ | — | MISSING (no `tg://` handling) |
| Strings | — | — | pt-BR and English mixed (settings/search/status are English; chat is pt-BR); no Language setting |

## Ranked top-10 remaining gaps

1. Threads / replies / comments view — `bubble.rs:961-963` ("↩ N" plain meta), `cache_chat.rs:7409` (`navigate_to_message`). Make count a button; thread view, discussion header, View-in-chat. Also touches `core` for `getReplies`.
2. Info panel action buttons + media grid — `cache_chat.rs:14766-15112` (no action block), `14630-14764` (list not grid), tabs `820-872`. Mute/block/edit/leave/report/send-message with vendored `assets/.../profile/*.svg`; photo grid opening `media_viewer` (`11053`).
3. Chat header: typing line, real ⋯ menu, full-width connection bar — `cache_chat.rs:15213-15288`, reuse `dialog_typing_preview` (`8920-8938`); menu items exist in list menu `14255-14345`.
4. Emoji / sticker / GIF panel to tdesktop fidelity — `cache_chat.rs:5181-5725` (`PickerState::show`), panel host `~10160`. Vector emoji, skin tones, recents, animated stickers (tgs/webm), set headers, online GIF search; history sticker paint `bubble.rs:2004-2032`.
5. Playback controls and voice/round messages — `cache_chat.rs:4449-4607` (`draw_video_controls`, `draw_audio_controls`), `bubble.rs:405-590`, `chat_playback.rs:71-188`. Round play button, seek bar with buffered range, speed button, volume/fullscreen; round video and round voice bubbles.
6. Document download + cancel + lightbox actions — `bubble.rs:99-178` (`DocumentCard`), `cache_chat.rs:5763-5811` (progress), `Request::Clip` `4155`, viewer `11053-11309`. Download request for documents with bar/cancel/open; viewer save/forward/delete/fullscreen.
7. Missing Settings sections and My Account edit — `cache_chat.rs:11710-11860` (nav `if` chain), bodies `11994-12550`. Folders (hang on `folder_editor_window` `13100`), Advanced, Language, General toggles, Privacy items, wallpaper picker; edit profile `11994-12070`.
8. Chat list fidelity — `cache_chat.rs:13950-14020` (folder chips → tabs), row `14040-14283` + `dialog_preview` `4755-4820` (peer-colored sender, bold unread, "Rascunho:", ticks), drawer `12607-12726` (real account, enabled New group/channel/contact, Night mode).
9. Message selection + context menu + scheduled/pinned lists — `cache_chat.rs:11505-11532` (selection bar), `photo_menu.rs:77-127`, `ScheduleDialog` `1171`, `Request::Pinned` `4036`. Top selection bar with icons, range select; Favorite/Unpin/Edit caption/Delete-both-sides; scheduled and pinned views.
10. Rich text + pending state + 30 hand-drawn icons — `rich_text.rs:278-281` (entity match), `appearance.rs:350-373` (ticks), `icons.rs:213-445`, `appearance.rs:251-347`. Pre block with copy button, mention background/click, animated spoiler, custom emoji, blockquote; clock/failed tick; SVG icons for Pin, Archive, Group, Channel, Verified, Search, Back, Archived/Saved avatars.

Also noted: "Also delete for" checkbox is supported by `confirmation_dialog.rs` but never passed (`cache_chat.rs:13080`) — one-line-ish fix, high 1:1 value.

Not verified: `unblock_confirmation_window` (`7693`), `passcode_settings_controls` body, login/QR layouts, maximize-state persistence, draft persistence, round-video rendering in `bubble.rs`, tdesktop source for the 7.x folder rail and tab sets.

Keywords tried for MISSING claims: `slow_mode|slowmode`, `markdown`, `\*\*|~~|\|\||```` ``` ```` , `Icon::BotCommands` usage, `comments`, `CancelDownload|Request::Download|cancel_download`, `Icon::Phone`, `Icon::MentionAt|unread_mention`, `round_video|video_note`, `invoice|paid`, `custom_emoji`, `seen_by|MessageViews|MessageReadDate`, `thread|getReplies|MessageReplies`, `pending_id|sending_id|local_id`, `SharedMediaTab::Pinned`, `single.?instance|SingleInstance|lock_file`, `account_switcher|multi.?account`, `Idioma|Language`, `rascunho|dialogs_draft_fg`, `scam|fake`, `topic|forum`, `window_shadow|Shadow::`, `ripple`, plus the pt-BR set `Fixar|Silenciar|Responder|Encaminhar|Apagar|Selecionar|Reagir|Copiar|Editar|Bloquear|Denunciar|Limpar|Voz|Enquete|Agendar|Configurações|Papel de parede|Filtro|Pasta|Contatos|Salvas|Chamada|Emoji|Figurinha|GIF`.
