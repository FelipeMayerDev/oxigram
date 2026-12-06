# Telegram Desktop style metrics (tdesktop 7.3.2)

Source-of-truth values for the tokens used by egui-chat, copied from the stylesheets at tag
[`v7.3.2`](https://github.com/telegramdesktop/tdesktop/tree/v7.3.2). Units are **style pixels at the
100% base** (`st::` values); tdesktop multiplies them by `style::ConvertScale(value) =
round(value * scale / 100 - 0.01)` (`lib_ui/ui/style/style_core_scale.h`). Scale stops: 50–300,
`kScaleDefault = 100`.

`DESIGN_SYSTEM.md` holds the shell/calibration notes; this file is the constant → value table.

## 1. Style px ↔ pt

Measured on Wayland, `Computed screen scale: 100`, interface scale 150%, 1.6× output (issue #2):

| Element | st value | measured pt | ratio |
|---|---:|---:|---:|
| Dialog row height | 62 | 46.25 | 0.746 |
| Dialog photo | 46 | 35 | 0.761 |
| Top bar height | 54 | 39.4 | 0.730 |
| Search field (`heightMin`) | 35 | 24 | 0.686 |
| Composer send button height | 46 | 33 | 0.717 |

Ratios cluster at 0.72–0.76, so the egui mapping is `pt = px × style_scale` with `style_scale = 0.74`
(`Metrics::style_scale`, default `interface_scale = 150`); effective egui zoom is
`style_scale × interface_scale / 150`. The search pill's lower ratio is not explained by the
stylesheet; its `heightMin` is 35. `style_scale` is empirical: `ConvertScale` alone does not yield
0.746 for that setup.

## 2. Layout

### Dialog list (`dialogs/dialogs.style`)

| Constant | Value | egui token |
|---|---:|---|
| `dialogsRowHeight` / `defaultDialogRow.height` | 62 | `metrics.dialog_row_height` |
| `defaultDialogRow.padding` | 10, 8, 10, 8 | `dialog_avatar_left`, `dialog_avatar_top`, `dialog_right_padding` |
| `defaultDialogRow.photoSize` | 46 | `metrics.dialog_avatar` |
| `defaultDialogRow.nameLeft` / `textLeft` | 68 | `metrics.dialog_name_left` |
| `defaultDialogRow.nameTop` | 10 | `metrics.dialog_name_top` |
| `defaultDialogRow.textTop` | 34 | `metrics.dialog_preview_top` |
| `dialogsDateSkip` | 5 | — |
| `dialogsUnreadHeight` | 19 | — |
| `dialogsUnreadPadding` | 5 | — |
| `dialogsOnlineBadgeSize` / stroke | 10 / 2 | — |
| `dialogsTextWidthMin` | 150 | — |
| `dialogsImportantBarHeight` | 37 | — |
| `dialogsMenuToggle` (hamburger) | 40 × 40 | — |
| `dialogsCalendar` (search icon) | 32 × 35 | — |
| `dialogsSearchInHeight` | 38 | — |
| `taggedDialogRow` / `forumDialogRow` / `taggedForumDialogRow` height | 72 / 80 / 96 | — |

`dialog_date_top: 12` and `dialog_badge_top: 42` in `Metrics` have no `st::` counterpart in
`dialogs.style`.

### Search field (`dialogsFilter`)

| Constant | Value | egui token |
|---|---:|---|
| `heightMin` | 35 | `metrics.search_height` |
| `borderRadius` | 18 | `metrics.search_radius` |
| `border` / `borderActive` | 3 / 2 | — |
| `textMargins` | 12, 8, 30, 5 | — |
| `placeholderMargins` | 5, 0, 2, 0 | — |

### Columns (`window/window.style`, `info/info.style`)

| Constant | Value |
|---|---:|
| `columnMinimalWidthLeft` / `columnMaximalWidthLeft` | 260 / 540 |
| `columnMinimalWidthMain` (= `historyMinimalWidth`) | 380 |
| `columnMinimalWidthThird` / `columnMaximalWidthThird` | 292 / 392 |
| `windowFiltersWidth` (folder rail) | 72 |
| `windowMinWidth` × `windowMinHeight` | 380 × 480 |
| `windowDefaultWidth` × `windowDefaultHeight` | 800 × 600 |
| `topBarHeight` (= `infoTopBarHeight`) | 54 |

`Metrics::sidebar_default_width = 473` and `info_panel_width = 322` are defaults chosen inside those
bounds, not `st::` constants.

### History (`ui/chat/chat.style`)

| Constant | Value | egui token |
|---|---:|---|
| `msgFont` | `font(fsize)` = 13 | `typography.message` |
| `msgNameFont` | `semiboldFont` = 13 semibold | `typography.sender_name` |
| `msgMaxWidth` | 430 | `metrics.bubble_max_width` |
| `msgMinWidth` | 160 | — |
| `msgPadding` | 11, 8, 11, 8 | `bubble_pad_x`, `bubble_pad_y` |
| `msgMargin` | 16, 6, 56, 2 | top 6 + bottom 2 = 8, matches `bubble_gap` |
| `msgMarginTopAttached` | 0 | `bubble_gap_grouped` |
| `msgShadow` | 2 | — |
| `bubbleRadiusLarge` | 16 | `metrics.bubble_radius_large` |
| `bubbleRadiusSmall` | `roundRadiusLarge` = 6 | `metrics.bubble_radius_small` |
| `msgPhotoSize` / `msgPhotoSkip` | 33 / 40 | `metrics.chat_avatar` |
| `msgDateFont` | 13 | `typography.metadata` |
| `msgDateDelta` | 2, 5 | — |
| `msgReplyPadding` | 6, 6, 11, 6 | — |
| `msgReplyBarPos` / `msgReplyBarSize` / `msgReplyBarSkip` | (1, 0) / 2 × 36 / 10 | — |
| `msgServicePadding` | 12, 3, 12, 4 | — |
| `msgServiceMargin` | 10, 10, 10, 2 | — |
| `historyUnreadBarHeight` / `historyUnreadBarMargin` | 32 / 8 | — |
| `historyResizeWidth` | 6 | — |
| `historyPaddingBottom` | 8 | — |
| `historySendStateSpace` / `historySendStatePosition` | 24 / (−17, −19) | — |
| `msgFileMinWidth` | 268 | — |
| `msgFileThumbRadiusSmall` / `Large` | 4 / 12 | — |

There is no `msgRadius` in tdesktop: normal bubbles use `bubbleRadiusLarge` (16), the tail is the
`bubble_tail` icon, and service bubbles use `HistoryServiceMsgRadius() =
(msgServicePadding.top + msgServiceFont->height + msgServicePadding.bottom) / 2`
(`ui/chat/chat_style.cpp`), i.e. font-metric dependent (≈12–13 for 13 px Open Sans).

### Composer (`chat_helpers/chat_helpers.style`)

| Constant | Value | egui token |
|---|---:|---|
| `historySendSize` | 44 × 46 | `metrics.composer_height` |
| `historySendPadding` / `historySendRight` | 9 / 2 | — |
| `historyAttach` | 44 × 46 | — |
| `historyComposeField.heightMin` / `heightMax` | 36 / 72 | — |
| `historyComposeFieldMaxHeight` | 224 | — |
| `historyReplyHeight` | 49 | — |
| `historyReplySkip` | 53 | — |
| `historyReplyPreview` | 32 | — |
| `historyReplyIconPosition` | 7, 7 | — |
| `historyRecordDurationSkip` | 12 | — |

### Scrollbars (`ui/widgets/widgets.style`)

| Constant | `defaultScrollArea` | `historyScroll` |
|---|---:|---:|
| `width` | 10 | 12 |
| `deltax` / `deltat` / `deltab` | 3 / 3 / 3 | 3 / 3 / 3 |
| `round` | 2 | 3 |
| `minHeight` | 20 | — |
| `hiding` | 1000 | — |

`Metrics::history_scrollbar_width = 10` and `history_scrollbar_idle_width = 3` are egui choices.

### Shared widgets (`lib_ui`)

| Constant | Value | Source |
|---|---:|---|
| `roundRadiusLarge` / `roundRadiusSmall` | 6 / 3 | `ui/basic.style` |
| `buttonRadius` | 4 | `ui/widgets/widgets.style` |
| `defaultActiveButton` height / textTop | 34 / 8 | `ui/widgets/widgets.style` |
| `defaultMenu.itemPadding` | 17, 8, 17, 7 | `ui/widgets/widgets.style` |
| `defaultMenu.widthMin` / `widthMax` | 156 / 300 | `ui/widgets/widgets.style` |
| `defaultMenuSeparator.padding` / `width` | (0, 5, 0, 5) / 1 | `ui/widgets/widgets.style` |
| `defaultPopupMenu.radius` | 8 | `ui/widgets/widgets.style` |
| `defaultPopupMenu.scrollPadding` | 0, 8, 0, 8 | `ui/widgets/widgets.style` |
| `defaultInputField.heightMin` / `heightMax` | 55 / 148 | `ui/widgets/widgets.style` |
| `defaultInputField.border` / `borderActive` | 1 / 2 | `ui/widgets/widgets.style` |
| `defaultCheckbox.diameter` / `thickness` | 22 / 2 | `ui/widgets/widgets.style` |
| `defaultToggle` diameter / width / border | 16 / 14 / 2 | `ui/widgets/widgets.style` |
| `defaultBoxShadow` (blur, offset, opacity) | 5, (0, 1), 0.25 | `ui/widgets/widgets.style` |
| `boxRadius` | 8 | `ui/layers/layers.style` |
| `boxWidth` / `boxWideWidth` | 320 / 364 | `ui/layers/layers.style` |
| `boxPadding` | 24, 14, 24, 8 | `ui/layers/layers.style` |
| `boxTitlePosition` / `boxTitleHeight` | (24, 13) / 48 | `ui/layers/layers.style` |
| `defaultBoxButton` height / textTop | 34 / 7 | `ui/layers/layers.style` |
| `emojiSize` / `emojiPadding` | 18 / 1 | `ui/basic.style` |

## 3. Typography

Fonts come from `ui/basic.style` and the per-feature styles. `font(size flags)` syntax: `semibold`,
`bold`, `underline`. Open Sans Regular/Semibold are bundled in `tdata/fonts/`
(`lib_ui/ui/style/style_core_font.cpp`).

| Constant | Value | egui role |
|---|---|---|
| `fsize` / `normalFont` | 13 | `typography.body`, `menu`, `button`, `dialog_preview` |
| `semiboldFont` (`msgNameFont`, `msgServiceFont`, `defaultActiveButton.style`) | 13 semibold | `sender_name`, `message_strong` |
| `boxFontSize` / `boxTextFont` | 14 | — |
| `msgDateFont`, `dialogsDateFont` | 13 | `metadata`, `dialog_date` |
| `dialogsUnreadFont` | 12 bold | `typography.badge` |
| `boxTitleFont` | 16 semibold | `typography.title` |
| `defaultBoxButtonTextStyle` | 14 semibold | — |
| `historyForwardChooseFont` | 16 | — |
| `historySavedFont` | 14 semibold | — |
| `dialogsScamFont` | 9 semibold | `typography.tiny` |
| `customEmojiTextBadge` style | 10 semibold | — |
| `msgServiceGiftBoxBadgeFont` | 11 semibold | — |
| `normalForumTopicIcon` / `largeForumTopicIcon` / `infoForumTopicIcon` | bold 10 / 13 / 15 | — |
| `tagInfoPreviewAdminsOnlyLabel` | 12 | `typography.small` |

tdesktop has no `mediumFont`, no italic family, and no per-style line height: `defaultTextStyle.lineHeight`
is `0px`, so line height is the font's own metric. Current `Typography` defaults that differ from the
source values above: `dialog_date` 12 (13), `metadata` 11.5 (13), `badge` 11 (12), `title` 14 (16),
`tiny` 10 (9), `reply` 12 and `caption` 12.5 (no `st::` counterpart), `heading` 15 (no counterpart;
message body is 13).

## 4. Colors (default dark theme: `night.tdesktop-theme`)

`night.tdesktop-theme` is a ZIP holding `colors.tdesktop-theme` + `background.png`; there is no
`dark.tdesktop-theme` in 7.3.2. The theme overrides the base palette (`lib_ui/ui/colors.palette`);
values marked "palette" are not overridden. Hex is `#RRGGBB`, alpha entries `#AARRGGBB`.

### Window / list

| Role | Hex | egui token |
|---|---|---|
| `windowBg` (= `dialogsBg`, `boxBg`, `menuBg`, `historyComposeAreaBg`, `lightButtonBg`) | `#17212B` | `window_bg` |
| `windowFg` (= `dialogsNameFg`, `historyTextInFg`) | `#F5F5F5` | `text` |
| `windowFgActive` | `#FFFFFF` | — |
| `windowBoldFg` | `#E9E8E8` | — |
| `windowSubTextFg` | `#708499` | `muted`* |
| `windowActiveTextFg` | `#6AB3F3` | `accent` |
| `windowBgActive` (= `historySendIconFg`, `msgServiceFg`) | `#5288C1` | `window_active` |
| `windowBgOver` (= `dialogsMenuToggle` ripple, menu `itemBgOver`) | `#232E3C` | `hover_bg` |
| `windowBgRipple` | `#24303D` | — |
| `windowShadowFg` / `windowShadowFgFallback` | `#000000` / `#17212B` | — |
| `dialogsBgActive` | `#2B5278` | `active_bg` |
| `dialogsBgOver` | `#202B36` | `hover_bg` |
| `dialogsRippleBg` | `#25313D` | — |
| `dialogsTextFg` | `#7F91A4` | `muted` |
| `dialogsDateFg` | `#8696A8` | `date_list` |
| `dialogsDraftFg` / `dialogsDraftFgActive` | `#FF525D` / `#A9CAF0` | `draft` |
| `dialogsUnreadBg` / `dialogsUnreadBgMuted` / `dialogsUnreadFg` | `#4082BC` / `#3E546A` / `#FFFFFF` | `badge`, `badge_muted` |
| `dialogsVerifiedIconBg` / `Fg` | `#6AB3F3` / `#17212B` | — |
| `dialogsMenuIconFg` / `Over` | `#6C7883` / `#DCDCDC` | `menu_icon`, `menu_icon_hover` |
| `filterInputInactiveBg` / `filterInputActiveBg` | `#242F3D` / `#242F3D` | `input_bg` |
| `placeholderFg` / `placeholderFgActive` | `#6D7883` / `#4F5B67` | — |
| `menuBgOver` / `menuBgRipple` | `#FFFFFF` / `#1F2934` | — |
| `menuSeparatorFg` | `#232F39` | — |
| `menuIconFg` / `menuIconFgOver` | `#6C7883` / `#DCDCDC` | — |
| `toastBg` / `toastFg` | `#000000B2` / `windowFgActive` | — |
| `titleButtonFg` / `titleButtonBgActive` / `titleButtonCloseBgOver` | `#576673` / `#242F3D` / `#E92539` | — |
| `inputBorderFg` / `activeLineFg` | `#313C49` / `#6396CB` | — |

\* `Palette::muted` is `#7F91A4` (`dialogsTextFg`), not `windowSubTextFg`.

### Messages
| Role | In | Out |
|---|---|---|
| `msg{In,Out}Bg` | `#182533` | `#2B5278` |
| `msg{In,Out}BgSelected` | `#2E70A5` | `#2E70A5` |
| `msg{In,Out}Shadow` | `#748EA200` | `#00000000` |
| `msg{In,Out}ShadowSelected` | `#538EBB00` | `#366EA600` |
| `msg{In,Out}DateFg` | `#6D7F8F` | `#7DA8D3` |
| `msg{In,Out}DateFgSelected` (palette) | `#6A9CC5` | `#56B2A6` |
| `msg{In,Out}MonoFg` | `#5A8CB7` | `#AED1F3` |
| `msg{In,Out}ReplyBarColor` | `#429BDB` | `#65B9F4` |
| `msg{In,Out}ServiceFg` | `#71BAFA` | `#90CAFF` |
| `historyLink{In,Out}Fg` | `#70BAF5` | `#83CAFF` |
| `historyText{In,Out}Fg` | `windowFg` | `#E4ECF2` |

Shared: `msgServiceBg` `#213040D5`, `msgServiceBgSelected` `#2E7AB4`, `msgSelectOverlay`
`#3585D44C`, `msgDateImgBg` `#00000054`, `msgDateImgBgSelected` `#1C4A7187`, `msgDateImgFg`
`#FFFFFFF2`.

`reply_in_bg`/`reply_out_bg` (`#213245`/`#325E87`) have no palette role in 7.3.2.

### Scrollbars

| Role | Value | Note |
|---|---|---|
| `historyScrollBarBg` / `Over` | `#7F84897A` / `#64686CBC` | hovered handle measures `#2E343C` on screen |
| `historyScrollBg` / `Over` | `#565A5E4C` / `#5A5D616B` | track |
| `scrollBarBg` / `scrollBg` (default) | `#00000053` / `#0000001A` | lists, menus |

### Buttons

| Role | Hex |
|---|---|
| `activeButtonBg` / `BgOver` / `BgRipple` | `#2F6EA5` / `#3476AB` / `#3B7CB1` |
| `activeButtonFg` / `FgOver` / `SecondaryFg` | `#FFFFFF` / `#FFFFFF` / `#9ABFE7` |
| `lightButtonBg` / `BgOver` / `BgRipple` | `#17212B` / `#1D2A39` / `#223143` |
| `lightButtonFg` | `#6AB2F2` |
| `attentionButtonFg` / `BgOver` / `BgRipple` | `#EC3942` / `#592A2A64` / `#68323264` |
| `sliderBgActive` / `sliderBgInactive` | `#4A81BC` / `#364554` |
| `checkboxFg` | `#4F6276` |

### Peer colors (`historyPeer{1..8}`)

| # | `NameFg` | `UserpicBg` | `UserpicBg2` |
|---|---|---|---|
| 1 | `#FB6169` | `#FF845E` | `#D45246` |
| 2 | `#85DE85` | `#9AD164` | `#46BA43` |
| 3 | `#F3BC5C` | `#E5CA77` | `#E5CA77` |
| 4 | `#65BDF3` | `#5CAFFA` | `#408ACF` |
| 5 | `#B48BF2` | `#B694F9` | `#6C61DF` |
| 6 | `#FF5694` | `#FF8AAC` | `#D95574` |
| 7 | `#62D4E3` | `#5BCBE3` | `#359AD4` |
| 8 | `#FAA357` | `#FEBB5B` | `#F68136` |

`historyPeerUserpicFg`: `windowFgActive`.

### Roles named in issue #2 that do not exist in 7.3.2

`historyScroll`, `historyTopBarBg`, `topBarBg`, `answerBg`, `answerBorder`, `attentionBg`,
`attentionBgOverridden`, `msgInReplyBar`/`msgOutReplyBar` (top color), `mentionBg`, `waveformActive`,
`mp3Bg`, `dividerFg`, `windowSeparatorFg`, `windowAdditionalTextFg`, `windowShadowFgOpacity`,
`msgInDraftFg`, `msgInLinkFg`/`msgOutLinkFg`. Replacements: scrollbar `historyScrollBarBg`, top bar
drawn in `windowBg`, destructive button `attentionButtonFg`/`attentionButtonBgOver`, links
`historyLink{In,Out}Fg`, separators `menuSeparatorFg`. Pixel-measured-only values with no palette
role (`#0A121B` shadow canvas, `#5A6168` disabled preview, `#121C24`/`#222D3B` dividers, `#070B11`
scrim) stay in `theme.json` until a source is found.

## Sources

All at tag `v7.3.2` unless noted; `lib_ui` at `master` (fetched 2026-12-05).

- `Telegram/SourceFiles/dialogs/dialogs.style`
- `Telegram/SourceFiles/chat_helpers/chat_helpers.style`
- `Telegram/SourceFiles/ui/chat/chat.style`, `chat_style.style`, `chat_style.cpp`
- `Telegram/SourceFiles/window/window.style`, `info/info.style`
- `Telegram/SourceFiles/ui/widgets/widgets.style`
- `Telegram/Resources/night.tdesktop-theme`
- `desktop-app/lib_ui`: `ui/basic.style`, `ui/colors.palette`, `ui/widgets/widgets.style`,
  `ui/layers/layers.style`, `ui/style/style_core_scale.h`, `ui/style/style_core_font.cpp`
