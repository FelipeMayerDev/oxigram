# Telegram Desktop vector icons

These SVGs are copied unchanged from the official
[Telegram Desktop repository](https://github.com/telegramdesktop/tdesktop),
`Telegram/Resources/icons/`, at revision
[`b6595496ca487b5ab480243de8b7589d26d3769e`](https://github.com/telegramdesktop/tdesktop/tree/b6595496ca487b5ab480243de8b7589d26d3769e/Telegram/Resources/icons).
They are rendered and tinted by `experimental/egui-chat/src/icons.rs` through
the existing `Icon` API.

Imported source files:

- `chat/menu_sidebar1.svg` (`Icon::InfoSidebar`)
- `profile/edit_info.svg` (`Icon::Edit`)
- `menu/rich/link.svg` (`Icon::Link`)
- `menu/rich/emoji.svg` (`Icon::Emoji`)
- `menu/rich/media_add.svg` (`Icon::Attach`)
- `menu/rich/send.svg` (`Icon::Send`)
- `wallet/menu_bars.svg` (`Icon::Menu`)

The selected upstream revision has no matching SVGs for message reply, forward,
copy, delete, pin, or read/unread actions. Those icons keep their existing
drawings; no raster or third-party replacements are included.

The Telegram Desktop authors' copyright and licensing notice is preserved in
[`LEGAL`](LEGAL), and the upstream GPL license text and OpenSSL exception are
preserved in [`LICENSE`](LICENSE). The icons are covered by GNU GPL version 3
or, at your option, any later version.
