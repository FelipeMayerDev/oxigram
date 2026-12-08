# Telegram Web K (`rounded-sections`) Design Reference for Visual v2

Authoritative color, typography, and geometry reference for **Visual v2** in `experimental/egui-chat`, measured from **Telegram Web K** (`https://web.telegram.org/k/`, `body.rounded-sections`, CSS pixels at 100% zoom).

Classic v1 (`visual_v2 = false`, default) targets Telegram Desktop 7.3.2 (`TELEGRAM_STYLE_METRICS.md`) and must remain 100% unchanged. When `visual_v2 = true`, `egui-chat` resolves its active `Theme` to `WEB_V2_NIGHT_THEME` (`night_mode = true`) or `WEB_V2_DAY_THEME` (`night_mode = false`) and exposes `WebV2Metrics` plus shared floating-surface primitives from `experimental/egui-chat/src/visual_v2.rs`.

---

## 1. Night Palette (`visual_v2 = true`, `night_mode = true`, `html.night`)

| Surface / Semantic Role | Web K CSS Variable / Rule | Measured Value | Hex / RGBA (`Color32`) | `egui-chat` `Palette` / Style Mapping |
|---|---|---|---|---|
| Window canvas / doodle backdrop | `history_bg`, `--border-color` | `#0F0F0F` | `#0F0F0F` | `history_bg`, `history_scroll_bg`, `rail_bg`, `border` |
| Floating surface (sidebar, topbar, composer pill, incoming bubble, Settings/Info cards, emoji popup) | `--surface-color` | `#212121` | `#212121` | `window_bg`, `msg_in_bg`, `light_button_bg`, `selection_bar_bg` |
| Secondary inner surface (Settings/Info scroll base, search pill fill) | `--background-color`, `--input-search-background-color` | `#181818` | `#181818` | `filter_input_inactive_bg`, `filter_input_active_bg`, `divider` |
| Primary accent (outgoing bubble, active chat row, compose FAB, mic/send circle, unread badge, active tab, slider active, read checks) | `--primary-color`, `--primary-button-color`, `--link-color`, `--saved-color` | `#8774E1` | `#8774E1` | `window_active_text_fg`, `window_bg_active`, `active_button_bg`, `dialogs_bg_active`, `msg_out_bg`, `dialogs_unread_bg`, `fab_bg`, `slider_bg_active`, `active_line_fg`, `sent_tick`, `history_link_in_fg` |
| Light accent fill | `--light-primary-color` / `--light-filled-primary-color` | `rgba(135, 116, 225, 0.08)` / `#292730` | `#8774E114` / `#292730` | `reply_in_bg` (`#292730`), `light_button_bg_over` (`#292730`) |
| Primary text | `--primary-text-color` | `#FFFFFF` | `#FFFFFF` | `window_fg`, `window_fg_active`, `window_bold_fg`, `dialogs_name_fg`, `history_text_in_fg`, `history_text_out_fg` |
| Secondary text | `--secondary-text-color` | `#AAAAAA` | `#AAAAAA` | `dialogs_text_fg`, `dialogs_date_fg`, `window_sub_text_fg`, `msg_in_date_fg` |
| Status / muted icon | `--secondary-color`, `--message-status-color` | `#707579` | `#707579` | `menu_icon_fg`, `dialogs_menu_icon_fg`, `placeholder_fg`, `dialogs_unread_bg_muted`, `checkbox_fg` |
| Surface hover (`--ripple-color: #ffffff14` over `#212121`) | `--ripple-color` composited | `#2C2C2C` | `#2C2C2C` | `dialogs_bg_over`, `window_bg_over`, `menu_item_bg_over`, `shared_media_placeholder_bg` |
| Incoming message bubble | `--message-background-color` | `#212121` | `#212121` (text `#FFFFFF`, time `#AAAAAA`) | `msg_in_bg`, `history_text_in_fg`, `msg_in_date_fg` |
| Outgoing message bubble | `--message-out-background-color` | `#8774E1` | `#8774E1` (text `#FFFFFF`, time `rgba(255, 255, 255, 0.60)`) | `msg_out_bg`, `history_text_out_fg`, `msg_out_date_fg` (`#FFFFFF99`) |
| Outgoing reply quote box | `.reply` inside `.is-out` | `rgba(255, 255, 255, 0.10)` + `2px` `#FFFFFF` bar (`radius: 4px`) | `#FFFFFF1A` / `#FFFFFF` | `reply_out_bg`, `msg_out_reply_bar_color` |
| Incoming reply quote box | `.reply` inside `.is-in` | `rgba(135, 116, 225, 0.10)` / `#292730` + `2px` `#8774E1` bar | `#292730` / `#8774E1` | `reply_in_bg`, `msg_in_reply_bar_color` |
| Date pill / service message | `--message-highlighting-color` | `rgba(119, 48, 144, 0.40)` | `#77309066` (text `#FFFFFF`) | `msg_service_bg`, `window_fg_active` |
| Message selection / highlight | `--message-highlighting-color` | `rgba(119, 48, 144, 0.40)` | `#77309066` | `msg_select_overlay`, `search_highlight_bg` |
| Media timestamp overlay | `--message-time-background` | `rgba(0, 0, 0, 0.35)` | `#00000059` (text `#FFFFFF`) | `msg_date_img_bg`, `msg_date_img_fg` |
| Danger / destructive | `--danger-color` | `#FF595A` | `#FF595A` | `attention_button_fg`, `dialogs_draft_fg`, `send_failed_fg`, `photo_menu.danger` |
| Green / online indicator | `--green-color` | `#5CC85E` | `#5CC85E` | Online badge / green accent |
| Spoiler cover | spoiler overlay | `#373E4E` | `#373E4E` | `spoiler_in_bg` (`#373E4E`), `spoiler_out_bg` (`#6D5DC0`) |
| Frosted / floating menu | `--menu-background-color` | `rgba(33, 33, 33, 0.92)` | `#212121EB` (border `rgba(255,255,255,0.06)` `#FFFFFF0F`, shadow `rgba(0,0,0,0.28)` `#00000047`) | `menu_bg`, `photo_menu.background`, `photo_menu.border` |
| Overlay scrollbar | `--scrollbar-color` | `rgba(255, 255, 255, 0.20)` | `#FFFFFF33` | `history_scroll_bar_bg`, `scroll_bar_bg` |

---

## 2. Day Palette (`visual_v2 = true`, `night_mode = false`)

| Surface / Semantic Role | Web K CSS Variable / Rule | Measured Value | Hex / RGBA (`Color32`) | `egui-chat` `Palette` / Style Mapping |
|---|---|---|---|---|
| Window canvas / doodle backdrop | `history_bg` | `#DCE6D5` | `#DCE6D5` (subtle doodle over `#DCE6D5`) | `history_bg`, `history_scroll_bg` |
| Floating surface (sidebar, topbar, composer pill, incoming bubble, cards) | `--surface-color` | `#FFFFFF` | `#FFFFFF` | `window_bg`, `msg_in_bg`, `rail_bg`, `light_button_bg`, `selection_bar_bg` |
| Secondary inner surface (Settings/Info scroll base, search input) | `--background-color`, `--input-search-background-color` | `#F4F4F5` | `#F4F4F5` | `filter_input_inactive_bg`, `shared_media_placeholder_bg` |
| Primary accent (active row, compose FAB, mic/send circle, unread badges, links) | `--primary-color`, `--primary-button-color`, `--link-color` | `#3390EC` | `#3390EC` | `window_active_text_fg`, `window_bg_active`, `active_button_bg`, `dialogs_bg_active`, `dialogs_unread_bg`, `fab_bg`, `slider_bg_active`, `active_line_fg`, `history_link_in_fg` |
| Primary text | `--primary-text-color` | `#000000` | `#000000` | `window_fg`, `window_bold_fg`, `dialogs_name_fg`, `history_text_in_fg`, `history_text_out_fg` |
| Secondary text / muted icon | `--secondary-text-color`, `--secondary-color` | `#707579` | `#707579` | `dialogs_text_fg`, `dialogs_date_fg`, `window_sub_text_fg`, `msg_in_date_fg`, `menu_icon_fg`, `placeholder_fg` |
| Border / subtle divider | `--border-color` | `#DFE1E5` | `#DFE1E5` | `border`, `divider`, `input_border_fg`, `menu_separator_fg` |
| Surface hover | `--ripple-color` over `#FFFFFF` | `#F4F4F5` | `#F4F4F5` | `dialogs_bg_over`, `window_bg_over`, `menu_item_bg_over` |
| Danger / destructive | `--danger-color` | `#DF3F40` | `#DF3F40` | `attention_button_fg`, `dialogs_draft_fg`, `send_failed_fg`, `photo_menu.danger` |
| Incoming message bubble | `--message-background-color` | `#FFFFFF` | `#FFFFFF` (text `#000000`, time `#707579`) | `msg_in_bg`, `history_text_in_fg`, `msg_in_date_fg` |
| Outgoing message bubble | `--message-out-background-color` | `#EEFFDE` | `#EEFFDE` (text `#000000`, time `#4FAE4E`) | `msg_out_bg`, `history_text_out_fg`, `msg_out_date_fg`, `sent_tick` |
| Outgoing reply quote box | `.reply` inside `.is-out` | `rgba(79, 174, 78, 0.10)` + `2px` `#4FAE4E` bar | `#4FAE4E1A` / `#4FAE4E` | `reply_out_bg`, `msg_out_reply_bar_color` |
| Incoming reply quote box | `.reply` inside `.is-in` | `rgba(51, 144, 236, 0.10)` + `2px` `#3390EC` bar | `#3390EC1A` / `#3390EC` | `reply_in_bg`, `msg_in_reply_bar_color` |
| Date pill / service message | `--message-highlighting-color` | `rgba(0, 0, 0, 0.22)` | `#00000038` (text `#FFFFFF`) | `msg_service_bg`, `window_fg_active` |
| Frosted / floating menu | `--menu-background-color` | `rgba(255, 255, 255, 0.94)` | `#FFFFFFF0` (border `#DFE1E5`, shadow `rgba(0,0,0,0.15)` `#00000026`) | `menu_bg`, `photo_menu.background`, `photo_menu.border` |

---

## 3. Avatar Gradients (Web K)

### Special Folders (`SidebarIconsStyle`)
- **Saved Messages**: top `#B2A6EB` → bottom `#8774E1` (Day: top `#5CAFFA` → bottom `#3390EC`, or Web K `--saved-color` family; `WEB_V2_NIGHT_THEME` uses `#B2A6EB` → `#8774E1`)
- **Archived Chats**: top `#5CAFFA` → bottom `#408ACF` (`archive_avatar: #408ACF`)

### 7 Peer Avatar Gradients (`peer_userpic_bg` → `peer_userpic_bg2`)

Ordered to match `appearance::peer_color_index` (`id % 7`: Red, Orange, Violet, Green, Cyan, Blue, Pink):

| Index | Bucket | Top (`peer_userpic_bg`) | Bottom (`peer_userpic_bg2`) | Night `peer_name_fg` | Day `peer_name_fg` |
|---:|---|---|---|---|---|
| 0 | Red | `#FF845E` | `#D45246` | `#FF845E` | `#C03D33` |
| 1 | Orange | `#FEBB5B` | `#F68136` | `#FEBB5B` | `#CE671B` |
| 2 | Violet | `#B694F9` | `#6C61DF` | `#B694F9` | `#8544D6` |
| 3 | Green | `#9AD164` | `#46BA43` | `#9AD164` | `#4FAD2D` |
| 4 | Cyan | `#53EDD6` | `#28C9B7` | `#53EDD6` | `#2996AD` |
| 5 | Blue | `#5CAFFA` | `#408ACF` | `#5CAFFA` | `#3390EC` |
| 6 | Pink | `#FF8AAC` | `#D95574` | `#FF8AAC` | `#CD4073` |

---

## 4. Exact Geometry (`body.rounded-sections`, CSS px @100%)

| Component / Metric | Web K CSS Selector / Variable | Value (CSS px) | `WebV2Metrics` Field |
|---|---|---:|---|
| Page outer padding | `--page-chats-padding` | `16.0` | `page_padding` |
| Floating left column (`#column-left`) | default width (`260.0..420.0`), margin `16.0`, radius `24.0`, shadow `0 0 4px rgba(0,0,0,0.24)` | `320.0` / `24.0` | `sidebar_width`, `column_radius` |
| Left sidebar header | height `56.0`, hamburger button `40×40` | `56.0` | `sidebar_header_height` |
| Search input pill | height `44.0`, border-radius `22.0` | `44.0` / `22.0` | `search_height`, `search_radius` |
| Chat list rows | height `72.0`, radius `16.0`, horizontal inset `8.0`, avatar `54.0` circle | `72.0` / `16.0` / `8.0` / `54.0` | `row_height`, `row_radius`, `row_inset_x`, `avatar_dialog` |
| Unread counter pill | height `20.0`, radius `10.0` | `20.0` / `10.0` | `pill_badge(..., height: 20.0)` |
| Compose FAB | `54.0×54.0` circle at bottom-right of sidebar (`margin: 16.0`) | `54.0` | `fab_size` |
| Floating chat topbar | max-width `696.0` (`--chat-width`), top margin `16.0`, height `48.0`, radius `24.0`, avatar `40.0`, action buttons `40×40` | `696.0` / `48.0` / `24.0` / `40.0` | `chat_max_width`, `topbar_height`, `topbar_radius`, `avatar_topbar` |
| Pinned message pill | `8.0` gap below topbar, border-radius `16.0` | `16.0` | `pinned_radius` |
| Message bubbles | `--chat-width: 696.0`, radius `15.0` (grouped corner `5.0`, tail corner `0.0` + curved Web K tail), shadow `0 1px 2px rgba(16,35,47,0.15)`, group sender avatar `34.0` | `15.0` / `5.0` / `34.0` | `bubble_radius_large`, `bubble_radius_small`, `avatar_bubble` |
| History date pill | height `29.0`, radius `14.0`, padding `4.5px 10px` | `29.0` / `14.0` | `date_pill_height`, `date_pill_radius` |
| Floating composer pill | centered max-width `696.0`, bottom margin `16.0`, height `48.0`, radius `24.0`, attach `40×40` left, emoji `40×40` + primary circle mic/send `40×40` right (`4px` inset) | `48.0` / `24.0` / `40.0` | `composer_height`, `composer_radius`, `composer_btn_size` |
| Go-down floating button | `48.0×48.0` circle, `8.0` above right edge of composer pill | `48.0` | `go_down_size` |
| Main menu & context menu | width `212.0`, menu radius `16.0`, rows height `32.0`, row radius `12.0`, reactions bar height `40.0` radius `20.0` | `212.0` / `16.0` / `32.0` / `12.0` | `menu_width`, `menu_radius`, `menu_row_height`, `menu_row_radius` |
| Right info panel (`#column-right`) | width `360.0`, margin `16.0`, radius `24.0`, header `56.0`, 3 action cards radius `16.0`, tab bar pill height `48.0` radius `24.0` | `360.0` / `24.0` / `16.0` / `48.0` | `info_panel_width`, `column_radius`, `action_card_radius`, `tab_pill_height` |
| Settings section cards | border-radius `24.0` on `#181818` (Night) / `#F4F4F5` (Day) base | `24.0` | `section_card_radius` |
| Emoji / Sticker popup | `382.0 × 420.0`, radius `20.0`, tabs `49.0`, search height `38.0` radius `16.0` | `382.0×420.0` / `20.0` | `emoji_popup_size`, `emoji_popup_radius` |

---

## 5. Typography & Coordinate Scaling in `egui-chat`

### Web K Typography Sizes (CSS px @100%)
- **Chat row title (`dialog_name`)**: `16.0` Medium/SemiBold
- **Chat row preview (`dialog_preview`)**: `15.0` Regular
- **Chat row timestamp (`dialog_date`)**: `12.0` Regular
- **Topbar / section title (`title`)**: `16.0` SemiBold
- **Heading (`heading`)**: `16.0` SemiBold
- **Message body (`message`)**: `16.0` Regular (scaled by user `MessageTextSize` preference)
- **General UI body / menu / button (`body`, `menu`, `button`)**: `14.0`
- **Sender name (`sender_name`)**: `14.0` SemiBold
- **Reply preview (`reply`)**: `13.0`
- **Caption (`caption`)**: `14.0`
- **Message timestamp / metadata (`metadata`, `small`, `badge`)**: `12.0`
- **Monospace (`monospace`)**: `13.5`

### Logical Points & `ctx.zoom_factor()` Alignment
In `experimental/egui-chat`, `appearance::apply_theme` applies global scaling via:
```rust
ctx.set_zoom_factor(theme.scale_factor(theme.metrics.interface_scale));
// where scale_factor = style_scale * interface_scale / 150.0
```
Both `DEFAULT_THEME` (Classic v1) and `WEB_V2_*_THEME` (Visual v2) keep `style_scale = 0.74` and default `interface_scale = 150` (`zoom_factor = 0.74`). Because egui multiplies every widget size, font size, corner radius, and `Rect` by `ctx.zoom_factor()` at render time, `Theme.metrics`, `Theme.typography`, and `WebV2Metrics::from_theme` store **100% Web K CSS pixel values directly** (`1.0` logical unit before `zoom_factor` = `1.0` Web K CSS px). Never pre-multiply `WebV2Metrics` by `style_scale` when passing sizes to egui widgets, or they would be double-scaled by `0.74²`.
