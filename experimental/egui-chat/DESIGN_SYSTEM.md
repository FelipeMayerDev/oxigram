# egui design tokens

The prototype uses Telegram Desktop's dark visual baseline. `theme.json` is the development override for the same token set consumed by the cache and live screens. Invalid values keep the last valid theme.

## Layout references

Telegram Desktop defines the default dialog row in `dialogs.style`; the values below are style pixels at its 100% base. The supplied reference inspection measured the app at 150% interface scale on a 1.6× Wayland output. `style_scale` keeps that observed layout while `interface_scale` applies the 75–300% user setting.

| Token | Telegram Desktop base | Rustgram reference point size | Theme field |
|---|---:|---:|---|
| Dialog row height | 62 | 45.9 (measured 46.25) | `dialog_row_height` |
| Dialog photo | 46 | 34.0 (measured 35) | `dialog_avatar` |
| Dialog name/text left | 68 | 50.3 (measured 52.5) | `dialog_name_left` |
| Dialog name top | 10 | 7.4 | `dialog_name_top` |
| Dialog preview top | 34 | 25.2 | `dialog_preview_top` |
| Left column default | 473 | 350.0 | `sidebar_default_width` |
| Main top bar | 54 | 40.0 (measured 39.4) | `top_bar_height` |
| Composer | 46 | 34.0 (measured 33) | `composer_height` |
| Search field | 35 | 25.9 (measured 24) | `search_height` |
| History scrollbar, hovered / idle | 10 / 3 | 10 / 3 | `history_scrollbar_width`, `history_scrollbar_idle_width` |

`window.style` sets the left column bounds to 260–540 px, the main column minimum to 380 px, and the Info column bounds to 292–392 px. The current defaults (`sidebar_default_width = 473`, `info_panel_width = 322`) sit inside those ranges; adaptive column behavior belongs to the layout issue.

The reference conversion is `style_scale = 0.74`. The default `interface_scale` is 150, so the effective egui zoom is `style_scale × interface_scale / 150`. Supported scale stops are 75, 85, 93, 100, 112, 125, 150, 175, 200, 225, 250 and 300 percent.

The table is intentionally a calibration record rather than a claim that the point measurements exactly equal Telegram's stylesheet values. The small deltas are preserved for visual comparison and can be adjusted in `theme.json` without recompiling.

## Adaptive shell

The shell uses the stylesheet widths before display scaling: the dialog column needs 260 px, history needs 380 px, and Info needs 292 px minimum. Info opens by default at 322 px when the user selects it. Below 640 px, the app shows either the dialog list or the selected conversation, with a back button in the chat header. At 640 px it can show the list and history. Info appears when the viewport can fit the two columns plus its default width (962 px); resizing narrower hides it while preserving the user's open preference. The left and right dividers can be dragged to change their widths. In an open conversation, the header avatar and `Ctrl+]` open Info when the viewport can fit it.

The eframe persistence feature stores native window position and size, divider widths and Info visibility under the app's ID. Cache and live windows keep separate layout state.

## Typography

The shared style sheet sets `fsize` to 13 px and `boxFontSize` to 14 px. Dialog names, previews and dates use 13, 13 and 13 px; unread counters use 12 px. The token roles also cover message, reply, caption, metadata and compact labels so those sizes can be tuned in one place.

The cache and live screens register named egui text styles for these roles (`Rustgram Dialog Name`, `Rustgram Dialog Preview`, `Rustgram Message`, `Rustgram Metadata`, and related styles). Chat rows, message bubbles, reply previews, menus and badges resolve their font through those names, so a `theme.json` typography change updates the same UI elements without editing each widget.

The app bundles Open Sans Regular and SemiBold from `native/fonts`. The prototype uses those two weights for regular and emphasized text; monospace falls back to egui's monospace family. Italic and medium font files are not bundled yet.

## Confirmation modal

Message deletion uses a centered modal with the shared dark surface, border, compact corner radius and backdrop. The destructive action uses the theme's danger color; cancel and delete keep the same request behavior as before. Other confirmation and settings boxes remain to be migrated.

## Color token mapping

| Theme field | Telegram Desktop palette role |
|---|---|
| `window_bg`, `window_fg`, `dialogs_text_fg`, `window_active_text_fg`, `border`, `divider` | `windowBg`, `windowFg`, `dialogsTextFg`, `windowActiveTextFg`; `border` and `divider` are pixel-measured with no role |
| `filter_input_inactive_bg`, `dialogs_bg_over`, `dialogs_bg_active` | `filterInputInactiveBg`, `dialogsBgOver`, `dialogsBgActive` |
| `msg_in_bg`, `msg_out_bg`, `msg_in_bg_selected`, `msg_out_bg_selected` | same names |
| `reply_in_bg`, `reply_out_bg`, `msg_in_reply_bar_color`, `msg_out_reply_bar_color` | reply preview backgrounds (no role) and reply bar colors |
| `msg_in_date_fg`, `msg_out_date_fg`, `history_link_in_fg`, `history_link_out_fg`, `msg_in_mono_fg`, `msg_out_mono_fg` | message metadata and rich-text colors for each bubble direction |
| `history_scroll_bar_bg`, `history_scroll_bg` | floating history scrollbar handle (`#2E343C`, measured) and track (`history_bg`) |

Theme fields and `theme.json` keys under `colors` use the tdesktop role names verbatim
(`msgInBg`, `dialogsUnreadBg`, `historyPeer1NameFg`); the full value table is in
`TELEGRAM_STYLE_METRICS.md`.

The full working palette is editable in `theme.json`; fields can be added as new UI components use additional Telegram roles. Icons remain vector-drawn in Rust in this prototype, so the SVG asset migration remains open.

## Source files

- [Telegram Desktop `dialogs.style`](https://github.com/telegramdesktop/tdesktop/blob/dev/Telegram/SourceFiles/dialogs/dialogs.style): default row height, photo size and text positions.
- [Telegram Desktop `window.style`](https://github.com/telegramdesktop/tdesktop/blob/dev/Telegram/SourceFiles/window/window.style): window and column width bounds.
- [Desktop App Toolkit `basic.style`](https://github.com/desktop-app/lib_ui/blob/master/ui/basic.style): shared font sizes and common text style.
- [Desktop App Toolkit font setup](https://github.com/desktop-app/lib_ui/blob/master/ui/style/style_core_font.cpp): bundled font registration and fallback behavior.
- [Telegram Desktop style metrics](TELEGRAM_STYLE_METRICS.md): every `st::` constant behind the tokens above, with source file and value.
