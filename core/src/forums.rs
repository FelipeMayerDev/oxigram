//! Forum (topics) support for megagroups with topics enabled.

use grammers_client::peer::Peer;
use grammers_client::tl;
use serde::Serialize;

use crate::chats::resolve_peer;
use crate::error::UiError;
use crate::tg::Telegram;

/// One forum topic, as shown in the topics list.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForumTopicRow {
    pub id: i32,
    pub title: String,
    pub icon_color: i32,
    pub icon_emoji_id: Option<i64>,
    pub pinned: bool,
    pub closed: bool,
    pub unread_count: i32,
    pub top_message: i32,
}

/// The topics of one forum peer: whether the peer is a forum at all, the
/// server-reported total and the first page of topics (pinned first).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForumTopicsPage {
    pub forum: bool,
    pub count: i32,
    pub topics: Vec<ForumTopicRow>,
}

pub async fn forum_topics(tg: &Telegram, peer_id: i64) -> Result<ForumTopicsPage, UiError> {
    let handles = tg.handles().await?;
    let peer_ref = resolve_peer(&handles, peer_id).await?;
    // The forum flag lives on the channel peer itself; `channelFull` has none.
    let peer = handles
        .client
        .resolve_peer(peer_ref.clone())
        .await
        .map_err(UiError::internal)?;
    let is_forum = match &peer {
        Peer::Group(group) => {
            matches!(&group.raw, tl::enums::Chat::Channel(channel) if channel.forum)
        }
        _ => false,
    };
    if !is_forum {
        return Ok(ForumTopicsPage {
            forum: false,
            count: 0,
            topics: Vec::new(),
        });
    }
    let request = tl::functions::messages::GetForumTopics {
        peer: peer_ref.into(),
        q: None,
        offset_date: 0,
        offset_id: 0,
        offset_topic: 0,
        limit: 100,
    };
    let found = handles.client.invoke(&request).await?;
    // `messages.ForumTopics` has a single constructor today; revisit when
    // Telegram ships a `NotModified`-style variant.
    let tl::enums::messages::ForumTopics::Topics(result) = found;
    let topics = result
        .topics
        .into_iter()
        .filter_map(|topic| match topic {
            tl::enums::ForumTopic::Topic(topic) => Some(ForumTopicRow {
                id: topic.id,
                title: topic.title,
                icon_color: topic.icon_color,
                icon_emoji_id: topic.icon_emoji_id,
                pinned: topic.pinned,
                closed: topic.closed,
                unread_count: topic.unread_count,
                top_message: topic.top_message,
            }),
            tl::enums::ForumTopic::Deleted(_) => None,
        })
        .collect();
    Ok(ForumTopicsPage {
        forum: true,
        count: result.count,
        topics,
    })
}
