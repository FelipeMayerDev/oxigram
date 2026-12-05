use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2,
    vec2,
};
use oxigram_core::chats::Folder;
use oxigram_core::store::chats::{self, DialogRow, MessageRow};
use oxigram_core::{
    actions, chats as online,
    tg::{Telegram, UiState},
    updates::{EventSink, UiEvent},
};
use rusqlite::{Connection, OpenFlags};

use crate::appearance::{self, FolderAvatar, Icon, icon_button};
use crate::bubble::Bubble;
use crate::color_image;
use crate::composer_format::{Draft as ComposerDraft, Format as ComposerFormat};
use crate::photo_menu;

const PAGE_SIZE: usize = 80;
const THUMB_LIMIT: usize = 48;
const THUMB_IN_FLIGHT: usize = 12;
const TOAST_FOR: Duration = Duration::from_millis(2_500);
const REPLY_JUMP_HIGHLIGHT_FOR: Duration = Duration::from_millis(1_500);
const GLOBAL_SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const PINNED_LIMIT: usize = 50;
const APP_ID: &str = "app.oxigram.desktop";
const COMPOSER_EMOJIS: &[&str] = &[
    "😀", "😃", "😄", "😁", "😆", "😅", "😂", "🙂", "🙃", "😉", "😊", "😍", "🥰",
    "😘", "😎", "🤔", "😢", "😭", "😡", "👍", "👎", "👏", "🙌", "🙏", "❤️", "💔",
    "🔥", "🎉", "✅", "🌟", "👋", "🙈", "💯", "🤝", "😴", "🤗",
];
const ONLINE_GREEN: Color32 = Color32::from_rgb(0x46, 0xba, 0x43);
const DRAWER_WIDTH: f32 = 250.0;
const DRAWER_PANEL: Color32 = Color32::from_rgb(0x17, 0x21, 0x2B);
const DRAWER_SCRIM: Color32 = Color32::from_rgb(0x07, 0x0B, 0x11);
const DRAWER_HOVER: Color32 = Color32::from_rgb(0x26, 0x36, 0x45);
const DRAWER_MUTED: Color32 = Color32::from_rgb(0x9A, 0xA8, 0xB5);
const DRAWER_DANGER: Color32 = Color32::from_rgb(0xEF, 0x53, 0x5B);
type MediaKey = (i64, i32);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum GlobalSearchTab {
    #[default]
    Chats,
    Messages,
}

struct GlobalChatResult {
    id: i64,
    kind: String,
    title: String,
    photo_id: Option<String>,
    username: Option<String>,
    members: Option<i32>,
    preview: Option<String>,
}

struct GlobalMessageResult {
    message: MessageRow,
    chat_title: String,
    chat_kind: String,
    photo_id: Option<String>,
}

enum GlobalSearchResults {
    Chats(Vec<GlobalChatResult>),
    Messages(Vec<GlobalMessageResult>, usize),
}

fn global_chat_result(chat: actions::FoundChat) -> GlobalChatResult {
    GlobalChatResult {
        id: chat.id,
        kind: chat.kind,
        title: chat.title,
        photo_id: chat.photo_id,
        username: chat.username,
        members: chat.members,
        preview: None,
    }
}

fn global_search_fixture_data() -> (Vec<GlobalChatResult>, Vec<GlobalMessageResult>) {
    let chats = vec![
        GlobalChatResult {
            id: -8_101,
            kind: "group".into(),
            title: "Projeto Aurora".into(),
            photo_id: None,
            username: Some("projetoaurora".into()),
            members: Some(8),
            preview: Some("Reunião de produto · pauta e horários atualizados".into()),
        },
        GlobalChatResult {
            id: 8_102,
            kind: "user".into(),
            title: "Marina Costa".into(),
            photo_id: None,
            username: Some("marinacosta".into()),
            members: None,
            preview: Some("Reunião confirmada · documento de pesquisa".into()),
        },
        GlobalChatResult {
            id: -8_103,
            kind: "group".into(),
            title: "Design de Produto".into(),
            photo_id: None,
            username: Some("designproduto".into()),
            members: Some(12),
            preview: Some("Reunião de design · amanhã às 10h".into()),
        },
    ];
    let samples = [
        (
            -8_101,
            "Projeto Aurora",
            "Marina Alves",
            314,
            "A reunião de produto começa às 15h; deixei a pauta no canal.",
        ),
        (
            8_102,
            "Marina Costa",
            "Rafael Lima",
            220,
            "Confirmei a reunião e atualizei o documento de pesquisa.",
        ),
        (
            -8_103,
            "Design de Produto",
            "Joana Martins",
            122,
            "A reunião de design ficou para amanhã às 10h.",
        ),
    ];
    let messages = samples
        .into_iter()
        .map(|(peer, chat_title, sender, id, text)| {
            let mut message = fixture_message(peer, id, text, 1_765_000_000 - i64::from(id));
            message.sender_id = Some(i64::from(id) + 10_000);
            message.sender_name = sender.into();
            message.outgoing = false;
            GlobalMessageResult {
                message,
                chat_title: chat_title.into(),
                chat_kind: if peer < 0 { "group" } else { "user" }.into(),
                photo_id: None,
            }
        })
        .collect();
    (chats, messages)
}

fn channel_peer(peer: i64) -> bool {
    peer < -1_000_000_000_000
}

fn image_message(row: &MessageRow) -> bool {
    row.kind == "photo"
        || (row.kind == "document"
            && Path::new(&row.file_name)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "jpg" | "jpeg" | "png" | "webp"
                    )
                }))
}

fn viewable_media(row: &MessageRow) -> bool {
    image_message(row) || matches!(row.kind.as_str(), "gif" | "sticker")
}

fn album_end(rows: &[MessageRow], start: usize) -> usize {
    let Some(row) = rows.get(start) else {
        return start;
    };
    let is_media = |row: &MessageRow| matches!(row.kind.as_str(), "photo" | "video");
    let Some(grouped_id) = row
        .grouped_id
        .as_deref()
        .filter(|grouped_id| !grouped_id.is_empty())
        .filter(|_| is_media(row))
    else {
        return start + 1;
    };
    let same_group = |candidate: &MessageRow| {
        candidate.peer_id == row.peer_id
            && is_media(candidate)
            && candidate.grouped_id.as_deref() == Some(grouped_id)
    };
    if start > 0 && same_group(&rows[start - 1]) {
        return start + 1;
    }
    let mut end = start + 1;
    while end < rows.len() && same_group(&rows[end]) {
        end += 1;
    }
    if (2..=10).contains(&(end - start)) {
        end
    } else {
        start + 1
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ChatListFilter {
    #[default]
    All,
    People,
    Groups,
    Channels,
}

impl ChatListFilter {
    const OPTIONS: [Self; 4] = [Self::All, Self::People, Self::Groups, Self::Channels];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Todos",
            Self::People => "Pessoas",
            Self::Groups => "Grupos",
            Self::Channels => "Canais",
        }
    }

    fn includes(self, row: &DialogRow) -> bool {
        match self {
            Self::All => true,
            Self::People => row.kind == "user",
            Self::Groups => matches!(row.kind.as_str(), "group" | "supergroup"),
            Self::Channels => row.kind == "channel",
        }
    }
}

struct Profile {
    config: PathBuf,
    data: PathBuf,
    media: PathBuf,
}

impl Profile {
    fn locate() -> Result<Self, String> {
        let portable = std::env::var_os("OXIGRAM_HOME").map(PathBuf::from);
        let directory = |standard: fn() -> Option<PathBuf>| {
            portable
                .clone()
                .or_else(standard)
                .map(|dir| dir.join(APP_ID))
                .ok_or_else(|| "Pasta do perfil do Oxigram indisponível.".to_owned())
        };
        Ok(Self {
            config: directory(dirs::config_dir)?,
            data: directory(dirs::data_dir)?,
            media: directory(dirs::cache_dir)?.join("media"),
        })
    }

    fn protected(&self) -> bool {
        self.config.join(oxigram_core::vault::FILE_NAME).exists()
            || self.data.join("oxigram.db.enc").exists()
    }

    fn open(&self) -> Result<Connection, String> {
        if self.protected() {
            return Err("Este perfil está protegido. Abra-o no cliente Oxigram.".into());
        }
        let conn = Connection::open_with_flags(
            self.data.join("oxigram.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|_| "Não foi possível abrir o histórico local do Oxigram.".to_owned())?;
        oxigram_core::store::crypt::use_key(&conn, None).map_err(|err| err.to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(500))
            .map_err(|err| err.to_string())?;
        Ok(conn)
    }
}

enum Request {
    Dialogs,
    Avatar {
        peer: i64,
        photo: i64,
    },
    PickAttachment {
        peer: i64,
        media_only: bool,
    },
    Send {
        peer: i64,
        text: String,
        reply: Option<i32>,
    },
    Edit {
        peer: i64,
        id: i32,
        text: String,
    },
    Read(i64),
    Search {
        peer: i64,
        query: String,
        sequence: u64,
    },
    GlobalSearch {
        query: String,
        sequence: u64,
        tab: GlobalSearchTab,
    },
    Pinned(i64),
    Attach {
        peer: i64,
        path: PathBuf,
        caption: String,
        reply: Option<i32>,
    },
    Delete {
        peer: i64,
        ids: Vec<i32>,
    },
    Forward {
        source: i64,
        ids: Vec<i32>,
        target: i64,
        drop_author: bool,
    },
    React {
        peer: i64,
        id: i32,
        emoji: String,
    },
    PinMessage {
        peer: i64,
        id: i32,
        pinned: bool,
    },
    PressButton {
        peer: i64,
        id: i32,
        data: String,
    },
    PhotoReactions(i64),
    ExportPhoto(MediaKey, PhotoOutput),
    MessageLink(MediaKey),
    Report {
        key: MediaKey,
        flow: u64,
        option: Vec<u8>,
        comment: String,
    },
    #[cfg(target_os = "linux")]
    Clip(MediaKey),
    Archive {
        peer: i64,
        archived: bool,
    },
    PinDialog {
        peer: i64,
        pinned: bool,
    },
    Mute {
        peer: i64,
        muted: bool,
    },
    PeerInfo(i64),
    GroupMembers(i64),
    SignOut,
    Page {
        peer: i64,
        before: Option<i32>,
        revision: u64,
    },
    Image {
        key: MediaKey,
        original: bool,
    },
}

enum Update {
    Dialogs(Result<Vec<DialogRow>, String>),
    Folders(Result<Vec<Folder>, String>),
    PeerInfo(i64, Result<online::PeerInfo, String>),
    GroupMembers(i64, Result<Vec<online::GroupMember>, String>),
    Page {
        revision: u64,
        before: Option<i32>,
        rows: Result<Vec<MessageRow>, String>,
    },
    Image(MediaKey, Option<ColorImage>),
    Avatar((i64, i64), Option<ColorImage>),
    PickedAttachment {
        peer: i64,
        path: Option<PathBuf>,
    },
    Connected(Result<(), String>),
    Search {
        sequence: u64,
        rows: Result<Vec<MessageRow>, String>,
    },
    GlobalSearch {
        sequence: u64,
        results: Result<GlobalSearchResults, String>,
    },
    Pinned(i64, Result<Vec<MessageRow>, String>),
    PhotoReactions(i64, Result<Vec<String>, String>),
    PhotoExport(Result<PhotoExport, String>),
    MessageLink(Result<String, String>),
    ButtonAnswer(Result<actions::ButtonAnswer, String>),
    Report(u64, Result<actions::ReportStep, String>),
    #[cfg(target_os = "linux")]
    Clip(MediaKey, Result<crate::chat_playback::Clip, String>),
    Event(Vec<UiEvent>),
    Sent {
        peer: i64,
        result: Result<Option<MessageRow>, String>,
    },
    Action(Result<(), String>),
    SignedOut(Result<(), String>),
    Locked,
}

enum PhotoOutput {
    Clipboard,
    File(String),
}

enum PhotoExport {
    Copied(ColorImage),
    Saved,
    Cancelled,
}

struct Report {
    key: MediaKey,
    flow: u64,
    waiting: bool,
    step: Option<actions::ReportStep>,
    choice: Option<usize>,
    comment: String,
    error: Option<String>,
}

#[derive(Default)]
struct Pinned {
    /// Pinned rows in the shared-media API's newest-first order.
    rows: Vec<(i32, String)>,
    index: usize,
}

impl Pinned {
    fn from_rows(rows: Vec<MessageRow>) -> Self {
        Self {
            rows: rows
                .into_iter()
                .map(|row| (row.id, pinned_preview(&row)))
                .collect(),
            index: 0,
        }
    }
}

fn pinned_preview(row: &MessageRow) -> String {
    let preview = if row.text.trim().is_empty() {
        crate::bubble::attachment_label(row).unwrap_or_else(|| "Mensagem".to_owned())
    } else {
        chats::mask_spoilers(&row.text, &row.entities).into_owned()
    };
    preview.lines().next().unwrap_or_default().to_owned()
}

fn pinned_fixture_data() -> (DialogRow, Vec<MessageRow>, Pinned) {
    let peer = -71;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let messages = [
        (1, "Bom dia! Reuni as referências para a tela."),
        (2, "Vou revisar a navegação depois do almoço."),
        (3, "A janela ficou mais simples de usar."),
        (4, "Também atualizei os ícones do histórico."),
        (5, "Vamos manter a tela principal compacta."),
        (6, "Esse fluxo está bom no notebook."),
        (7, "Enviei as capturas para a equipe."),
        (8, "O alinhamento do cabeçalho já está certo."),
        (9, "Pode deixar as mensagens de exemplo."),
        (10, "Vou conferir o contraste do tema."),
        (11, "Incluí as referências da paleta noturna."),
        (12, "O histórico está mostrando as mensagens novas."),
        (13, "A barra de composição está pronta."),
        (14, "A resposta deve abrir a mensagem original."),
        (15, "A navegação pelo chat ficou natural."),
        (16, "Só falta conferir a barra de fixadas."),
        (17, "A equipe pode revisar esta versão."),
        (18, "A revisão final está pronta para vocês."),
    ]
    .into_iter()
    .map(|(id, text)| fixture_message(peer, id, text, now - i64::from(18 - id) * 300))
    .collect::<Vec<_>>();
    let pinned = Pinned {
        rows: vec![
            (18, "A revisão final está pronta para vocês.".into()),
            (11, "Incluí as referências da paleta noturna.".into()),
            (5, "Vamos manter a tela principal compacta.".into()),
        ],
        index: 0,
    };
    let dialog = DialogRow {
        id: peer,
        kind: "group".into(),
        title: "Projeto Aurora".into(),
        last_text: "A revisão final está pronta para vocês.".into(),
        last_date: now,
        last_outgoing: false,
        last_id: 18,
        unread: 0,
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 18,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, messages, pinned)
}

fn fixture_message(peer: i64, id: i32, text: &str, date: i64) -> MessageRow {
    let outgoing = id % 3 == 0;
    MessageRow {
        id,
        peer_id: peer,
        sender_id: Some(if outgoing { -71 } else { -72 }),
        sender_name: if outgoing { "Você" } else { "Marina" }.into(),
        sender_photo: None,
        unread_mention: false,
        sender_rank: String::new(),
        date,
        text: text.into(),
        kind: "text".into(),
        outgoing,
        edited: false,
        image_w: 0,
        image_h: 0,
        file_name: String::new(),
        file_size: 0,
        playable: false,
        duration: 0,
        waveform: Vec::new(),
        track: String::new(),
        grouped_id: None,
        reactions: Vec::new(),
        reply_to_id: (id == 14).then_some(11),
        comments: 0,
        entities: Vec::new(),
        web: None,
        buttons: Vec::new(),
    }
}

fn worker(ctx: egui::Context, live: bool) -> (mpsc::Sender<Request>, mpsc::Receiver<Update>) {
    let (requests, incoming) = mpsc::channel();
    let (outgoing, updates) = mpsc::channel();
    std::thread::spawn(move || {
        let profile = Profile::locate();
        if live {
            online_worker(profile, ctx, incoming, outgoing);
            return;
        }
        let mut connection = None;
        let publish = |update| {
            if outgoing.send(update).is_ok() {
                ctx.request_repaint();
                true
            } else {
                false
            }
        };
        loop {
            let request = incoming.recv_timeout(std::time::Duration::from_millis(500));
            if profile.as_ref().is_ok_and(Profile::protected) {
                publish(Update::Locked);
                return;
            }
            let request = match request {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let update = match request {
                #[cfg(target_os = "linux")]
                Request::Clip(key) => Update::Clip(
                    key,
                    profile
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(|profile| cached_clip(&profile.media, key)),
                ),
                Request::Avatar { peer, photo } => Update::Avatar(
                    (peer, photo),
                    profile
                        .as_ref()
                        .ok()
                        .and_then(|profile| avatar(&profile.media, peer, photo)),
                ),
                Request::PickAttachment { peer, media_only } => {
                    let title = if media_only {
                        "Selecionar foto ou vídeo"
                    } else {
                        "Selecionar arquivo"
                    };
                    let mut dialog = rfd::FileDialog::new().set_title(title);
                    if media_only {
                        dialog = dialog.add_filter(
                            "Fotos e vídeos",
                            &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                        );
                    }
                    Update::PickedAttachment {
                        peer,
                        path: dialog.pick_file(),
                    }
                }
                Request::Dialogs => Update::Dialogs(
                    database(&profile, &mut connection)
                        .and_then(|db| chats::load_dialogs(db).map_err(|err| err.to_string())),
                ),
                Request::Page {
                    peer,
                    before,
                    revision,
                } => Update::Page {
                    revision,
                    before,
                    rows: database(&profile, &mut connection).and_then(|db| {
                        chats::load_messages(db, peer, before, PAGE_SIZE)
                            .map_err(|err| err.to_string())
                    }),
                },
                Request::Send { .. }
                | Request::Edit { .. }
                | Request::Read(_)
                | Request::Search { .. }
                | Request::GlobalSearch { .. }
                | Request::Pinned(_)
                | Request::Attach { .. }
                | Request::Delete { .. }
                | Request::Forward { .. }
                | Request::React { .. }
                | Request::PinMessage { .. }
                | Request::PressButton { .. }
                | Request::PhotoReactions(_)
                | Request::ExportPhoto(..)
                | Request::MessageLink(_)
                | Request::Report { .. }
                | Request::Archive { .. }
                | Request::PinDialog { .. }
                | Request::Mute { .. }
                | Request::PeerInfo(_)
                | Request::GroupMembers(_)
                | Request::SignOut => continue,
                Request::Image { key, original } => Update::Image(
                    key,
                    profile
                        .as_ref()
                        .ok()
                        .and_then(|profile| thumbnail(&profile.media, key, original)),
                ),
            };
            if !publish(update) {
                break;
            }
        }
    });
    (requests, updates)
}

#[derive(Clone)]
struct LiveSink {
    ctx: egui::Context,
    updates: mpsc::Sender<Update>,
}

impl LiveSink {
    fn publish(&self, update: Update) {
        if self.updates.send(update).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

impl EventSink for LiveSink {
    fn send(&self, events: Vec<UiEvent>) -> bool {
        let sent = self.updates.send(Update::Event(events)).is_ok();
        if sent {
            self.ctx.request_repaint();
        }
        sent
    }
}

fn live_error(error: oxigram_core::error::UiError) -> String {
    match error.code.as_str() {
        "ALREADY_RUNNING" => {
            "O outro cliente está usando esta sessão. Feche-o e clique em Conectar.".into()
        }
        "LOCKED" => "Este perfil está protegido. Abra-o no cliente Oxigram.".into(),
        _ => error.message,
    }
}

fn online_worker(
    profile: Result<Profile, String>,
    ctx: egui::Context,
    requests: mpsc::Receiver<Request>,
    updates: mpsc::Sender<Update>,
) {
    let sink = LiveSink { ctx, updates };
    let profile = match profile {
        Ok(profile) => profile,
        Err(error) => {
            sink.publish(Update::Connected(Err(error)));
            return;
        }
    };
    if profile.protected() {
        sink.publish(Update::Locked);
        return;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            sink.publish(Update::Connected(Err(error.to_string())));
            return;
        }
    };
    let telegram = Arc::new(Telegram::new(
        profile.config.clone(),
        profile.data.clone(),
        profile.media.clone(),
    ));
    telegram.ui.attach(Box::new(sink.clone()));
    let mut connected = false;
    for request in requests {
        if !connected {
            if !matches!(request, Request::Dialogs) {
                continue;
            }
            let result = runtime.block_on(async {
                match tokio::time::timeout(std::time::Duration::from_secs(15), telegram.state())
                    .await
                {
                    Ok(Ok(UiState::Ready { me })) => Ok(me.id),
                    Ok(Ok(UiState::Locked)) => {
                        Err("Este perfil está protegido. Abra-o no cliente Oxigram.".into())
                    }
                    Ok(Ok(_)) => Err(
                        "Entre na conta pelo cliente Oxigram e feche-o antes de conectar aqui."
                            .into(),
                    ),
                    Ok(Err(error)) => Err(live_error(error)),
                    Err(_) => Err("Tempo de conexão esgotado. Tente novamente.".into()),
                }
            });
            connected = result.is_ok();
            match result {
                Ok(self_id) => {
                    sink.publish(Update::Connected(Ok(())));
                    let folders_telegram = Arc::clone(&telegram);
                    let folders_sink = sink.clone();
                    runtime.spawn(async move {
                        let folders = online::folders(&folders_telegram, self_id)
                            .await
                            .map_err(live_error);
                        folders_sink.publish(Update::Folders(folders));
                    });
                }
                Err(error) => sink.publish(Update::Connected(Err(error))),
            }
            if !connected {
                continue;
            }
        }
        match request {
            Request::Avatar { peer, photo } => {
                let root = profile.media.clone();
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let decode = |root: PathBuf| {
                        tokio::task::spawn_blocking(move || avatar(&root, peer, photo))
                    };
                    let mut image = decode(root.clone()).await.ok().flatten();
                    if image.is_none()
                        && online::avatar(&telegram, peer, &photo.to_string())
                            .await
                            .is_ok()
                    {
                        image = decode(root).await.ok().flatten();
                    }
                    sink.publish(Update::Avatar((peer, photo), image));
                });
            }
            Request::Dialogs => {
                let result = runtime.block_on(async {
                    let cached = online::cached_dialogs(&telegram).await.unwrap_or_default();
                    if !cached.is_empty() {
                        sink.publish(Update::Dialogs(Ok(cached.clone())));
                    }
                    let page = online::load_dialogs(&telegram, true).await?;
                    let mut rows = page.dialogs;
                    if !page.done {
                        let known: std::collections::HashSet<_> =
                            rows.iter().map(|row| row.id).collect();
                        rows.extend(cached.into_iter().filter(|row| !known.contains(&row.id)));
                    }
                    Ok::<_, oxigram_core::error::UiError>(rows)
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::PeerInfo(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let info = online::peer_info(&telegram, peer).await.map_err(live_error);
                    sink.publish(Update::PeerInfo(peer, info));
                });
            }
            Request::GroupMembers(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let members = online::group_members(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::GroupMembers(peer, members));
                });
            }
            Request::Page {
                peer,
                before,
                revision,
            } => sink.publish(Update::Page {
                revision,
                before,
                rows: runtime
                    .block_on(online::history(&telegram, peer, before, PAGE_SIZE))
                    .map_err(live_error),
            }),
            Request::Send { peer, text, reply } => sink.publish(Update::Sent {
                peer,
                result: runtime
                    .block_on(online::send_message(&telegram, peer, &text, reply))
                    .map(Some)
                    .map_err(live_error),
            }),
            Request::Edit { peer, id, text } => sink.publish(Update::Sent {
                peer,
                result: runtime
                    .block_on(actions::edit_message(&telegram, peer, id, &text))
                    .map(|_| None)
                    .map_err(live_error),
            }),
            Request::Attach {
                peer,
                path,
                caption,
                reply,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result =
                        match tokio::task::spawn_blocking(move || attachment_bytes(&path)).await {
                            Ok(Ok((name, bytes))) => {
                                let file = actions::OutgoingFile {
                                    peer_id: peer,
                                    name,
                                    caption,
                                    reply_to: reply,
                                    as_photo: false,
                                    token: String::new(),
                                    video: None,
                                };
                                actions::send_file(&telegram, file, bytes)
                                    .await
                                    .map(Some)
                                    .map_err(live_error)
                            }
                            Ok(Err(error)) => Err(error),
                            Err(error) => Err(error.to_string()),
                        };
                    sink.publish(Update::Sent { peer, result });
                });
            }
            Request::PickAttachment { peer, media_only } => {
                let title = if media_only {
                    "Selecionar foto ou vídeo"
                } else {
                    "Selecionar arquivo"
                };
                let mut dialog = rfd::AsyncFileDialog::new().set_title(title);
                if media_only {
                    dialog = dialog.add_filter(
                        "Fotos e vídeos",
                        &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                    );
                }
                let path = runtime.block_on(async {
                    dialog.pick_file().await.map(|file| file.path().to_owned())
                });
                sink.publish(Update::PickedAttachment { peer, path });
            }
            Request::Delete { peer, ids } => {
                let result =
                    runtime.block_on(actions::delete_messages(&telegram, peer, &ids, false));
                match result {
                    Ok(()) => sink.publish(Update::Event(vec![UiEvent::Deleted {
                        peer_id: Some(peer),
                        ids,
                    }])),
                    Err(error) => sink.publish(Update::Action(Err(live_error(error)))),
                }
            }
            Request::Forward {
                source,
                ids,
                target,
                drop_author,
            } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::forward_with_options(
                        &telegram,
                        source,
                        &ids,
                        target,
                        drop_author,
                    ))
                    .map(|_| ())
                    .map_err(live_error),
            )),
            Request::React { peer, id, emoji } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::react(&telegram, peer, id, &emoji))
                    .map_err(live_error),
            )),
            Request::PinMessage { peer, id, pinned } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::pin_message(&telegram, peer, id, pinned))
                    .map_err(live_error),
            )),
            Request::PressButton { peer, id, data } => sink.publish(Update::ButtonAnswer(
                runtime
                    .block_on(actions::press_button(&telegram, peer, id, &data))
                    .map_err(live_error),
            )),
            Request::PhotoReactions(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = async {
                        let mut allowed = match actions::allowed_reactions(&telegram, peer).await? {
                            Some(allowed) => allowed,
                            None => actions::standard_reactions(&telegram).await?,
                        };
                        let preferred = ["❤", "🔥", "🗿", "😎", "👻", "👍", "👎"];
                        allowed.sort_by_key(|emoji| {
                            preferred
                                .iter()
                                .position(|&item| item == emoji)
                                .unwrap_or(preferred.len())
                        });
                        Ok::<_, oxigram_core::error::UiError>(allowed)
                    }
                    .await;
                    sink.publish(Update::PhotoReactions(peer, result.map_err(live_error)));
                });
            }
            Request::ExportPhoto(key, output) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    sink.publish(Update::PhotoExport(
                        export_photo(&telegram, key, output).await,
                    ));
                });
            }
            Request::MessageLink((peer, id)) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    sink.publish(Update::MessageLink(
                        actions::message_link(&telegram, peer, id)
                            .await
                            .map_err(live_error),
                    ));
                });
            }
            Request::Report {
                key: (peer, id),
                flow,
                option,
                comment,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    sink.publish(Update::Report(
                        flow,
                        actions::report_message(&telegram, peer, id, option, comment)
                            .await
                            .map_err(live_error),
                    ));
                });
            }
            Request::Search {
                peer,
                query,
                sequence,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = actions::search_chat(&telegram, peer, &query, 50)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::Search { sequence, rows });
                });
            }
            Request::GlobalSearch {
                query,
                sequence,
                tab,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = async {
                        match tab {
                            GlobalSearchTab::Chats => {
                                let peer_query = query.trim().trim_start_matches('@');
                                let mut chats = Vec::new();
                                if query.trim().starts_with('@')
                                    && let Ok(chat) = actions::resolve_username(&telegram, peer_query).await
                                {
                                    chats.push(global_chat_result(chat));
                                }
                                for chat in actions::search_peers(&telegram, peer_query, 20).await? {
                                    if !chats.iter().any(|found: &GlobalChatResult| found.id == chat.id) {
                                        chats.push(global_chat_result(chat));
                                    }
                                }
                                Ok(GlobalSearchResults::Chats(chats))
                            }
                            GlobalSearchTab::Messages => {
                                let (messages, total) = actions::search_global(&telegram, &query, 30).await?;
                                let messages = messages
                                    .into_iter()
                                    .map(|found| GlobalMessageResult {
                                        message: found.message,
                                        chat_title: found.peer.title,
                                        chat_kind: found.peer.kind,
                                        photo_id: found.peer.photo_id,
                                    })
                                    .collect();
                                Ok(GlobalSearchResults::Messages(messages, total))
                            }
                        }
                    }
                    .await
                    .map_err(live_error);
                    sink.publish(Update::GlobalSearch { sequence, results: result });
                });
            }
            Request::Pinned(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = online::shared_media(
                        &telegram,
                        peer,
                        "pinned",
                        None,
                        PINNED_LIMIT,
                    )
                    .await
                    .map_err(live_error);
                    sink.publish(Update::Pinned(peer, rows));
                });
            }
            Request::Read(peer) => sink.publish(Update::Action(
                runtime
                    .block_on(online::mark_read(&telegram, peer))
                    .map_err(live_error),
            )),
            Request::Archive { peer, archived } => {
                let result = runtime.block_on(async {
                    actions::archive(&telegram, peer, archived).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::PinDialog { peer, pinned } => {
                let result = runtime.block_on(async {
                    actions::pin_dialog(&telegram, peer, pinned).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::Mute { peer, muted } => {
                let result = runtime.block_on(async {
                    online::set_muted(&telegram, peer, muted).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::SignOut => {
                let result = runtime
                    .block_on(telegram.sign_out())
                    .map(|_| ())
                    .map_err(live_error);
                sink.publish(Update::SignedOut(result));
                return;
            }
            Request::Image { key, original } => {
                let root = profile.media.clone();
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let decode = |root: PathBuf| {
                        tokio::task::spawn_blocking(move || thumbnail(&root, key, original))
                    };
                    let mut image = decode(root.clone()).await.ok().flatten();
                    if image.is_none()
                        && online::message_image(&telegram, key.0, key.1).await.is_ok()
                    {
                        image = decode(root).await.ok().flatten();
                    }
                    sink.publish(Update::Image(key, image));
                });
            }
            #[cfg(target_os = "linux")]
            Request::Clip(key) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = match online::message_file(&telegram, key.0, key.1, |_| {}).await {
                        Ok(path) => tokio::task::spawn_blocking(move || {
                            crate::chat_playback::prepare(path.into())
                        })
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result),
                        Err(error) => Err(live_error(error)),
                    };
                    sink.publish(Update::Clip(key, result));
                });
            }
        }
    }
}

async fn export_photo(
    tg: &Telegram,
    (peer, id): MediaKey,
    output: PhotoOutput,
) -> Result<PhotoExport, String> {
    let destination = match output {
        PhotoOutput::Clipboard => None,
        PhotoOutput::File(name) => {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Salvar imagem")
                .set_file_name(name)
                .save_file()
                .await;
            let Some(file) = file else {
                return Ok(PhotoExport::Cancelled);
            };
            Some(file.path().to_owned())
        }
    };
    let source = online::message_file(tg, peer, id, |_| {})
        .await
        .map_err(live_error)?;
    tokio::task::spawn_blocking(move || {
        let bytes =
            oxigram_core::vault::read_media(Path::new(&source)).map_err(|err| err.to_string())?;
        if let Some(path) = destination {
            std::fs::write(path, bytes).map_err(|err| err.to_string())?;
            return Ok(PhotoExport::Saved);
        }
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| err.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let picture = reader.decode().map_err(|err| err.to_string())?;
        Ok(PhotoExport::Copied(color_image(picture.into_rgba8())))
    })
    .await
    .map_err(|err| err.to_string())?
}

fn attachment_bytes(path: &Path) -> Result<(String, Vec<u8>), String> {
    use std::io::Read;
    const LIMIT: u64 = 64 * 1024 * 1024;
    let name = path
        .file_name()
        .ok_or("Nome de arquivo inválido")?
        .to_string_lossy()
        .into_owned();
    // Check before opening to avoid blocking on special files dropped onto the window.
    if !path
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= LIMIT)
    {
        return Err("Escolha um arquivo regular de até 64 MB neste cliente.".into());
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("O arquivo excede 64 MB.".into());
    }
    Ok((name, bytes))
}

fn database<'a>(
    profile: &Result<Profile, String>,
    connection: &'a mut Option<Connection>,
) -> Result<&'a Connection, String> {
    if connection.is_none() {
        *connection = Some(profile.as_ref().map_err(Clone::clone)?.open()?);
    }
    Ok(connection.as_ref().unwrap())
}

fn avatar(root: &Path, peer: i64, photo: i64) -> Option<ColorImage> {
    let path = root.join("avatars").join(format!("{peer}_{photo}.jpg"));
    if !path
        .metadata()
        .is_ok_and(|meta| meta.len() <= 4 * 1024 * 1024)
    {
        return None;
    }
    let bytes = oxigram_core::vault::read_media(&path).ok()?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    Some(color_image(
        image
            .resize_to_fill(96, 96, image::imageops::FilterType::Triangle)
            .into_rgba8(),
    ))
}

fn thumbnail(root: &Path, (peer, id): MediaKey, original: bool) -> Option<ColorImage> {
    for (folder, extensions) in [
        ("messages", &["jpg", "webp"][..]),
        (
            "files",
            if original {
                &["jpg", "png", "webp", "gif"][..]
            } else {
                &[][..]
            },
        ),
    ] {
        for extension in extensions {
            let path = root.join(folder).join(format!("{peer}_{id}.{extension}"));
            if !path
                .metadata()
                .is_ok_and(|meta| meta.len() <= 24 * 1024 * 1024)
            {
                continue;
            }
            let Ok(bytes) = oxigram_core::vault::read_media(&path) else {
                continue;
            };
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            if let Ok(image) = reader.decode() {
                return Some(color_image(image.thumbnail(640, 500).into_rgba8()));
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn cached_clip(root: &Path, (peer, id): MediaKey) -> Result<crate::chat_playback::Clip, String> {
    for extension in ["mp4", "webm", "mov", "mkv", "avi", "gif"] {
        let path = root
            .join("files")
            .join(format!("{peer}_{id}.{extension}"));
        if path
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 64 * 1024 * 1024)
        {
            return crate::chat_playback::prepare(path);
        }
    }
    Err("Este vídeo não está disponível no cache local.".into())
}

#[cfg(target_os = "linux")]
const VIDEO_SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

#[cfg(target_os = "linux")]
fn playback_time(seconds: f64) -> String {
    let seconds = seconds.max(0.0).floor() as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(target_os = "linux")]
fn video_controls_rect(media: Rect) -> Rect {
    Rect::from_min_max(
        pos2(media.left() + 5.0, media.bottom() - 40.0),
        pos2(media.right() - 5.0, media.bottom() - 5.0),
    )
}

#[cfg(target_os = "linux")]
fn draw_video_controls(
    ui: &mut Ui,
    media: Rect,
    key: MediaKey,
    fallback_duration: i32,
    mut playback: Option<&mut crate::chat_playback::Playback>,
    selected_speed: &mut f64,
) -> bool {
    let controls = video_controls_rect(media);
    ui.painter().rect_filled(
        controls,
        7,
        Color32::from_rgba_unmultiplied(0, 0, 0, 205),
    );

    let duration = playback
        .as_deref()
        .map(crate::chat_playback::Playback::duration)
        .filter(|duration| *duration > 0.0)
        .unwrap_or(fallback_duration.max(0) as f64);
    let mut position = playback
        .as_deref()
        .map(crate::chat_playback::Playback::position)
        .unwrap_or(0.0)
        .clamp(0.0, duration.max(0.0));
    let paused = playback
        .as_deref()
        .is_none_or(crate::chat_playback::Playback::is_paused);
    let mut start_playback = false;

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(controls.shrink2(vec2(5.0, 1.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.set_clip_rect(controls);
            ui.spacing_mut().item_spacing = vec2(3.0, 0.0);

            if ui
                .add_sized(
                    vec2(24.0, 24.0),
                    egui::Button::new(if paused { "▶" } else { "Ⅱ" }),
                )
                .on_hover_text(if paused { "Reproduzir" } else { "Pausar" })
                .clicked()
            {
                if let Some(player) = playback.as_deref_mut() {
                    player.toggle();
                } else {
                    start_playback = true;
                }
            }

            let fixed_width = 72.0 + 47.0 + 24.0 + 9.0;
            let slider_width = (ui.available_width() - fixed_width).max(12.0);
            let slider = ui.add_enabled_ui(playback.is_some() && duration > 0.0, |ui| {
                ui.add_sized(
                    vec2(slider_width, 18.0),
                    egui::Slider::new(&mut position, 0.0..=duration.max(0.1)).show_value(false),
                )
            });
            let slider = slider.inner;
            if slider.changed()
                && let Some(player) = playback.as_deref_mut()
            {
                player.seek(position);
            }

            ui.add_sized(
                vec2(72.0, 18.0),
                egui::Label::new(format!(
                    "{} / {}",
                    playback_time(position),
                    playback_time(duration)
                )),
            );

            egui::ComboBox::from_id_salt(("video-speed", key))
                .width(43.0)
                .selected_text(format!("{}×", *selected_speed))
                .show_ui(ui, |ui| {
                    for speed in VIDEO_SPEEDS {
                        if ui
                            .selectable_label(
                                (*selected_speed - speed).abs() < f64::EPSILON,
                                format!("{speed}×"),
                            )
                            .clicked()
                        {
                            *selected_speed = speed;
                            if let Some(player) = playback.as_deref_mut() {
                                player.set_rate(speed);
                            }
                        }
                    }
                });
        },
    );
    start_playback
}

struct Pictures {
    entries: HashMap<MediaKey, Option<TextureHandle>>,
    order: VecDeque<MediaKey>,
    pending: Vec<MediaKey>,
}

impl Pictures {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            pending: Vec::new(),
        }
    }

    fn get(&mut self, request: &mpsc::Sender<Request>, row: &MessageRow) -> Option<&TextureHandle> {
        let key = (row.peer_id, row.id);
        if self.entries.contains_key(&key) {
            self.order.retain(|old| *old != key);
            self.order.push_back(key);
        } else if self.pending.len() < THUMB_IN_FLIGHT
            && !self.pending.contains(&key)
            && request
                .send(Request::Image {
                    key,
                    original: matches!(row.kind.as_str(), "photo" | "gif" | "document" | "sticker"),
                })
                .is_ok()
        {
            self.pending.push(key);
        }
        self.entries.get(&key).and_then(Option::as_ref)
    }

    fn finish(&mut self, ctx: &egui::Context, key: MediaKey, image: Option<ColorImage>) {
        self.pending.retain(|pending| *pending != key);
        self.entries.insert(
            key,
            image.map(|image| {
                ctx.load_texture("miniatura do histórico", image, TextureOptions::LINEAR)
            }),
        );
        self.order.push_back(key);
        while self.order.len() > THUMB_LIMIT {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

fn list_line(ui: &Ui, start: Pos2, width: f32, value: &str, font: FontId, color: Color32) {
    if width <= 0.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::simple(value.to_owned(), font, color, width);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(start, galley, color);
}

fn drawer_row(
    ui: &mut Ui,
    id: &'static str,
    icon: Icon,
    label: &str,
    enabled: bool,
    trailing: Option<&str>,
    danger: bool,
    opacity: f32,
    disabled_hint: Option<&str>,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), egui::Sense::hover());
    let response = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled { egui::Sense::click() } else { egui::Sense::hover() },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, 7, DRAWER_HOVER.gamma_multiply(opacity));
    }
    let icon_color = if danger && enabled {
        DRAWER_DANGER.gamma_multiply(opacity)
    } else if enabled {
        Color32::from_rgb(0xD4, 0xDD, 0xE5).gamma_multiply(opacity)
    } else {
        DRAWER_MUTED.gamma_multiply(opacity * 0.58)
    };
    crate::icons::draw(
        ui.painter(),
        pos2(rect.left() + 25.0, rect.center().y),
        icon,
        18.0,
        icon_color,
    );
    ui.painter().text(
        pos2(rect.left() + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        appearance::themed_font(ui.ctx(), appearance::STYLE_MENU),
        if danger && enabled {
            DRAWER_DANGER.gamma_multiply(opacity)
        } else if enabled {
            Color32::from_rgb(0xE6, 0xEB, 0xF0).gamma_multiply(opacity)
        } else {
            DRAWER_MUTED.gamma_multiply(opacity * 0.66)
        },
    );
    if let Some(trailing) = trailing {
        ui.painter().text(
            pos2(rect.right() - 13.0, rect.center().y),
            Align2::RIGHT_CENTER,
            trailing,
            appearance::themed_font(ui.ctx(), appearance::STYLE_TINY),
            DRAWER_MUTED.gamma_multiply(opacity * if enabled { 0.9 } else { 0.66 }),
        );
    }
    if !enabled && let Some(hint) = disabled_hint {
        response.on_hover_text(hint)
    } else {
        response
    }
}

fn drawer_separator(ui: &mut Ui, opacity: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), egui::Sense::hover());
    ui.painter().hline(
        (rect.left() + 16.0)..=(rect.right() - 16.0),
        rect.center().y,
        egui::Stroke::new(1.0, Color32::from_rgb(0x34, 0x43, 0x50).gamma_multiply(opacity)),
    );
}


fn dialog_title(row: &DialogRow) -> &str {
    if row.kind == "saved" {
        "Mensagens salvas"
    } else {
        &row.title
    }
}

fn dialog_preview(row: &DialogRow) -> String {
    let is_group = matches!(row.kind.as_str(), "group" | "supergroup" | "channel");
    let line = row.last_text.lines().next().unwrap_or_default();
    let marker_kind = line
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .filter(|kind| {
            matches!(
                *kind,
                "photo"
                    | "sticker"
                    | "video"
                    | "gif"
                    | "round"
                    | "voice"
                    | "audio"
                    | "document"
                    | "poll"
                    | "contact"
                    | "location"
                    | "dice"
            )
        });
    let text = if marker_kind.is_some() { "" } else { line };
    let kind = if !row.details.last_kind.is_empty() {
        row.details.last_kind.as_str()
    } else if row.details.last_has_image {
        "photo"
    } else {
        marker_kind.unwrap_or_default()
    };
    let kind = if row.details.last_has_image && kind == "document" {
        "photo"
    } else {
        kind
    };
    let media = match kind {
        "text" | "service" | "" => None,
        "round" => Some("Vídeo curto"),
        "dice" => Some("Dado"),
        _ => Some(crate::rich_text::media_kind_label(kind).unwrap_or("Anexo")),
    };
    let preview = if !text.is_empty() {
        if is_group {
            match media {
                Some(label) => format!("{label} · {text}"),
                None => text.to_owned(),
            }
        } else {
            text.to_owned()
        }
    } else {
        media.unwrap_or_default().to_owned()
    };
    if is_group && !preview.is_empty() && kind != "service" {
        let sender = if row.last_outgoing {
            "Você"
        } else {
            row.details
                .last_sender
                .split_whitespace()
                .next()
                .unwrap_or_default()
        };
        if !sender.is_empty() {
            return format!("{sender}: {preview}");
        }
    }
    preview
}

fn dialog_date(unix: i64) -> String {
    let Some(date) = chrono::DateTime::from_timestamp(unix, 0) else {
        return String::new();
    };
    if unix <= 0 {
        return String::new();
    }
    let date = date.with_timezone(&chrono::Local);
    if date.date_naive() == chrono::Local::now().date_naive() {
        date.format("%H:%M").to_string()
    } else {
        date.format("%d/%m").to_string()
    }
}

fn local_time(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|date| {
            date.with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

#[derive(Default)]
struct MessageStash {
    draft: ComposerDraft,
    composing: Option<(i32, bool)>,
    attachment: Option<PathBuf>,
}

impl MessageStash {
    fn has_content(&self) -> bool {
        self.draft.has_content() || self.composing.is_some() || self.attachment.is_some()
    }
}

pub struct CacheChat {
    window_position_checked: bool,
    dev_style: Option<crate::dev_style::Watcher>,
    request: mpsc::Sender<Request>,
    updates: mpsc::Receiver<Update>,
    dialogs: Vec<DialogRow>,
    filtered: Vec<usize>,
    search: String,
    chat_filter: ChatListFilter,
    window_title: Option<String>,
    folders: Vec<Folder>,
    active_folder: Option<i32>,
    archived: bool,
    peer: Option<i64>,
    peer_info: HashMap<i64, online::PeerInfo>,
    peer_info_requested: HashSet<i64>,
    peer_info_errors: HashMap<i64, String>,
    group_members: HashMap<i64, Vec<online::GroupMember>>,
    group_members_requested: HashSet<i64>,
    group_members_errors: HashMap<i64, String>,
    member_search: String,
    revision: u64,
    history: Vec<MessageRow>,
    layout: Vec<Bubble>,
    offsets: Vec<f32>,
    layout_width: f32,
    layout_scale: f32,
    layout_theme: Option<crate::dev_style::Theme>,
    reply_highlight: Option<(MediaKey, Instant)>,
    pending_jump: Option<MediaKey>,
    scroll_to_message: Option<MediaKey>,
    pinned: Pinned,
    revealed_spoilers: HashSet<MediaKey>,
    at_bottom: bool,
    pending: bool,
    more: bool,
    prepend: usize,
    previous_top: f32,
    pictures: Pictures,
    avatars: HashMap<(i64, i64), Option<TextureHandle>>,
    avatar_order: VecDeque<(i64, i64)>,
    pending_avatars: std::collections::HashSet<(i64, i64)>,
    error: Option<String>,
    locked: bool,
    drawer_open: bool,
    confirm_logout: bool,
    signing_out: bool,
    wallpaper: TextureHandle,
    live: bool,
    info_open: bool,
    shortcuts_open: bool,
    chat_menu_open: bool,
    connected: bool,
    drafts: HashMap<i64, ComposerDraft>,
    draft_stashes: HashMap<i64, MessageStash>,
    composing: Option<(i32, bool)>,
    editing_draft: ComposerDraft,
    sending: Option<i64>,
    attachments: HashMap<i64, PathBuf>,
    media_viewer: Option<MediaKey>,
    profile_photo_viewer: Option<(String, TextureHandle)>,
    confirm_delete: Option<(i64, Vec<i32>)>,
    forward: Option<(i64, Vec<i32>)>,
    forward_query: String,
    forward_target: Option<i64>,
    forward_hide_sender: bool,
    selection: BTreeSet<i32>,
    photo_reactions: HashMap<i64, Vec<String>>,
    pending_photo_reactions: HashSet<i64>,
    exporting_photo: bool,
    notice: Option<(String, Instant)>,
    report: Option<Report>,
    report_flow: u64,
    search_open: bool,
    search_sequence: u64,
    search_pending: bool,
    message_query: String,
    search_results: Vec<MessageRow>,
    global_search_fixture: bool,
    global_search_open: bool,
    global_query: String,
    global_tab: GlobalSearchTab,
    global_sequence: u64,
    global_pending: bool,
    global_due: Option<Instant>,
    global_error: Option<String>,
    global_chats: Vec<GlobalChatResult>,
    global_messages: Vec<GlobalMessageResult>,
    global_total: usize,
    global_focus_requested: bool,
    #[cfg(target_os = "linux")]
    autoplay: bool,
    #[cfg(target_os = "linux")]
    video_speed: f64,
    #[cfg(target_os = "linux")]
    manual_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    wanted_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    pending_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    failed_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    playing: Option<(MediaKey, crate::chat_playback::Playback)>,
}

impl CacheChat {
    pub fn new(
        ctx: &egui::Context,
        live: bool,
        dev: bool,
        info_open: bool,
        pinned_fixture: bool,
        global_search_fixture: bool,
    ) -> Self {
        let synthetic_fixture = pinned_fixture || global_search_fixture;
        let (request, updates) = if synthetic_fixture {
            let (request, _incoming) = mpsc::channel();
            let (_outgoing, updates) = mpsc::channel();
            (request, updates)
        } else {
            worker(ctx.clone(), live)
        };
        if !synthetic_fixture {
            let _ = request.send(Request::Dialogs);
        }
        let mut app = Self {
            window_position_checked: false,
            dev_style: dev.then(crate::dev_style::Watcher::new),
            request,
            updates,
            dialogs: Vec::new(),
            filtered: Vec::new(),
            search: String::new(),
            chat_filter: ChatListFilter::All,
            window_title: None,
            folders: Vec::new(),
            active_folder: None,
            archived: false,
            peer: None,
            peer_info: HashMap::new(),
            peer_info_requested: HashSet::new(),
            peer_info_errors: HashMap::new(),
            group_members: HashMap::new(),
            group_members_requested: HashSet::new(),
            group_members_errors: HashMap::new(),
            member_search: String::new(),
            revision: 0,
            history: Vec::new(),
            layout: Vec::new(),
            offsets: vec![0.0],
            layout_width: 0.0,
            layout_scale: 0.0,
            layout_theme: None,
            reply_highlight: None,
            pending_jump: None,
            scroll_to_message: None,
            pinned: Pinned::default(),
            revealed_spoilers: HashSet::new(),
            at_bottom: true,
            pending: false,
            more: false,
            prepend: 0,
            previous_top: 0.0,
            pictures: Pictures::new(),
            avatars: HashMap::new(),
            avatar_order: VecDeque::new(),
            pending_avatars: Default::default(),
            error: None,
            locked: false,
            drawer_open: false,
            confirm_logout: false,
            signing_out: false,
            wallpaper: appearance::pattern(ctx),
            live,
            info_open,
            shortcuts_open: false,
            chat_menu_open: false,
            connected: false,
            drafts: HashMap::new(),
            draft_stashes: HashMap::new(),
            composing: None,
            editing_draft: ComposerDraft::default(),
            sending: None,
            attachments: HashMap::new(),
            media_viewer: None,
            profile_photo_viewer: None,
            confirm_delete: None,
            forward: None,
            forward_query: String::new(),
            forward_target: None,
            forward_hide_sender: false,
            selection: BTreeSet::new(),
            photo_reactions: HashMap::new(),
            pending_photo_reactions: HashSet::new(),
            exporting_photo: false,
            notice: None,
            report: None,
            report_flow: 0,
            search_open: false,
            search_sequence: 0,
            search_pending: false,
            message_query: String::new(),
            search_results: Vec::new(),
            global_search_fixture,
            global_search_open: global_search_fixture,
            global_query: if global_search_fixture {
                "reunião".into()
            } else {
                String::new()
            },
            global_tab: if global_search_fixture {
                GlobalSearchTab::Messages
            } else {
                GlobalSearchTab::Chats
            },
            global_sequence: 0,
            global_pending: false,
            global_due: None,
            global_error: None,
            global_chats: Vec::new(),
            global_messages: Vec::new(),
            global_total: 0,
            global_focus_requested: false,
            #[cfg(target_os = "linux")]
            autoplay: true,
            #[cfg(target_os = "linux")]
            video_speed: 1.0,
            #[cfg(target_os = "linux")]
            manual_clip: None,
            #[cfg(target_os = "linux")]
            wanted_clip: None,
            #[cfg(target_os = "linux")]
            pending_clip: None,
            #[cfg(target_os = "linux")]
            failed_clip: None,
            #[cfg(target_os = "linux")]
            playing: None,
        };
        if pinned_fixture {
            let (dialog, history, pinned) = pinned_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = pinned;
            app.filter();
            app.more = false;
        }
        if global_search_fixture {
            let (fixture_chats, fixture_messages) = global_search_fixture_data();
            if let (Some(chat), Some(message)) = (
                fixture_chats.first(),
                fixture_messages
                    .into_iter()
                    .find(|result| result.message.peer_id == -8_101),
            ) {
                app.ensure_search_dialog(
                    chat.id,
                    &chat.kind,
                    &chat.title,
                    chat.photo_id.clone(),
                    &message.message.text,
                    message.message.date,
                    message.message.id,
                );
                app.peer = Some(chat.id);
                app.history = vec![message.message];
                app.pending = false;
                app.more = false;
            }
            app.refresh_global_fixture();
        }
        app
    }

    fn refresh_global_fixture(&mut self) {
        let query = self.global_query.trim().to_lowercase();
        let (chats, messages) = global_search_fixture_data();
        self.global_chats = chats
            .into_iter()
            .filter(|chat| {
                query.is_empty()
                    || chat.title.to_lowercase().contains(&query)
                    || chat.username.as_deref().is_some_and(|name| name.to_lowercase().contains(&query))
                    || chat.preview.as_deref().is_some_and(|preview| preview.to_lowercase().contains(&query))
            })
            .collect();
        self.global_messages = messages
            .into_iter()
            .filter(|result| {
                query.is_empty()
                    || result.chat_title.to_lowercase().contains(&query)
                    || result.message.sender_name.to_lowercase().contains(&query)
                    || result.message.text.to_lowercase().contains(&query)
            })
            .collect();
        self.global_total = self.global_messages.len();
    }

    fn enter_global_search(&mut self) {
        self.global_search_open = true;
        self.search_open = false;
        self.global_focus_requested = true;
        self.global_error = None;
        self.global_pending = false;
        self.global_due = None;
        self.global_sequence = self.global_sequence.wrapping_add(1);
    }

    fn close_global_search(&mut self) {
        self.global_search_open = false;
        self.global_focus_requested = false;
        self.global_due = None;
        self.global_pending = false;
        self.global_sequence = self.global_sequence.wrapping_add(1);
    }

    fn schedule_global_search(&mut self, ctx: &egui::Context) {
        self.global_sequence = self.global_sequence.wrapping_add(1);
        self.global_pending = false;
        self.global_error = None;
        self.global_total = 0;
        self.global_chats.clear();
        self.global_messages.clear();
        if self.global_search_fixture {
            self.refresh_global_fixture();
            return;
        }
        let due = Instant::now() + GLOBAL_SEARCH_DEBOUNCE;
        self.global_due = Some(due);
        ctx.request_repaint_after(GLOBAL_SEARCH_DEBOUNCE);
    }

    fn run_global_search_if_due(&mut self, ctx: &egui::Context) {
        let Some(due) = self.global_due else {
            return;
        };
        let now = Instant::now();
        if now < due {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.global_due = None;
        let query = self.global_query.trim().to_owned();
        if query.chars().count() < 2 {
            return;
        }
        if !self.live {
            if self.global_tab == GlobalSearchTab::Chats {
                let query = query.to_lowercase();
                self.global_chats = self
                    .dialogs
                    .iter()
                    .filter(|row| {
                        dialog_title(row).to_lowercase().contains(&query)
                            || row.last_text.to_lowercase().contains(&query)
                    })
                    .map(|row| GlobalChatResult {
                        id: row.id,
                        kind: row.kind.clone(),
                        title: dialog_title(row).to_owned(),
                        photo_id: row.photo_id.clone(),
                        username: None,
                        members: None,
                        preview: Some(row.last_text.clone()),
                    })
                    .collect();
            } else {
                self.global_error = Some(
                    "Conecte-se para pesquisar mensagens em todas as conversas.".into(),
                );
            }
            return;
        }
        if !self.connected {
            self.global_error = Some("Conecte-se para pesquisar no Telegram.".into());
            return;
        }
        self.global_pending = true;
        let sequence = self.global_sequence;
        if self
            .request
            .send(Request::GlobalSearch {
                query,
                sequence,
                tab: self.global_tab,
            })
            .is_err()
        {
            self.global_pending = false;
            self.global_error = Some("Não foi possível iniciar a busca.".into());
        }
    }

    fn ensure_search_dialog(
        &mut self,
        id: i64,
        kind: &str,
        title: &str,
        photo_id: Option<String>,
        last_text: &str,
        last_date: i64,
        last_id: i32,
    ) {
        if self.dialogs.iter().any(|dialog| dialog.id == id) {
            return;
        }
        self.dialogs.push(DialogRow {
            id,
            kind: kind.to_owned(),
            title: title.to_owned(),
            last_text: last_text.to_owned(),
            last_date,
            last_outgoing: false,
            last_id,
            unread: 0,
            details: Default::default(),
            pinned: false,
            archived: false,
            photo_id,
            read_outbox: 0,
            unread_reactions: 0,
            muted: false,
            contact: false,
            bot: false,
            presence: None,
            can_post: false,
        });
        self.filter();
    }

    fn open_global_chat(&mut self, chat: &GlobalChatResult, ctx: &egui::Context) {
        self.ensure_search_dialog(
            chat.id,
            &chat.kind,
            &chat.title,
            chat.photo_id.clone(),
            "",
            0,
            0,
        );
        self.close_global_search();
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::All;
        self.search.clear();
        self.filter();
        self.open(chat.id);
        if self.global_search_fixture {
            self.history = global_search_fixture_data()
                .1
                .into_iter()
                .filter(|result| result.message.peer_id == chat.id)
                .map(|result| result.message)
                .collect();
            self.history.sort_by_key(|row| row.id);
            self.pending = false;
        }
        if let Some(row) = self.history.last() {
            self.navigate_to_message(chat.id, row.id, ctx);
        }
    }

    fn open_global_message(&mut self, result: &GlobalMessageResult, ctx: &egui::Context) {
        self.ensure_search_dialog(
            result.message.peer_id,
            &result.chat_kind,
            &result.chat_title,
            result.photo_id.clone(),
            &result.message.text,
            result.message.date,
            result.message.id,
        );
        self.close_global_search();
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::All;
        self.search.clear();
        self.filter();
        self.open(result.message.peer_id);
        if self.global_search_fixture {
            self.history = global_search_fixture_data()
                .1
                .into_iter()
                .filter(|item| item.message.peer_id == result.message.peer_id)
                .map(|item| item.message)
                .collect();
            self.history.sort_by_key(|row| row.id);
            self.pending = false;
        }
        self.navigate_to_message(result.message.peer_id, result.message.id, ctx);
    }

    fn filter(&mut self) {
        let query = self.search.trim().to_lowercase();
        let archived = self.archived;
        let chat_filter = self.chat_filter;
        let folder = self
            .active_folder
            .and_then(|id| self.folders.iter().find(|folder| folder.id == id));
        self.filtered = self
            .dialogs
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                archived == row.archived
                    && (archived
                        || folder.map_or_else(
                            || chat_filter.includes(row),
                            |folder| crate::rich_text::folder_matches(row, folder),
                        ))
                    && (query.is_empty() || dialog_title(row).to_lowercase().contains(&query))
            })
            .map(|(index, _)| index)
            .collect();
    }

    fn update_window_title(&mut self, ctx: &egui::Context) {
        let title = self
            .peer
            .and_then(|peer| self.dialogs.iter().find(|row| row.id == peer))
            .map(|dialog| {
                let unread = self
                    .dialogs
                    .iter()
                    .map(|row| row.unread.max(0) as u64)
                    .sum::<u64>();
                format!("{} – ({unread})", dialog_title(dialog))
            })
            .unwrap_or_else(|| "Oxigram".to_owned());
        if self.window_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = Some(title);
        }
    }

    fn navigate_folder(&mut self, direction: isize) {
        if self.folders.is_empty() {
            return;
        }
        let current = self
            .active_folder
            .and_then(|id| self.folders.iter().position(|folder| folder.id == id))
            .map_or(0, |index| index + 1);
        let count = self.folders.len() + 1;
        let next = (current as isize + direction).rem_euclid(count as isize) as usize;
        self.active_folder = (next > 0).then(|| self.folders[next - 1].id);
        self.chat_filter = ChatListFilter::All;
        self.archived = false;
        self.search.clear();
        self.filter();
    }

    fn open(&mut self, peer: i64) {
        self.peer = Some(peer);
        self.reply_highlight = None;
        self.pending_jump = None;
        self.scroll_to_message = None;
        self.pinned = Pinned::default();
        self.media_viewer = None;
        self.composing = None;
        self.member_search.clear();
        self.selection.clear();
        self.search_open = false;
        self.search_sequence += 1;
        self.search_pending = false;
        self.search_results.clear();
        self.message_query.clear();
        self.revision += 1;
        self.history.clear();
        self.layout.clear();
        self.offsets.truncate(1);
        self.previous_top = 0.0;
        self.prepend = 0;
        self.at_bottom = true;
        self.error = None;
        self.page(None);
        self.load_pinned(peer);
        if self.connected {
            self.mark_read(peer);
        }
    }

    fn load_pinned(&mut self, peer: i64) {
        if self.connected {
            let _ = self.request.send(Request::Pinned(peer));
        }
    }

    fn navigate_to_message(&mut self, peer: i64, id: i32, ctx: &egui::Context) {
        if self.peer != Some(peer) {
            return;
        }
        let key = (peer, id);
        if self.history.binary_search_by_key(&id, |row| row.id).is_ok() {
            self.at_bottom = false;
            self.scroll_to_message = Some(key);
            self.highlight_message(key, ctx);
            return;
        }
        self.revision += 1;
        self.history.clear();
        self.layout.clear();
        self.offsets.truncate(1);
        self.previous_top = 0.0;
        self.at_bottom = false;
        self.prepend = 0;
        self.pending_jump = Some(key);
        self.scroll_to_message = None;
        self.page(Some(id.saturating_add(1)));
    }

    fn highlight_message(&mut self, key: MediaKey, ctx: &egui::Context) {
        self.reply_highlight = Some((key, Instant::now() + REPLY_JUMP_HIGHLIGHT_FOR));
        ctx.request_repaint();
        ctx.request_repaint_after(REPLY_JUMP_HIGHLIGHT_FOR);
    }

    fn finish_pending_jump(&mut self, ctx: &egui::Context) {
        let Some(key @ (peer, id)) = self.pending_jump else {
            return;
        };
        if self.peer != Some(peer) {
            self.pending_jump = None;
            return;
        }
        if self.history.binary_search_by_key(&id, |row| row.id).is_ok() {
            self.pending_jump = None;
            self.scroll_to_message = Some(key);
            self.highlight_message(key, ctx);
        } else {
            self.pending_jump = None;
            self.error = Some("A mensagem não está disponível no histórico.".into());
        }
    }

    fn mark_read(&mut self, peer: i64) {
        if self.connected {
            let _ = self.request.send(Request::Read(peer));
        }
        if let Some(row) = self.dialogs.iter_mut().find(|row| row.id == peer) {
            row.unread = 0;
        }
    }

    fn navigate_chat(&mut self, direction: isize) {
        let count = self.filtered.len();
        if count == 0 {
            return;
        }
        let current = self.peer.and_then(|peer| {
            self.filtered
                .iter()
                .position(|index| self.dialogs[*index].id == peer)
        });
        let origin = current.unwrap_or(if direction > 0 { count - 1 } else { 0 });
        let target = (origin as isize + direction).rem_euclid(count as isize) as usize;
        let peer = self.dialogs[self.filtered[target]].id;
        if self.peer != Some(peer) {
            self.open(peer);
        }
    }

    fn navigate_chat_to_edge(&mut self, last: bool) {
        let index = if last {
            self.filtered.last()
        } else {
            self.filtered.first()
        };
        if let Some(peer) = index.map(|index| self.dialogs[*index].id)
            && self.peer != Some(peer)
        {
            self.open(peer);
        }
    }

    fn open_shortcut_chat(&mut self, number: u8) {
        let peer = if number == 0 {
            self.dialogs
                .iter()
                .find(|row| row.kind == "saved")
                .map(|row| row.id)
        } else {
            self.dialogs
                .iter()
                .filter(|row| row.pinned && !row.archived)
                .nth(number.saturating_sub(1) as usize)
                .map(|row| row.id)
        };
        if let Some(peer) = peer {
            self.archived = false;
            self.chat_filter = ChatListFilter::All;
            self.search.clear();
            self.filter();
            self.open(peer);
        } else if number == 0 {
            self.notify("Mensagens salvas não estão disponíveis neste perfil.");
        } else {
            self.notify(format!("Não há conversa fixada para Ctrl+{number}."));
        }
    }

    fn open_archived_chats(&mut self) {
        self.archived = true;
        self.filter();
    }

    fn open_contacts(&mut self) {
        self.drawer_open = false;
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::People;
        self.search.clear();
        self.filter();
    }

    fn page(&mut self, before: Option<i32>) {
        if let Some(peer) = self.peer {
            self.pending = self
                .request
                .send(Request::Page {
                    peer,
                    before,
                    revision: self.revision,
                })
                .is_ok();
        }
    }

    fn refresh(&mut self) {
        if self.request.send(Request::Dialogs).is_ok()
            && let Some(peer) = self.peer
        {
            self.open(peer);
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Dialogs(Ok(dialogs)) => {
                    self.dialogs = dialogs;
                    self.filter();
                }
                Update::Dialogs(Err(err)) => self.error = Some(err),
                Update::Folders(Ok(folders)) => {
                    self.folders = folders;
                    if self
                        .active_folder
                        .is_some_and(|id| !self.folders.iter().any(|folder| folder.id == id))
                    {
                        self.active_folder = None;
                    }
                    self.chat_filter = ChatListFilter::All;
                    self.archived = false;
                    self.filter();
                }
                Update::Folders(Err(err)) => self.error = Some(err),
                Update::PeerInfo(peer, result) => match result {
                    Ok(info) => {
                        self.peer_info.insert(peer, info);
                        self.peer_info_errors.remove(&peer);
                    }
                    Err(error) => {
                        self.peer_info_errors.insert(peer, error);
                    }
                },
                Update::GroupMembers(peer, result) => match result {
                    Ok(members) => {
                        self.group_members.insert(peer, members);
                        self.group_members_errors.remove(&peer);
                    }
                    Err(error) => {
                        self.group_members_errors.insert(peer, error);
                    }
                },
                Update::Page {
                    revision,
                    before,
                    rows,
                } if revision == self.revision => {
                    self.pending = false;
                    match rows {
                        Ok(mut rows) => {
                            if let Some(peer) = self.peer.filter(|_| rows.iter().any(image_message))
                            {
                                self.load_photo_reactions(peer);
                            }
                            self.more = rows.len() == PAGE_SIZE;
                            if before.is_some() {
                                rows.retain(|row| {
                                    self.history
                                        .binary_search_by_key(&row.id, |r| r.id)
                                        .is_err()
                                });
                                self.prepend = rows.len();
                                rows.reverse();
                                self.history.splice(0..0, rows);
                            } else {
                                for row in rows {
                                    self.upsert(row);
                                }
                            }
                            self.finish_pending_jump(ctx);
                        }
                        Err(err) => {
                            self.pending_jump = None;
                            self.error = Some(err);
                        }
                    }
                }
                Update::Avatar(key, image) => {
                    self.pending_avatars.remove(&key);
                    self.avatars.insert(
                        key,
                        image.map(|image| {
                            ctx.load_texture("foto do chat", image, TextureOptions::LINEAR)
                        }),
                    );
                    self.avatar_order.push_back(key);
                    if self.avatar_order.len() > 160
                        && let Some(old) = self.avatar_order.pop_front()
                    {
                        self.avatars.remove(&old);
                    }
                }
                Update::PickedAttachment { peer, path } => {
                    if let Some(path) = path {
                        self.attachments.insert(peer, path);
                    }
                }
                Update::Image(key, image) => self.pictures.finish(ctx, key, image),
                #[cfg(target_os = "linux")]
                Update::Clip(key, result) => {
                    self.pending_clip = None;
                    if self.wanted_clip == Some(key) {
                        match result.and_then(crate::chat_playback::Playback::open) {
                            Ok(mut player) => {
                                player.set_rate(self.video_speed);
                                self.playing = Some((key, player));
                            }
                            Err(_) => self.failed_clip = Some(key),
                        }
                    }
                }
                Update::Connected(result) => {
                    self.connected = result.is_ok();
                    self.error = result.err();
                    if self.connected
                        && self.global_search_open
                        && self.global_query.trim().chars().count() >= 2
                    {
                        self.global_error = None;
                        self.global_due = Some(Instant::now());
                    }
                    if self.connected && let Some(peer) = self.peer {
                        self.load_pinned(peer);
                    }
                }
                Update::SignedOut(result) => match result {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(error) => {
                        self.signing_out = false;
                        self.confirm_logout = false;
                        self.error = Some(format!("Não foi possível sair da conta. {error}"));
                    }
                },
                Update::Search { sequence, rows } if self.search_sequence == sequence => {
                    self.search_pending = false;
                    match rows {
                        Ok(rows) => self.search_results = rows,
                        Err(error) => self.error = Some(error),
                    }
                }
                Update::GlobalSearch { sequence, results } if sequence == self.global_sequence => {
                    self.global_pending = false;
                    self.global_error = None;
                    match results {
                        Ok(GlobalSearchResults::Chats(chats)) => self.global_chats = chats,
                        Ok(GlobalSearchResults::Messages(messages, total)) => {
                            self.global_messages = messages;
                            self.global_total = total;
                        }
                        Err(error) => self.global_error = Some(error),
                    }
                }
                Update::Pinned(peer, result) if self.peer == Some(peer) => match result {
                    Ok(rows) => self.pinned = Pinned::from_rows(rows),
                    Err(error) => self.error = Some(error),
                },
                Update::Event(events) => {
                    for event in events {
                        self.event(event);
                    }
                }
                Update::Sent { peer, result } => {
                    self.sending = None;
                    match result {
                        Ok(row) => {
                            if row.is_some() {
                                self.drafts.remove(&peer);
                                self.attachments.remove(&peer);
                            }
                            if self.peer == Some(peer) {
                                self.composing = None;
                                if let Some(row) = row {
                                    self.upsert(row);
                                }
                                self.at_bottom = true;
                            }
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                Update::Action(result) => {
                    if let Err(error) = result {
                        self.error = Some(error);
                    }
                }
                Update::PhotoReactions(peer, result) => {
                    self.pending_photo_reactions.remove(&peer);
                    if let Ok(reactions) = result {
                        self.photo_reactions.insert(peer, reactions);
                    }
                }
                Update::PhotoExport(result) => {
                    self.exporting_photo = false;
                    match result {
                        Ok(PhotoExport::Copied(image)) => {
                            ctx.copy_image(image);
                            self.notify("Imagem copiada");
                        }
                        Ok(PhotoExport::Saved) => self.notify("Imagem salva"),
                        Ok(PhotoExport::Cancelled) => {}
                        Err(error) => {
                            self.error =
                                Some(format!("Não foi possível exportar a imagem. {error}"))
                        }
                    }
                }
                Update::MessageLink(result) => match result {
                    Ok(link) => {
                        ctx.copy_text(link);
                        self.notify("Link da mensagem copiado");
                    }
                    Err(error) => {
                        self.error = Some(format!("Não foi possível copiar o link. {error}"))
                    }
                },
                Update::ButtonAnswer(result) => {
                    match result {
                    Ok(answer) => {
                        if let Some(url) = answer.url.as_deref().filter(|url| {
                            url.starts_with("https://") || url.starts_with("http://")
                        }) {
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                        if let Some(message) = answer.message {
                            self.notify(message);
                        }
                    }
                    Err(error) => self.error = Some(error),
                    }
                }
                Update::Report(flow, result) => {
                    if let Some(report) = self.report.as_mut().filter(|report| report.flow == flow)
                    {
                        report.waiting = false;
                        match result {
                            Ok(actions::ReportStep::Reported) => {
                                self.report = None;
                                self.notify("Denúncia enviada");
                            }
                            Ok(step) => {
                                report.step = Some(step);
                                report.choice = None;
                                report.comment.clear();
                            }
                            Err(error) => report.error = Some(error),
                        }
                    }
                }
                Update::Locked => {
                    self.locked = true;
                    self.dialogs.clear();
                    self.filtered.clear();
                    self.history.clear();
                    self.layout.clear();
                    self.pictures = Pictures::new();
                    self.avatars.clear();
                    self.avatar_order.clear();
                    self.pending_avatars.clear();
                }
                _ => {}
            }
        }
    }

    fn upsert(&mut self, row: MessageRow) {
        if self.peer != Some(row.peer_id) {
            return;
        }
        match self.history.binary_search_by_key(&row.id, |row| row.id) {
            Ok(index) => self.history[index] = row,
            Err(index) => self.history.insert(index, row),
        }
        self.layout.clear();
    }

    fn event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Message { message, .. } => {
                if let Some(dialog) = self
                    .dialogs
                    .iter_mut()
                    .find(|row| row.id == message.peer_id)
                {
                    dialog.last_text =
                        chats::mask_spoilers(&message.text, &message.entities).into_owned();
                    dialog.last_date = message.date;
                    dialog.last_id = message.id;
                    if self.peer != Some(message.peer_id) && !message.outgoing {
                        dialog.unread = dialog.unread.saturating_add(1);
                    }
                }
                self.upsert(message);
            }
            UiEvent::Edited { message } => self.upsert(message),
            UiEvent::Pinned { peer_id } if self.peer == Some(peer_id) => {
                self.pinned = Pinned::default();
                self.load_pinned(peer_id);
            }
            UiEvent::Deleted { peer_id, ids } if peer_id.is_none() || peer_id == self.peer => {
                if peer_id.is_some() || self.peer.is_some_and(|peer| !channel_peer(peer)) {
                    self.selection.retain(|id| !ids.contains(id));
                }
                self.history.retain(|row| {
                    !ids.contains(&row.id)
                        || (peer_id.is_none() && row.peer_id <= -1_000_000_000_000)
                });
                self.layout.clear();
            }
            UiEvent::ReadOutbox { peer_id, max_id } => {
                if let Some(dialog) = self.dialogs.iter_mut().find(|row| row.id == peer_id) {
                    dialog.read_outbox = dialog.read_outbox.max(max_id);
                }
            }
            UiEvent::ReadInbox { peer_id, unread } => {
                if let Some(dialog) = self.dialogs.iter_mut().find(|row| row.id == peer_id) {
                    dialog.unread = unread;
                }
            }
            UiEvent::Reactions {
                peer_id,
                id,
                reactions,
            } if self.peer == Some(peer_id) => {
                if let Ok(index) = self.history.binary_search_by_key(&id, |row| row.id) {
                    self.history[index].reactions = reactions;
                    self.layout.clear();
                }
            }
            _ => {}
        }
    }

    fn notify(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now() + TOAST_FOR));
    }

    fn can_stash_message(&self) -> bool {
        let Some(peer) = self.peer else {
            return false;
        };
        if self.composing.is_some_and(|(_, editing)| editing) {
            return false;
        }
        self.draft_stashes.contains_key(&peer)
            || self
                .drafts
                .get(&peer)
                .is_some_and(ComposerDraft::has_content)
            || self.composing.is_some()
            || self.attachments.contains_key(&peer)
    }

    fn stash_message(&mut self) {
        let Some(peer) = self.peer else {
            return;
        };
        let current = MessageStash {
            draft: self.drafts.get(&peer).cloned().unwrap_or_default(),
            composing: self.composing,
            attachment: self.attachments.get(&peer).cloned(),
        };
        let stashed = self.draft_stashes.remove(&peer);
        if current.has_content() {
            self.draft_stashes.insert(peer, current);
        }

        self.drafts.remove(&peer);
        self.composing = None;
        self.attachments.remove(&peer);

        if let Some(stashed) = stashed {
            if stashed.draft.has_content() {
                self.drafts.insert(peer, stashed.draft);
            }
            self.composing = stashed.composing;
            if let Some(attachment) = stashed.attachment {
                self.attachments.insert(peer, attachment);
            }
            self.notify("Rascunho anterior restaurado");
        } else {
            self.notify("Rascunho guardado");
        }
    }

    fn request_avatar(&mut self, dialog: &DialogRow) -> Option<TextureHandle> {
        let photo = dialog
            .photo_id
            .as_deref()
            .filter(|_| dialog.kind != "saved")
            .and_then(|id| id.parse::<i64>().ok())?;
        let key = (dialog.id, photo);
        if let Some(cached) = self.avatars.get(&key) {
            return cached.clone();
        }
        if self.pending_avatars.len() < 8
            && !self.pending_avatars.contains(&key)
            && self
                .request
                .send(Request::Avatar {
                    peer: dialog.id,
                    photo,
                })
                .is_ok()
        {
            self.pending_avatars.insert(key);
        }
        None
    }

    fn start_forward(&mut self, peer: i64, ids: Vec<i32>) {
        self.forward = Some((peer, ids));
        self.forward_target = None;
        self.forward_hide_sender = false;
        self.forward_query.clear();
    }

    fn load_photo_reactions(&mut self, peer: i64) {
        if self.connected
            && !self.photo_reactions.contains_key(&peer)
            && !self.pending_photo_reactions.contains(&peer)
            && self.request.send(Request::PhotoReactions(peer)).is_ok()
        {
            self.pending_photo_reactions.insert(peer);
        }
    }

    fn report_step(&mut self, option: Vec<u8>, comment: String) {
        let Some(report) = &mut self.report else {
            return;
        };
        report.error = None;
        report.waiting = self
            .request
            .send(Request::Report {
                key: report.key,
                flow: report.flow,
                option,
                comment,
            })
            .is_ok();
        if !report.waiting {
            report.error = Some("Não foi possível iniciar a denúncia.".into());
        }
    }

    fn photo_action(&mut self, index: usize, action: photo_menu::Action, ctx: &egui::Context) {
        use photo_menu::Action;
        let row = &self.history[index];
        let key = (row.peer_id, row.id);
        match action {
            Action::Reply => self.composing = Some((row.id, false)),
            Action::Edit => {
                self.composing = Some((row.id, true));
                self.editing_draft = ComposerDraft {
                    text: row.text.clone(),
                    entities: row.entities.clone(),
                    ..Default::default()
                };
            }
            Action::Pin => {
                let _ = self.request.send(Request::PinMessage {
                    peer: key.0,
                    id: key.1,
                    pinned: true,
                });
            }
            Action::OpenUrl => {
                if let Some(url) = row
                    .web
                    .as_ref()
                    .map(|web| web.url.as_str())
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            Action::Save | Action::CopyImage => {
                let output = if matches!(action, Action::Save) {
                    let name = Path::new(&row.file_name)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("foto-{}.jpg", row.id));
                    PhotoOutput::File(name)
                } else {
                    PhotoOutput::Clipboard
                };
                self.exporting_photo = self.request.send(Request::ExportPhoto(key, output)).is_ok();
            }
            Action::CopyLink => {
                let _ = self.request.send(Request::MessageLink(key));
            }
            Action::Forward => self.start_forward(key.0, vec![key.1]),
            Action::Report => {
                self.report_flow += 1;
                self.report = Some(Report {
                    key,
                    flow: self.report_flow,
                    waiting: false,
                    step: None,
                    choice: None,
                    comment: String::new(),
                    error: None,
                });
                self.report_step(Vec::new(), String::new());
            }
            Action::Select => {
                self.selection.insert(row.id);
            }
            Action::CopyText => {
                ctx.copy_text(chats::mask_spoilers(&row.text, &row.entities).into_owned())
            }
            Action::Delete => self.confirm_delete = Some((key.0, vec![key.1])),
            Action::React(emoji) => {
                let _ = self.request.send(Request::React {
                    peer: key.0,
                    id: key.1,
                    emoji,
                });
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn animate(&mut self, ctx: &egui::Context, visible: std::ops::Range<usize>) {
        let visible_rows = || visible.clone().filter_map(|index| self.history.get(index));
        let requested = self.manual_clip.filter(|key| {
            visible_rows().any(|row| (row.peer_id, row.id) == *key)
        });
        let automatic = (self.connected && self.autoplay).then(|| {
            let playable = |row: &&MessageRow| {
                row.playable
                    && row.file_size <= 20 * 1024 * 1024
                    && matches!(row.kind.as_str(), "video" | "gif")
            };
            visible_rows()
                .filter(playable)
                .find(|row| row.kind == "video")
                .or_else(|| visible_rows().filter(playable).find(|row| row.kind == "gif"))
                .map(|row| (row.peer_id, row.id))
        })
        .flatten();
        let wanted = requested.or(automatic);
        if wanted != self.wanted_clip {
            self.wanted_clip = wanted;
            self.failed_clip = None;
            self.playing = None;
        }
        if let Some((key, player)) = &mut self.playing {
            if player.tick(ctx).is_err() {
                self.failed_clip = Some(*key);
                self.playing = None;
            }
        } else if let Some(key) = wanted
            && self.pending_clip.is_none()
            && self.failed_clip != Some(key)
            && self.request.send(Request::Clip(key)).is_ok()
        {
            self.pending_clip = Some(key);
        }
    }

    fn composer(&mut self, ui: &mut Ui) {
        let theme = crate::dev_style::current(ui.ctx());
        let composer_height = theme.metrics.composer_height;
        let Some(peer) = self.peer else { return };
        if !self
            .dialogs
            .iter()
            .any(|row| row.id == peer && row.can_post)
        {
            return;
        }
        let editing = self.composing.is_some_and(|(_, edit)| edit);
        let draft = if editing {
            &mut self.editing_draft
        } else {
            self.drafts.entry(peer).or_default()
        };
        let mut refocus_editor = false;
        if let Some((id, edit)) = self.composing {
            ui.horizontal(|ui| {
                ui.label(if edit {
                    format!("Editar mensagem {id}")
                } else {
                    format!("Responder à mensagem {id}")
                });
                if ui.button("Cancelar").clicked() {
                    self.composing = None;
                }
            });
        }

        ui.horizontal(|ui| {
            let buttons = [
                (ComposerFormat::Bold, "B", "Negrito · Ctrl+B"),
                (ComposerFormat::Italic, "I", "Itálico · Ctrl+I"),
                (ComposerFormat::Underline, "U", "Sublinhado · Ctrl+U"),
                (ComposerFormat::Strike, "S", "Tachado · Ctrl+Shift+X"),
                (ComposerFormat::Code, "</>", "Código · Ctrl+Shift+M"),
            ];
            for (format, label, hint) in buttons {
                let text = match format {
                    ComposerFormat::Bold => egui::RichText::new(label).strong(),
                    ComposerFormat::Italic => egui::RichText::new(label).italics(),
                    ComposerFormat::Underline => egui::RichText::new(label).underline(),
                    ComposerFormat::Strike => egui::RichText::new(label).strikethrough(),
                    _ => egui::RichText::new(label),
                };
                let fill = if draft.is_active(format) {
                    theme.colors.active_bg
                } else {
                    Color32::TRANSPARENT
                };
                if ui
                    .add_sized(
                        [32.0, 27.0],
                        egui::Button::new(text)
                            .fill(fill)
                            .corner_radius(6.0),
                    )
                    .on_hover_text(hint)
                    .clicked()
                {
                    draft.toggle(format);
                    refocus_editor = true;
                }
            }
            ui.separator();
            let fill = if draft.is_active(ComposerFormat::Link) {
                theme.colors.active_bg
            } else {
                Color32::TRANSPARENT
            };
            if ui
                .add_sized(
                    [32.0, 27.0],
                    egui::Button::new("🔗")
                        .fill(fill)
                        .corner_radius(6.0),
                )
                .on_hover_text("Inserir link · Ctrl+K")
                .clicked()
            {
                draft.link_selection = draft.selection;
                draft.link_url = draft.link_url_for_selection().unwrap_or_default();
                draft.link_open = !draft.link_open;
                draft.link_focus_pending = draft.link_open;
            }
        });

        if draft.link_open {
            ui.horizontal(|ui| {
                ui.label("Link");
                let url = ui.add_sized(
                    [240.0, 27.0],
                    egui::TextEdit::singleline(&mut draft.link_url)
                        .hint_text("https://exemplo.com")
                        .desired_width(240.0),
                );
                if draft.link_focus_pending {
                    url.request_focus();
                    draft.link_focus_pending = false;
                }
                let apply = ui.button("Aplicar").clicked();
                let enter = url.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if apply || enter {
                    let link = draft.link_url.clone();
                    let selection = draft.link_selection;
                    draft.apply_link(&link, selection);
                    draft.link_open = false;
                    draft.link_focus_pending = false;
                    refocus_editor = true;
                }
                if ui.button("Cancelar").clicked() {
                    draft.link_open = false;
                    draft.link_focus_pending = false;
                    refocus_editor = true;
                }
            });
        }

        let can_attach = !matches!(self.composing, Some((_, true))) && self.sending != Some(peer);
        if can_attach
            && let Some(path) = ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .map(|file| file.path().to_path_buf())
                    .next()
            })
        {
            self.attachments.insert(peer, path);
        }
        if can_attach
            && let Some(name) = self
                .attachments
                .get(&peer)
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Anexo · {name}"));
                if ui.button("Remover").clicked() {
                    self.attachments.remove(&peer);
                }
            });
        }
        ui.horizontal_centered(|ui| {
            let button_size = composer_height - 12.0;
            let (attach_rect, _) = ui.allocate_exact_size(
                vec2(button_size, button_size),
                egui::Sense::hover(),
            );
            let attach = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(attach_rect.center(), vec2(36.0, 36.0)),
                    "composer-attach",
                    Icon::Attach,
                    theme.colors.menu_icon,
                    can_attach,
                ),
                "Anexar arquivo",
            );
            egui::Popup::menu(&attach).show(|ui| {
                if ui.button("Foto ou vídeo…").clicked() {
                    let _ = self.request.send(Request::PickAttachment {
                        peer,
                        media_only: true,
                    });
                    ui.close();
                }
                if ui.button("Arquivo…").clicked() {
                    let _ = self.request.send(Request::PickAttachment {
                        peer,
                        media_only: false,
                    });
                    ui.close();
                }
            });
            let (emoji_rect, _) =
                ui.allocate_exact_size(vec2(button_size, button_size), egui::Sense::hover());
            let emoji_button = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(emoji_rect.center(), vec2(36.0, 36.0)),
                    "composer-emoji",
                    Icon::Emoji,
                    theme.colors.menu_icon,
                    self.sending != Some(peer),
                ),
                "Inserir emoji",
            );
            let style = theme.photo_menu;
            let picked_emoji = egui::Popup::menu(&emoji_button)
                .width(style.width)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .frame(crate::photo_menu::popup_frame(ui.ctx()))
                .show(|ui| {
                    ui.set_min_width(style.width - 2.0 * f32::from(style.padding));
                    ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                    let size = style.reaction_size;
                    let mut picked = None;
                    for row in COMPOSER_EMOJIS.chunks(6) {
                        ui.horizontal(|ui| {
                            for emoji in row {
                                let button = egui::Button::new(
                                    egui::RichText::new(*emoji).size(size * 0.64),
                                )
                                .corner_radius(style.row_radius);
                                if ui.add_sized([size; 2], button).clicked() {
                                    picked = Some(*emoji);
                                }
                            }
                        });
                        if picked.is_some() {
                            break;
                        }
                    }
                    if picked.is_some() {
                        ui.close();
                    }
                    picked
                })
                .and_then(|popup| popup.inner);
            if let Some(emoji) = picked_emoji {
                draft.insert_at_selection(emoji);
                refocus_editor = true;
            }
            let enabled = self.sending != Some(peer);
            let text_width = (ui.available_width() - button_size - 8.0).max(100.0);
            let max_draft_height =
                (ui.text_style_height(&egui::TextStyle::Body) * 6.0).max(button_size);
            let entities = draft.entities.clone();
            let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap_width: f32| {
                let (job, _, _) = crate::rich_text::build_message_job_with_theme(
                    ui.ctx(),
                    buffer.as_str(),
                    &entities,
                    true,
                    true,
                    wrap_width,
                    theme.colors,
                );
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };
            let output = egui::ScrollArea::vertical()
                .id_salt(("composer-draft", peer))
                .max_width(text_width)
                .max_height(max_draft_height)
                .show(ui, |ui| {
                    egui::TextEdit::multiline(&mut draft.text)
                        .interactive(enabled)
                        .layouter(&mut layouter)
                        .hint_text("Escreva uma mensagem…")
                        .frame(egui::Frame::NONE)
                        .align(Align2::LEFT_CENTER)
                        .desired_rows(1)
                        .min_size(vec2(0.0, composer_height - 12.0))
                        .desired_width(text_width)
                        .show(ui)
                })
                .inner;
            let cursor = output.cursor_range.map_or(draft.selection, |range| {
                (range.secondary.index.into(), range.primary.index.into())
            });
            if output.response.changed() {
                let edited_text = draft.text.clone();
                draft.sync_text_edit(&edited_text, cursor);
            } else {
                draft.selection = cursor;
            }
            if refocus_editor {
                let mut state = output.state;
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(draft.selection.0),
                    egui::text::CCursor::new(draft.selection.1),
                )));
                state.store(ui.ctx(), output.response.id);
                output.response.request_focus();
            }

            let formatting_shortcut = if output.response.has_focus() {
                ui.input_mut(|input| {
                    use egui::{Key, Modifiers};
                    let plain = input.modifiers.matches_exact(Modifiers::CTRL);
                    let shifted = input
                        .modifiers
                        .matches_exact(Modifiers::CTRL | Modifiers::SHIFT);
                    if shifted && input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::X) {
                        Some(Some(ComposerFormat::Strike))
                    } else if shifted
                        && input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::M)
                    {
                        Some(Some(ComposerFormat::Code))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::B) {
                        Some(Some(ComposerFormat::Bold))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::I) {
                        Some(Some(ComposerFormat::Italic))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::U) {
                        Some(Some(ComposerFormat::Underline))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::K) {
                        Some(None)
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(shortcut) = formatting_shortcut {
                if let Some(format) = shortcut {
                    draft.toggle(format);
                } else {
                    draft.link_selection = draft.selection;
                    draft.link_url = draft.link_url_for_selection().unwrap_or_default();
                    draft.link_open = true;
                    draft.link_focus_pending = true;
                }
            }

            let send_shortcut = output.response.has_focus()
                && ui.input_mut(|input| {
                    input.modifiers.matches_exact(egui::Modifiers::CTRL)
                        && input.consume_key(egui::Modifiers::CTRL, egui::Key::Enter)
                });
            let attachment = if can_attach {
                self.attachments.get(&peer)
            } else {
                None
            };
            let ready = self.connected
                && enabled
                && self.sending.is_none()
                && (!draft.text.trim().is_empty() || attachment.is_some());
            let (button, _) = ui.allocate_exact_size(
                vec2(button_size, button_size),
                egui::Sense::hover(),
            );
            let send = crate::widgets::send_button(ui, button, Icon::Send, ready);
            if ready && (send || send_shortcut) {
                let text = draft.text.clone();
                let request = match self.composing {
                    Some((id, true)) => Request::Edit { peer, id, text },
                    reply => {
                        let reply = reply.map(|(id, _)| id);
                        match attachment {
                            Some(path) => Request::Attach {
                                peer,
                                path: path.clone(),
                                caption: text,
                                reply,
                            },
                            None => Request::Send { peer, text, reply },
                        }
                    }
                };
                if self.request.send(request).is_ok() {
                    self.sending = Some(peer);
                }
            }
        });
    }

    fn action_windows(&mut self, ctx: &egui::Context) {
        if self.search_open
            && let Some(peer) = self.peer
        {
            let mut open = true;
            let mut jumped = None;
            egui::Window::new("Buscar na conversa")
                .default_width(400.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.message_query)
                                .hint_text("Palavra ou frase"),
                        );
                        let ready = !self.search_pending && !self.message_query.trim().is_empty();
                        let click = ui.add_enabled(ready, egui::Button::new("Buscar")).clicked();
                        let enter = edit.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if ready && (click || enter) {
                            self.search_sequence += 1;
                            let query = self.message_query.trim().to_owned();
                            self.search_pending = self
                                .request
                                .send(Request::Search {
                                    peer,
                                    query,
                                    sequence: self.search_sequence,
                                })
                                .is_ok();
                        }
                    });
                    if self.search_pending {
                        ui.spinner();
                    }
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for row in &self.search_results {
                                let masked = chats::mask_spoilers(&row.text, &row.entities);
                                let excerpt: String = masked.chars().take(120).collect();
                                if ui
                                    .button(format!("{}  {excerpt}", local_time(row.date)))
                                    .clicked()
                                {
                                    jumped = Some(row.id);
                                }
                            }
                        });
                });
            self.search_open = open && jumped.is_none();
            if let Some(id) = jumped {
                self.navigate_to_message(peer, id, ctx);
            }
        }
        if let Some((peer, ids)) = self.confirm_delete.clone() {
            let prompt = if ids.len() == 1 {
                "Excluir esta mensagem?".to_owned()
            } else {
                format!("Excluir {} mensagens?", ids.len())
            };
            let theme = crate::dev_style::current(ctx);
            let frame = egui::Frame::popup(&ctx.global_style())
                .fill(theme.colors.window_bg)
                .inner_margin(egui::Margin::same(18))
                .corner_radius(8)
                .stroke(egui::Stroke::new(1.0, theme.colors.border));
            let modal = egui::Modal::new(egui::Id::unique("confirm_delete_messages"))
                .frame(frame)
                .backdrop_color(Color32::from_black_alpha(150))
                .show(ctx, |ui| {
                    ui.set_width(310.0);
                    ui.heading("Excluir mensagem");
                    ui.add_space(6.0);
                    ui.label(prompt);
                    if channel_peer(peer) {
                        ui.add_space(6.0);
                        ui.label("Em canais e supergrupos a exclusão vale para todos.");
                    }
                    ui.add_space(14.0);
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            let delete = egui::Button::new(
                                egui::RichText::new("Excluir")
                                    .font(appearance::themed_font(
                                        ui.ctx(),
                                        appearance::STYLE_BUTTON,
                                    ))
                                    .color(Color32::WHITE),
                            )
                            .fill(theme.colors.danger)
                            .corner_radius(16);
                            if ui.add(delete).clicked() {
                                let _ = self.request.send(Request::Delete { peer, ids });
                                self.confirm_delete = None;
                            }
                            if ui.button("Cancelar").clicked() {
                                self.confirm_delete = None;
                            }
                        },
                    );
                });
            if modal.should_close() {
                self.confirm_delete = None;
            }
        }
        if let Some((source, ids)) = self.forward.clone() {
            let mut open = true;
            egui::Window::new("Encaminhar mensagem")
                .collapsible(false)
                .default_width(340.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.forward_query)
                            .hint_text("Buscar conversa"),
                    );
                    ui.checkbox(&mut self.forward_hide_sender, "Ocultar nome do remetente");
                    let query = self.forward_query.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for row in self
                                .dialogs
                                .iter()
                                .filter(|row| {
                                    row.can_post
                                        && dialog_title(row).to_lowercase().contains(&query)
                                })
                                .take(80)
                            {
                                if ui
                                    .selectable_label(
                                        self.forward_target == Some(row.id),
                                        dialog_title(row),
                                    )
                                    .clicked()
                                {
                                    self.forward_target = Some(row.id);
                                }
                            }
                        });
                    if let Some(target) = self.forward_target
                        && ui.button("Encaminhar").clicked()
                    {
                        let _ = self.request.send(Request::Forward {
                            source,
                            ids,
                            target,
                            drop_author: self.forward_hide_sender,
                        });
                        self.forward = None;
                        self.forward_hide_sender = false;
                        self.selection.clear();
                    }
                });
            if !open {
                self.forward = None;
                self.forward_hide_sender = false;
            }
        }
        self.report_window(ctx);
        self.media_viewer(ctx);
        self.profile_avatar_viewer(ctx);
        self.shortcuts_window(ctx);
    }

    fn report_window(&mut self, ctx: &egui::Context) {
        let Some(report) = &mut self.report else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("report_message")).show(ctx, |ui| {
            ui.set_width(310.0);
            ui.heading("Denunciar mensagem");
            if let Some(error) = &report.error {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
            if report.waiting {
                ui.spinner();
                return None;
            }
            match &report.step {
                Some(actions::ReportStep::Choose { title, options }) => {
                    ui.label(title);
                    egui::ScrollArea::vertical()
                        .max_height(270.0)
                        .show(ui, |ui| {
                            for (index, (label, _)) in options.iter().enumerate() {
                                ui.radio_value(&mut report.choice, Some(index), label);
                            }
                        });
                    if ui
                        .add_enabled(
                            report.choice.is_some(),
                            egui::Button::new("Confirmar motivo"),
                        )
                        .clicked()
                        && let Some(index) = report.choice
                    {
                        return Some((options[index].1.clone(), String::new()));
                    }
                }
                Some(actions::ReportStep::Comment { option, optional }) => {
                    ui.add(
                        egui::TextEdit::multiline(&mut report.comment)
                            .hint_text(if *optional {
                                "Comentário opcional"
                            } else {
                                "Descreva o motivo"
                            })
                            .char_limit(512),
                    );
                    if ui
                        .add_enabled(
                            *optional || !report.comment.trim().is_empty(),
                            egui::Button::new("Enviar denúncia"),
                        )
                        .clicked()
                    {
                        return Some((option.clone(), report.comment.trim().to_owned()));
                    }
                }
                None if ui.button("Tentar novamente").clicked() => {
                    return Some((Vec::new(), String::new()));
                }
                _ => {}
            }
            if ui.button("Cancelar").clicked() {
                ui.close();
            }
            None
        });
        if modal.should_close() {
            self.report = None;
        } else if let Some((option, comment)) = modal.inner {
            self.report_step(option, comment);
        }
    }

    fn media_viewer(&mut self, ctx: &egui::Context) {
        let Some(key) = self.media_viewer else {
            return;
        };
        let media: Vec<_> = self
            .history
            .iter()
            .filter(|row| viewable_media(row))
            .map(|row| (row.peer_id, row.id))
            .collect();
        let Some(position) = media.iter().position(|media_key| *media_key == key) else {
            self.media_viewer = None;
            return;
        };
        let Some(row) = self.history.iter().find(|row| (row.peer_id, row.id) == key).cloned()
        else {
            self.media_viewer = None;
            return;
        };
        let image = self.pictures.get(&self.request, &row).cloned();
        let screen = ctx.content_rect();
        let max_width = (screen.width() - 64.0).clamp(320.0, 1100.0);
        let max_height = (screen.height() - 180.0).max(220.0);
        let previous = position.checked_sub(1).and_then(|index| media.get(index)).copied();
        let next = media.get(position + 1).copied();

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.media_viewer = None;
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
            && let Some(previous) = previous
        {
            self.media_viewer = Some(previous);
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
            && let Some(next) = next
        {
            self.media_viewer = Some(next);
            return;
        }

        let mut close = false;
        let mut destination = None;
        let modal = egui::Modal::new(egui::Id::unique("history_media_viewer")).show(ctx, |ui| {
            ui.set_min_width(max_width.min(480.0));
            ui.set_max_width(max_width);
            ui.horizontal(|ui| {
                ui.label(format!("{} de {}", position + 1, media.len()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("×").clicked() {
                        close = true;
                    }
                    if let Some(next) = next
                        && ui.button("›").clicked()
                    {
                        destination = Some(next);
                    }
                    if let Some(previous) = previous
                        && ui.button("‹").clicked()
                    {
                        destination = Some(previous);
                    }
                });
            });
            ui.separator();

            if let Some(image) = &image {
                let natural = image.size_vec2().max(vec2(1.0, 1.0));
                let available = vec2(max_width - 28.0, max_height - 90.0).max(vec2(120.0, 120.0));
                let scale = (available.x / natural.x)
                    .min(available.y / natural.y)
                    .min(1.0);
                let size = natural * scale;
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new((image.id(), size)).fit_to_exact_size(size));
                });
            } else {
                ui.add_space(96.0);
                ui.vertical_centered(|ui| ui.label("Carregando mídia do histórico local…"));
                ui.add_space(96.0);
            }

            if !row.text.trim().is_empty() {
                ui.separator();
                ui.label(&row.text);
            }
            ui.horizontal(|ui| {
                ui.label(local_time(row.date));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Esc fecha · ← → navegam")
                });
            });
        });
        if close || modal.should_close() {
            self.media_viewer = None;
        } else if let Some(destination) = destination {
            self.media_viewer = Some(destination);
        }
    }

    fn profile_avatar_viewer(&mut self, ctx: &egui::Context) {
        let Some((title, image)) = self.profile_photo_viewer.clone() else {
            return;
        };
        let screen = ctx.content_rect();
        let max_width = (screen.width() - 64.0).clamp(320.0, 540.0);
        let max_height = (screen.height() - 180.0).max(220.0);

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.profile_photo_viewer = None;
            return;
        }

        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("profile_avatar_viewer")).show(ctx, |ui| {
            ui.set_min_width(max_width.min(360.0));
            ui.set_max_width(max_width);
            ui.horizontal(|ui| {
                ui.label(title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("×").clicked() {
                        close = true;
                    }
                });
            });
            ui.separator();

            // The shared avatar loader supplies a cached 96 × 96 image; cap upscaling to keep it tidy.
            let natural = image.size_vec2().max(vec2(1.0, 1.0));
            let available = vec2(max_width - 28.0, max_height - 90.0).max(vec2(120.0, 120.0));
            let scale = (available.x / natural.x)
                .min(available.y / natural.y)
                .min(4.0);
            let size = natural * scale;
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new((image.id(), size)).fit_to_exact_size(size));
            });
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Prévia em cache · 96 × 96 px · Esc fecha");
                });
            });
        });
        if close || modal.should_close() {
            self.profile_photo_viewer = None;
        }
    }

    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_open {
            return;
        }
        let theme = crate::dev_style::current(ctx);
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(18))
            .corner_radius(8)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let modal = egui::Modal::new(egui::Id::unique("keyboard_shortcuts"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Atalhos do teclado");
                ui.add_space(8.0);
                for (keys, label) in [
                    ("Ctrl+0", "Mensagens salvas"),
                    ("Ctrl+1–8", "Abrir conversas fixadas"),
                    ("Ctrl+9", "Abrir conversas arquivadas"),
                    ("Alt+↑ / ↓", "Conversa anterior ou próxima"),
                    ("Ctrl+PgUp / PgDn", "Conversa anterior ou próxima"),
                    ("Ctrl+Alt+Home", "Ir para a primeira conversa"),
                    ("Ctrl+Alt+End", "Ir para a última conversa"),
                    ("Ctrl+Shift+↑ / ↓", "Pasta anterior ou próxima (conectado)"),
                    ("Ctrl+J", "Mostrar pessoas e contatos"),
                    ("Ctrl+R", "Marcar conversa como lida"),
                    ("Ctrl+S", "Guardar ou restaurar rascunho"),
                    ("Ctrl+\\", "Abrir menu da conversa"),
                    ("Ctrl+]", "Alternar painel Informações"),
                    ("Ctrl+F", "Busca global"),
                    ("Ctrl+M", "Minimizar a janela"),
                    ("Ctrl+W / Ctrl+F4", "Fechar a janela"),
                    ("Ctrl+Q", "Sair do Oxigram"),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.monospace(keys);
                            },
                        );
                    });
                    ui.separator();
                }
                ui.add_space(8.0);
                if ui.button("Fechar").clicked() {
                    self.shortcuts_open = false;
                }
            });
        if modal.should_close() {
            self.shortcuts_open = false;
        }
    }

    fn selection_bar(&mut self, ui: &mut Ui) {
        let Some(peer) = self.peer.filter(|_| !self.selection.is_empty()) else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let count = self.selection.len();
            ui.label(if count == 1 {
                "Selecionada: 1".to_owned()
            } else {
                format!("Selecionadas: {count}")
            });
            if ui.button("Copiar").clicked() {
                let text = self.selected_message_text();
                if !text.is_empty() {
                    ui.ctx().copy_text(text);
                }
            }
            if ui.button("Encaminhar…").clicked() {
                self.start_forward(peer, self.selection.iter().copied().collect());
            }
            if ui.button("Excluir…").clicked() {
                self.confirm_delete = Some((peer, self.selection.iter().copied().collect()));
            }
            if ui.button("Cancelar seleção").clicked() {
                self.selection.clear();
            }
        });
    }

    fn navigation_drawer(&mut self, ctx: &egui::Context) {
        let progress = ctx.animate_bool(
            egui::Id::unique("main-navigation-drawer"),
            self.drawer_open,
        );
        if progress <= 0.0 {
            return;
        }
        if progress < 1.0 {
            ctx.request_repaint();
        }

        let viewport = ctx.content_rect();
        egui::Area::new(egui::Id::unique("main-navigation-scrim"))
            .order(egui::Order::Foreground)
            .fixed_pos(viewport.min)
            .constrain(false)
            .show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(viewport.size(), egui::Sense::click());
                let alpha = (progress * 164.0).round() as u8;
                ui.painter().rect_filled(
                    rect,
                    0,
                    Color32::from_rgba_unmultiplied(
                        DRAWER_SCRIM.r(),
                        DRAWER_SCRIM.g(),
                        DRAWER_SCRIM.b(),
                        alpha,
                    ),
                );
                if self.drawer_open && response.clicked() {
                    self.drawer_open = false;
                }
            });

        let panel_pos = pos2(viewport.left() - DRAWER_WIDTH * (1.0 - progress), viewport.top());
        egui::Area::new(egui::Id::unique("main-navigation-panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(panel_pos)
            .default_size(vec2(DRAWER_WIDTH, viewport.height()))
            .constrain(false)
            .show(ctx, |area| {
                egui::Frame::new()
                    .fill(DRAWER_PANEL)
                    .inner_margin(egui::Margin::same(0))
                    .show(area, |ui| {
                        ui.set_min_size(vec2(DRAWER_WIDTH, viewport.height()));
                        ui.set_max_size(vec2(DRAWER_WIDTH, viewport.height()));
                        let opacity = progress;
                        let (header, _) = ui.allocate_exact_size(
                            vec2(DRAWER_WIDTH, 138.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter();
                        let avatar = pos2(header.left() + 38.0, header.top() + 39.0);
                        painter.circle_filled(
                            avatar,
                            25.0,
                            Color32::from_rgb(0x2A, 0xAB, 0xEE).gamma_multiply(opacity),
                        );
                        painter.circle_stroke(
                            avatar,
                            25.0,
                            egui::Stroke::new(
                                1.0,
                                Color32::from_white_alpha(56).gamma_multiply(opacity),
                            ),
                        );
                        painter.text(
                            avatar,
                            Align2::CENTER_CENTER,
                            "MS",
                            FontId::proportional(17.0),
                            Color32::WHITE.gamma_multiply(opacity),
                        );
                        painter.text(
                            pos2(header.left() + 18.0, header.top() + 87.0),
                            Align2::LEFT_CENTER,
                            "Maya Silva",
                            appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
                            Color32::WHITE.gamma_multiply(opacity),
                        );
                        painter.text(
                            pos2(header.left() + 18.0, header.top() + 111.0),
                            Align2::LEFT_CENTER,
                            "@maya.silva · Demonstração",
                            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                            DRAWER_MUTED.gamma_multiply(opacity),
                        );

                        let can_interact = self.drawer_open && progress > 0.95;
                        egui::ScrollArea::vertical()
                            .id_salt("main-navigation-items")
                            .max_height((viewport.height() - 220.0).max(120.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(DRAWER_WIDTH);
                                let response = drawer_row(
                                    ui,
                                    "drawer-new-group",
                                    Icon::Group,
                                    "Novo grupo",
                                    false,
                                    Some("Indisponível"),
                                    false,
                                    opacity,
                                    Some("Criação de grupos não está disponível nesta visualização."),
                                );
                                drop(response);
                                let response = drawer_row(
                                    ui,
                                    "drawer-new-channel",
                                    Icon::Channel,
                                    "Novo canal",
                                    false,
                                    Some("Indisponível"),
                                    false,
                                    opacity,
                                    Some("Criação de canais não está disponível nesta visualização."),
                                );
                                drop(response);
                                if drawer_row(
                                    ui,
                                    "drawer-contacts",
                                    Icon::Contacts,
                                    "Contatos",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.open_contacts();
                                }

                                drawer_separator(ui, opacity);
                                let refresh = if self.connected {
                                    "Sincronizar"
                                } else if self.live {
                                    "Conectar"
                                } else {
                                    "Atualizar cache"
                                };
                                if drawer_row(
                                    ui,
                                    "drawer-refresh",
                                    Icon::Refresh,
                                    refresh,
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.refresh();
                                }
                                if drawer_row(
                                    ui,
                                    "drawer-archived",
                                    Icon::Archive,
                                    "Arquivados",
                                    can_interact,
                                    Some("Ctrl+9"),
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.open_archived_chats();
                                }
                                if drawer_row(
                                    ui,
                                    "drawer-shortcuts",
                                    Icon::InfoSidebar,
                                    "Atalhos do teclado",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.shortcuts_open = true;
                                }

                                drawer_separator(ui, opacity);
                                let response = drawer_row(
                                    ui,
                                    "drawer-settings",
                                    Icon::Settings,
                                    "Configurações",
                                    false,
                                    Some("Indisponível"),
                                    false,
                                    opacity,
                                    Some("Configurações não estão disponíveis nesta visualização."),
                                );
                                drop(response);
                                #[cfg(target_os = "linux")]
                                {
                                    let enabled = can_interact && self.connected;
                                    let state = if !self.connected {
                                        "Indisponível"
                                    } else if self.autoplay {
                                        "Ativadas"
                                    } else {
                                        "Desativadas"
                                    };
                                    if drawer_row(
                                        ui,
                                        "drawer-animations",
                                        Icon::Animations,
                                        "Animações",
                                        enabled,
                                        Some(state),
                                        false,
                                        opacity,
                                        Some("A reprodução automática exige conexão com o Telegram."),
                                    )
                                    .clicked()
                                    {
                                        self.autoplay = !self.autoplay;
                                    }
                                }
                                #[cfg(not(target_os = "linux"))]
                                {
                                    let response = drawer_row(
                                        ui,
                                        "drawer-animations",
                                        Icon::Animations,
                                        "Animações",
                                        false,
                                        Some("Indisponível"),
                                        false,
                                        opacity,
                                        Some("Animações não estão disponíveis nesta visualização."),
                                    );
                                    drop(response);
                                }
                                if self.live && self.connected {
                                    let response = drawer_row(
                                        ui,
                                        "drawer-lock-telegram",
                                        Icon::Lock,
                                        "Bloquear Telegram",
                                        false,
                                        Some("Indisponível"),
                                        false,
                                        opacity,
                                        Some("O bloqueio de sessão não está disponível nesta visualização."),
                                    );
                                    drop(response);
                                }
                            });

                        ui.with_layout(
                            egui::Layout::bottom_up(egui::Align::Min),
                            |ui| {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Oxigram · v{}",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .size(11.0)
                                    .color(DRAWER_MUTED.gamma_multiply(opacity * 0.8)),
                                );
                                ui.add_space(4.0);
                                let logout_enabled = can_interact
                                    && (!self.live || self.connected)
                                    && !self.signing_out;
                                let logout_state = if self.signing_out {
                                    Some("Em andamento")
                                } else if self.live && !self.connected {
                                    Some("Indisponível")
                                } else {
                                    None
                                };
                                let logout_hint = if self.signing_out {
                                    Some("O encerramento da sessão está em andamento.")
                                } else if self.live && !self.connected {
                                    Some("Conecte-se ao Telegram antes de sair da conta.")
                                } else {
                                    None
                                };
                                if drawer_row(
                                    ui,
                                    "drawer-logout",
                                    Icon::LogOut,
                                    "Sair",
                                    logout_enabled,
                                    logout_state,
                                    true,
                                    opacity,
                                    logout_hint,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.confirm_logout = true;
                                }
                                ui.add_space(8.0);
                            },
                        );
                    });
            });
    }

    fn logout_confirmation(&mut self, ctx: &egui::Context) {
        if !self.confirm_logout {
            return;
        }
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(DRAWER_PANEL)
            .inner_margin(egui::Margin::same(18))
            .corner_radius(8)
            .stroke(egui::Stroke::new(1.0, Color32::from_rgb(0x34, 0x43, 0x50)));
        let modal = egui::Modal::new(egui::Id::unique("confirm-cache-window-close"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(356.0);
                ui.heading(if self.live {
                    "Sair do Telegram?"
                } else {
                    "Sair do Oxigram?"
                });
                ui.add_space(8.0);
                if self.live {
                    ui.label("A sessão atual do Telegram será encerrada e os dados locais da conta serão esquecidos.");
                } else {
                    ui.label("Isso fecha apenas esta janela de histórico em cache. A sessão do Telegram não será encerrada.");
                }
                if self.signing_out {
                    ui.add_space(14.0);
                    ui.label("Encerrando a sessão do Telegram…");
                }
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.signing_out, egui::Button::new("Cancelar")).clicked() {
                        self.confirm_logout = false;
                    }
                    if ui
                        .add_enabled(
                            !self.signing_out,
                            egui::Button::new(egui::RichText::new(if self.live {
                                "Sair"
                            } else {
                                "Fechar janela"
                            }).color(Color32::WHITE))
                            .fill(DRAWER_DANGER),
                        )
                        .clicked()
                    {
                        if self.live {
                            if self.request.send(Request::SignOut).is_ok() {
                                self.signing_out = true;
                            } else {
                                self.confirm_logout = false;
                                self.error = Some("Não foi possível iniciar o encerramento da sessão.".into());
                            }
                        } else {
                            self.confirm_logout = false;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                });
            });
        if modal.should_close() && !self.signing_out {
            self.confirm_logout = false;
        }
    }

    fn selected_message_text(&self) -> String {
        self.history
            .iter()
            .filter(|row| self.selection.contains(&row.id))
            .filter_map(|row| {
                if row.text.is_empty() {
                    crate::bubble::attachment_label(row)
                } else {
                    Some(chats::mask_spoilers(&row.text, &row.entities).into_owned())
                }
            })
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn global_search_surface(&mut self, ui: &mut Ui) {
        let theme = crate::dev_style::current(ui.ctx());
        let colors = theme.colors;
        ui.spacing_mut().item_spacing.y = 0.0;
        let (header, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme.metrics.top_bar_height),
            egui::Sense::hover(),
        );
        let back = icon_button(
            ui,
            Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
            "global-search-back",
            Icon::Back,
            colors.menu_icon,
            true,
        );
        if back.clicked() {
            self.close_global_search();
            return;
        }
        ui.painter().text(
            header.left_center() + vec2(theme.metrics.dialog_name_left - 13.0, 0.0),
            Align2::LEFT_CENTER,
            "Search",
            appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
            colors.text,
        );
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );

        ui.add_space(10.0);
        let mut changed = false;
        let mut clear = false;
        ui.horizontal(|ui| {
            let search = Rect::from_min_size(
                ui.cursor().min,
                vec2(ui.available_width(), theme.metrics.search_height),
            );
            ui.painter()
                .rect_filled(search, theme.metrics.search_radius, colors.input_bg);
            crate::icons::draw(
                ui.painter(),
                pos2(search.left() + 18.0, search.center().y),
                Icon::Search,
                16.0,
                colors.muted,
            );
            let clear_width = if self.global_query.is_empty() { 0.0 } else { 32.0 };
            let edit_rect = Rect::from_min_max(
                search.left_top() + vec2(36.0, 0.0),
                search.right_bottom() - vec2(clear_width + 6.0, 0.0),
            );
            let edit = ui.place(
                edit_rect,
                egui::TextEdit::singleline(&mut self.global_query)
                    .id(ui.make_persistent_id("global-search-query"))
                    .hint_text("Search chats or messages")
                    .background_color(Color32::TRANSPARENT)
                    .frame(egui::Frame::NONE)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(edit_rect.width())
                    .min_size(vec2(0.0, search.height())),
            );
            if self.global_focus_requested {
                edit.request_focus();
                self.global_focus_requested = false;
            }
            changed = edit.changed();
            if clear_width > 0.0 {
                let clear_rect = Rect::from_center_size(
                    pos2(search.right() - 20.0, search.center().y),
                    vec2(28.0, 28.0),
                );
                clear = icon_button(
                    ui,
                    clear_rect,
                    "global-search-clear",
                    Icon::Close,
                    colors.menu_icon,
                    true,
                )
                .clicked();
            }
            ui.allocate_space(vec2(0.0, search.height()));
        });
        if clear {
            self.global_query.clear();
            changed = true;
        }
        if changed {
            self.schedule_global_search(ui.ctx());
        }

        ui.add_space(8.0);
        let mut selected_tab = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (tab, label) in [
                (GlobalSearchTab::Chats, "Chats"),
                (GlobalSearchTab::Messages, "Messages"),
            ] {
                let selected = self.global_tab == tab;
                if ui
                    .selectable_label(
                        selected,
                        egui::RichText::new(label).size(theme.typography.small),
                    )
                    .clicked()
                {
                    selected_tab = Some(tab);
                }
            }
        });
        if let Some(tab) = selected_tab {
            self.global_tab = tab;
            self.schedule_global_search(ui.ctx());
        }
        ui.painter().hline(
            ui.min_rect().x_range(),
            ui.cursor().top() + 4.0,
            egui::Stroke::new(1.0, colors.border),
        );
        self.run_global_search_if_due(ui.ctx());

        egui::ScrollArea::vertical()
            .id_salt("global-search-results")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                if self.global_query.trim().chars().count() < 2 {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.weak("Type at least 2 characters to search.");
                    });
                } else if self.global_pending || self.global_due.is_some() {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.weak(if self.global_pending {
                            "Searching…"
                        } else {
                            "Waiting to search…"
                        });
                    });
                } else if let Some(error) = self.global_error.clone() {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.colored_label(Color32::LIGHT_RED, &error);
                        if self.live && !self.connected && ui.button("Connect").clicked() {
                            self.refresh();
                        }
                    });
                } else {
                    match self.global_tab {
                        GlobalSearchTab::Chats => self.global_chat_rows(ui),
                        GlobalSearchTab::Messages => self.global_message_rows(ui),
                    }
                }
            });
    }

    fn global_chat_rows(&mut self, ui: &mut Ui) {
        if self.global_chats.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak("No chats found.");
            });
            return;
        }
        let theme = crate::dev_style::current(ui.ctx());
        let colors = theme.colors;
        let mut selected = None;
        for (index, chat) in self.global_chats.iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), theme.metrics.dialog_row_height),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.hover_bg);
            }
            let avatar = rect.left_top()
                + vec2(
                    theme.metrics.dialog_avatar_left + theme.metrics.dialog_avatar * 0.5,
                    theme.metrics.dialog_avatar_top + theme.metrics.dialog_avatar * 0.5,
                );
            appearance::draw_initials_avatar(
                ui.painter(),
                avatar,
                theme.metrics.dialog_avatar * 0.5,
                chat.id,
                &chat.title,
            );
            let left = rect.left() + theme.metrics.dialog_name_left;
            let text_width = rect.right() - left - 12.0;
            list_line(
                ui,
                pos2(left, rect.top() + theme.metrics.dialog_name_top),
                text_width,
                &chat.title,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.text,
            );
            let subtitle = chat
                .preview
                .as_deref()
                .map(str::to_owned)
                .or_else(|| chat.username.as_deref().map(|name| format!("@{name}")))
                .or_else(|| chat.members.map(|count| format!("{count} members")))
                .unwrap_or_else(|| match chat.kind.as_str() {
                    "user" => "Person".into(),
                    "channel" => "Channel".into(),
                    _ => "Group".into(),
                });
            list_line(
                ui,
                pos2(left, rect.top() + theme.metrics.dialog_preview_top),
                text_width,
                &subtitle,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                colors.muted,
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                selected = Some(index);
            }
        }
        if let Some(index) = selected {
            let chat = &self.global_chats[index];
            let id = chat.id;
            let kind = chat.kind.clone();
            let title = chat.title.clone();
            let photo_id = chat.photo_id.clone();
            let username = chat.username.clone();
            let members = chat.members;
            let preview = chat.preview.clone();
            self.open_global_chat(
                &GlobalChatResult {
                    id,
                    kind,
                    title,
                    photo_id,
                    username,
                    members,
                    preview,
                },
                ui.ctx(),
            );
        }
    }

    fn global_message_rows(&mut self, ui: &mut Ui) {
        if self.global_messages.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak("No messages found.");
            });
            return;
        }
        let theme = crate::dev_style::current(ui.ctx());
        let colors = theme.colors;
        let mut selected = None;
        for (index, result) in self.global_messages.iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), 82.0),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.hover_bg);
            }
            let left = rect.left() + 16.0;
            let right = rect.right() - 14.0;
            let width = right - left;
            list_line(
                ui,
                pos2(left, rect.top() + 10.0),
                width - 54.0,
                &result.chat_title,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.text,
            );
            list_line(
                ui,
                pos2(right - 48.0, rect.top() + 10.0),
                48.0,
                &dialog_date(result.message.date),
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                colors.muted,
            );
            list_line(
                ui,
                pos2(left, rect.top() + 32.0),
                width,
                &result.message.sender_name,
                appearance::themed_font(ui.ctx(), appearance::STYLE_SENDER_NAME),
                colors.accent,
            );
            let masked = chats::mask_spoilers(&result.message.text, &result.message.entities);
            let snippet: String = masked.chars().take(110).collect();
            list_line(
                ui,
                pos2(left, rect.top() + 53.0),
                width,
                &snippet,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                colors.muted,
            );
            ui.painter().hline(
                rect.x_range(),
                rect.bottom() - 0.5,
                egui::Stroke::new(1.0, colors.border.gamma_multiply(0.65)),
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                selected = Some(index);
            }
        }
        if self.global_total > self.global_messages.len() {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.weak(format!("{} results", self.global_total));
            });
        }
        if let Some(index) = selected {
            let result = &self.global_messages[index];
            let result = GlobalMessageResult {
                message: result.message.clone(),
                chat_title: result.chat_title.clone(),
                chat_kind: result.chat_kind.clone(),
                photo_id: result.photo_id.clone(),
            };
            self.open_global_message(&result, ui.ctx());
        }
    }

    fn chats(&mut self, ui: &mut Ui) {
        let theme = crate::dev_style::current(ui.ctx());
        let metrics = theme.metrics;
        let colors = theme.colors;
        let (header, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), metrics.top_bar_height),
                egui::Sense::hover(),
            );
        let menu = icon_button(
            ui,
            Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
            "sidebar-menu",
            if self.archived {
                Icon::Back
            } else {
                Icon::Menu
            },
            colors.menu_icon,
            true,
        );
        if self.archived {
            if menu.clicked() {
                self.archived = false;
                self.filter();
            }
            ui.painter().text(
                header.left_center() + vec2(metrics.dialog_name_left - 13.0, 0.0),
                Align2::LEFT_CENTER,
                "Arquivados",
                appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
                colors.text,
            );
        } else {
            if menu.clicked() {
                self.drawer_open = !self.drawer_open;
            }
            let search = Rect::from_min_max(
                pos2(
                    header.left() + 54.0,
                    header.center().y - metrics.search_height * 0.5,
                ),
                pos2(
                    header.right() - 10.0,
                    header.center().y + metrics.search_height * 0.5,
                ),
            );
            ui.painter()
                .rect_filled(search, metrics.search_radius, colors.input_bg);
            let search_response = ui.interact(
                search,
                ui.scope_id().with("global-search-pill"),
                egui::Sense::click(),
            );
            if search_response.hovered() {
                ui.painter().rect_filled(search, metrics.search_radius, colors.hover_bg);
            }
            crate::icons::draw(
                ui.painter(),
                pos2(search.left() + 19.0, search.center().y),
                Icon::Search,
                17.0,
                colors.muted,
            );
            list_line(
                ui,
                pos2(search.left() + 34.0, search.center().y - 8.0),
                search.width() - 46.0,
                "Search",
                appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                colors.muted,
            );
            if search_response.on_hover_cursor(egui::CursorIcon::Text).clicked() {
                self.enter_global_search();
            }
        }
        if !self.archived {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if self.folders.is_empty() {
                    for filter in ChatListFilter::OPTIONS {
                        let selected = self.chat_filter == filter;
                        let label = egui::RichText::new(filter.label()).size(theme.typography.small);
                        if ui.selectable_label(selected, label).clicked() {
                            self.active_folder = None;
                            self.chat_filter = filter;
                            self.filter();
                        }
                    }
                } else {
                    if ui
                        .selectable_label(
                            self.active_folder.is_none(),
                            egui::RichText::new("Todos").size(theme.typography.small),
                        )
                        .clicked()
                    {
                        self.active_folder = None;
                        self.chat_filter = ChatListFilter::All;
                        self.filter();
                    }
                    let folders: Vec<_> = self
                        .folders
                        .iter()
                        .map(|folder| (folder.id, folder.title.clone()))
                        .collect();
                    for (id, title) in folders {
                        if ui
                            .selectable_label(
                                self.active_folder == Some(id),
                                egui::RichText::new(title).size(theme.typography.small),
                            )
                            .clicked()
                        {
                            self.active_folder = Some(id);
                            self.chat_filter = ChatListFilter::All;
                            self.filter();
                        }
                    }
                }
            });
        }
        if !self.archived && self.search.is_empty() && self.dialogs.iter().any(|row| row.archived) {
            let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), metrics.dialog_row_height),
                    egui::Sense::click(),
                );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.hover_bg);
            }
            let avatar = rect.left_top()
                + vec2(
                metrics.dialog_avatar_left + metrics.dialog_avatar * 0.5,
                metrics.dialog_avatar_top + metrics.dialog_avatar * 0.5,
            );
            appearance::draw_folder_avatar(ui.painter(), avatar, FolderAvatar::Archived);
            ui.painter().text(
                rect.left_top() + vec2(metrics.dialog_name_left, metrics.dialog_name_top),
                Align2::LEFT_TOP,
                "Arquivados",
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.text,
            );
            if let Some(last) = self
                .dialogs
                .iter()
                .filter(|row| row.archived)
                .max_by_key(|row| row.last_date)
            {
                list_line(
                    ui,
                    rect.left_top() + vec2(metrics.dialog_name_left, metrics.dialog_preview_top),
                    rect.width() - metrics.dialog_name_left - 44.0,
                    dialog_title(last),
                    appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                    colors.muted,
                );
            }
            let unread = self
                .dialogs
                .iter()
                .filter(|row| row.archived && row.unread > 0)
                .count();
            if unread > 0 {
                crate::widgets::badge(
                    ui.painter(),
                    rect.right() - 10.0,
                    rect.center().y,
                    unread.min(i32::MAX as usize) as i32,
                    true,
                    theme,
                );
            }
            if response.clicked() {
                self.archived = true;
                self.filter();
            }
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt(("dialogs", self.archived))
            .show_rows(
                ui,
                metrics.dialog_row_height,
                self.filtered.len(),
                |ui, visible| {
                for index in visible {
                    let row = &self.dialogs[self.filtered[index]];
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), metrics.dialog_row_height),
                        egui::Sense::click(),
                    );
                    let p = ui.painter().with_clip_rect(rect);
                    let active = self.peer == Some(row.id);
                    let show_online_presence = !row.archived
                        && row.kind == "user"
                        && !row.bot
                        && row
                            .presence
                            .as_ref()
                            .is_some_and(|presence| presence.kind == "online");
                    if active || response.hovered() {
                        p.rect_filled(
                            rect,
                            0,
                                if active {
                                    colors.bubble_out
                                } else {
                                    colors.hover_bg
                                },
                        );
                    }
                        let avatar = rect.left_top()
                            + vec2(
                        metrics.dialog_avatar_left + metrics.dialog_avatar * 0.5,
                        metrics.dialog_avatar_top + metrics.dialog_avatar * 0.5,
                    );
                    let mut photo = None;
                    if let Some(id) = row
                        .photo_id
                        .as_deref()
                        .filter(|_| row.kind != "saved")
                        .and_then(|id| id.parse::<i64>().ok())
                    {
                        let key = (row.id, id);
                        if let Some(cached) = self.avatars.get(&key) {
                            photo = cached.as_ref();
                        } else if self.pending_avatars.len() < 8
                            && !self.pending_avatars.contains(&key)
                            && self
                                .request
                                .send(Request::Avatar {
                                    peer: row.id,
                                    photo: id,
                                })
                                .is_ok()
                        {
                            self.pending_avatars.insert(key);
                        }
                    }
                    if row.kind == "saved" {
                        appearance::draw_folder_avatar(&p, avatar, FolderAvatar::Saved);
                    } else if let Some(photo) = photo {
                        let area = Rect::from_center_size(
                            avatar,
                            vec2(metrics.dialog_avatar, metrics.dialog_avatar),
                        );
                        egui::Image::new((photo.id(), area.size()))
                            .corner_radius((metrics.dialog_avatar * 0.5).round() as u8)
                            .paint_at(ui, area);
                    } else {
                        appearance::draw_initials_avatar(
                            &p,
                            avatar,
                            metrics.dialog_avatar * 0.5,
                            row.id,
                            &row.title,
                        );
                    }
                    if show_online_presence {
                        let status = avatar
                            + vec2(metrics.dialog_avatar * 0.32, metrics.dialog_avatar * 0.32);
                        p.circle_filled(status, 5.0, colors.window_bg);
                        p.circle_filled(status, 3.8, ONLINE_GREEN);
                    }
                    let date = if show_online_presence {
                        "online".to_owned()
                    } else {
                        dialog_date(row.last_date)
                    };
                    let date_width = p
                            .layout_no_wrap(
                                date.clone(),
                                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                                colors.muted,
                            )
                        .size()
                        .x;
                    p.text(
                            rect.right_top()
                                + vec2(-metrics.dialog_right_padding, metrics.dialog_date_top),
                        Align2::RIGHT_TOP,
                        date,
                        appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                        if show_online_presence {
                            ONLINE_GREEN
                        } else if active {
                            colors.text
                        } else {
                            colors.muted
                        },
                    );
                        let mut status_right =
                            rect.right() - metrics.dialog_right_padding - date_width - 4.0;
                    let status_icons = usize::from(row.pinned) + usize::from(row.muted);
                    for (shown, icon) in [(row.muted, Icon::Mute), (row.pinned, Icon::Pin)] {
                        if shown {
                            crate::icons::draw(
                                &p,
                                    pos2(
                                        status_right - 6.0,
                                        rect.top() + metrics.dialog_date_top + 6.0,
                                    ),
                                icon,
                                13.0,
                                colors.muted,
                            );
                            status_right -= 15.0;
                        }
                    }
                        let left = rect.left_top()
                            + vec2(metrics.dialog_name_left, metrics.dialog_name_top);
                        let name_width =
                            rect.right() - left.x - date_width - 18.0 - status_icons as f32 * 15.0;
                    let title = dialog_title(row);
                        list_line(
                            ui,
                            left,
                            name_width,
                            title,
                            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                            colors.text,
                        );
                    if row.details.verified {
                        let measured = p
                                .layout_no_wrap(
                                    title.to_owned(),
                                    appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                                    colors.text,
                                )
                            .size()
                            .x;
                        let badge_x = left.x + measured.min(name_width) + 9.0;
                        if badge_x + 6.5 < rect.right() - date_width - 8.0 {
                            appearance::draw_verified_badge(
                                &p,
                                pos2(badge_x, left.y + 8.0),
                                    if active {
                                        colors.bubble_out
                                    } else {
                                        colors.window_bg
                                    },
                                colors.window_active,
                            );
                        }
                    }
                    let preview = dialog_preview(row);
                    let mentions = row.details.unread_mentions > 0;
                    let unread_badge_width = if mentions && row.unread > 0 {
                        let label = if row.unread > 99 {
                            "99+".to_owned()
                        } else {
                            row.unread.to_string()
                        };
                        (p.layout_no_wrap(
                            label,
                            appearance::themed_font(ui.ctx(), appearance::STYLE_BADGE),
                            Color32::WHITE,
                        )
                        .size()
                        .x
                            + 13.0)
                            .max(19.0)
                    } else {
                        0.0
                    };
                    let unread_width = if mentions {
                        10.0
                            + unread_badge_width
                            + if row.unread > 0 { 5.0 } else { 0.0 }
                            + 18.0
                    } else if row.unread > 0 {
                        35.0
                    } else {
                        10.0
                    };
                    list_line(
                        ui,
                            rect.left_top()
                                + vec2(metrics.dialog_name_left, metrics.dialog_preview_top),
                        rect.right() - left.x - unread_width,
                        &preview,
                        appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                            if active {
                                colors.text_out
                            } else {
                                colors.muted
                            },
                    );
                    if mentions {
                        let badge_right = rect.right() - metrics.dialog_right_padding;
                        let mention_right = badge_right
                            - unread_badge_width
                            - if row.unread > 0 { 5.0 } else { 0.0 };
                        let mention = Rect::from_center_size(
                            pos2(
                                mention_right - 9.0,
                                rect.top() + metrics.dialog_badge_top,
                            ),
                            vec2(18.0, 19.0),
                        );
                        p.rect_filled(mention, 9, colors.badge);
                        p.text(
                            mention.center(),
                            Align2::CENTER_CENTER,
                            "@",
                            appearance::themed_font(ui.ctx(), appearance::STYLE_BADGE),
                            Color32::WHITE,
                        );
                    }
                    if row.unread > 0 {
                        crate::widgets::badge(
                            ui.painter(),
                            rect.right() - metrics.dialog_right_padding,
                            rect.top() + metrics.dialog_badge_top,
                            row.unread,
                            row.muted,
                            theme,
                        );
                    }
                    if self.connected {
                        crate::widgets::menu(ui, &response, |items| {
                            let label = if row.archived {
                                "Desarquivar"
                            } else {
                                "Arquivar"
                            };
                            let icon = if row.archived {
                                Icon::Unarchive
                            } else {
                                Icon::Archive
                            };
                            if items.item(icon, label) {
                                let _ = self.request.send(Request::Archive {
                                    peer: row.id,
                                    archived: !row.archived,
                                });
                            }
                                let pin_label = if row.pinned { "Desafixar" } else { "Fixar" };
                                let pin_icon = if row.pinned { Icon::Unpin } else { Icon::Pin };
                                if items.item(pin_icon, pin_label) {
                                    let _ = self.request.send(Request::PinDialog {
                                        peer: row.id,
                                        pinned: !row.pinned,
                                    });
                                }
                                let mute_label = if row.muted { "Ativar som" } else { "Silenciar" };
                                let mute_icon = if row.muted { Icon::Unmute } else { Icon::Mute };
                                if items.item(mute_icon, mute_label) {
                                    let _ = self.request.send(Request::Mute {
                                        peer: row.id,
                                        muted: !row.muted,
                                    });
                                }
                        });
                    }
                    if response.clicked() {
                        open = Some(row.id);
                    }
                }
                },
            );
        if let Some(peer) = open {
            self.open(peer);
        }
    }

    fn show_conversation(&mut self, ui: &mut Ui, show_back: bool, can_open_info: bool) {
        appearance::wallpaper(ui, &self.wallpaper);
        ui.spacing_mut().item_spacing.y = 0.0;
        self.conversation(ui, show_back, can_open_info);
    }

    fn pinned_bar(&mut self, ui: &mut Ui) {
        let Some((id, preview)) = self
            .pinned
            .rows
            .get(self.pinned.index)
            .map(|(id, preview)| (*id, preview.clone()))
        else {
            return;
        };
        let Some(peer) = self.peer else {
            return;
        };
        let theme = crate::dev_style::current(ui.ctx());
        let colors = theme.colors;
        let count = self.pinned.rows.len();
        let title = if count > 1 {
            format!("Mensagem fixada · {} de {count}", count - self.pinned.index)
        } else {
            "Mensagem fixada".to_owned()
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 48.0), egui::Sense::click());
        ui.painter().rect_filled(
            rect,
            0,
            if response.hovered() {
                colors.hover_bg
            } else {
                colors.window_bg
            },
        );
        ui.painter().rect_filled(
            Rect::from_min_size(rect.left_top() + vec2(14.0, 8.0), vec2(2.0, rect.height() - 16.0)),
            1,
            colors.accent,
        );
        list_line(
            ui,
            rect.left_top() + vec2(26.0, 7.0),
            rect.width() - 40.0,
            &title,
            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
            colors.accent,
        );
        list_line(
            ui,
            rect.left_top() + vec2(26.0, 25.0),
            rect.width() - 40.0,
            &preview,
            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
            colors.text,
        );
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Abrir esta mensagem fixada e mostrar a próxima")
            .clicked()
        {
            self.pinned.index = (self.pinned.index + 1) % count;
            self.navigate_to_message(peer, id, ui.ctx());
        }
    }

    fn info_panel(&mut self, ui: &mut Ui) {
        let theme = crate::dev_style::current(ui.ctx());
        let colors = theme.colors;
        let dialog = self
            .peer
            .and_then(|peer| self.dialogs.iter().find(|row| row.id == peer))
            .cloned();
        let (header, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme.metrics.top_bar_height),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(header, 0, colors.window_bg);
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        ui.painter().text(
            header.left_center() + vec2(16.0, 0.0),
            Align2::LEFT_CENTER,
            "Informações",
            appearance::themed_font(ui.ctx(), appearance::STYLE_TITLE),
            colors.text,
        );
        let close = icon_button(
            ui,
            Rect::from_center_size(header.right_center() - vec2(24.0, 0.0), vec2(36.0, 36.0)),
            "close-chat-info",
            Icon::Close,
            colors.menu_icon,
            true,
        );
        if close.clicked() {
            self.info_open = false;
        }

        let Some(dialog) = dialog else {
            ui.label("Selecione uma conversa.");
            return;
        };
        if self.connected && self.peer_info_requested.insert(dialog.id) {
            let _ = self.request.send(Request::PeerInfo(dialog.id));
        }
        if self.connected
            && dialog.kind == "group"
            && self.group_members_requested.insert(dialog.id)
        {
            let _ = self.request.send(Request::GroupMembers(dialog.id));
        }
        let avatar_photo = self.request_avatar(&dialog);
        let peer_info = self.peer_info.get(&dialog.id);
        let peer_info_error = self.peer_info_errors.get(&dialog.id).cloned();
        let group_members = self.group_members.get(&dialog.id);
        let group_members_error = self.group_members_errors.get(&dialog.id).cloned();
        egui::Frame::new()
            .inner_margin(12.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        let avatar_size = ui.available_width().min(88.0);
                        let (avatar, response) = ui.allocate_exact_size(
                            vec2(avatar_size, avatar_size),
                            if avatar_photo.is_some() {
                                egui::Sense::click()
                            } else {
                                egui::Sense::hover()
                            },
                        );
                        if let Some(photo) = avatar_photo.as_ref() {
                            egui::Image::new((photo.id(), avatar.size()))
                                .corner_radius((avatar_size * 0.5).round() as u8)
                                .paint_at(ui, avatar);
                            let clicked = response.clicked();
                            let _ = response
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Ampliar foto do perfil");
                            if clicked {
                                self.profile_photo_viewer =
                                    Some((dialog_title(&dialog).to_owned(), photo.clone()));
                            }
                        } else {
                            appearance::draw_initials_avatar(
                                ui.painter(),
                                avatar.center(),
                                avatar_size * 0.5,
                                dialog.id,
                                &dialog.title,
                            );
                        }
                        ui.add_space(12.0);
                        ui.label(
                            egui::RichText::new(dialog_title(&dialog))
                                .font(appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING))
                                .color(colors.text),
                        );
                        ui.label(match dialog.kind.as_str() {
                            "group" => "Grupo",
                            "channel" => "Canal",
                            "saved" => "Mensagens salvas",
                            _ if dialog.bot => "Bot",
                            _ if dialog.contact => "Contato",
                            _ => "Conversa",
                        });
                        if let Some(username) = peer_info.and_then(|info| info.username.as_deref()) {
                            ui.label(egui::RichText::new(format!("@{username}")).color(colors.muted));
                        }
                    });
                    ui.add_space(12.0);

                    if let Some(info) = peer_info {
                        if let Some(phone) = &info.phone {
                            ui.label("Telefone");
                            ui.label(phone);
                            ui.add_space(8.0);
                        }
                        if !info.about.trim().is_empty() {
                            ui.label("Bio");
                            ui.label(&info.about);
                            ui.add_space(8.0);
                        }
                        if let Some(members) = info.members {
                            let label = if info.kind == "channel" {
                                "inscritos"
                            } else {
                                "participantes"
                            };
                            ui.label(if let Some(online) = info.online {
                                format!("{members} {label} · {online} online")
                            } else {
                                format!("{members} {label}")
                            });
                            ui.add_space(8.0);
                        }
                        if let Some(birthday) = &info.birthday {
                            ui.label(format!("Aniversário · {birthday}"));
                            ui.add_space(8.0);
                        }
                        if let Some(common_chats) = info.common_chats {
                            let label = if common_chats == 1 {
                                "conversa em comum"
                            } else {
                                "conversas em comum"
                            };
                            ui.label(format!("{common_chats} {label}"));
                            ui.add_space(8.0);
                        }
                        if let Some(invite_link) = &info.invite_link {
                            ui.label("Link de convite");
                            ui.hyperlink_to(
                                egui::RichText::new(invite_link).color(colors.link_in),
                                invite_link,
                            );
                            ui.add_space(8.0);
                        }
                        if !info.media.is_empty() {
                            ui.separator();
                            ui.label("Mídia compartilhada");
                            for media in &info.media {
                                let label = match media.kind {
                                    "photo" => "Fotos",
                                    "video" => "Vídeos",
                                    "file" => "Arquivos",
                                    "audio" => "Música",
                                    "link" => "Links",
                                    "voice" => "Mensagens de voz",
                                    "gif" => "GIFs",
                                    _ => continue,
                                };
                                ui.horizontal(|ui| {
                                    ui.label(label);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(media.count.to_string());
                                        },
                                    );
                                });
                            }
                        }
                    } else if let Some(error) = peer_info_error {
                        ui.colored_label(colors.muted, format!("Detalhes indisponíveis: {error}"));
                        if ui.button("Tentar novamente").clicked() {
                            self.peer_info_requested.remove(&dialog.id);
                            self.peer_info_errors.remove(&dialog.id);
                        }
                    } else if self.connected {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Carregando detalhes…");
                        });
                    }

                    if dialog.kind == "group"
                        && (self.connected
                            || group_members.is_some()
                            || group_members_error.is_some())
                    {
                        ui.separator();
                        let heading = if group_members.is_some() {
                            peer_info
                                .and_then(|info| info.members)
                                .map_or_else(
                                    || "Membros".to_owned(),
                                    |count| format!("Membros ({count})"),
                                )
                        } else {
                            "Membros".to_owned()
                        };
                        ui.label(heading);
                        if let Some(members) = group_members {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.member_search)
                                    .hint_text("Buscar membros")
                                    .desired_width(f32::INFINITY),
                            );
                            let query = self.member_search.trim().to_lowercase();
                            let visible = members
                                .iter()
                                .filter(|member| {
                                    query.is_empty() || member.name.to_lowercase().contains(&query)
                                })
                                .collect::<Vec<_>>();
                            let administrators = visible
                                .iter()
                                .copied()
                                .filter(|member| member.creator || member.administrator)
                                .collect::<Vec<_>>();
                            let regular_members = visible
                                .iter()
                                .copied()
                                .filter(|member| !member.creator && !member.administrator)
                                .collect::<Vec<_>>();
                            if administrators.is_empty() && regular_members.is_empty() {
                                ui.label("Nenhum membro encontrado.");
                            } else {
                                for (heading, section) in [
                                    ("Administradores", &administrators),
                                    ("Membros", &regular_members),
                                ] {
                                    if section.is_empty() {
                                        continue;
                                    }
                                    ui.label(heading);
                                    for member in section {
                                        ui.horizontal(|ui| {
                                            ui.label(&member.name);
                                            let detail = if !member.rank.is_empty() {
                                                member.rank.as_str()
                                            } else if member.creator {
                                                "Proprietário"
                                            } else if member.administrator {
                                                "Administrador"
                                            } else {
                                                ""
                                            };
                                            if !detail.is_empty() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            egui::RichText::new(detail)
                                                                .color(colors.muted),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    }
                                }
                            }
                        } else if let Some(error) = group_members_error {
                            ui.colored_label(
                                colors.muted,
                                format!("Membros indisponíveis: {error}"),
                            );
                            if ui.button("Tentar novamente").clicked() {
                                self.group_members_requested.remove(&dialog.id);
                                self.group_members_errors.remove(&dialog.id);
                            }
                        } else {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Carregando membros…");
                            });
                        }
                    }

                    ui.separator();
                    ui.label("Estado");
                    ui.label(if self.connected {
                        dialog
                            .presence
                            .as_ref()
                            .map(|presence| crate::rich_text::format_presence(presence).0)
                            .unwrap_or_else(|| "Conectado".to_owned())
                    } else if self.live {
                        "Histórico em cache".to_owned()
                    } else {
                        "Histórico local".to_owned()
                    });
                    ui.add_space(8.0);
                    ui.label("Última mensagem");
                    ui.label(if dialog.last_text.is_empty() {
                        "Sem mensagens".to_owned()
                    } else {
                        dialog.last_text.clone()
                    });
                    if dialog.pinned {
                        ui.add_space(8.0);
                        ui.label("📌 Conversa fixada");
                    }
                    if dialog.muted {
                        ui.label("🔕 Notificações silenciadas");
                    }
                    if dialog.unread > 0 {
                        ui.add_space(8.0);
                        let unread_label = if dialog.unread == 1 {
                            "mensagem não lida"
                        } else {
                            "mensagens não lidas"
                        };
                        ui.label(format!("{} {unread_label}", dialog.unread));
                    }
                });
            });
    }

    fn conversation(&mut self, ui: &mut Ui, show_back: bool, can_open_info: bool) {
        let theme = crate::dev_style::current(ui.ctx());
        let metrics = theme.metrics;
        let colors = theme.colors;
        let (header, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), metrics.top_bar_height),
                egui::Sense::hover(),
            );
        ui.painter().rect_filled(header, 0, colors.window_bg);
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        let selected_dialog = self
            .dialogs
            .iter()
            .find(|row| Some(row.id) == self.peer)
            .cloned();
        let title = selected_dialog.as_ref().map_or("Oxigram", dialog_title);
        let status = if self.connected {
            if let Some(presence) = selected_dialog.as_ref().and_then(|row| row.presence.as_ref()) {
                crate::rich_text::format_presence(presence).0
            } else {
                match selected_dialog.as_ref().map(|row| row.kind.as_str()) {
                    Some("channel") => "Canal".to_owned(),
                    Some("group") => "Grupo".to_owned(),
                    Some("bot") => "Bot".to_owned(),
                    Some(_) => "Telegram".to_owned(),
                    None => "Telegram".to_owned(),
                }
            }
        } else if self.live {
            "Conexão pendente".to_owned()
        } else {
            "Histórico local".to_owned()
        };
        let title_left = if show_back {
            let back = icon_button(
                ui,
                Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
                "back-to-dialogs",
                Icon::Back,
                colors.menu_icon,
                true,
            );
            if back.clicked() {
                self.peer = None;
                self.composing = None;
                self.search_open = false;
                return;
            }
            56.0
        } else if selected_dialog.is_some() {
            58.0
        } else {
            16.0
        };
        if !show_back
            && let Some(dialog) = selected_dialog.as_ref()
        {
            let center = header.left_center() + vec2(34.0, 0.0);
            let size = vec2(36.0, 36.0);
            if let Some(photo) = self.request_avatar(dialog) {
                let area = Rect::from_center_size(center, size);
                egui::Image::new((photo.id(), size))
                    .corner_radius(18)
                    .paint_at(ui, area);
            } else {
                appearance::draw_initials_avatar(
                    ui.painter(),
                    center,
                    size.x * 0.5,
                    dialog.id,
                    &dialog.title,
                );
            }
            let avatar = appearance::on_hover_text(
                ui.interact(
                    Rect::from_center_size(center, size),
                    ui.scope_id().with("chat-peer-avatar"),
                    egui::Sense::click(),
                ),
                if can_open_info {
                    "Abrir informações"
                } else {
                    "Amplie a janela para abrir Informações"
                },
            );
            if avatar.clicked() {
                if can_open_info {
                    self.info_open = true;
                } else {
                    self.notify("Amplie a janela para mostrar Informações.");
                }
            }
        }
        let title_width =
            (header.width() - title_left - if self.peer.is_some() { 148.0 } else { 108.0 })
                .max(0.0);
        list_line(
            ui,
            header.left_top() + vec2(title_left, 8.0),
            title_width,
            title,
            appearance::themed_font(ui.ctx(), appearance::STYLE_TITLE),
            colors.text,
        );
        list_line(
            ui,
            header.left_top() + vec2(title_left, 28.0),
            title_width,
            &status,
            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
            colors.muted,
        );
        let menu = icon_button(
            ui,
            Rect::from_center_size(header.right_center() - vec2(24.0, 0.0), vec2(36.0, 36.0)),
            "chat-menu",
            Icon::More,
            colors.menu_icon,
            true,
        );
        if menu.clicked() {
            self.chat_menu_open = !self.chat_menu_open;
        }
        let mut chat_menu_open = self.chat_menu_open;
        egui::Popup::menu(&menu)
            .open_bool(&mut chat_menu_open)
            .show(|ui| {
                let label = if self.connected {
                    "Sincronizar"
                } else if self.live {
                    "Conectar"
                } else {
                    "Atualizar cache"
                };
                if ui.button(label).clicked() {
                    self.refresh();
                    ui.close();
                }
                #[cfg(target_os = "linux")]
                if self.connected {
                    ui.checkbox(&mut self.autoplay, "Autoplay");
                }
            });
        self.chat_menu_open = chat_menu_open;
        if self.peer.is_some() {
            let info = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(
                        header.right_center() - vec2(102.0, 0.0),
                        vec2(36.0, 36.0),
                    ),
                    "chat-info",
                    Icon::InfoSidebar,
                    colors.menu_icon,
                    true,
                ),
                if can_open_info {
                    "Informações (Ctrl+])"
                } else {
                    "Amplie a janela para abrir Informações"
                },
            );
            if info.clicked() {
                if can_open_info {
                    self.info_open = !self.info_open;
                } else {
                    self.notify("Amplie a janela para mostrar Informações.");
                }
            }
        }
        if self.connected
            && self.peer.is_some()
            && appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(
                        header.right_center() - vec2(63.0, 0.0),
                        vec2(36.0, 36.0),
                    ),
                    "chat-search",
                    Icon::Search,
                    colors.menu_icon,
                    true,
                ),
                "Buscar na conversa",
            )
            .clicked()
        {
            self.search_open = true;
        }
        if self.live && !self.connected && ui.button("Conectar").clicked() {
            self.refresh();
        }
        self.pinned_bar(ui);
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if self.peer.is_some() {
            let composer_height = crate::dev_style::current(ui.ctx()).metrics.composer_height;
            let composing_edit = self.composing.is_some_and(|(_, editing)| editing);
            let (draft_text, link_open) = if composing_edit {
                (self.editing_draft.text.as_str(), self.editing_draft.link_open)
            } else {
                let draft = self.peer
                    .and_then(|peer| self.drafts.get(&peer))
                    ;
                (
                    draft.map_or("", |draft| draft.text.as_str()),
                    draft.is_some_and(|draft| draft.link_open),
                )
            };
            let draft_rows = draft_text.matches('\n').count().saturating_add(1).clamp(1, 6);
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            let panel_height = composer_height.max(line_height * draft_rows as f32 + 12.0)
                + 40.0
                + if link_open { 32.0 } else { 0.0 };
            egui::Panel::bottom("composer")
                .exact_size(panel_height)
                .frame(egui::Frame::new().fill(colors.window_bg).inner_margin(6))
                .show(ui, |ui| {
                    if self.selection.is_empty() {
                        self.composer(ui);
                    } else {
                        self.selection_bar(ui);
                    }
                });
        }
        if self.history.is_empty() {
            #[cfg(target_os = "linux")]
            self.animate(ui.ctx(), 0..0);
            ui.label(if self.pending {
                "Carregando…"
            } else if self.peer.is_none() {
                "Selecione uma conversa."
            } else {
                "Esta conversa ainda não tem mensagens no cache."
            });
            return;
        }

        let dialog = self.dialogs.iter().find(|row| Some(row.id) == self.peer);
        let group = dialog.is_some_and(|row| row.kind == "group");
        let read_outbox = dialog.map_or(0, |row| row.read_outbox);
        let can_post = dialog.is_none_or(|row| row.can_post);
        let can_report = dialog.is_some_and(|row| channel_peer(row.id) || row.bot);
        let width = ((ui.available_width() - 32.0) * 0.74)
            .clamp(136.0, metrics.bubble_max_width)
            .floor();
        let scale = ui.ctx().pixels_per_point();
        let resize = self.layout_width != width
            || self.layout_scale != scale
            || self.layout_theme != Some(theme);
        let resize_anchor = if resize && !self.layout.is_empty() && !self.at_bottom {
            let index = self
                .offsets
                .partition_point(|offset| *offset <= self.previous_top)
                .saturating_sub(1)
                .min(self.layout.len() - 1);
            let extent = self.offsets[index + 1] - self.offsets[index];
            let within = if extent > f32::EPSILON {
                (self.previous_top - self.offsets[index]) / extent
            } else {
                0.0
            };
            Some((index + self.prepend, within.clamp(0.0, 1.0)))
        } else {
            None
        };
        if resize || self.layout.is_empty() || self.prepend > 0 {
            self.layout_width = width;
            self.layout_scale = scale;
            self.layout_theme = Some(theme);
            let revealed = &self.revealed_spoilers;
            let full_rebuild = resize || self.layout.is_empty();
            let mut rebuild_end = if full_rebuild {
                self.history.len()
            } else {
                self.prepend.saturating_add(1).min(self.history.len())
            };
            if !full_rebuild && rebuild_end > 0 && rebuild_end < self.history.len() {
                let mut album_start = rebuild_end - 1;
                while album_start > 0 && rebuild_end - album_start <= 10 {
                    let row = &self.history[album_start];
                    let previous = &self.history[album_start - 1];
                    if matches!(row.kind.as_str(), "photo" | "video")
                        && row.peer_id == previous.peer_id
                        && row.grouped_id.as_deref().is_some_and(|grouped_id| {
                            !grouped_id.is_empty()
                                && previous.grouped_id.as_deref() == Some(grouped_id)
                        })
                        && matches!(previous.kind.as_str(), "photo" | "video")
                    {
                        album_start -= 1;
                    } else {
                        break;
                    }
                }
                rebuild_end = rebuild_end.max(album_end(&self.history, album_start));
            }
            let mut measured = Vec::with_capacity(rebuild_end);
            let mut index = 0;
            while index < rebuild_end {
                let row = &self.history[index];
                let end = album_end(&self.history, index);
                if end > index + 1 {
                    let album = Bubble::measure_album(
                        ui,
                        &self.history,
                        index,
                        end,
                        width,
                        group,
                        false,
                        revealed,
                        theme,
                    );
                    measured.push(album.clone());
                    measured
                        .extend((index + 1..end).map(|_| album.hidden_after_album()));
                    index = end;
                } else {
                    measured.push(Bubble::measure(
                        ui,
                        &self.history,
                        index,
                        width,
                        group,
                        false,
                        revealed.contains(&(row.peer_id, row.id)),
                        theme,
                    ));
                    index += 1;
                }
            }
            if full_rebuild {
                self.layout = measured;
            } else {
                self.layout.splice(..rebuild_end, measured);
            }
            self.offsets.clear();
            self.offsets.push(0.0);
            for layout in &self.layout {
                self.offsets
                    .push(self.offsets.last().unwrap() + layout.extent());
            }
        }
        if self.more {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.pending, egui::Button::new("Mensagens anteriores"))
                    .clicked()
                {
                    self.page(self.history.first().map(|row| row.id));
                }
                if self.pending {
                    ui.spinner();
                }
            });
        }
        let total = *self.offsets.last().unwrap();
        let viewport_height = ui.available_height();
        let lift = (viewport_height - total).max(0.0);
        ui.add_space(lift);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(self.peer)
            .auto_shrink([false; 2]);
        let scroll_target = self
            .scroll_to_message
            .take()
            .filter(|(peer, _)| Some(*peer) == self.peer);
        if let Some((_, id)) = scroll_target
            && let Ok(index) = self.history.binary_search_by_key(&id, |row| row.id)
        {
            let center = self.offsets[index] + self.layout[index].height * 0.5;
            scroll = scroll.vertical_scroll_offset((center - viewport_height * 0.5).max(0.0));
            self.at_bottom = false;
        } else if self.at_bottom {
            scroll = scroll.vertical_scroll_offset((total - ui.available_height()).max(0.0));
            self.at_bottom = false;
        } else if let Some((index, fraction)) = resize_anchor {
            let from = self.offsets[index];
            let to = self.offsets[index + 1];
            scroll = scroll.vertical_scroll_offset(from + fraction * (to - from));
        } else if self.prepend > 0 {
            scroll = scroll.vertical_scroll_offset(self.previous_top + self.offsets[self.prepend]);
        }
        self.prepend = 0;
        let mut jump_to_reply = None;
        scroll.show_viewport(ui, |ui, viewport| {
            self.previous_top = viewport.min.y;
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), total), egui::Sense::hover());
            let visible = visible(&self.offsets, viewport.min.y, viewport.max.y);
            #[cfg(target_os = "linux")]
            {
                let mut animation_end = visible.end;
                for index in visible.clone() {
                    animation_end = animation_end.max(album_end(&self.history, index));
                }
                self.animate(ui.ctx(), visible.start..animation_end);
            }
            let mut interaction_targets = Vec::new();
            for layout_index in visible {
                let bubble = &self.layout[layout_index];
                if bubble.is_hidden() {
                    continue;
                }
                let grouped_end = album_end(&self.history, layout_index);
                let row = &self.history[layout_index];
                let mut album_images = if grouped_end > layout_index + 1 {
                    self.history[layout_index..grouped_end]
                        .iter()
                        .map(|row| self.pictures.get(&self.request, row).cloned())
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                #[cfg(target_os = "linux")]
                if grouped_end > layout_index + 1 {
                    for (row, image) in self.history[layout_index..grouped_end]
                        .iter()
                        .zip(&mut album_images)
                    {
                        *image = self
                            .playing
                            .as_ref()
                            .filter(|(key, _)| *key == (row.peer_id, row.id))
                            .and_then(|(_, player)| player.texture.as_ref().cloned())
                            .or_else(|| image.take());
                    }
                }
                let image = if grouped_end > layout_index + 1 {
                    album_images.first().and_then(Option::as_ref)
                } else {
                    let image = (bubble.media > 0.0)
                        .then(|| self.pictures.get(&self.request, row))
                        .flatten();
                    #[cfg(target_os = "linux")]
                    let image = self
                        .playing
                        .as_ref()
                        .filter(|(key, _)| *key == (row.peer_id, row.id))
                        .and_then(|(_, player)| player.texture.as_ref())
                        .or(image);
                    image
                };
                let output = bubble.paint(
                    ui,
                    rect,
                    rect.top() + self.offsets[layout_index],
                    row,
                    image,
                    None,
                    read_outbox,
                    0.0,
                    theme,
                    (grouped_end > layout_index + 1)
                        .then_some((&self.history[layout_index..grouped_end], &album_images)),
                );
                let mut targets = if grouped_end > layout_index + 1 {
                    let caption_index = bubble
                        .album_caption_index()
                        .unwrap_or(layout_index);
                    output
                        .media_cells
                        .iter()
                        .enumerate()
                        .map(|(offset, (cell, _))| {
                            let target_index = layout_index + offset;
                            let mut target = output.clone();
                            target.bounds = *cell;
                            target.media_rect = Some(*cell);
                            target.media_cells.clear();
                            if target_index != layout_index {
                                target.reply_rect = None;
                                target.reactions.clear();
                                target.buttons.clear();
                            }
                            if target_index != caption_index {
                                target.body_rect = None;
                                target.links.clear();
                            }
                            (target_index, target)
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![(layout_index, output)]
                };
                #[cfg(target_os = "linux")]
                for (target_index, target) in &mut targets {
                    let target_row = &self.history[*target_index];
                    if target_row.kind != "video" || !target_row.playable {
                        continue;
                    }
                    let Some(media_rect) = target.media_rect else {
                        continue;
                    };
                    target.video_controls_rect = Some(video_controls_rect(media_rect));
                }
                let has_spoiler = bubble.has_spoiler;
                interaction_targets.extend(
                    targets.into_iter().map(|(index, output)| (index, output, has_spoiler)),
                );
            }
            'targets: for (index, output, has_spoiler) in interaction_targets {
                let row = &self.history[index];
                let bounds = output.bounds;
                let key = (row.peer_id, row.id);
                let bubble_response = self.selection.is_empty().then(|| {
                    ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click())
                });
                if self
                    .reply_highlight
                    .is_some_and(|(highlighted, expires)| {
                        highlighted == key && expires > Instant::now()
                    })
                {
                    ui.painter().rect_filled(
                        bounds,
                        10,
                        colors.accent.gamma_multiply(0.12),
                    );
                    ui.painter().rect_stroke(
                        bounds,
                        10,
                        egui::Stroke::new(1.5, colors.accent.gamma_multiply(0.75)),
                        egui::StrokeKind::Inside,
                    );
                }
                if let (Some(reply_rect), Some(reply_id)) = (output.reply_rect, row.reply_to_id)
                    && appearance::on_hover_text(
                        ui.interact(
                            reply_rect,
                            ui.scope_id().with((key, "reply")),
                            egui::Sense::click(),
                        ),
                        "Ir para a mensagem respondida",
                    )
                        .clicked()
                {
                    if let Ok(target) = self.history.binary_search_by_key(&reply_id, |item| item.id)
                    {
                        ui.scroll_to_rect(
                            Rect::from_min_size(
                                pos2(rect.left(), rect.top() + self.offsets[target]),
                                vec2(rect.width(), self.layout[target].height),
                            ),
                            Some(egui::Align::Center),
                        );
                        self.reply_highlight = Some((
                            (self.history[target].peer_id, self.history[target].id),
                            Instant::now() + REPLY_JUMP_HIGHLIGHT_FOR,
                        ));
                        ui.ctx().request_repaint();
                        ui.ctx().request_repaint_after(REPLY_JUMP_HIGHLIGHT_FOR);
                    } else {
                        jump_to_reply = Some((key.0, reply_id));
                    }
                }
                if has_spoiler
                    && !self.revealed_spoilers.contains(&key)
                    && output.body_rect.is_some_and(|body| {
                        ui.interact(
                            body,
                            ui.scope_id().with((key, "spoiler")),
                            egui::Sense::click(),
                        )
                            .clicked()
                    })
                {
                    self.revealed_spoilers.insert(key);
                    self.layout.clear();
                    break 'targets;
                }
                for (link_index, (link_rect, url)) in output.links.iter().enumerate() {
                    if ui
                        .interact(
                            *link_rect,
                            ui.scope_id().with((key, "link", link_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                for (reaction_index, (reaction_rect, emoji)) in output.reactions.iter().enumerate()
                {
                    if ui
                        .interact(
                            *reaction_rect,
                            ui.scope_id().with((key, "reaction", reaction_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                        && self.connected
                    {
                        let selected = row
                            .reactions
                            .iter()
                            .any(|reaction| reaction.mine && reaction.emoji == *emoji);
                        let _ = self.request.send(Request::React {
                            peer: key.0,
                            id: key.1,
                            emoji: if selected {
                                String::new()
                            } else {
                                emoji.clone()
                            },
                        });
                    }
                }
                for (button_index, (button_rect, button)) in output.buttons.iter().enumerate() {
                    if !ui
                        .interact(
                            *button_rect,
                            ui.scope_id().with((key, "inline-button", button_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                    {
                        continue;
                    }
                    match button.kind.as_str() {
                        "url"
                            if button.value.starts_with("https://")
                            || button.value.starts_with("http://") =>
                        {
                            ui.ctx()
                                .open_url(egui::OpenUrl::new_tab(button.value.clone()));
                        }
                        "copy" => ui.ctx().copy_text(button.value.clone()),
                        "callback" if self.connected => {
                            let _ = self.request.send(Request::PressButton {
                                peer: key.0,
                                id: key.1,
                                data: button.value.clone(),
                            });
                        }
                        _ => {}
                    }
                }
                let response = ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click());
                #[cfg(target_os = "linux")]
                if row.kind == "video"
                    && row.playable
                    && let Some(media_rect) = output.media_rect
                {
                    let playback = self
                        .playing
                        .as_mut()
                        .filter(|(playing, _)| *playing == key)
                        .map(|(_, playback)| playback);
                    if draw_video_controls(
                        ui,
                        media_rect,
                        key,
                        row.duration,
                        playback,
                        &mut self.video_speed,
                    ) {
                        self.manual_clip = Some(key);
                    }
                }
                if !self.selection.is_empty() {
                    if self.selection.contains(&row.id) {
                        ui.painter()
                            .rect_filled(bounds, 10, colors.accent.gamma_multiply(0.2));
                        ui.painter().rect_stroke(
                            bounds,
                            10,
                            egui::Stroke::new(2.0, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if response.clicked() && !self.selection.remove(&row.id) {
                        self.selection.insert(row.id);
                    }
                    continue;
                }
                let response = bubble_response.unwrap_or_else(|| {
                    ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click())
                });
                if self.selection.is_empty()
                    && viewable_media(row)
                    && response.clicked()
                    && output.media_rect.is_some_and(|media_rect| {
                        ui.input(|input| {
                            input
                                .pointer
                                .interact_pos()
                                .is_some_and(|pointer| {
                                    media_rect.contains(pointer)
                                        && !output
                                            .video_controls_rect
                                            .is_some_and(|controls| controls.contains(pointer))
                                })
                        })
                    })
                {
                    self.media_viewer = Some(key);
                }
                if self.connected {
                    let options = photo_menu::Options {
                        reply: can_post,
                        edit: row.outgoing && row.kind == "text" && row.entities.is_empty(),
                        pin: true,
                        export: image_message(row) && row.playable && !self.exporting_photo,
                        copy_image: image_message(row) && row.playable,
                        link: channel_peer(row.peer_id),
                        open_url: row.web.as_ref().is_some_and(|web| {
                            web.url.starts_with("https://") || web.url.starts_with("http://")
                        }),
                        forward: true,
                        report: !row.outgoing && can_report,
                        select: true,
                        copy_text: !row.text.is_empty(),
                        copy_label: "Copiar texto",
                        delete: row.outgoing || can_post || !channel_peer(row.peer_id),
                        reactions: self
                            .photo_reactions
                            .get(&row.peer_id)
                            .map_or(&[], Vec::as_slice),
                        mine: &row.reactions,
                    };
                    if let Some(action) = photo_menu::show(&response, options) {
                        self.photo_action(index, action, ui.ctx());
                    }
                    if response.secondary_clicked() {
                        self.load_photo_reactions(key.0);
                    }
                    continue;
                }
                let web_url = row
                    .web
                    .as_ref()
                    .map(|web| web.url.as_str())
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
                response.context_menu(|ui| {
                    if ui.button("Selecionar").clicked() {
                        self.selection.insert(row.id);
                        ui.close();
                    }
                    if !row.text.is_empty() && ui.button("Copiar texto").clicked() {
                        ui.ctx()
                            .copy_text(chats::mask_spoilers(&row.text, &row.entities).into_owned());
                        ui.close();
                    }
                    if let Some(url) = web_url
                        && ui.button("Abrir link").clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        ui.close();
                    }
                });
            }

        });
        if let Some((peer, id)) = jump_to_reply {
            self.navigate_to_message(peer, id, ui.ctx());
        }
    }
}

fn visible(offsets: &[f32], top: f32, bottom: f32) -> std::ops::Range<usize> {
    let last = offsets.len() - 1;
    let start = offsets
        .partition_point(|offset| *offset <= top)
        .saturating_sub(1)
        .min(last);
    let end = offsets.partition_point(|offset| *offset < bottom).min(last);
    start..end
}

impl eframe::App for CacheChat {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.window_position_checked {
            crate::layout::restore_visible_window(ctx, frame);
            self.window_position_checked = true;
        }
        if let Some(watcher) = &mut self.dev_style {
            watcher.poll(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.receive(ui.ctx());
        if self
            .reply_highlight
            .is_some_and(|(_, expires)| expires <= Instant::now())
        {
            self.reply_highlight = None;
        }
        if self.locked {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.heading("Perfil protegido");
                ui.label("Abra este perfil no cliente Oxigram.");
            });
            self.update_window_title(ui.ctx());
            return;
        }
        let can_use_chat_shortcut = !self.search_open
            && !self.global_search_open
            && !self.shortcuts_open
            && !self.drawer_open
            && !self.confirm_logout
            && self.media_viewer.is_none()
            && self.profile_photo_viewer.is_none()
            && self.report.is_none()
            && self.confirm_delete.is_none()
            && self.forward.is_none()
            && self.selection.is_empty();
        let stash_message = can_use_chat_shortcut
            && self.can_stash_message()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::S));
        if stash_message {
            self.stash_message();
        }
        let can_use_global_shortcut = can_use_chat_shortcut && !ui.ctx().text_edit_focused();
        let quit_window = can_use_global_shortcut
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Q));
        let minimize_window = can_use_global_shortcut
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::M));
        let close_window = can_use_global_shortcut
            && (ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::W))
                || ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::F4)));
        if quit_window || close_window {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if minimize_window {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            return;
        }
        let mark_read = can_use_global_shortcut
            && self.peer.is_some()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::R));
        if mark_read && let Some(peer) = self.peer {
            self.mark_read(peer);
        }
        let show_chat_menu = can_use_global_shortcut
            && self.peer.is_some()
            && ui.input_mut(|input| {
                let ctrl_backslash = egui::Modifiers::CTRL;
                if input.consume_key(ctrl_backslash, egui::Key::Backslash)
                    || input.consume_key(ctrl_backslash, egui::Key::IntlBackslash)
                {
                    return true;
                }

                let is_physical_backslash = |event: &egui::Event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            physical_key: Some(egui::Key::Backslash),
                            modifiers,
                            pressed: true,
                            ..
                        } if modifiers.matches_logically(ctrl_backslash)
                    )
                };
                let pressed = input.events.iter().any(is_physical_backslash);
                if pressed {
                    input.events.retain(|event| !is_physical_backslash(event));
                }
                pressed
            });
        if show_chat_menu {
            self.chat_menu_open = !self.chat_menu_open;
        }
        let show_contacts = can_use_global_shortcut
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::J));
        if show_contacts {
            self.open_contacts();
        }
        let previous_folder = can_use_global_shortcut
            && !self.folders.is_empty()
            && ui.input_mut(|input| {
                input.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                    egui::Key::ArrowUp,
                )
            });
        let next_folder = can_use_global_shortcut
            && !self.folders.is_empty()
            && ui.input_mut(|input| {
                input.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                    egui::Key::ArrowDown,
                )
            });
        if previous_folder {
            self.navigate_folder(-1);
        } else if next_folder {
            self.navigate_folder(1);
        }
        let number_shortcut = if can_use_global_shortcut {
            [
                (egui::Key::Num0, 0),
                (egui::Key::Num1, 1),
                (egui::Key::Num2, 2),
                (egui::Key::Num3, 3),
                (egui::Key::Num4, 4),
                (egui::Key::Num5, 5),
                (egui::Key::Num6, 6),
                (egui::Key::Num7, 7),
                (egui::Key::Num8, 8),
                (egui::Key::Num9, 9),
            ]
            .into_iter()
            .find_map(|(key, number)| {
                ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, key))
                    .then_some(number)
            })
        } else {
            None
        };
        if let Some(number) = number_shortcut {
            if number == 9 {
                self.open_archived_chats();
            } else {
                self.open_shortcut_chat(number);
            }
        }
        let open_search =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::F));
        if open_search {
            self.enter_global_search();
        }
        let can_navigate_chat = !self.search_open
            && !self.shortcuts_open
            && self.media_viewer.is_none()
            && self.profile_photo_viewer.is_none()
            && self.report.is_none()
            && self.confirm_delete.is_none()
            && self.forward.is_none()
            && !ui.ctx().text_edit_focused();
        let previous_chat = can_navigate_chat
            && (ui.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowUp))
                || ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::CTRL, egui::Key::PageUp)
                }));
        let next_chat = can_navigate_chat
            && (ui.input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown))
                || ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::CTRL, egui::Key::PageDown)
                }));
        let first_chat = can_navigate_chat
            && ui.input_mut(|input| {
                input.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::ALT,
                    egui::Key::Home,
                )
            });
        let last_chat = can_navigate_chat
            && ui.input_mut(|input| {
                input.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::ALT,
                    egui::Key::End,
                )
            });
        if first_chat {
            self.navigate_chat_to_edge(false);
        } else if last_chat {
            self.navigate_chat_to_edge(true);
        } else if previous_chat {
            self.navigate_chat(-1);
        } else if next_chat {
            self.navigate_chat(1);
        }
        let theme = crate::dev_style::current(ui.ctx());
        let width = ui.available_width();
        let info_panel_id = ui.make_persistent_id("chat-info");
        let info_width = egui::PanelState::load(ui.ctx(), info_panel_id)
            .map(|state| state.size().x)
            .unwrap_or(theme.metrics.info_panel_width)
            .clamp(crate::layout::MIN_INFO_WIDTH, 392.0);
        let can_open_info = crate::layout::Columns::for_width(width, true, info_width)
            == crate::layout::Columns::Big;
        let toggle_info =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::CloseBracket));
        if toggle_info && self.peer.is_some() {
            if can_open_info {
                self.info_open = !self.info_open;
            } else {
                self.notify("Amplie a janela para mostrar Informações.");
            }
        }
        let columns = crate::layout::Columns::for_width(width, self.info_open, info_width);
        match columns {
            crate::layout::Columns::Small => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme.colors.window_bg))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if self.global_search_open {
                            self.global_search_surface(ui);
                        } else if self.peer.is_some() {
                            self.show_conversation(ui, true, false);
                        } else {
                            self.chats(ui);
                        }
                    });
            }
            crate::layout::Columns::Medium | crate::layout::Columns::Big => {
                let show_info =
                    columns == crate::layout::Columns::Big && self.info_open && self.peer.is_some();
                let sidebar_cap = (width
                    - crate::layout::MIN_HISTORY_WIDTH
                    - if show_info { info_width } else { 0.0 })
                .max(crate::layout::MIN_DIALOG_WIDTH);
        egui::Panel::left("chat-list")
                    .default_size(theme.metrics.sidebar_default_width.min(sidebar_cap))
                    .size_range(crate::layout::MIN_DIALOG_WIDTH..=sidebar_cap)
            .resizable(true)
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if self.global_search_open {
                    self.global_search_surface(ui);
                } else {
                    self.chats(ui);
                }
            });
                if show_info {
                    egui::Panel::right("chat-info")
                        .default_size(info_width)
                        .size_range(crate::layout::MIN_INFO_WIDTH..=392.0)
                        .resizable(true)
                        .frame(egui::Frame::new().fill(theme.colors.window_bg))
                        .show(ui, |ui| self.info_panel(ui));
                }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.history_bg))
                    .show(ui, |ui| self.show_conversation(ui, false, can_open_info));
            }
        }
        self.action_windows(ui.ctx());
        self.navigation_drawer(ui.ctx());
        self.logout_confirmation(ui.ctx());
        if let Some((message, expires)) = self.notice.as_ref() {
            if let Some(remaining) = expires.checked_duration_since(Instant::now()) {
                ui.ctx().request_repaint_after(remaining);
                egui::Area::new(egui::Id::unique("photo_action_feedback"))
                    .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -72.0))
                    .interactable(false)
                    .order(egui::Order::Foreground)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(theme.colors.input_bg)
                            .corner_radius(8)
                            .inner_margin(10)
                            .show(ui, |ui| {
                                ui.label(message);
                            });
                    });
            } else {
                self.notice = None;
            }
        }
        self.update_window_title(ui.ctx());
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(
            storage,
            crate::layout::PREFERENCES_KEY,
            &crate::layout::Preferences {
                info_open: self.info_open,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reader_is_read_only_and_respects_the_profile_lock() {
        let temp = tempfile::tempdir().unwrap();
        let profile = Profile {
            config: temp.path().to_owned(),
            data: temp.path().to_owned(),
            media: temp.path().join("media"),
        };
        {
            let db = oxigram_core::store::open(profile.data.join("oxigram.db")).unwrap();
            let db = db.lock().unwrap();
            db.execute(
                "INSERT INTO dialogs (peer_id, kind, title, last_text, last_date, last_outgoing, unread, pinned, archived, read_outbox, unread_reactions, last_id, muted, contact, bot, position)
                 VALUES (42, 'user', 'Conversa de teste', 'Olá', 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
                [],
            ).unwrap();
        }
        let reader = profile.open().unwrap();
        let dialogs = chats::load_dialogs(&reader).unwrap();
        assert_eq!(dialogs[0].id, 42);
        assert!(reader.execute("DELETE FROM dialogs", []).is_err());
        std::fs::write(profile.config.join(oxigram_core::vault::FILE_NAME), []).unwrap();
        assert!(profile.open().is_err());
    }

    #[test]
    fn virtual_history_selects_intersecting_bubbles() {
        let offsets = [0.0, 36.0, 121.0, 190.0];
        assert_eq!(visible(&offsets, 36.0, 121.0), 1..2);
        assert_eq!(visible(&offsets, 20.0, 130.0), 0..3);
        assert!(visible(&offsets, 190.0, 200.0).is_empty());
    }
}
