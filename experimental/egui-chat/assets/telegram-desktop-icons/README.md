# Telegram Desktop icons

These files are copied unchanged from the official
[Telegram Desktop repository](https://github.com/telegramdesktop/tdesktop),
`Telegram/Resources/icons/`, at revision
[`b6595496ca487b5ab480243de8b7589d26d3769e`](https://github.com/telegramdesktop/tdesktop/tree/b6595496ca487b5ab480243de8b7589d26d3769e/Telegram/Resources/icons).
They are rendered and tinted by `experimental/egui-chat/src/icons.rs` through
the existing `Icon` API. SVGs are rasterized at the glyph size; the `@3x` PNGs
are opaque white-on-black masks whose luminance is used as alpha, downscaled
and centered into the same square.

## Upstream SVG

Imported source files:

- `chat/large_user_tag.svg` (`Icon::Contact`)
- `chat/menu_sidebar1.svg` (`Icon::InfoSidebar`)
- `chat/mini_roll.svg` (`Icon::Dice`)
- `chat/refresh.svg` (`Icon::Refresh`)
- `dialogs/dialogs_chatlist_mention.svg` (`Icon::MentionAt`)
- `folders/svg/folders_all.svg` (`Icon::AllChats`)
- `folders/svg/folders_custom.svg` (`Icon::Folder`)
- `folders/svg/folders_private.svg` (`Icon::Lock`)
- `folders/svg/section_settings.svg` (`Icon::Settings`)
- `local_storage/documents.svg` (`Icon::File`)
- `local_storage/photos.svg` (`Icon::Photo`)
- `local_storage/stickers.svg` (`Icon::Sticker`)
- `local_storage/videos.svg` (`Icon::Video`)
- `menu/rich/audio.svg` (`Icon::Audio`)
- `menu/rich/cancel.svg` (`Icon::Close`)
- `menu/rich/emoji.svg` (`Icon::Emoji`)
- `menu/rich/link.svg` (`Icon::Link`)
- `menu/rich/location.svg` (`Icon::Location`)
- `menu/rich/media_add.svg` (`Icon::Attach`)
- `menu/rich/save.svg` (`Icon::SaveCheck`)
- `menu/rich/send.svg` (`Icon::Send`)
- `poll/general/outline_poll_add.svg` (`Icon::Poll`)
- `profile/edit_info.svg` (`Icon::Edit`)
- `profile/leave.svg` (`Icon::Leave`)
- `profile/mute.svg` and `profile/unmute.svg` (`Icon::Mute`, `Icon::Unmute`)
- `profile/report.svg` (`Icon::Report`)
- `wallet/menu_bars.svg` (`Icon::Menu`)

## Upstream `@3x` PNG (raster only upstream)

- `chat/input_schedule@3x.png` (`Icon::Schedule`)
- `dialogs/dialogs_bot@3x.png` (`Icon::Bot`)
- `dialogs/dialogs_channel@3x.png` (`Icon::Channel`)
- `folders/folders_group@3x.png` (`Icon::Group`)
- `folders/folders_type_archived@3x.png` (`Icon::Archive`)
- `folders/folders_type_contacts@3x.png` (`Icon::Contacts`)
- `history_down_arrow@3x.png` (`Icon::DownArrow`)
- `menu/bot_commands@3x.png` (`Icon::BotCommands`)
- `menu/clear@3x.png` (`Icon::Clear`)
- `menu/copy@3x.png` (`Icon::Copy`)
- `menu/delete@3x.png` (`Icon::Delete`)
- `menu/forward@3x.png` (`Icon::Forward`)
- `menu/gif@3x.png` (`Icon::Gif`)
- `menu/pin@3x.png` and `menu/unpin@3x.png` (`Icon::Pin`, `Icon::Unpin`)
- `menu/read_ticks@3x.png` and `menu/unread@3x.png` (`Icon::Read`, `Icon::Unread`)
- `menu/reply@3x.png` (`Icon::Reply`)
- `menu/save_image@3x.png` (`Icon::Save`)
- `menu/saved_messages@3x.png` (`Icon::Saved`)
- `menu/select@3x.png` (`Icon::Select`)
- `menu/unarchive@3x.png` (`Icon::Unarchive`)
- `profile/profile_more@3x.png` (`Icon::More`)
- `title_back@3x.png` (`Icon::Back`)
- `top_bar_search@3x.png` (`Icon::Search`)
- `voice_lock/input_mic_s@3x.png` (`Icon::Mic`, `Icon::Voice`)

## Hand-drawn (no upstream asset)

Kept as stroke drawings in `icons.rs`: `Icon::Animations`, `Icon::LogOut`,
`Icon::Wallpaper`. Upstream ships no icon file for these glyphs at this
revision.

The Telegram Desktop authors' copyright and licensing notice is preserved in
[`LEGAL`](LEGAL), and the upstream GPL license text and OpenSSL exception are
preserved in [`LICENSE`](LICENSE). The icons are covered by GNU GPL version 3
or, at your option, any later version.
