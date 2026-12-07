//! Creating the peer-to-many chats from the drawer: basic groups
//! (`messages.createChat`) and channels (`channels.createChannel`). Member
//! management afterwards (invites, permissions, edits) is not here yet.

use grammers_client::tl;
use grammers_session::types::{PeerId, PeerInfo};
use grammers_session::Session;

use crate::chats::{dialog_id, resolve_peer};
use crate::error::UiError;
use crate::tg::Telegram;

/// The `chats` vector of an `Updates` response, for the chats Telegram
/// echoes back when something about them changed.
fn updates_chats(updates: &tl::enums::Updates) -> &[tl::enums::Chat] {
    const EMPTY: &[tl::enums::Chat] = &[];
    match updates {
        tl::enums::Updates::Updates(updates) => &updates.chats,
        tl::enums::Updates::Combined(updates) => &updates.chats,
        _ => EMPTY,
    }
}

/// Remembers every chat of an `Updates` response in the session, so the
/// created peer can be resolved (opened, renamed) right after creation.
async fn cache_updates_peers(
    tg_handles: &crate::tg::Handles,
    updates: &tl::enums::Updates,
) -> Result<(), UiError> {
    let peers = updates_chats(updates)
        .iter()
        .cloned()
        .map(PeerInfo::from)
        .collect::<Vec<_>>();
    tg_handles
        .session
        .cache_peers(peers)
        .await
        .map_err(UiError::internal)
}

/// The dialog ID of the basic group Telegram just created. `createChat`
/// answers with exactly one plain `Chat` in its updates.
fn created_group_id(updates: &tl::enums::Updates) -> Option<i64> {
    updates_chats(updates).iter().find_map(|chat| {
        let tl::enums::Chat::Chat(chat) = chat else {
            return None;
        };
        PeerId::chat(chat.id).map(dialog_id)
    })
}

/// The dialog ID of the channel Telegram just created, plain or supergroup.
fn created_channel_id(updates: &tl::enums::Updates) -> Option<i64> {
    updates_chats(updates).iter().find_map(|chat| {
        let tl::enums::Chat::Channel(channel) = chat else {
            return None;
        };
        PeerId::channel(channel.id).map(dialog_id)
    })
}

/// Creates a basic group named `title` with the given contacts (dialog IDs,
/// as the contacts list reports them) and returns the new chat's dialog ID.
pub async fn create_group(tg: &Telegram, title: &str, members: &[i64]) -> Result<i64, UiError> {
    let handles = tg.handles().await?;
    let mut users = Vec::with_capacity(members.len());
    for member in members {
        let peer = resolve_peer(&handles, *member).await?;
        users.push(tl::enums::InputUser::from(peer));
    }
    let request = tl::functions::messages::CreateChat {
        users,
        title: title.to_owned(),
        ttl_period: None,
    };
    let tl::enums::messages::InvitedUsers::Users(invited) =
        handles.client.invoke(&request).await?;
    cache_updates_peers(&handles, &invited.updates).await?;
    created_group_id(&invited.updates).ok_or_else(|| {
        UiError::new("INTERNAL", "the created chat was not in the response")
    })
}

/// Creates a channel (or public group when `megagroup`) named `title` with
/// `about` as its description. A public channel claims `username` right
/// after; without one the channel stays private. Returns the dialog ID.
pub async fn create_channel(
    tg: &Telegram,
    title: &str,
    about: &str,
    megagroup: bool,
    username: Option<&str>,
) -> Result<i64, UiError> {
    let handles = tg.handles().await?;
    let request = tl::functions::channels::CreateChannel {
        broadcast: !megagroup,
        megagroup,
        for_import: false,
        forum: false,
        title: title.to_owned(),
        about: about.to_owned(),
        geo_point: None,
        address: None,
        ttl_period: None,
    };
    let updates = handles.client.invoke(&request).await?;
    cache_updates_peers(&handles, &updates).await?;
    let peer = resolve_peer(
        &handles,
        created_channel_id(&updates)
            .ok_or_else(|| UiError::new("INTERNAL", "the created channel was not in the response"))?,
    )
    .await?;
    if let Some(username) = username {
        let request = tl::functions::channels::UpdateUsername {
            channel: tl::enums::InputChannel::from(peer),
            username: username.to_owned(),
        };
        handles.client.invoke(&request).await?;
    }
    Ok(peer.into())
}
