// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llimprocessing.cpp, newview/llimview.cpp, newview/llviewermessage.cpp,
//   newview/llfloaterimnearbychat.cpp, newview/llagent.cpp,
//   newview/llfloaterpay.cpp, newview/llfloaterpay.h
//     Copyright (C) 2001-2018, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! The session as the terminal sees it: network events in, key presses in,
//! commands out. No drawing (`ui.rs`) and no I/O (`main.rs`), so that the
//! whole state machine runs in tests.
//!
//! Chat routing follows LLFloaterIMNearbyChat::sendChat (`/N` channels,
//! whisper / shout, emotes), the IM dispatch follows
//! LLIMProcessing::processNewMessage, and away follows LLAgent::setAFK
//! (ANIM_AGENT_AWAY and AGENT_CONTROL_AWAY).

use crate::ao::Ao;
use crate::chat_log;
use crate::commands::{self, Cmd, Needs};
use crate::composer;
use crate::config::{Config, Keymap};
use crate::dialogs::{self, Answer, Kind, Queue, TEXTBOX_MAGIC, im};
use crate::friends::Friends;
use crate::inventory::{self, Inventory};
use crate::outfit::{self, Outfit};
use crate::rlva::{Effect, Rlva};
use crate::world::{self, BufferKind, Line, LineKind, SpeakerFmt, World, clock};
use aurora_i18n::tr;
use aurora_net::{
    AGENT_STATE_TYPING, AgentControls, ChatMessage, ChatSourceType, ChatType, InstantMessage, LoginResponse, NetCommand, NetEvent,
    RegionHandle, SessionMethod, control,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use glam::{Quat, Vec3};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// ANIM_AGENT_AWAY (llanimationstates.cpp).
const AWAY_ANIM: Uuid = Uuid::from_u128(0xfd037134_85d4_f241_72c6_4f42164fedee);
const FT_NOTECARD: i32 = 7;
const AT_NOTECARD: i32 = 7;
/// LLAgent's typing stop: no key for this long ends the typing animation.
const TYPING_IDLE: Duration = Duration::from_secs(5);
/// How often unnamed sit targets are asked for their names, and how many
/// at once: a handful of RequestObjectPropertiesFamily, never a flood.
const PROPS_EVERY: Duration = Duration::from_secs(1);
const PROPS_BATCH: usize = 8;
/// People one can teleport in front of: shout range.
const GO_RANGE: f64 = 100.0;
const WALK_RANGE: f64 = 100.0;
const WALK_TICK: Duration = Duration::from_millis(100);
const WALK_STALL: Duration = Duration::from_secs(3);
const WALK_LIMIT: Duration = Duration::from_secs(120);
/// A prompt does not open over a sentence being typed, nor right after a key.
const PROMPT_QUIET: Duration = Duration::from_secs(2);
const QUIT_WAIT: Duration = Duration::from_secs(5);
const PAGE: usize = 10;
/// PAY_BUTTON_DEFAULT_0..3 (lllslconstants.h).
pub const PAY_QUICK_AMOUNTS: [i32; 4] = [1, 5, 10, 20];
/// max_length_bytes of floater_pay.xml's amount and payment_message fields.
const PAY_AMOUNT_DIGITS: usize = 9;
const PAY_MESSAGE_BYTES: usize = 127;
/// How long the Pay modal waits for the server before showing sent.
const PAY_ANSWER_WAIT: Duration = Duration::from_secs(15);
/// How long a balance +/- flash stays beside the header balance.
const BALANCE_DELTA_TTL: Duration = Duration::from_secs(6);
/// Transaction ids remembered (process_money_balance_reply's MAX_LOOKBACK).
const MAX_RECENT_TRANSACTIONS: usize = 30;

/// The vim keymap's modes. The default keymap never leaves `Insert`: the
/// composer always takes typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Insert,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Chat,
    Sidebar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Radar,
    Friends,
    /// Places to sit, people to stand in front of, and the AO sets.
    Go,
}

/// What a sidebar row acts on. The selection follows the row's target,
/// not its position: a list re-sorted as people move never turns Enter
/// onto something other than what was read out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Avatar(Uuid),
    Friend(Uuid),
    Sit(Uuid),
    Person(Uuid),
    AoSet(usize),
}

/// LLAgent::autoPilot's ground movement, without flight or terrain guessing.
/// A fixed destination prevents a moving resident from leading us indefinitely.
struct Walk {
    position: Vec3,
    look_at: Vec3,
    best_distance: f32,
    started: Instant,
    progress: Instant,
    next: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Outfits,
    Buffers,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Outfit(Uuid),
    Landmark(Uuid),
    Home,
    AoSet(usize),
    Group(Uuid),
    Notecard(Uuid),
    Buffer(usize),
    Command(Cmd),
    Person(Uuid),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub kind: &'static str,
    pub label: String,
    /// What it does, searched like the label and shown after it.
    pub hint: String,
    pub action: Action,
}

/// What can be done to a person, from a sidebar row, the palette or Inspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonAct {
    Inspect,
    Im,
    Pay,
    Walk,
    TeleportTo,
    OfferTp,
    RequestTp,
}

impl PersonAct {
    /// The key that picks it inside the open menu and Inspect.
    pub fn key(self) -> char {
        match self {
            Self::Inspect => 'i',
            Self::Im => 'm',
            Self::Pay => 'p',
            Self::Walk => 'w',
            Self::TeleportTo => 'g',
            Self::OfferTp => 't',
            Self::RequestTp => 'r',
        }
    }

    /// `$` and `T` are the older Pay and Request TP keys of the sidebar.
    pub fn from_key(c: char) -> Option<Self> {
        [
            Self::Inspect,
            Self::Im,
            Self::Pay,
            Self::Walk,
            Self::TeleportTo,
            Self::OfferTp,
            Self::RequestTp,
        ]
        .into_iter()
        .find(|a| a.key() == c)
        .or(match c {
            '$' => Some(Self::Pay),
            'T' => Some(Self::RequestTp),
            _ => None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Inspect => tr!("tui-tab-inspect"),
            Self::Im => tr!("tui-action-im"),
            Self::Pay => tr!("tui-action-pay"),
            Self::Walk => tr!("tui-action-walk"),
            Self::TeleportTo => tr!("tui-action-teleport"),
            Self::OfferTp => tr!("tui-action-offer"),
            Self::RequestTp => tr!("tui-action-request"),
        }
    }
}

/// The live `/command` menu above the composer: which row is chosen, and
/// whether Esc put it away for the line as it stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandMenu {
    /// The word being typed, to put the choice back on the first row when it changes.
    prefix: String,
    /// The line Esc put the menu away for.
    text: String,
    pub selected: usize,
    dismissed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayField {
    Amount,
    Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayStage {
    Edit,
    Confirm(i32),
    Sending { amount: i32, since: Instant },
    Sent { amount: i32, balance: Option<i32> },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayOverlay {
    pub to: Uuid,
    pub amount: String,
    pub message: String,
    pub field: PayField,
    pub stage: PayStage,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    None,
    Dialog {
        id: u64,
        text: String,
    },
    Palette {
        query: String,
        selected: usize,
        filter: Filter,
    },
    Notecard {
        title: String,
        text: String,
        scroll: usize,
    },
    Inspect {
        scroll: usize,
    },
    Pay(PayOverlay),
    /// What can be done to `target`; the first item is what Enter does.
    Actions {
        target: Uuid,
        items: Vec<PersonAct>,
        selected: usize,
    },
    Help {
        scroll: usize,
    },
}

/// Format an L$ amount as `L$ 1,250` using the active locale's currency and grouping.
pub fn format_lindens(amount: i32) -> String {
    format!("{} {}", aurora_i18n::currency(), aurora_i18n::integer(i64::from(amount.max(0))))
}

/// The command name of a line that starts with `/` (`rest` is what follows
/// it), or `None` when the line is chat: a channel (`/3`), `//`, `/w`, `/s`
/// and `/me`, or a slash that is not followed by a name.
pub fn command_word(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    let word = &rest[..end];
    if !word.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    if matches!(word.to_ascii_lowercase().as_str(), "w" | "s" | "me") {
        return None;
    }
    // `/home!` or `/me'` is somebody talking, not a command.
    if rest[end..].chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    Some(word)
}

/// Positive integer amount typed in the Pay modal (LLFloaterPay::onKeystroke).
pub fn parse_pay_amount(text: &str) -> Option<i32> {
    text.trim().parse::<i32>().ok().filter(|v| *v > 0)
}

/// How a line typed in Local is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub channel: i32,
    pub chat_type: ChatType,
    pub emote: bool,
    /// The text without `/me ` when `emote`.
    pub body: String,
}

/// LLFloaterIMNearbyChat::stripChannelNumber and the whisper / shout
/// prefixes, plus the sidekick's `:` emote and `//` repeat shorthands.
pub fn plan_local(text: &str, last_channel: i32) -> Result<Planned, String> {
    let mut chat_type = ChatType::Normal;
    let mut channel = 0;
    let mut rest = text;
    if let Some(r) = rest.strip_prefix("::") {
        return Ok(Planned {
            channel,
            chat_type,
            emote: false,
            body: format!(":{r}"),
        });
    }
    if let Some(r) = rest.strip_prefix(':') {
        return Ok(Planned {
            channel,
            chat_type,
            emote: true,
            body: r.trim_start().to_owned(),
        });
    }
    if let Some(r) = rest.strip_prefix("//") {
        if last_channel == 0 {
            return Err(tr!("tui-no-last-channel").to_owned());
        }
        channel = last_channel;
        rest = r.trim_start();
    } else if let Some(r) = rest.strip_prefix("/w ") {
        chat_type = ChatType::Whisper;
        rest = r;
    } else if let Some(r) = rest.strip_prefix("/s ") {
        chat_type = ChatType::Shout;
        rest = r;
    } else if let Some(r) = rest.strip_prefix('/') {
        let digits = r.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(r.len());
        if digits > 0
            && let Ok(n) = r[..digits].parse::<i32>()
        {
            channel = n;
            rest = r[digits..].trim_start();
        }
    }
    if channel == 0
        && let Some(r) = rest.strip_prefix("/me ").or_else(|| rest.strip_prefix("/me'"))
    {
        let body = if rest.starts_with("/me'") { format!("'{r}") } else { r.to_owned() };
        return Ok(Planned {
            channel,
            chat_type,
            emote: true,
            body,
        });
    }
    Ok(Planned {
        channel,
        chat_type,
        emote: false,
        body: rest.to_owned(),
    })
}

/// LLIMModel::computeSessionID for a one-to-one IM.
pub fn p2p_session(a: Uuid, b: Uuid) -> Uuid {
    let (a, b) = (a.as_u128(), b.as_u128());
    Uuid::from_u128(a ^ b)
}

/// Case-insensitive subsequence match; lower is better.
pub fn fuzzy(query: &str, label: &str) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    let label: Vec<char> = label.to_lowercase().chars().collect();
    let mut pos = 0;
    let mut first = None;
    let mut gaps = 0;
    for q in query.to_lowercase().chars() {
        let found = label[pos..].iter().position(|c| *c == q)?;
        gaps += found;
        first.get_or_insert(pos + found);
        pos += found + 1;
    }
    Some(first.unwrap_or(0) * 4 + gaps)
}

/// LSL permission names for a ScriptQuestion (protocol identifiers).
pub fn permission_names(questions: i32) -> String {
    const NAMES: [(i32, &str); 12] = [
        (0x2, "PERMISSION_DEBIT"),
        (0x4, "PERMISSION_TAKE_CONTROLS"),
        (0x10, "PERMISSION_TRIGGER_ANIMATION"),
        (0x20, "PERMISSION_ATTACH"),
        (0x80, "PERMISSION_CHANGE_LINKS"),
        (0x400, "PERMISSION_TRACK_CAMERA"),
        (0x800, "PERMISSION_CONTROL_CAMERA"),
        (0x1000, "PERMISSION_TELEPORT"),
        (0x2000, "PERMISSION_EXPERIENCE"),
        (0x4000, "PERMISSION_SILENT_ESTATE_MANAGEMENT"),
        (0x8000, "PERMISSION_OVERRIDE_ANIMATIONS"),
        (0x10000, "PERMISSION_RETURN_OBJECTS"),
    ];
    NAMES
        .iter()
        .filter(|(bit, _)| questions & bit != 0)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Default)]
struct ChatDraft {
    input: String,
    cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    history_draft: String,
    menu: CommandMenu,
}

pub struct App {
    pub world: World,
    pub inv: Inventory,
    pub ao: Ao,
    pub outfit: Outfit,
    pub rlva: Rlva,
    pub dialogs: Queue,
    pub config: Config,
    pub mode: Mode,
    pub focus: Focus,
    pub tab: Tab,
    pub sidebar: bool,
    pub overlay: Overlay,
    pub search: Option<String>,
    pub searching: bool,
    pub current: usize,
    /// Transcript lines scrolled up from the bottom.
    pub scroll: usize,
    pub input: String,
    /// Byte index into `input`, on a char boundary.
    pub cursor: usize,
    pub composer_width: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    draft: String,
    pub menu: CommandMenu,
    drafts: HashMap<BufferKind, ChatDraft>,
    pub chat_log: Option<crossbeam_channel::Sender<chat_log::Job>>,
    pub storage_paths: Vec<String>,
    pending_logs: Vec<chat_log::Entry>,
    log_stems: HashMap<BufferKind, String>,
    log_generations: HashMap<BufferKind, u64>,
    log_models: HashMap<BufferKind, Vec<chat_log::service::message::HistoryMessage>>,
    log_histories: HashMap<BufferKind, chat_log::service::merge::History>,
    log_names: HashMap<Uuid, world::AvatarName>,
    log_region_ids: HashMap<aurora_net::RegionHandle, Uuid>,
    log_region_caps: HashMap<aurora_net::RegionHandle, (String, String)>,
    mutes: chat_log::mutes::MuteList,
    next_log_generation: u64,
    groups_loaded: bool,
    /// The system lines a command is writing right now, to repeat in the chat in front.
    echo: Option<Vec<String>>,
    pub pick: Option<Row>,
    pub inspect: Option<Uuid>,
    pub friends: Friends,
    props_at: Option<Instant>,
    pub last_channel: i32,
    pub out: Vec<NetCommand>,
    pub open_urls: Vec<String>,
    pub copy_urls: Vec<String>,
    paced: VecDeque<(Instant, NetCommand)>,
    pub bell: bool,
    pub dirty: bool,
    pub quit: bool,
    pub offline: bool,
    quitting: Option<Instant>,
    quit_armed: Option<Instant>,
    pub afk: bool,
    afk_auto: bool,
    afk_replied: HashSet<Uuid>,
    last_input: Instant,
    typing: Option<Instant>,
    im_typing: Option<(Uuid, Instant)>,
    pub ping: u32,
    pub balance: Option<i32>,
    pub balance_change: Option<(i32, Instant)>,
    last_pay_amount: i32,
    recent_transactions: VecDeque<Uuid>,
    pub groups: HashMap<Uuid, String>,
    group_queue: HashMap<Uuid, Vec<String>>,
    joined: HashSet<Uuid>,
    yaw: f32,
    walk: Option<Walk>,
    teleports: HashMap<Uuid, Vec3>,
    notecards: HashMap<Uuid, String>,
    asked_items: HashSet<Uuid>,
    inventory_regions: HashSet<RegionHandle>,
    handshake: bool,
    my_names: Vec<String>,
}

impl App {
    pub fn new(login: &LoginResponse, config: Config, rlva: bool, now: Instant) -> App {
        let agent = login.agent_id;
        let mut world = World::new(agent);
        world.list_format = config.list_names;
        world.main_region(login.region_handle());
        let skeleton = aurora_net::inventory::parse_skeleton(&login.raw["inventory-skeleton"]);
        world.set_legacy_name(agent, &login.first_name, &login.last_name);
        world.ask_name(agent);
        let mut app = App {
            world,
            inv: Inventory::new(login.inventory_root, skeleton),
            ao: Ao::new(true),
            outfit: Outfit::new(agent),
            rlva: Rlva::new(rlva || config.rlva),
            dialogs: Queue::default(),
            sidebar: config.show_sidebar,
            config,
            mode: Mode::Insert,
            focus: Focus::Chat,
            tab: Tab::Radar,
            overlay: Overlay::None,
            search: None,
            searching: false,
            current: 0,
            scroll: 0,
            input: String::new(),
            cursor: 0,
            composer_width: 78,
            history: Vec::new(),
            history_pos: None,
            draft: String::new(),
            menu: CommandMenu::default(),
            drafts: HashMap::new(),
            chat_log: None,
            storage_paths: Vec::new(),
            pending_logs: Vec::new(),
            log_stems: HashMap::new(),
            log_generations: HashMap::new(),
            log_models: HashMap::new(),
            log_histories: HashMap::new(),
            log_names: HashMap::new(),
            log_region_ids: HashMap::new(),
            log_region_caps: HashMap::new(),
            mutes: Default::default(),
            next_log_generation: 0,
            groups_loaded: false,
            echo: None,
            pick: None,
            inspect: None,
            friends: Friends::from_login(&login.raw),
            props_at: None,
            last_channel: 0,
            out: Vec::new(),
            open_urls: Vec::new(),
            copy_urls: Vec::new(),
            paced: VecDeque::new(),
            bell: false,
            dirty: true,
            quit: false,
            offline: false,
            quitting: None,
            quit_armed: None,
            afk: false,
            afk_auto: false,
            afk_replied: HashSet::new(),
            last_input: now,
            typing: None,
            im_typing: None,
            ping: 0,
            balance: None,
            balance_change: None,
            last_pay_amount: 0,
            recent_transactions: VecDeque::new(),
            groups: HashMap::new(),
            group_queue: HashMap::new(),
            joined: HashSet::new(),
            yaw: login.look_at.y.atan2(login.look_at.x),
            walk: None,
            teleports: HashMap::new(),
            notecards: HashMap::new(),
            asked_items: HashSet::new(),
            inventory_regions: HashSet::new(),
            handshake: false,
            my_names: Vec::new(),
        };
        app.mutes.reset(app.agent());
        app.refresh_my_names();
        // The sidekick only needs the agent's own region: neighbours bring
        // objects and avatars nobody can see from a terminal.
        app.out.push(NetCommand::RefuseNeighbourRegions(true));
        if !login.message.trim().is_empty() {
            app.system(login.message.trim().to_owned());
        }
        for id in app.friends.ids().collect::<Vec<_>>() {
            app.world.ask_name(id);
        }
        app.fetch_folders();
        app
    }

    pub fn agent(&self) -> Uuid {
        self.world.agent
    }

    fn system(&mut self, text: impl Into<String>) {
        let text = text.into();
        if let Some(echo) = &mut self.echo {
            echo.push(text.clone());
        }
        self.world.system(text, self.current);
        self.dirty = true;
    }

    /// Runs something the user just asked for. What it says in the System
    /// buffer is repeated in the chat they are looking at, as an IRC client
    /// answers in the active window: a refused command is never silent.
    fn answering(&mut self, run: impl FnOnce(&mut Self)) {
        if self.echo.is_some() {
            return run(self);
        }
        self.echo = Some(Vec::new());
        run(self);
        let replies = self.echo.take().unwrap_or_default();
        let front = self.current;
        if self.world.buffers[front].kind == BufferKind::System {
            return;
        }
        for text in replies {
            self.push_line(front, Self::line(String::new(), text, LineKind::System, false));
        }
    }

    pub fn url_open_failed(&mut self, url: &str, reason: &str) {
        self.system(tr!("tui-url-open-failed", url = url, reason = reason));
    }

    pub fn url_copy_failed(&mut self, reason: &str) {
        self.answering(|app| app.system(tr!("tui-url-copy-failed", reason = reason)));
    }

    pub fn chat_log_failed(&mut self) {
        self.chat_log = None;
        self.pending_logs.clear();
        self.answering(|app| app.system(tr!("tui-chat-log-failed")));
    }

    pub fn storage_status(&mut self, status: String) {
        self.answering(|app| {
            app.system(status);
            app.system(tr!("tui-paths-hint"));
        });
    }

    fn push_line(&mut self, buffer: usize, line: Line) {
        self.push_line_with_original(buffer, line, None);
    }

    fn push_line_with_original(&mut self, buffer: usize, line: Line, original: Option<(String, String)>) {
        let kind = self.world.buffers[buffer].kind;
        let raw_text = original.as_ref().map(|(_, text)| text.clone());
        let original = original.map(|(from, text)| {
            let from = if !from.is_empty() && from != chat_log::format::SYSTEM_FROM {
                line.speaker
                    .and_then(|(id, _)| self.world.names.get(&id))
                    .map(chat_log::avatar_names::transcript_name)
                    .unwrap_or(from)
            } else {
                from
            };
            (
                from,
                chat_log::format::encode_mentions(&text, |id| {
                    self.world
                        .names
                        .get(&id)
                        .map(chat_log::avatar_names::transcript_name)
                        .unwrap_or_else(|| self.world.chat_name(id))
                }),
            )
        });
        if matches!(kind, BufferKind::Im(_)) && self.chat_log.is_some() {
            use chat_log::service::message::{HistoryMessage, TimeSource};
            let now = chat_log::clock::grid_time(std::time::SystemTime::now())
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i32);
            let text = original.as_ref().map_or_else(
                || {
                    if line.kind == LineKind::Emote {
                        format!("/me{}{}", if line.text.starts_with('\'') { "" } else { " " }, line.text)
                    } else {
                        line.text.clone()
                    }
                },
                |(_, text)| text.clone(),
            );
            let after_msg_id = (line.speaker.map(|(id, _)| id) == Some(self.agent())).then(|| {
                let key = self
                    .log_histories
                    .get(&kind)
                    .map(|history| history.latest_service_key())
                    .unwrap_or_default();
                if key == Default::default() {
                    String::new()
                } else {
                    aurora_net::chat_service::format_time_uuid(&key)
                }
            });
            let model = self.log_models.entry(kind).or_default();
            model.insert(
                0,
                HistoryMessage {
                    from: original.as_ref().map_or_else(|| line.who.clone(), |(from, _)| from.clone()),
                    from_id: line.speaker.map(|(id, _)| id),
                    original_text: Some(raw_text.unwrap_or_else(|| text.clone())),
                    message: text,
                    time: line.time.clone(),
                    timestamp: Some(now),
                    log_timestamp: Some(now),
                    time_source: Some(TimeSource::Local),
                    after_msg_id,
                    ..Default::default()
                },
            );
            model.truncate(world::MAX_LINES);
        }
        if kind != BufferKind::System
            && (line.kind != LineKind::System || !line.who.is_empty() || original.is_some())
            && self.chat_log.is_some()
        {
            if self.pending_logs.len() >= 8192 {
                self.chat_log_failed();
            } else {
                self.pending_logs.push(chat_log::Entry {
                    kind,
                    stem: self.world.buffers[buffer].title.clone(),
                    line: line.clone(),
                    original,
                    time: std::time::SystemTime::now(),
                });
                self.flush_pending_logs();
            }
        }
        let focused = buffer == self.current;
        if focused && self.scroll > 0 {
            self.scroll += 1;
        }
        self.world.buffers[buffer].push(line, focused);
        self.dirty = true;
    }

    fn flush_pending_logs(&mut self) {
        self.sync_log_buffers();
        let Some(sender) = &self.chat_log else {
            return;
        };
        let mut pending = Vec::new();
        for mut entry in std::mem::take(&mut self.pending_logs) {
            let stem = self.log_stems.get(&entry.kind).cloned().or_else(|| match entry.kind {
                BufferKind::Im(id) => self
                    .world
                    .names
                    .get(&id)
                    .map(|name| name.transcript_stem())
                    .filter(|name| !name.is_empty()),
                BufferKind::Session(id) => self.groups.get(&id).map(|name| chat_log::names::group(name)),
                _ => None,
            });
            if let Some(stem) = stem {
                entry.stem = stem;
                let _ = sender.send(chat_log::Job::Append(entry));
            } else {
                pending.push(entry);
            }
        }
        self.pending_logs = pending;
    }

    pub fn sync_log_buffers(&mut self) {
        let Some(sender) = &self.chat_log else {
            return;
        };
        for (&id, name) in &self.world.names {
            if self.log_names.get(&id) != Some(name) {
                let _ = sender.send(chat_log::Job::Name { id, name: name.clone() });
                self.log_names.insert(id, name.clone());
            }
        }
        for buffer in &self.world.buffers {
            if self.log_stems.contains_key(&buffer.kind) {
                continue;
            }
            let stem = match buffer.kind {
                BufferKind::Local => Some(chat_log::names::NEARBY.to_owned()),
                BufferKind::Im(id) => self
                    .world
                    .names
                    .get(&id)
                    .map(|name| name.transcript_stem())
                    .filter(|name| !name.trim().is_empty()),
                BufferKind::Session(id) => self.groups.get(&id).map(|name| chat_log::names::group(name)).or_else(|| {
                    (self.groups_loaded && !buffer.title.is_empty())
                        .then(|| chat_log::names::conference_invited(&buffer.title, std::time::SystemTime::now(), &id))
                }),
                BufferKind::System => None,
            };
            if let Some(stem) = stem {
                let (participant, session, conversation_kind, name) = match buffer.kind {
                    BufferKind::Im(id) => (
                        id,
                        p2p_session(self.agent(), id),
                        chat_log::conversations::Kind::Private,
                        self.world
                            .names
                            .get(&id)
                            .map(chat_log::avatar_names::transcript_name)
                            .unwrap_or_else(|| self.world.chat_name(id)),
                    ),
                    BufferKind::Session(id) => (
                        id,
                        id,
                        if self.groups.contains_key(&id) {
                            chat_log::conversations::Kind::Group
                        } else {
                            chat_log::conversations::Kind::Conference
                        },
                        buffer.title.clone(),
                    ),
                    _ => (Uuid::nil(), Uuid::nil(), chat_log::conversations::Kind::Private, String::new()),
                };
                if !session.is_nil() {
                    let _ = sender.send(chat_log::Job::Conversation(chat_log::conversations::Conversation {
                        time: chat_log::conversations::now(),
                        kind: conversation_kind,
                        name,
                        history_file: stem.clone(),
                        session,
                        participant,
                        offline: false,
                    }));
                }
                self.next_log_generation = self.next_log_generation.wrapping_add(1);
                let generation = self.next_log_generation;
                let _ = sender.send(chat_log::Job::Load {
                    kind: buffer.kind,
                    stem: stem.clone(),
                    generation,
                });
                self.log_stems.insert(buffer.kind, stem);
                self.log_generations.insert(buffer.kind, generation);
            }
        }
    }

    pub fn restore_chat_history(&mut self, loaded: chat_log::Loaded) {
        if self.log_generations.get(&loaded.kind) != Some(&loaded.generation) {
            return;
        }
        let Some(index) = self.world.find(loaded.kind) else {
            return;
        };
        if let Some(history) = loaded.direct {
            use chat_log::service::merge::replace_history;
            let model = self.log_models.entry(loaded.kind).or_default();
            let live: Vec<_> = model
                .iter()
                .filter(|m| !m.is_history)
                .flat_map(|row| {
                    let parts = if row.from_id == Some(self.world.agent) {
                        aurora_net::message_split::message_parts(row.original_text.as_deref().unwrap_or(&row.message))
                    } else {
                        Vec::new()
                    };
                    if parts.len() <= 1 {
                        return vec![row.clone()];
                    }
                    // Match every wire packet, but retain the single full-length live echo.
                    parts
                        .into_iter()
                        .enumerate()
                        .map(|(index, part)| {
                            let mut capture = row.clone();
                            if index > 0 {
                                capture.message = part.to_owned();
                            }
                            capture.original_text = Some(part.to_owned());
                            capture
                        })
                        .collect()
                })
                .collect();
            let view = self.log_histories.entry(loaded.kind).or_default();
            view.set_loaded(history);
            let historical = view.compose(&[], &live, chat_log::chat_service::stitch::SESSION_LIMIT, true);
            if !replace_history(model, &historical, true) {
                return;
            }
            model.truncate(world::MAX_LINES);
            let peer = match loaded.kind {
                BufferKind::Im(id) => Some(id),
                _ => None,
            };
            let agent = self.world.agent;
            let lines = model
                .iter()
                .rev()
                .map(|row| {
                    let (who, body, system) = match chat_log::chat_service::offers::present(row, agent, peer) {
                        Some(chat_log::chat_service::offers::Presented::Notice(text)) => {
                            (chat_log::format::SYSTEM_FROM.to_owned(), text, true)
                        }
                        Some(chat_log::chat_service::offers::Presented::Line(text)) => (row.from.clone(), text, false),
                        None => (row.from.clone(), row.message.clone(), row.from == chat_log::format::SYSTEM_FROM),
                    };
                    let (text, mut kind) = Self::emote_split(&body);
                    if system {
                        kind = LineKind::System;
                    } else if row.from_id == Some(agent) && kind == LineKind::Say {
                        kind = LineKind::Own;
                    }
                    Line {
                        time: row.time.clone(),
                        who,
                        text,
                        kind,
                        speaker: row.from_id.filter(|id| !id.is_nil()).map(|id| (id, SpeakerFmt::Plain)),
                        mention: false,
                    }
                })
                .collect();
            self.world.buffers[index].lines = lines;
            self.dirty = true;
            return;
        }
        let buffer = &mut self.world.buffers[index];
        let room = world::MAX_LINES.saturating_sub(buffer.lines.len());
        for item in loaded.entries.into_iter().rev().take(room) {
            let (text, mut kind) = Self::emote_split(&item.text);
            if item.is_system() {
                kind = LineKind::System;
            }
            buffer.lines.push_front(Line {
                time: item.stamp.rsplit(' ').next().unwrap_or_default().to_owned(),
                who: item.from,
                speaker: None,
                text,
                kind,
                mention: false,
            });
        }
        self.dirty = true;
    }

    fn refresh_my_names(&mut self) {
        let Some(me) = self.world.names.get(&self.agent()).cloned() else {
            return;
        };
        let mut names = me.search_terms();
        if !me.legacy_first.is_empty() && !me.legacy_first.eq_ignore_ascii_case("resident") {
            names.push(me.legacy_first.clone());
        }
        for word in me.display_label().split_whitespace() {
            let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
            if trimmed.chars().count() >= 4
                && !matches!(
                    trimmed.to_ascii_lowercase().as_str(),
                    "resident" | "with" | "from" | "that" | "this"
                )
                && !names.iter().any(|x| x.eq_ignore_ascii_case(trimmed))
            {
                names.push(trimmed.to_owned());
            }
        }
        self.my_names = names;
    }

    fn line(who: String, text: String, kind: LineKind, mention: bool) -> Line {
        Self::spoken_line(who, None, text, kind, mention)
    }

    fn spoken_line(who: String, speaker: Option<(Uuid, SpeakerFmt)>, text: String, kind: LineKind, mention: bool) -> Line {
        Line {
            time: clock(),
            who,
            speaker,
            text,
            kind,
            mention,
        }
    }

    // ---- inventory -------------------------------------------------------

    /// The folders the sidekick lists: AO sets, landmarks, notecards and the
    /// saved outfits, fetched as their parents arrive.
    fn fetch_folders(&mut self) {
        // The login skeleton can arrive before seed capabilities. Asking now
        // fails locally, leaving every AO state folder waiting for no reply.
        if !self.inventory_regions.contains(&self.world.region) {
            return;
        }
        let mut want = crate::ao::wanted_folders(&self.inv);
        fn tree(inv: &Inventory, folder: Uuid, depth: u8, out: &mut Vec<Uuid>) {
            out.push(folder);
            if depth > 0 {
                for f in inv.subfolders(folder) {
                    tree(inv, f.id, depth - 1, out);
                }
            }
        }
        for (folder_type, depth) in [
            (inventory::FT_LANDMARK, 3),
            (FT_NOTECARD, 2),
            (inventory::FT_MY_OUTFITS, 0),
            (inventory::FT_CURRENT_OUTFIT, 0),
        ] {
            if let Some(f) = self.inv.find_typed(folder_type) {
                tree(&self.inv, f, depth, &mut want);
            }
        }
        let folders = self.inv.want(want);
        if !folders.is_empty() {
            self.out.push(NetCommand::FetchInventory {
                folders,
                owner: self.agent(),
                library: false,
            });
        }
    }

    fn after_inventory(&mut self, now: Instant) {
        let (sets, missing) = crate::ao::discover(&self.inv);
        if sets != self.ao.sets {
            for set in &sets {
                log::debug!(
                    "AO discovery: set {:?}, slots {:?}, missing originals {}",
                    set.name,
                    set.states.iter().map(|(state, slot)| (state, slot.anims.len())).collect::<Vec<_>>(),
                    missing.len()
                );
            }
            self.ao.set_sets(sets);
            let changes = self.ao.update(now, None);
            self.animate(changes);
        }
        let items: Vec<Uuid> = missing.into_iter().filter(|id| self.asked_items.insert(*id)).collect();
        if !items.is_empty() {
            self.out.push(NetCommand::FetchItems {
                items,
                owner: self.agent(),
            });
        }
        self.fetch_folders();
        if let Some(outfit) = self.outfit.waiting_outfit() {
            self.wear(outfit);
        }
        self.dirty = true;
    }

    fn animate(&mut self, changes: Vec<(Uuid, bool)>) {
        if !changes.is_empty() {
            log::debug!("animation changes: {changes:?}");
            self.dirty = true;
            self.out.push(NetCommand::AgentAnimationChanges { changes });
        }
    }

    fn wear(&mut self, outfit: Uuid) {
        match self.outfit.wear(&mut self.inv, outfit) {
            Ok(cmds) => self.out.extend(cmds),
            Err(e) => {
                self.outfit.wearing = None;
                self.system(tr!("tui-outfit-failed", error = e));
            }
        }
    }

    // ---- palette ---------------------------------------------------------

    pub fn entries(&self, filter: Filter) -> Vec<Entry> {
        if filter == Filter::Buffers {
            return self.buffer_entries();
        }
        let entry = |kind, label: String, action| Entry {
            kind,
            label,
            hint: String::new(),
            action,
        };
        let mut out: Vec<Entry> = outfit::saved_outfits(&self.inv)
            .into_iter()
            .map(|(id, name)| entry(tr!("tui-kind-outfit"), name, Action::Outfit(id)))
            .collect();
        if filter == Filter::Outfits {
            return out;
        }
        let mut items = Vec::new();
        for (folder_type, wanted) in [(inventory::FT_LANDMARK, inventory::AT_LANDMARK), (FT_NOTECARD, AT_NOTECARD)] {
            let Some(folder) = self.inv.find_typed(folder_type) else { continue };
            items.clear();
            self.inv.walk_items(folder, &mut items);
            let mut seen = HashSet::new();
            for id in &items {
                let Some(item) = self.inv.original(*id) else { continue };
                if item.asset_type != wanted || !seen.insert(item.id) {
                    continue;
                }
                out.push(if wanted == inventory::AT_LANDMARK {
                    entry(tr!("tui-kind-landmark"), item.name.clone(), Action::Landmark(item.asset_id))
                } else {
                    entry(tr!("tui-kind-notecard"), item.name.clone(), Action::Notecard(item.id))
                });
            }
        }
        out.push(entry(tr!("tui-kind-teleport"), tr!("tui-home").to_owned(), Action::Home));
        for (i, set) in self.ao.sets.iter().enumerate() {
            out.push(entry(tr!("tui-kind-ao"), set.name.clone(), Action::AoSet(i)));
        }
        let mut groups: Vec<_> = self.groups.iter().collect();
        groups.sort_by(|a, b| a.1.cmp(b.1));
        for (id, name) in groups {
            out.push(entry(tr!("tui-kind-group"), name.clone(), Action::Group(*id)));
        }
        out.extend(self.buffer_entries());
        let mut seen = HashSet::new();
        let people: Vec<Uuid> = self
            .world
            .radar()
            .into_iter()
            .map(|n| n.id)
            .chain(self.friends.ids())
            .filter(|id| *id != self.agent() && seen.insert(*id))
            .collect();
        for id in people {
            out.push(entry(tr!("tui-kind-person"), self.world.list_name(id), Action::Person(id)));
        }
        out.extend(commands::SPECS.iter().filter(|s| s.cmd != Cmd::Palette).map(|s| Entry {
            kind: tr!("tui-kind-command"),
            label: s.typed(),
            hint: s.help().to_owned(),
            action: Action::Command(s.cmd),
        }));
        out
    }

    fn buffer_entries(&self) -> Vec<Entry> {
        self.world
            .buffers
            .iter()
            .enumerate()
            .map(|(i, b)| Entry {
                kind: tr!("tui-kind-buffer"),
                label: b.title.clone(),
                hint: String::new(),
                action: Action::Buffer(i),
            })
            .collect()
    }

    pub fn palette_matches(&self, query: &str, filter: Filter) -> Vec<Entry> {
        // A command is found by its name, not by the letters of its usage.
        let name_of = |e: &Entry| match e.action {
            Action::Command(_) => e.label.split(' ').next().unwrap_or_default().to_owned(),
            _ => e.label.clone(),
        };
        let mut scored: Vec<(usize, Entry)> = self
            .entries(filter)
            .into_iter()
            .filter_map(|e| {
                fuzzy(query, &name_of(&e))
                    .or_else(|| fuzzy(query, &e.hint).map(|s| s + 100))
                    .map(|s| (s, e))
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
        scored.into_iter().map(|(_, e)| e).collect()
    }

    fn run_action(&mut self, action: Action, now: Instant) {
        match action {
            Action::Outfit(id) => {
                self.system(tr!(
                    "tui-outfit-wearing",
                    name = self.inv.folders.get(&id).map_or_else(String::new, |f| f.name.clone())
                ));
                self.wear(id);
            }
            Action::Landmark(asset) => {
                if self.rlva.can_teleport() {
                    self.out.push(NetCommand::TeleportLandmark(asset));
                } else {
                    self.system(tr!("tui-rlva-blocked"));
                }
            }
            Action::Home => self.run_command(Cmd::Home, "", now),
            Action::AoSet(i) => {
                let changes = self.ao.select(now, i);
                self.animate(changes);
            }
            Action::Group(id) => self.open_group(id),
            Action::Notecard(item) => {
                if let Some(it) = self.inv.items.get(&item).cloned() {
                    self.notecards.insert(it.id, it.name.clone());
                    self.out.push(NetCommand::PreviewInventoryItem(it));
                }
            }
            Action::Buffer(i) => self.switch(i),
            Action::Person(id) => self.open_actions(id, None),
            Action::Command(cmd) => match commands::spec(cmd).needs {
                Needs::Nothing => self.run_command(cmd, "", now),
                Needs::Input => self.compose_if_empty(&format!("/{} ", commands::spec(cmd).name)),
            },
        }
    }

    // ---- buffers ---------------------------------------------------------

    pub fn switch(&mut self, index: usize) {
        if index >= self.world.buffers.len() {
            return;
        }
        if let Some(sender) = &self.chat_log {
            let session = match self.world.buffers[index].kind {
                BufferKind::Im(id) => Some(p2p_session(self.agent(), id)),
                BufferKind::Session(id) => Some(id),
                _ => None,
            };
            if let Some(session) = session {
                let _ = sender.send(chat_log::Job::Read(session));
            }
        }
        if index != self.current {
            self.stop_typing();
            if let Some(buffer) = self.world.buffers.get(self.current) {
                self.drafts.insert(
                    buffer.kind,
                    ChatDraft {
                        input: std::mem::take(&mut self.input),
                        cursor: self.cursor,
                        history: std::mem::take(&mut self.history),
                        history_pos: self.history_pos.take(),
                        history_draft: std::mem::take(&mut self.draft),
                        menu: std::mem::take(&mut self.menu),
                    },
                );
            }
            let draft = self.drafts.remove(&self.world.buffers[index].kind).unwrap_or_default();
            self.input = draft.input;
            self.cursor = draft.cursor;
            self.history = draft.history;
            self.history_pos = draft.history_pos;
            self.draft = draft.history_draft;
            self.menu = draft.menu;
        }
        self.current = index;
        self.scroll = 0;
        let b = &mut self.world.buffers[index];
        b.unread = false;
        b.mention = false;
        self.dirty = true;
    }

    fn cycle_unread(&mut self, forward: bool) {
        let n = self.world.buffers.len();
        for step in 1..n {
            let i = if forward {
                (self.current + step) % n
            } else {
                (self.current + n - step) % n
            };
            if self.world.buffers[i].unread {
                self.switch(i);
                return;
            }
        }
    }

    fn im_buffer(&mut self, to: Uuid) -> usize {
        let title = self.world.list_name(to);
        self.world.ask_name(to);
        let agent = self.agent();
        let i = self.world.buffer(BufferKind::Im(to), || title);
        self.world.buffers[i].session = p2p_session(agent, to);
        i
    }

    fn open_group(&mut self, group: Uuid) {
        let title = self.groups.get(&group).cloned().unwrap_or_else(|| tr!("tui-group").to_owned());
        let i = self.world.buffer(BufferKind::Session(group), || title);
        self.world.buffers[i].session = group;
        self.join(group);
        self.switch(i);
    }

    /// LLIMModel::startSession for a group: IM_SESSION_GROUP_START, then
    /// the server's ChatterBoxSessionStartReply.
    fn join(&mut self, group: Uuid) {
        if self.joined.contains(&group) || self.group_queue.contains_key(&group) {
            return;
        }
        self.group_queue.insert(group, Vec::new());
        self.out.push(NetCommand::SendImDialog {
            to: group,
            dialog: im::SESSION_GROUP_START,
            id: group,
            message: String::new(),
            bucket: Vec::new(),
        });
    }

    fn close_buffer(&mut self) {
        let kind = self.world.buffers[self.current].kind;
        match kind {
            BufferKind::Local | BufferKind::System => return,
            BufferKind::Session(s) => {
                self.out.push(NetCommand::SendImDialog {
                    to: s,
                    dialog: im::SESSION_LEAVE,
                    id: s,
                    message: String::new(),
                    bucket: Vec::new(),
                });
                self.joined.remove(&s);
                self.group_queue.remove(&s);
            }
            BufferKind::Im(_) => {}
        }
        self.stop_typing();
        self.log_stems.remove(&kind);
        self.log_generations.remove(&kind);
        self.log_models.remove(&kind);
        self.log_histories.remove(&kind);
        if let (Some(sender), BufferKind::Im(id)) = (&self.chat_log, kind) {
            let _ = sender.send(chat_log::Job::Close(id));
        }
        self.world.buffers.remove(self.current);
        self.input.clear();
        self.cursor = 0;
        self.history.clear();
        self.history_pos = None;
        self.draft.clear();
        self.menu = CommandMenu::default();
        let next = self.current.min(self.world.buffers.len() - 1);
        self.current = usize::MAX;
        self.switch(next);
    }

    // ---- network ---------------------------------------------------------

    fn sync_chat_service_context(&self) {
        let context = self.log_region_ids.get(&self.world.region).and_then(|&region_id| {
            let (list_url, history_url) = self.log_region_caps.get(&self.world.region)?;
            Some(chat_log::chat_service::Context {
                region_id,
                list_url: list_url.clone(),
                history_url: history_url.clone(),
            })
        });
        if let Some(sender) = &self.chat_log {
            let _ = sender.send(chat_log::Job::Context(context));
        }
    }

    fn transcript_system(&mut self, kind: BufferKind, text: String) {
        if self.chat_log.is_none() {
            return;
        }
        if let Some(index) = self.world.find(kind) {
            let original = Some((chat_log::format::SYSTEM_FROM.to_owned(), text.clone()));
            self.push_line_with_original(
                index,
                Self::line(chat_log::format::SYSTEM_FROM.to_owned(), text, LineKind::System, false),
                original,
            );
            return;
        }
        if self.pending_logs.len() >= 8192 {
            self.chat_log_failed();
            return;
        }
        self.pending_logs.push(chat_log::Entry {
            kind,
            stem: String::new(),
            line: Self::line(String::new(), text.clone(), LineKind::System, false),
            original: Some((String::new(), text)),
            time: std::time::SystemTime::now(),
        });
        self.flush_pending_logs();
    }

    fn server_system(&mut self, text: String) {
        let original = Some((String::new(), text.clone()));
        self.push_line_with_original(0, Self::line(String::new(), text, LineKind::System, false), original);
    }

    fn transcript_offer(&mut self, peer: Uuid, from: Uuid, dialog: u8, raw: &str, offline: bool, timestamp: u32) {
        use chat_log::service::message::{HistoryMessage, TimeSource};
        let row = HistoryMessage {
            from_id: Some(from),
            dialog: Some(i32::from(dialog)),
            message: raw.to_owned(),
            ..Default::default()
        };
        if let Some(chat_log::chat_service::offers::Presented::Notice(text)) =
            chat_log::chat_service::offers::present(&row, self.agent(), Some(peer))
        {
            self.transcript_system(BufferKind::Im(peer), text);
            let outgoing = from == self.agent();
            let boundary = outgoing.then(|| {
                self.log_histories
                    .get(&BufferKind::Im(peer))
                    .map(|view| view.latest_service_key())
                    .filter(|key| *key != Default::default())
                    .map(|key| aurora_net::chat_service::format_time_uuid(&key))
                    .unwrap_or_default()
            });
            if let Some(row) = self.log_models.get_mut(&BufferKind::Im(peer)).and_then(|rows| rows.first_mut()) {
                row.from_id = Some(from);
                row.original_text = Some(raw.to_owned());
                row.after_msg_id = boundary;
                if offline && timestamp != 0 {
                    row.timestamp = Some(timestamp as i32);
                }
                row.time_source = Some(if outgoing || offline && timestamp == 0 {
                    TimeSource::Local
                } else if offline {
                    TimeSource::Sent
                } else {
                    TimeSource::Receipt
                });
            }
        }
    }

    pub fn on_net(&mut self, event: NetEvent, now: Instant) {
        self.dirty = true;
        match event {
            NetEvent::RegionHandshake(info) => {
                self.log_region_ids.insert(info.handle, info.region_id);
                self.sync_chat_service_context();
                self.world.set_region_name(info.handle, &info.name);
                if info.handle == self.world.region {
                    self.handshake = true;
                }
            }
            NetEvent::MainRegionChanged { handle } => {
                if handle != self.world.region {
                    self.stop_walk(tr!("tui-walk-cancelled"));
                    self.ao.region_changed();
                    self.inv.failed.clear();
                }
                self.world.main_region(handle);
                self.sync_chat_service_context();
                // A connected neighbour can become main without another caps event.
                self.fetch_folders();
            }
            NetEvent::Capabilities { handle, caps } => {
                if let (Some(list), Some(history)) = (
                    caps.get("PersistentChatConversationsRequest"),
                    caps.get("PersistentChatHistoryRequest"),
                ) {
                    self.log_region_caps.insert(handle, (list.clone(), history.clone()));
                } else {
                    self.log_region_caps.remove(&handle);
                }
                self.sync_chat_service_context();
                let ready = caps.contains_key("InventoryAPIv3") || caps.contains_key("FetchInventoryDescendents2");
                let newly_ready = if ready {
                    self.inventory_regions.insert(handle)
                } else {
                    self.inventory_regions.remove(&handle);
                    false
                };
                if handle == self.world.region {
                    self.world.display_names_cap = caps.contains_key("GetDisplayNames");
                    if newly_ready {
                        self.inv.failed.clear();
                    }
                    self.fetch_folders();
                }
            }
            NetEvent::RegionRemoved { handle } => {
                self.inventory_regions.remove(&handle);
                self.log_region_ids.remove(&handle);
                self.log_region_caps.remove(&handle);
                self.sync_chat_service_context();
            }
            NetEvent::ChatServiceResponse { id, status, body } => {
                if let Some(sender) = &self.chat_log {
                    let _ = sender.send(chat_log::Job::Response { id, status, body });
                }
            }
            NetEvent::MuteList(source) => {
                self.mutes.on_server(source.clone(), None);
                if let Some(sender) = &self.chat_log {
                    let _ = sender.send(chat_log::Job::Mutes(source));
                }
            }
            NetEvent::AgentMovementComplete { position, .. } => self.world.position = position,
            NetEvent::ObjectProperties(props) => self.world.set_props(&props),
            NetEvent::FriendsOnline { ids, online } => {
                for id in self.friends.set_online(&ids, online) {
                    self.world.ask_name(id);
                    let name = self.world.chat_name(id);
                    if self.world.find(BufferKind::Im(id)).is_some() {
                        self.transcript_system(BufferKind::Im(id), chat_log::semantics::online_text(&name, online));
                    }
                    self.system(if online {
                        tr!("tui-friend-online", name = name)
                    } else {
                        tr!("tui-friend-offline", name = name)
                    });
                }
            }
            NetEvent::FriendshipTerminated(id) => {
                if self.friends.remove(id) {
                    self.system(tr!("tui-friendship-ended", name = self.world.chat_name(id)));
                }
            }
            NetEvent::ObjectUpdates { handle, objects } => self.world.object_updates(handle, &objects),
            NetEvent::TerseUpdates { handle, updates } => {
                for u in &updates {
                    self.world.terse(handle, u.local_id, u.position, u.rotation);
                }
            }
            NetEvent::ObjectsKilled { handle, local_ids } => {
                for id in self.world.killed(handle, &local_ids) {
                    self.rlva.forget(id);
                }
            }
            NetEvent::CoarseLocations { handle, positions } => self.world.coarse(handle, &positions),
            NetEvent::NearbyTyping { avatar, typing } => self.world.set_typing(avatar, typing),
            NetEvent::Chat(m) => self.on_chat(m, now),
            NetEvent::InstantMessage(m) => self.on_im(m),
            NetEvent::SessionInvite(inv) => {
                let first = !self.joined.contains(&inv.session);
                let title = if inv.session_name.is_empty() {
                    self.groups.get(&inv.session).cloned().unwrap_or_else(|| inv.from_name.clone())
                } else {
                    inv.session_name.clone()
                };
                let i = self.world.buffer(BufferKind::Session(inv.session), || title);
                self.world.buffers[i].session = inv.session;
                if first {
                    // LLIMMgr::processAgentListUpdates / on_session_invite.
                    self.out.push(NetCommand::ChatSession {
                        method: SessionMethod::AcceptInvitation,
                        session: inv.session,
                    });
                    self.out.push(NetCommand::ChatSession {
                        method: SessionMethod::FetchHistory,
                        session: inv.session,
                    });
                    self.joined.insert(inv.session);
                }
                if inv.from != self.agent() && !inv.message.is_empty() {
                    if !inv.from.is_nil() {
                        self.world.note_sender_name(inv.from, &inv.from_name);
                    }
                    let mention = self.config.keywords.matches(&inv.message, &self.my_names);
                    let raw = if inv.offline {
                        chat_log::semantics::saved_prefix(inv.timestamp) + &inv.message
                    } else {
                        inv.message.clone()
                    };
                    let (text, kind) = Self::emote_split(&raw);
                    let who = self.world.chat_name_or(inv.from, &inv.from_name);
                    let speaker = (!inv.from.is_nil()).then_some((inv.from, SpeakerFmt::Plain));
                    let original = Some((who.clone(), raw));
                    self.push_line_with_original(i, Self::spoken_line(who, speaker, text, kind, mention), original);
                    self.ring_mention(mention);
                }
            }
            NetEvent::SessionStarted {
                session, success, error, ..
            } => {
                let queued = self.group_queue.remove(&session).unwrap_or_default();
                if success {
                    self.joined.insert(session);
                    for text in queued {
                        self.send_session(session, &text, now);
                    }
                } else {
                    self.system(tr!("tui-session-failed", error = error));
                }
            }
            NetEvent::SessionClosed { session, reason } => {
                self.joined.remove(&session);
                if let Some(i) = self.world.find(BufferKind::Session(session)) {
                    let text = if reason.is_empty() {
                        tr!("tui-session-closed").to_owned()
                    } else {
                        reason
                    };
                    self.push_line(i, Self::line(String::new(), text, LineKind::System, false));
                }
            }
            NetEvent::Groups(groups) => {
                for g in groups {
                    self.groups.insert(g.id, g.name);
                }
                self.groups_loaded = true;
            }
            NetEvent::GroupDropped(id) => {
                self.groups.remove(&id);
            }
            NetEvent::Names(names) => {
                let me = self.agent();
                for (id, first, last) in names {
                    self.world.set_legacy_name(id, &first, &last);
                    if id == me {
                        self.refresh_my_names();
                    }
                }
            }
            NetEvent::DisplayNames { names, bad_ids, .. } => {
                let me = self.agent();
                for n in &names {
                    self.world.set_display_name(n);
                    if n.id == me {
                        self.refresh_my_names();
                    }
                }
                for id in bad_ids {
                    self.world.ask_legacy_only(id);
                }
            }
            NetEvent::DisplayNamesFailed(ids) => self.world.on_display_names_failed(&ids),
            NetEvent::DisplayNameUpdate { name, .. } => {
                self.world.set_display_name(&name);
                if name.id == self.agent() {
                    self.refresh_my_names();
                }
            }
            NetEvent::TeleportStarted { .. } => {
                self.stop_walk(tr!("tui-walk-cancelled"));
                self.system(tr!("tui-teleport-started"));
            }
            NetEvent::TeleportProgress { message, .. } if !message.is_empty() => self.system(message),
            NetEvent::TeleportFinished { .. } => self.system(tr!("tui-teleport-finished")),
            NetEvent::TeleportRegionResolved { request, result } => {
                let Some(position) = self.teleports.remove(&request) else { return };
                match result {
                    Ok(handle) => self.out.push(NetCommand::TeleportTo {
                        handle,
                        position,
                        look_at: Vec3::X,
                    }),
                    Err(e) => self.system(tr!("tui-teleport-failed", reason = e)),
                }
            }
            NetEvent::TeleportFailed { reason, .. } => self.system(tr!("tui-teleport-failed", reason = reason)),
            NetEvent::ScriptTeleportRequest {
                object_name,
                region,
                position,
                ..
            } => {
                self.system(tr!(
                    "tui-map-destination",
                    object = object_name,
                    slurl = format!(
                        "secondlife:///app/teleport/{}/{}/{}/{}",
                        region.replace(' ', "%20"),
                        position.x as i32,
                        position.y as i32,
                        position.z as i32
                    )
                ));
            }
            NetEvent::Alert { message } => self.system(message),
            NetEvent::RegionRestart(notice) => {
                self.system(tr!("tui-region-restart", seconds = notice.seconds));
                self.bell = true;
            }
            NetEvent::Disconnected { reason, .. } => {
                self.stop_walk(tr!("tui-walk-cancelled"));
                self.offline = true;
                self.system(tr!("tui-disconnected", reason = reason));
                self.bell = true;
            }
            NetEvent::LoggedOut => {
                self.offline = true;
                self.quit = true;
            }
            NetEvent::ScriptDialog {
                sender,
                object_id,
                object_name,
                owner_name,
                message,
                channel,
                buttons,
                ..
            } => {
                let kind = if buttons.len() == 1 && buttons[0] == TEXTBOX_MAGIC {
                    Kind::TextBox {
                        sender,
                        object: object_id,
                        channel,
                    }
                } else {
                    Kind::Menu {
                        sender,
                        object: object_id,
                        channel,
                        buttons,
                    }
                };
                let title = tr!("tui-dialog-from", object = object_name, owner = owner_name);
                self.prompt(title, message, kind, self.config.bell.dialog, now);
            }
            NetEvent::LoadUrl {
                object_name, message, url, ..
            } => {
                let title = tr!("extra-offers-a-link", object_name = object_name);
                let body = format!("{message}\n{url}");
                self.prompt(title, body, Kind::Url { url }, self.config.bell.dialog, now);
            }
            NetEvent::ScriptQuestion {
                task_id,
                item_id,
                object_name,
                owner_name,
                questions,
                region,
                ..
            } => {
                let title = tr!("tui-dialog-from", object = object_name, owner = owner_name);
                let body = tr!("tui-question", permissions = permission_names(questions));
                let kind = Kind::Question {
                    task: task_id,
                    item: item_id,
                    questions,
                    region,
                };
                self.prompt(title, body, kind, self.config.bell.dialog, now);
            }
            NetEvent::AvatarAnimations { avatar, anims, sources } if avatar == self.agent() => {
                log::debug!("own animations: {anims:?}, sources: {sources:?}");
                self.world.own_animations(&anims, &sources);
                let ids: Vec<Uuid> = anims.iter().map(|(id, _)| *id).collect();
                let changes = self.ao.update(now, Some(&ids));
                self.animate(changes);
            }
            NetEvent::InventoryContents(contents) => {
                self.inv.apply_contents(&contents);
                self.after_inventory(now);
            }
            NetEvent::InventoryFetchFailed {
                folders,
                too_big,
                status,
                read_scope,
            } => {
                if too_big && read_scope.is_some_and(|scope| scope.strong_count() == 0) {
                    self.inv.fetch_failed(&folders);
                    for folder in &folders {
                        self.inv.failed.remove(folder);
                    }
                    log::debug!(
                        target: "inventory_region_handoff",
                        "inventory folder refusal from a superseded capability: {} folders",
                        folders.len()
                    );
                    self.fetch_folders();
                } else {
                    log::warn!(
                        "TUI inventory fetch failed: {} folders, status {status:?}, too_big={too_big}",
                        folders.len()
                    );
                    if self.inv.fetch_failed(&folders) {
                        self.system(tr!("inventory-move-loading-failed"));
                    }
                }
            }
            NetEvent::InventoryUpdated { folders, items, .. } => {
                self.inv.apply_folders(&folders);
                self.inv.apply_items(&items);
                self.after_inventory(now);
            }
            NetEvent::InventoryItems(items) => {
                self.inv.apply_items(&items);
                self.after_inventory(now);
            }
            NetEvent::OutfitUpdated { request, result } => {
                if let Ok(contents) = &result {
                    self.inv.apply_contents(contents);
                }
                let worn = self.world.worn_items();
                match self.outfit.outfit_updated(&self.inv, request, &result, &worn) {
                    Ok(cmds) => self.out.extend(cmds),
                    Err(e) => self.system(tr!("tui-outfit-failed", error = e)),
                }
            }
            NetEvent::InventoryPreview { item, result, .. } => {
                let Some(title) = self.notecards.remove(&item) else { return };
                match result.ok().and_then(|data| aurora_net::land::notecard_text(&data)) {
                    Some(text) => self.overlay = Overlay::Notecard { title, text, scroll: 0 },
                    None => self.system(tr!("tui-notecard-failed", name = title)),
                }
            }
            NetEvent::Appearance(a) if a.avatar_id == self.agent() => self.outfit.received_cof_version = a.cof_version,
            NetEvent::AppearanceRequestResult { success, expected, .. } => {
                let cmds = self.outfit.bake_result(success, expected);
                self.out.extend(cmds);
            }
            NetEvent::Balance(balance) => self.on_balance(balance, now),
            NetEvent::MoneyTransaction {
                id,
                success,
                kind,
                source,
                source_group,
                dest,
                dest_group,
                amount,
                item,
                description,
            } => self.on_money_transaction(
                id,
                success,
                kind,
                source,
                source_group,
                dest,
                dest_group,
                amount,
                &item,
                &description,
            ),
            _ => self.dirty = false,
        }
        self.flush_pending_logs();
        let stops = self.world.take_animation_stops();
        self.animate(stops);
        let on_object = self.world.on_object();
        if self.ao.on_object != on_object {
            self.ao.on_object = on_object;
            let changes = self.ao.update(now, None);
            self.animate(changes);
        }
    }

    fn emote_split(text: &str) -> (String, LineKind) {
        match text.strip_prefix("/me") {
            Some(rest) if rest.starts_with(' ') || rest.starts_with('\'') => (rest.trim_start_matches(' ').to_owned(), LineKind::Emote),
            _ => (text.to_owned(), LineKind::Say),
        }
    }

    fn ring_mention(&mut self, mention: bool) {
        if mention && self.config.bell.mention {
            self.bell = true;
        }
    }

    fn on_chat(&mut self, m: ChatMessage, now: Instant) {
        match m.chat_type {
            ChatType::StartTyping => return self.world.set_typing(m.source_id, true),
            ChatType::StopTyping => return self.world.set_typing(m.source_id, false),
            _ => {}
        }
        if self.mutes.text_muted(&m.source_id, &m.from_name) {
            return;
        }
        if m.chat_type == ChatType::OwnerSay && m.message.starts_with('@') {
            let sitting = self.world.sitting_on();
            if let Some(effects) = self.rlva.handle(m.source_id, &m.message, sitting) {
                self.apply_rlva(effects, now);
                return;
            }
        }
        if m.source_type == ChatSourceType::Agent {
            self.world.set_typing(m.source_id, false);
            self.world.note_sender_name(m.source_id, &m.from_name);
        }
        let ours = m.source_id == self.agent();
        let (text, mut kind) = Self::emote_split(&m.message);
        if ours && kind == LineKind::Say {
            kind = LineKind::Own;
        }
        match (m.source_type, m.chat_type) {
            (ChatSourceType::System, _) | (_, ChatType::Debug) => kind = LineKind::System,
            (ChatSourceType::Object, ChatType::OwnerSay) => kind = LineKind::OwnerSay,
            (ChatSourceType::Object, _) if kind == LineKind::Say => kind = LineKind::Object,
            _ => {}
        }
        let fmt = match m.chat_type {
            ChatType::Whisper if kind != LineKind::Emote => SpeakerFmt::Whisper,
            ChatType::Shout if kind != LineKind::Emote => SpeakerFmt::Shout,
            _ => SpeakerFmt::Plain,
        };
        let (who, speaker) = match m.source_type {
            ChatSourceType::Agent if !m.source_id.is_nil() => (
                fmt.apply(self.world.chat_name_or(m.source_id, &m.from_name)),
                Some((m.source_id, fmt)),
            ),
            ChatSourceType::Object => (fmt.apply(world::dedup_object_sender(&m.from_name)), None),
            _ => (fmt.apply(m.from_name.clone()), None),
        };
        let mention = !ours && self.config.keywords.matches(&text, &self.my_names);
        let from = match m.source_type {
            ChatSourceType::Agent if !m.source_id.is_nil() => self.world.chat_name_or(m.source_id, &m.from_name),
            ChatSourceType::Object => world::dedup_object_sender(&m.from_name),
            _ if kind == LineKind::System => String::new(),
            _ => m.from_name.clone(),
        };
        let verb = match m.chat_type {
            ChatType::Whisper => "whispers: ",
            ChatType::Shout => "shouts: ",
            _ => "",
        };
        let original = Some((from, format!("{verb}{}", m.message)));
        self.push_line_with_original(0, Self::spoken_line(who, speaker, text, kind, mention), original);
        self.ring_mention(mention);
        if !ours && self.afk && self.config.bell.local_when_afk {
            self.bell = true;
        }
    }

    fn on_im(&mut self, m: InstantMessage) {
        let from = m.from_agent_id;
        let me = self.agent();
        if from != me && self.mutes.text_muted(&from, &m.from_name) {
            return;
        }
        if !from.is_nil()
            && m.from_name != "Second Life"
            && !matches!(m.dialog, im::GROUP_INVITATION | im::FROM_TASK | im::TASK_INVENTORY_OFFERED)
        {
            self.world.note_sender_name(from, &m.from_name);
        }
        if matches!(
            m.dialog,
            im::LURE_USER | im::TELEPORT_REQUEST | im::INVENTORY_OFFERED | im::FRIENDSHIP_OFFERED
        ) && !m.from_group
            && !from.is_nil()
            && self.rlva.can_recv_im(from)
        {
            self.transcript_offer(from, from, m.dialog, &m.message, m.offline, m.timestamp);
        }
        match m.dialog {
            im::TYPING_START | im::TYPING_STOP => {
                if let Some(i) = self.world.find(BufferKind::Im(from)) {
                    self.world.buffers[i].typing = m.dialog == im::TYPING_START;
                }
            }
            im::NOTHING_SPECIAL | im::BUSY_AUTO_RESPONSE if !m.from_group => {
                if from.is_nil() || m.from_name == "Second Life" {
                    return self.server_system(m.message);
                }
                if !self.rlva.can_recv_im(from) {
                    return;
                }
                let i = self.im_buffer(from);
                self.world.buffers[i].typing = false;
                self.world.buffers[i].session = m.session_id;
                let saved = if m.offline {
                    chat_log::semantics::saved_prefix(m.timestamp)
                } else {
                    String::new()
                };
                let raw = format!("{saved}{}", m.message);
                let raw = if m.dialog == im::BUSY_AUTO_RESPONSE {
                    tr!("world-status-auto-response", value0 = raw)
                } else {
                    raw
                };
                let (text, kind) = Self::emote_split(&raw);
                let base = self.world.chat_name_or(from, &m.from_name);
                let (who, fmt, kind) = if m.dialog == im::BUSY_AUTO_RESPONSE {
                    (SpeakerFmt::AutoResponse.apply(base), SpeakerFmt::AutoResponse, LineKind::System)
                } else {
                    (base, SpeakerFmt::Plain, kind)
                };
                let original = Some((self.world.chat_name_or(from, &m.from_name), raw));
                self.push_line_with_original(i, Self::spoken_line(who, Some((from, fmt)), text, kind, true), original);
                if let Some(row) = self.log_models.get_mut(&BufferKind::Im(from)).and_then(|rows| rows.first_mut()) {
                    use chat_log::service::message::TimeSource;
                    row.original_text = Some(m.message.clone());
                    if m.offline && m.timestamp != 0 {
                        row.timestamp = Some(m.timestamp as i32);
                    }
                    row.time_source = Some(if !m.offline {
                        TimeSource::Receipt
                    } else if m.timestamp != 0 {
                        TimeSource::Sent
                    } else {
                        TimeSource::Local
                    });
                }
                if m.offline
                    && let (Some(sender), Some(stem)) = (&self.chat_log, self.log_stems.get(&BufferKind::Im(from)))
                {
                    let _ = sender.send(chat_log::Job::Conversation(chat_log::conversations::Conversation {
                        time: chat_log::conversations::now(),
                        kind: chat_log::conversations::Kind::Private,
                        name: self.world.chat_name(from),
                        history_file: stem.clone(),
                        session: p2p_session(me, from),
                        participant: from,
                        offline: i != self.current,
                    }));
                }
                if self.config.bell.im {
                    self.bell = true;
                }
                if m.dialog == im::NOTHING_SPECIAL
                    && self.afk
                    && !m.offline
                    && !self.config.afk_reply.is_empty()
                    && self.afk_replied.insert(from)
                {
                    self.out.push(NetCommand::ImReply {
                        to: from,
                        message: self.config.afk_reply.clone(),
                        busy: true,
                        offline: false,
                    });
                }
            }
            im::SESSION_SEND | im::NOTHING_SPECIAL => {
                if from == me {
                    return;
                }
                let session = m.session_id;
                self.joined.insert(session);
                let title = self.groups.get(&session).cloned().unwrap_or_else(|| {
                    // The bucket holds the session name (LLIMProcessing).
                    String::from_utf8_lossy(&m.binary_bucket).trim_end_matches('\0').to_owned()
                });
                let i = self.world.buffer(BufferKind::Session(session), || title);
                self.world.buffers[i].session = session;
                let mention = self.config.keywords.matches(&m.message, &self.my_names);
                let (text, kind) = Self::emote_split(&m.message);
                let who = self.world.chat_name_or(from, &m.from_name);
                let speaker = (!from.is_nil()).then_some((from, SpeakerFmt::Plain));
                let original = Some((who.clone(), m.message.clone()));
                self.push_line_with_original(i, Self::spoken_line(who, speaker, text, kind, mention), original);
                self.ring_mention(mention);
            }
            im::FROM_TASK => {
                let from = world::dedup_object_sender(&m.from_name);
                let text = if m.offline {
                    chat_log::semantics::saved_prefix(m.timestamp) + &m.message
                } else {
                    m.message
                };
                let original = Some((from.clone(), text.clone()));
                let line = Self::line(from, text, LineKind::Object, false);
                self.push_line_with_original(0, line, original);
            }
            im::MESSAGEBOX | im::CONSOLE_AND_CHAT_HISTORY => self.server_system(m.message),
            im::INVENTORY_OFFERED | im::TASK_INVENTORY_OFFERED => {
                let task = m.dialog == im::TASK_INVENTORY_OFFERED;
                let asset_type = if task {
                    m.binary_bucket.first().map_or(-1, |b| *b as i8)
                } else {
                    dialogs::offered_object(&m.binary_bucket).map_or(-1, |(t, _)| t)
                };
                let sender = if task {
                    m.from_name.clone()
                } else {
                    self.world.chat_name_or(from, &m.from_name)
                };
                let title = tr!("tui-offer-title", name = sender);
                let kind = Kind::Offer {
                    from,
                    transaction: m.session_id,
                    task,
                    asset_type,
                };
                self.prompt(title, m.message, kind, self.config.bell.im, Instant::now());
            }
            im::LURE_USER | im::GODLIKE_LURE_USER => {
                let title = tr!("tui-lure-title", name = self.world.chat_name_or(from, &m.from_name));
                let kind = Kind::Lure {
                    from,
                    lure: m.session_id,
                    godlike: m.dialog == im::GODLIKE_LURE_USER,
                };
                self.prompt(title, m.message, kind, self.config.bell.lure, Instant::now());
            }
            im::GROUP_INVITATION => {
                let title = tr!("tui-group-invite-title", name = m.from_name.clone());
                let kind = Kind::GroupInvite {
                    group: from,
                    transaction: m.session_id,
                };
                self.prompt(title, m.message, kind, self.config.bell.im, Instant::now());
            }
            im::GROUP_NOTICE => {
                if let Some(bucket) = aurora_net::groups::notice_bucket(&m.binary_bucket)
                    && !self.mutes.group_chat_muted(&bucket.group)
                {
                    let (subject, body) = m.message.split_once('|').unwrap_or((&m.message, ""));
                    if let Some(text) = chat_log::semantics::notice_chat_text(&m.from_name, subject, body, true) {
                        self.transcript_system(BufferKind::Session(bucket.group), text);
                    }
                }
                self.system(tr!(
                    "tui-group-notice",
                    name = self.world.chat_name_or(from, &m.from_name),
                    text = m.message
                ));
            }
            im::INVENTORY_ACCEPTED => self.system(tr!("tui-offer-accepted", name = self.world.chat_name_or(from, &m.from_name))),
            im::INVENTORY_DECLINED => self.system(tr!("tui-offer-declined", name = self.world.chat_name_or(from, &m.from_name))),
            im::LURE_DECLINED => self.system(tr!("tui-lure-declined", name = self.world.chat_name_or(from, &m.from_name))),
            im::FRIENDSHIP_OFFERED => self.system(tr!("tui-friendship-offered", name = self.world.chat_name_or(from, &m.from_name))),
            // LLAvatarTracker::formFriendship.
            im::FRIENDSHIP_ACCEPTED => {
                self.friends.form(m.from_agent_id);
                self.world.ask_name(m.from_agent_id);
                self.system(tr!("tui-friendship-accepted", name = self.world.chat_name_or(from, &m.from_name)));
            }
            im::TELEPORT_REQUEST if !from.is_nil() && from != me => {
                if !self.rlva.can_accept_teleport_request(from) {
                    return;
                }
                let name = self.world.chat_name_or(from, &m.from_name);
                let title = tr!("world-teleport-invites-requests-a-teleport", from = name);
                let mut body = if self.rlva.can_recv_im(from) { m.message } else { String::new() };
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(tr!("world-teleport-invites-offer-a-teleport"));
                self.prompt(title, body, Kind::TeleportRequest { from }, self.config.bell.lure, Instant::now());
            }
            other => log::debug!("IM dialog {other} from {from} ignored"),
        }
    }

    /// A prompt opens at once only when nothing is being typed; otherwise
    /// it waits in the queue behind the `[Dlg: N]` indicator.
    fn prompt(&mut self, title: String, body: String, kind: Kind, bell: bool, now: Instant) {
        let id = self.dialogs.push(title, body, kind);
        if bell {
            self.bell = true;
        }
        let quiet = self.input.is_empty() && now.saturating_duration_since(self.last_input) >= PROMPT_QUIET;
        if quiet && self.overlay == Overlay::None {
            self.overlay = Overlay::Dialog { id, text: String::new() };
        }
        self.dirty = true;
    }

    fn apply_rlva(&mut self, effects: Vec<Effect>, now: Instant) {
        if !self.rlva.can_pay()
            && matches!(
                self.overlay,
                Overlay::Pay(PayOverlay {
                    stage: PayStage::Edit | PayStage::Confirm(_),
                    ..
                })
            )
        {
            self.overlay = Overlay::None;
            self.system(tr!("tui-rlva-blocked"));
        }
        for e in effects {
            if !matches!(e, Effect::Reply { .. }) {
                self.stop_walk(tr!("tui-walk-cancelled"));
            }
            match e {
                Effect::Reply { channel, text } => self.out.push(NetCommand::ChatReply { message: text, channel }),
                Effect::Sit(target) => self.out.push(NetCommand::RequestSit {
                    handle: self.world.region,
                    target,
                    offset: Vec3::ZERO,
                }),
                Effect::Unsit => self.out.push(NetCommand::OneShotControl(control::STAND_UP)),
                Effect::Teleport { x, y, z } => {
                    let (ox, oy) = ((x / 256.0).floor() * 256.0, (y / 256.0).floor() * 256.0);
                    self.out.push(NetCommand::TeleportTo {
                        handle: aurora_net::origin_to_handle(ox as u32, oy as u32),
                        position: Vec3::new((x - ox) as f32, (y - oy) as f32, z as f32),
                        look_at: Vec3::X,
                    });
                }
            }
        }
        let _ = now;
    }

    // ---- sending ---------------------------------------------------------

    /// Sends the first command now and paces the rest, so that the parts of
    /// a long post arrive in order.
    fn send_paced(&mut self, cmds: Vec<NetCommand>, now: Instant) {
        let delay = Duration::from_millis(self.config.split_delay_ms);
        let mut at = self.paced.back().map_or(now, |(t, _)| *t + delay);
        for (i, cmd) in cmds.into_iter().enumerate() {
            if i == 0 && self.paced.is_empty() {
                self.out.push(cmd);
                at = now + delay;
                continue;
            }
            self.paced.push_back((at, cmd));
            at += delay;
        }
    }

    fn chat(&mut self, channel: i32, chat_type: ChatType, parts: Vec<String>, now: Instant) {
        let cmds = parts
            .into_iter()
            .map(|message| NetCommand::Chat {
                message,
                channel,
                chat_type,
            })
            .collect();
        self.send_paced(cmds, now);
    }

    fn send_local(&mut self, text: &str, now: Instant) {
        let plan = match plan_local(text, self.last_channel) {
            Ok(p) => p,
            Err(e) => return self.system(e),
        };
        if plan.body.trim().is_empty() {
            return;
        }
        if plan.channel != 0 {
            if !self.rlva.can_send_channel(plan.channel) {
                return self.system(tr!("tui-rlva-blocked"));
            }
            if plan.body.len() > aurora_net::message_split::MAX_MESSAGE_BYTES {
                return self.system(tr!("tui-channel-too-long"));
            }
            self.last_channel = plan.channel;
            return self.chat(plan.channel, plan.chat_type, vec![plan.body], now);
        }
        match self.rlva.route_local(&plan.body, plan.emote) {
            None => self.system(tr!("tui-rlva-blocked")),
            // @redirchat / @rediremote: the line goes to the script channels only.
            Some((channels, body)) if channels != [0] => {
                for ch in channels {
                    self.chat(ch, ChatType::Normal, composer::parts(&body), now);
                }
            }
            Some((_, body)) => {
                let parts = if plan.emote {
                    composer::parts_with("/me ", &body)
                } else {
                    composer::parts(&body)
                };
                self.chat(0, plan.chat_type, parts, now);
            }
        }
    }

    fn send_im(&mut self, to: Uuid, text: &str, now: Instant) {
        if !self.rlva.can_im(to) {
            return self.system(tr!("tui-rlva-blocked"));
        }
        let cmds = aurora_net::message_split::message_parts(text)
            .into_iter()
            .map(|message| NetCommand::SendIm {
                to,
                message: message.to_owned(),
            })
            .collect();
        self.send_paced(cmds, now);
        let i = self.im_buffer(to);
        let (body, kind) = Self::emote_split(text);
        let me = self.agent();
        let who = self.world.chat_name(me);
        self.push_line_with_original(
            i,
            Self::spoken_line(
                who.clone(),
                Some((me, SpeakerFmt::Plain)),
                body,
                if kind == LineKind::Say { LineKind::Own } else { kind },
                false,
            ),
            Some((who, text.to_owned())),
        );
    }

    fn send_session(&mut self, session: Uuid, text: &str, now: Instant) {
        if !self.joined.contains(&session) {
            self.join(session);
            if let Some(q) = self.group_queue.get_mut(&session) {
                q.push(text.to_owned());
            }
            return;
        }
        let cmds = composer::parts(text)
            .into_iter()
            .map(|message| NetCommand::SendImDialog {
                to: session,
                dialog: im::SESSION_SEND,
                id: session,
                message,
                bucket: Vec::new(),
            })
            .collect();
        self.send_paced(cmds, now);
        if let Some(i) = self.world.find(BufferKind::Session(session)) {
            let (body, kind) = Self::emote_split(text);
            let me = self.agent();
            let who = self.world.chat_name(me);
            self.push_line_with_original(
                i,
                Self::spoken_line(
                    who.clone(),
                    Some((me, SpeakerFmt::Plain)),
                    body,
                    if kind == LineKind::Say { LineKind::Own } else { kind },
                    false,
                ),
                Some((who, text.to_owned())),
            );
        }
    }

    /// `/alias rest` from macros.toml, one level deep.
    fn expand_macro(&self, text: &str) -> String {
        let Some(rest) = text.strip_prefix('/') else {
            return text.to_owned();
        };
        let (word, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        match self.config.macros.get(word) {
            Some(expansion) if tail.is_empty() => expansion.clone(),
            Some(expansion) => format!("{expansion} {tail}"),
            None => text.to_owned(),
        }
    }

    pub fn submit(&mut self, now: Instant) {
        let text = std::mem::take(&mut self.input);
        self.cursor = 0;
        self.history_pos = None;
        self.stop_typing();
        self.refresh_menu();
        if text.trim().is_empty() {
            return;
        }
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        self.scroll = 0;
        let text = self.expand_macro(&text);
        self.answering(|app| {
            if let Some(rest) = text.strip_prefix('/')
                && let Some(word) = command_word(rest)
            {
                let args = rest[word.len()..].trim();
                match commands::find(word) {
                    Some(spec) => app.run_command(spec.cmd, args, now),
                    // A mistyped command is never spoken aloud or sent as an IM.
                    None => app.unknown_command(word),
                }
                return;
            }
            app.send_text(&text, now);
        });
    }

    /// A line that is not a command goes out in the chat in front.
    fn send_text(&mut self, text: &str, now: Instant) {
        match self.world.buffers[self.current].kind {
            BufferKind::Local | BufferKind::System => self.send_local(text, now),
            BufferKind::Im(to) => {
                let text = text
                    .strip_prefix(':')
                    .map_or(text.to_owned(), |r| format!("/me {}", r.trim_start()));
                self.send_im(to, &text, now);
            }
            BufferKind::Session(s) => {
                let text = text
                    .strip_prefix(':')
                    .map_or(text.to_owned(), |r| format!("/me {}", r.trim_start()));
                self.send_session(s, &text, now);
            }
        }
    }

    /// `/say text`: exactly `text`, even when it starts with a slash.
    fn say(&mut self, text: &str, now: Instant) {
        if text.trim().is_empty() {
            return self.system(tr!("tui-usage-say"));
        }
        match self.world.buffers[self.current].kind {
            BufferKind::Local | BufferKind::System => match self.rlva.route_local(text, false) {
                None => self.system(tr!("tui-rlva-blocked")),
                Some((channels, body)) if channels != [0] => {
                    for ch in channels {
                        self.chat(ch, ChatType::Normal, composer::parts(&body), now);
                    }
                }
                Some((_, body)) => self.chat(0, ChatType::Normal, composer::parts(&body), now),
            },
            BufferKind::Im(to) => self.send_im(to, text, now),
            BufferKind::Session(s) => self.send_session(s, text, now),
        }
    }

    fn unknown_command(&mut self, word: &str) {
        let message = match commands::did_you_mean(word) {
            Some(suggestion) => tr!("tui-unknown-command-suggest", word = word, suggestion = suggestion),
            None => tr!("tui-unknown-command", word = word),
        };
        self.system(message);
        self.dirty = true;
    }

    /// Puts `text` in the composer, ready to be finished and sent.
    pub fn compose(&mut self, text: &str) {
        self.input = text.to_owned();
        self.cursor = self.input.len();
        self.history_pos = None;
        self.focus = Focus::Chat;
        if self.config.keys == Keymap::Vim {
            self.mode = Mode::Insert;
        }
        self.refresh_menu();
        self.dirty = true;
    }

    fn compose_if_empty(&mut self, text: &str) {
        if self.input.is_empty() {
            self.compose(text);
        } else {
            self.focus_composer();
            self.system(tr!("tui-draft-preserved"));
        }
    }

    /// The one place a typed `/command`, a palette entry or a button runs.
    pub fn run_command(&mut self, cmd: Cmd, args: &str, now: Instant) {
        self.answering(|app| app.command_now(cmd, args, now));
    }

    fn command_now(&mut self, cmd: Cmd, args: &str, now: Instant) {
        let args = args.trim();
        match cmd {
            Cmd::Walk => match self.find_person(args) {
                Some(id) => self.walk_to(id, now),
                None => self.system(tr!("tui-usage-walk")),
            },
            Cmd::Stop => self.stop_walk(tr!("tui-walk-cancelled")),
            Cmd::Tp => {
                self.stop_walk(tr!("tui-walk-cancelled"));
                if !self.rlva.can_teleport() {
                    self.system(tr!("tui-rlva-blocked"));
                } else if let Some(s) = crate::slurl::parse(args) {
                    let request = Uuid::new_v4();
                    self.teleports.insert(request, Vec3::new(s.x, s.y, s.z));
                    self.system(tr!("tui-teleport-to", region = s.region.clone()));
                    self.out.push(NetCommand::TeleportToRegion {
                        request,
                        name: s.region,
                        position: Vec3::new(s.x, s.y, s.z),
                        look_at: Vec3::X,
                    });
                } else {
                    self.system(tr!("tui-usage-tp"));
                }
            }
            Cmd::Home => {
                if self.rlva.can_teleport() {
                    self.out.push(NetCommand::TeleportHome);
                } else {
                    self.system(tr!("tui-rlva-blocked"));
                }
            }
            Cmd::Sit => {
                let targets = self.world.sit_targets(self.config.far);
                let pick = if args.is_empty() {
                    targets.first().map(|t| t.id)
                } else {
                    let q = args.to_lowercase();
                    targets.iter().find(|t| t.label.to_lowercase().contains(&q)).map(|t| t.id)
                };
                match pick {
                    Some(target) => self.sit(target),
                    None => self.system(tr!("tui-no-sit-target")),
                }
            }
            Cmd::Stand => self.stand(),
            Cmd::GroundSit => {
                if self.rlva.can_sit() {
                    self.out.push(NetCommand::OneShotControl(control::SIT_ON_GROUND));
                } else {
                    self.system(tr!("tui-rlva-blocked"));
                }
            }
            Cmd::Im => match self.find_person(args) {
                Some(id) => {
                    let i = self.im_buffer(id);
                    self.switch(i);
                }
                None => self.system(tr!("tui-usage-im")),
            },
            Cmd::Who => {
                let id = if args.is_empty() {
                    Some(self.im_target().or(self.inspect).unwrap_or(self.agent()))
                } else {
                    self.find_person(args)
                };
                match id {
                    Some(id) => self.open_inspect(id),
                    None => self.system(tr!("tui-usage-who")),
                }
            }
            Cmd::Group => {
                let q = args.to_lowercase();
                let found = self
                    .groups
                    .iter()
                    .find(|(_, n)| !q.is_empty() && n.to_lowercase().contains(&q))
                    .map(|(id, _)| *id);
                match found {
                    Some(id) => self.open_group(id),
                    None => self.system(tr!("tui-usage-group")),
                }
            }
            Cmd::Outfit => {
                let q = args.to_lowercase();
                let found = outfit::saved_outfits(&self.inv)
                    .into_iter()
                    .find(|(_, n)| !q.is_empty() && n.to_lowercase().contains(&q));
                match found {
                    Some((id, _)) => self.run_action(Action::Outfit(id), now),
                    None => {
                        self.overlay = Overlay::Palette {
                            query: args.to_owned(),
                            selected: 0,
                            filter: Filter::Outfits,
                        }
                    }
                }
            }
            Cmd::TpRequest => match self.teleport_target(args) {
                Some((to, message)) => self.request_teleport(to, message),
                None => self.system(tr!("tui-usage-teleport-request")),
            },
            Cmd::TpOffer => match self.teleport_target(args) {
                Some((to, message)) => self.offer_teleport(to, message),
                None => self.system(tr!("tui-usage-teleport-offer")),
            },
            Cmd::Pay => self.slash_pay(args),
            Cmd::Balance => {
                if !self.offline {
                    self.out.push(NetCommand::RequestBalance);
                }
                match self.balance {
                    Some(b) => self.system(tr!("tui-balance-current", amount = format_lindens(b))),
                    None => self.system(tr!("tui-balance-unknown")),
                }
            }
            Cmd::Afk => self.set_afk(!self.afk, false),
            Cmd::Ao => self.ao_command(args, now),
            Cmd::Radar => self.show_tab(Tab::Radar),
            Cmd::Friends => self.show_tab(Tab::Friends),
            Cmd::Go => self.show_tab(Tab::Go),
            Cmd::Dialogs => {
                if self.dialogs.is_empty() {
                    self.system(tr!("tui-no-dialogs"));
                } else {
                    self.open_dialog(None);
                }
            }
            Cmd::Find => {
                self.search = (!args.is_empty()).then(|| args.to_owned());
                self.searching = false;
                self.scroll = 0;
            }
            Cmd::Sidebar => {
                self.sidebar = match args.to_ascii_lowercase().as_str() {
                    "on" | "show" => true,
                    "off" | "hide" => false,
                    _ => !self.sidebar,
                };
                if !self.sidebar {
                    self.focus = Focus::Chat;
                }
            }
            Cmd::Paths => {
                for path in self.storage_paths.clone() {
                    self.system(path);
                }
            }
            Cmd::Palette => {
                self.overlay = Overlay::Palette {
                    query: args.to_owned(),
                    selected: 0,
                    filter: Filter::All,
                }
            }
            Cmd::Say => self.say(args, now),
            Cmd::Help => match (args.is_empty(), commands::find(args.trim_start_matches('/'))) {
                (true, _) => self.overlay = Overlay::Help { scroll: 0 },
                (false, Some(spec)) => self.system(commands::describe(spec)),
                (false, None) => self.unknown_command(args.trim_start_matches('/')),
            },
            Cmd::Close => self.close_buffer(),
            Cmd::Quit => self.begin_quit(now),
        }
        self.dirty = true;
    }

    /// `/ao [on|off|sits|cycle|next|prev|set NAME]`, and the Go buttons.
    pub fn ao_command(&mut self, args: &str, now: Instant) {
        let mut words = args.split_whitespace();
        let (verb, rest) = (words.next().unwrap_or("").to_ascii_lowercase(), words.collect::<Vec<_>>().join(" "));
        // `Some(on)` sets the switch, `None` flips it.
        let wanted = |rest: &str| match rest.to_ascii_lowercase().as_str() {
            "on" => Some(Some(true)),
            "off" => Some(Some(false)),
            "" => Some(None),
            _ => None,
        };
        let changes = match verb.as_str() {
            "" | "toggle" => self.ao.toggle(now),
            "on" if self.ao.enabled => return,
            "off" if !self.ao.enabled => return,
            "on" | "off" => self.ao.toggle(now),
            "sits" | "sit" => match wanted(&rest) {
                Some(Some(on)) if on == self.ao.sits => return,
                Some(_) => self.ao.toggle_sits(now),
                None => return self.system(tr!("tui-usage-ao")),
            },
            "cycle" => match wanted(&rest) {
                Some(Some(on)) if self.ao.cycle().is_some_and(|c| c.cycle == on) => return,
                Some(_) => self.ao.toggle_cycle(now),
                None => return self.system(tr!("tui-usage-ao")),
            },
            "next" => self.ao.step(now, true),
            "prev" | "previous" => self.ao.step(now, false),
            "set" if !rest.is_empty() => {
                let q = rest.to_lowercase();
                match self.ao.sets.iter().position(|s| s.name.to_lowercase().contains(&q)) {
                    Some(i) => self.ao.select(now, i),
                    None => return self.system(tr!("tui-ao-no-set", name = rest)),
                }
            }
            _ => return self.system(tr!("tui-usage-ao")),
        };
        self.animate(changes);
    }

    /// Whether typing goes to the composer right now (and so where the
    /// cursor is drawn).
    pub fn composer_has_focus(&self) -> bool {
        match self.config.keys {
            Keymap::Chat => self.focus == Focus::Chat,
            Keymap::Vim => self.mode == Mode::Insert,
        }
    }

    /// Shows a sidebar tab and moves the keyboard to it.
    pub fn show_tab(&mut self, tab: Tab) {
        self.sidebar = true;
        self.focus_sidebar();
        self.tab = tab;
        self.pick = None;
    }

    pub fn focus_sidebar(&mut self) {
        self.focus = Focus::Sidebar;
        if self.config.keys == Keymap::Vim {
            self.mode = Mode::Normal;
        }
    }

    pub fn focus_composer(&mut self) {
        self.focus = Focus::Chat;
        if self.config.keys == Keymap::Vim {
            self.mode = Mode::Insert;
        }
    }

    /// Someone nearby or a friend, by part of any of their names, or a UUID.
    fn find_person(&self, query: &str) -> Option<Uuid> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let matches_id = |id: &Uuid| {
            self.world
                .names
                .get(id)
                .is_some_and(|n| n.search_terms().iter().any(|t| t.to_lowercase().contains(&q)))
        };
        self.world
            .radar()
            .into_iter()
            .find(|n| n.name.to_lowercase().contains(&q) || matches_id(&n.id))
            .map(|n| n.id)
            .or_else(|| self.friends.ids().find(|id| matches_id(id)))
            .or_else(|| Uuid::parse_str(query.trim()).ok())
    }

    /// The other agent of the IM buffer in front.
    fn im_target(&self) -> Option<Uuid> {
        match self.world.buffers.get(self.current)?.kind {
            BufferKind::Im(to) => Some(to),
            _ => None,
        }
    }

    fn teleport_target<'a>(&self, args: &'a str) -> Option<(Uuid, &'a str)> {
        let target = if let Some(to) = self.im_target() {
            Some((to, args))
        } else {
            let (first, message) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            match Uuid::parse_str(first) {
                Ok(to) => Some((to, message)),
                Err(_) => self.find_person(args).map(|to| (to, "")),
            }
        };
        target.filter(|(to, _)| !to.is_nil() && *to != self.agent())
    }

    /// LLAvatarActions::teleportRequest: only an online friend, or someone
    /// who is not a friend (canRequestTeleport).
    fn request_teleport(&mut self, to: Uuid, message: &str) {
        let name = self.world.chat_name(to);
        if !self.friends.can_request_teleport(to) {
            return self.system(tr!("tui-tprequest-offline", name = name));
        }
        // RLVa hides the message when IMs to them are blocked.
        let message = if self.rlva.can_im(to) {
            message.trim().to_owned()
        } else {
            String::new()
        };
        self.transcript_offer(to, self.agent(), im::TELEPORT_REQUEST, &message, false, 0);
        self.out.push(NetCommand::SendImDialog {
            to,
            dialog: im::TELEPORT_REQUEST,
            id: Uuid::nil(),
            message,
            bucket: Vec::new(),
        });
        self.system(tr!("tui-tprequest-sent", name = name));
    }

    fn offer_teleport(&mut self, to: Uuid, message: &str) {
        let message = match message.trim() {
            "" => tr!("tui-lure-message").to_owned(),
            m => m.to_owned(),
        };
        self.transcript_offer(to, self.agent(), im::LURE_USER, &message, false, 0);
        self.out.push(NetCommand::OfferTeleport { to: vec![to], message });
        self.system(tr!("tui-lure-sent", name = self.world.chat_name(to)));
    }

    /// Teleport a step in front of someone in the region, facing them
    /// (FSRadar::teleportToAvatar). A parcel landing point still wins.
    fn teleport_in_front(&mut self, id: Uuid) {
        self.stop_walk(tr!("tui-walk-cancelled"));
        if !self.rlva.can_teleport() {
            return self.system(tr!("tui-rlva-blocked"));
        }
        let name = self.world.chat_name(id);
        let Some((position, look_at)) = self.world.in_front_of(id) else {
            return self.system(tr!("tui-teleport-avatar-unknown", name = name));
        };
        // The next AgentUpdate keeps facing them.
        self.yaw = look_at.y.atan2(look_at.x);
        self.out.push(NetCommand::TeleportTo {
            handle: self.world.region,
            position,
            look_at,
        });
        self.system(tr!("tui-teleport-avatar", name = name));
    }

    pub fn walking(&self) -> bool {
        self.walk.is_some()
    }

    fn walk_ready(&self) -> bool {
        use crate::ao::State;
        !self.offline
            && self.quitting.is_none()
            && !self.afk
            && !self.world.on_object()
            && !matches!(
                self.ao.state,
                Some(
                    State::Sitting
                        | State::GroundSit
                        | State::Hovering
                        | State::Flying
                        | State::FlyingSlow
                        | State::FlyingUp
                        | State::FlyingDown
                        | State::Falling
                        | State::Jumping
                        | State::PreJumping
                )
            )
    }

    fn walk_to(&mut self, id: Uuid, now: Instant) {
        let nearby = self.world.radar().into_iter().find(|a| a.id == id);
        let target = self.world.in_front_of(id);
        let Some((position, look_at)) = target.filter(|(p, _)| {
            nearby.as_ref().is_some_and(|a| !a.coarse && a.distance <= WALK_RANGE)
                && p.is_finite()
                && (p.z - self.world.self_position().z).abs() <= 2.0
                && self.walk_ready()
        }) else {
            return self.system(tr!("tui-walk-unavailable-100"));
        };
        self.stop_walk(tr!("tui-walk-cancelled"));
        self.walk = Some(Walk {
            position,
            look_at,
            best_distance: f32::INFINITY,
            started: now,
            progress: now,
            next: now,
        });
        self.system(tr!("tui-walk-started", name = self.world.chat_name(id)));
        self.update_walk(now);
    }

    fn stop_walk(&mut self, message: &str) {
        if self.walk.take().is_some() {
            self.out.push(NetCommand::OneShotControl(control::STOP));
            self.system(message);
        }
    }

    fn update_walk(&mut self, now: Instant) {
        if self.walk.is_none() {
            return;
        }
        if !self.walk_ready() {
            return self.stop_walk(tr!("tui-walk-cancelled"));
        }
        let Some(walk) = &mut self.walk else { return };
        if now < walk.next {
            return;
        }
        walk.next = now + WALK_TICK;
        let delta = walk.position - self.world.self_position();
        let distance = delta.truncate().length();
        if !delta.is_finite() || delta.z.abs() > 2.0 {
            return self.stop_walk(tr!("tui-walk-blocked"));
        }
        if distance <= 0.8 {
            self.yaw = walk.look_at.y.atan2(walk.look_at.x);
            return self.stop_walk(tr!("tui-walk-arrived"));
        }
        if distance < walk.best_distance - 0.05 {
            walk.best_distance = distance;
            walk.progress = now;
        }
        if now - walk.progress >= WALK_STALL || now - walk.started >= WALK_LIMIT {
            return self.stop_walk(tr!("tui-walk-blocked"));
        }
        self.yaw = delta.y.atan2(delta.x);
    }

    fn sit(&mut self, target: Uuid) {
        self.stop_walk(tr!("tui-walk-cancelled"));
        if !self.rlva.can_sit() {
            return self.system(tr!("tui-rlva-blocked"));
        }
        self.out.push(NetCommand::RequestSit {
            handle: self.world.region,
            target,
            offset: Vec3::ZERO,
        });
    }

    fn stand(&mut self) {
        if self.rlva.can_unsit() {
            self.out.push(NetCommand::OneShotControl(control::STAND_UP));
        } else {
            self.system(tr!("tui-rlva-blocked"));
        }
    }

    fn set_afk(&mut self, afk: bool, auto: bool) {
        if afk == self.afk {
            return;
        }
        self.afk = afk;
        self.afk_auto = afk && auto;
        if afk {
            self.stop_walk(tr!("tui-walk-cancelled"));
            self.afk_replied.clear();
        }
        self.out.push(NetCommand::AgentAnimationChanges {
            changes: vec![(AWAY_ANIM, afk)],
        });
        self.system(if afk { tr!("tui-afk-on") } else { tr!("tui-afk-off") });
    }

    fn begin_quit(&mut self, now: Instant) {
        self.stop_walk(tr!("tui-walk-cancelled"));
        if self.offline {
            self.quit = true;
            return;
        }
        if self.quitting.is_none() {
            self.quitting = Some(now);
            self.stop_typing();
            self.out.push(NetCommand::Logout);
            self.system(tr!("tui-logging-out"));
        }
    }

    // ---- typing ----------------------------------------------------------

    /// LLFloaterIMNearbyChat::onChatBoxKeystroke: commands do not animate.
    fn note_typing(&mut self, now: Instant) {
        let text = self.input.trim_start();
        let silent = text.is_empty() || (text.starts_with('/') && !text.starts_with("/me")) || self.afk;
        match self.world.buffers[self.current].kind {
            BufferKind::Local => {
                if silent {
                    self.stop_typing();
                } else {
                    if self.typing.is_none() {
                        self.out.push(NetCommand::Chat {
                            message: String::new(),
                            channel: 0,
                            chat_type: ChatType::StartTyping,
                        });
                    }
                    self.typing = Some(now);
                }
            }
            BufferKind::Im(to) => {
                if silent {
                    self.stop_typing();
                } else {
                    if self.im_typing.is_none() {
                        let session = p2p_session(self.agent(), to);
                        self.out.push(NetCommand::SendImDialog {
                            to,
                            dialog: im::TYPING_START,
                            id: session,
                            message: "typing".into(),
                            bucket: Vec::new(),
                        });
                    }
                    self.im_typing = Some((to, now));
                }
            }
            _ => {}
        }
    }

    fn stop_typing(&mut self) {
        if self.typing.take().is_some() {
            self.out.push(NetCommand::Chat {
                message: String::new(),
                channel: 0,
                chat_type: ChatType::StopTyping,
            });
        }
        if let Some((to, _)) = self.im_typing.take() {
            let session = p2p_session(self.agent(), to);
            self.out.push(NetCommand::SendImDialog {
                to,
                dialog: im::TYPING_STOP,
                id: session,
                message: "typing".into(),
                bucket: Vec::new(),
            });
        }
    }

    // ---- clock -----------------------------------------------------------

    pub fn tick(&mut self, now: Instant) {
        if self.inv.poll_cache() {
            self.after_inventory(now);
        }
        self.update_walk(now);
        while self.paced.front().is_some_and(|(t, _)| *t <= now) {
            if let Some((_, cmd)) = self.paced.pop_front() {
                self.out.push(cmd);
            }
        }
        if self.typing.is_some_and(|t| now - t >= TYPING_IDLE) || self.im_typing.is_some_and(|(_, t)| now - t >= TYPING_IDLE) {
            self.stop_typing();
        }
        if self.props_at.is_none_or(|t| now - t >= PROPS_EVERY) {
            self.props_at = Some(now);
            for object in self.world.take_property_requests(self.config.far, PROPS_BATCH) {
                self.out.push(NetCommand::RequestObjectProperties {
                    handle: self.world.region,
                    object,
                });
            }
        }
        let changes = self.ao.update(now, None);
        self.animate(changes);
        let worn = self.world.worn_items();
        let cmds = self.outfit.update(&mut self.inv, &worn, self.handshake, now);
        self.out.extend(cmds);
        let legacy = self.world.take_legacy_name_requests();
        if !legacy.is_empty() {
            self.out.push(NetCommand::RequestNames(legacy));
        }
        let display = self.world.take_display_name_requests();
        if !display.is_empty() {
            self.out.push(NetCommand::RequestDisplayNames(display));
        }
        if self.config.afk_minutes > 0
            && !self.afk
            && now.saturating_duration_since(self.last_input) >= Duration::from_secs(self.config.afk_minutes * 60)
        {
            self.set_afk(true, true);
        }
        if self.quitting.is_some_and(|t| now - t >= QUIT_WAIT) {
            self.quit = true;
        }
        if self.quit_armed.is_some_and(|t| now - t >= PROMPT_QUIET) {
            self.quit_armed = None;
        }
        if self
            .balance_change
            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= BALANCE_DELTA_TTL)
        {
            self.balance_change = None;
            self.dirty = true;
        }
        if let Overlay::Pay(pay) = &mut self.overlay
            && let PayStage::Sending { amount, since } = pay.stage
            && now.saturating_duration_since(since) >= PAY_ANSWER_WAIT
        {
            pay.stage = PayStage::Sent { amount, balance: None };
            self.dirty = true;
        }
    }

    /// The next instant `tick` has work at, besides the 1 Hz status tick.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.paced
            .front()
            .map(|(t, _)| *t)
            .into_iter()
            .chain(self.walk.as_ref().map(|w| w.next))
            .min()
    }

    pub fn controls(&self) -> AgentControls {
        let mut c = AgentControls::default();
        let rot = Quat::from_rotation_z(self.yaw);
        c.body_rotation = rot;
        c.head_rotation = rot;
        let at = rot * Vec3::X;
        c.camera_at = at;
        c.camera_left = rot * Vec3::Y;
        c.camera_up = Vec3::Z;
        // A third-person camera behind the avatar: the interest list is
        // centred on the camera, and `far` keeps it small.
        c.camera_center = self.world.self_position() - at * 3.0 + Vec3::Z;
        c.far = self.config.far;
        let mut flags = 0;
        if self.walk.is_some() && self.walk_ready() {
            flags |= control::AT_POS;
        }
        if self.afk {
            flags |= control::AWAY;
        }
        c.control_flags = flags;
        if self.typing.is_some() {
            c.state |= AGENT_STATE_TYPING;
        }
        c
    }

    // ---- keys ------------------------------------------------------------

    pub fn on_paste(&mut self, text: &str, now: Instant) {
        let can_im = match &self.overlay {
            Overlay::Pay(pay) => self.rlva.can_im(pay.to),
            _ => true,
        };
        match &mut self.overlay {
            Overlay::Dialog { text: t, .. } => t.push_str(text),
            Overlay::Palette { query, .. } => query.push_str(text.lines().next().unwrap_or("")),
            Overlay::Pay(pay) if pay.stage == PayStage::Edit => match pay.field {
                PayField::Amount => {
                    for c in text.chars().filter(char::is_ascii_digit) {
                        push_pay_digit(&mut pay.amount, c);
                    }
                }
                PayField::Message if can_im => {
                    for c in text.lines().next().unwrap_or("").chars() {
                        if pay.message.len() + c.len_utf8() > PAY_MESSAGE_BYTES {
                            break;
                        }
                        pay.message.push(c);
                    }
                }
                PayField::Message => {}
            },
            Overlay::None if self.config.keys == Keymap::Chat || self.mode == Mode::Insert => {
                let text = text.replace("\r\n", "\n");
                self.focus_composer();
                self.input.insert_str(self.cursor, &text);
                self.cursor += text.len();
                self.refresh_menu();
                self.note_typing(now);
            }
            _ => {}
        }
        self.last_input = now;
        self.dirty = true;
    }

    pub fn note_activity(&mut self, now: Instant) {
        self.last_input = now;
        if self.afk_auto {
            self.set_afk(false, false);
        }
        self.dirty = true;
    }

    /// Returns true when the screen needs a redraw.
    pub fn on_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        self.note_activity(now);
        if key.code == KeyCode::Esc {
            self.stop_walk(tr!("tui-walk-cancelled"));
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            if self.quit_armed.is_some() || self.offline {
                self.begin_quit(now);
            } else {
                self.quit_armed = Some(now);
                self.system(tr!("tui-quit-confirm"));
            }
            return true;
        }
        match self.overlay {
            Overlay::Dialog { .. } => return self.dialog_key(key, now),
            Overlay::Palette { .. } => return self.palette_key(key, now),
            Overlay::Pay(_) => return self.pay_key(key, now),
            Overlay::Inspect { .. } => {
                let id = self.inspect.unwrap_or(self.agent());
                let act = match key.code {
                    KeyCode::Char(c) if !ctrl => PersonAct::from_key(c).filter(|a| *a != PersonAct::Inspect),
                    _ => None,
                };
                if let Some(act) = act {
                    if act != PersonAct::Pay || id != self.agent() {
                        self.person_act(id, act, now);
                    }
                    return true;
                }
                self.scroll_overlay(key.code);
                return true;
            }
            Overlay::Notecard { .. } | Overlay::Help { .. } => {
                self.scroll_overlay(key.code);
                return true;
            }
            Overlay::Actions { .. } => return self.actions_key(key, now),
            Overlay::None => {}
        }
        if ctrl && key.code == KeyCode::Char(' ') {
            self.overlay = Overlay::Palette {
                query: String::new(),
                selected: 0,
                filter: Filter::All,
            };
            return true;
        }
        if self.chord(key, now) {
            return true;
        }
        if self.config.keys == Keymap::Chat {
            return self.chat_key(key, now);
        }
        if self.searching {
            return self.search_key(key);
        }
        match self.mode {
            Mode::Insert => self.insert_key(key, now),
            Mode::Normal => (self.focus == Focus::Sidebar && self.sidebar && self.sidebar_key(key, now)) || self.normal_key(key, now),
        }
    }

    fn scroll_overlay(&mut self, key: KeyCode) {
        if let Overlay::Notecard { scroll, .. } | Overlay::Inspect { scroll } | Overlay::Help { scroll } = &mut self.overlay {
            match key {
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown | KeyCode::Char(' ') => *scroll += PAGE,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(PAGE),
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
                _ => {}
            }
        }
    }

    fn search_key(&mut self, key: KeyEvent) -> bool {
        let q = self.search.get_or_insert_with(String::new);
        match key.code {
            KeyCode::Esc => {
                self.search = None;
                self.searching = false;
            }
            KeyCode::Enter => self.searching = false,
            KeyCode::Backspace => {
                q.pop();
            }
            KeyCode::Char(c) => q.push(c),
            _ => {}
        }
        self.scroll = 0;
        true
    }

    fn insert_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let menu = !self.menu_items().is_empty();
        match key.code {
            KeyCode::Esc if self.config.keys == Keymap::Vim => {
                self.mode = Mode::Normal;
                self.stop_typing();
                return true;
            }
            KeyCode::Enter if alt || key.modifiers.contains(KeyModifiers::SHIFT) => self.insert_text("\n"),
            KeyCode::Enter => {
                // A half-typed command is finished, not run: `/ho` + Enter makes `/home `.
                let partial = self.menu_prefix().is_some_and(|word| !self.is_known_command(word));
                if menu && partial && self.menu_complete() {
                    return true;
                }
                self.submit(now);
                return true;
            }
            KeyCode::PageUp => self.scroll += PAGE,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(PAGE),
            KeyCode::Up | KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                let rows = crate::composer::rows(&self.input, self.composer_width);
                let row = crate::composer::cursor_row(&rows, self.cursor);
                let column = crate::composer::column(&self.input, rows[row].start, self.cursor);
                let next = if key.code == KeyCode::Up {
                    row.saturating_sub(1)
                } else {
                    (row + 1).min(rows.len() - 1)
                };
                let mut cursor = crate::composer::at_column(&self.input, &rows[next], column);
                if next != row
                    && cursor == rows[next].end
                    && rows.get(next + 1).is_some_and(|following| following.start == cursor)
                    && cursor > rows[next].start
                {
                    cursor = prev_boundary(&self.input, cursor);
                }
                self.cursor = cursor;
                return true;
            }
            KeyCode::Up if menu => {
                self.menu.selected = self.menu.selected.min(self.menu_items().len() - 1).saturating_sub(1);
                return true;
            }
            KeyCode::Down if menu => {
                self.menu.selected = (self.menu.selected + 1).min(self.menu_items().len() - 1);
                return true;
            }
            KeyCode::Up => self.history_step(true),
            KeyCode::Down => self.history_step(false),
            KeyCode::Left => self.cursor = prev_boundary(&self.input, self.cursor),
            KeyCode::Right => self.cursor = next_boundary(&self.input, self.cursor),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.input.len(),
            KeyCode::Char('u') if ctrl => {
                self.input.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let before = &self.input[..self.cursor];
                let start = before.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
                self.input.drain(start..self.cursor);
                self.cursor = start;
            }
            KeyCode::Backspace => {
                let p = prev_boundary(&self.input, self.cursor);
                self.input.drain(p..self.cursor);
                self.cursor = p;
            }
            KeyCode::Delete => {
                let n = next_boundary(&self.input, self.cursor);
                self.input.drain(self.cursor..n);
            }
            KeyCode::Tab if menu && self.menu_complete() => return true,
            KeyCode::Tab => self.complete_name(),
            KeyCode::Char(c) if !ctrl && !alt => {
                let mut b = [0; 4];
                self.insert_text(c.encode_utf8(&mut b));
            }
            _ => return false,
        }
        self.refresh_menu();
        self.note_typing(now);
        true
    }

    fn insert_text(&mut self, text: &str) {
        self.input.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn history_step(&mut self, back: bool) {
        if self.history.is_empty() {
            return;
        }
        let pos = match (self.history_pos, back) {
            (None, true) => {
                self.draft = self.input.clone();
                Some(self.history.len() - 1)
            }
            (None, false) => return,
            (Some(p), true) => Some(p.saturating_sub(1)),
            (Some(p), false) if p + 1 < self.history.len() => Some(p + 1),
            (Some(_), false) => None,
        };
        self.history_pos = pos;
        self.input = pos.map_or_else(|| std::mem::take(&mut self.draft), |p| self.history[p].clone());
        self.cursor = self.input.len();
        self.refresh_menu();
    }

    /// Tab completes the word before the cursor with a nearby or friend name.
    fn complete_name(&mut self) {
        let before = &self.input[..self.cursor];
        let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let word = before[start..].to_lowercase();
        if word.is_empty() {
            return;
        }
        let found = self
            .world
            .radar()
            .into_iter()
            .map(|n| n.id)
            .chain(self.friends.sorted(|id| self.world.list_name(id)))
            .find_map(|id| {
                self.world
                    .names
                    .get(&id)
                    .and_then(|n| n.search_terms().into_iter().find(|s| s.to_lowercase().starts_with(&word)))
                    .or_else(|| {
                        let fallback = self.world.list_name(id);
                        fallback.to_lowercase().starts_with(&word).then_some(fallback)
                    })
            });
        if let Some(name) = found {
            self.input.replace_range(start..self.cursor, &name);
            self.cursor = start + name.len();
        }
    }

    // ---- the keyboard without modes ---------------------------------------

    /// Chords no terminal multiplexer binds (Zellij takes Ctrl+g/q/p/n/s/o/t/h/b
    /// and Alt+f/n/i/o/h/j/k/l, the arrows, `=`, `+`, `-`, `[`, `]` and `p`):
    /// Alt+1-9 jump to a chat, Alt+a to the next unread one, F5/F6 step
    /// through them, F1 is help, F2 the palette, F3 the sidebar.
    fn chord(&mut self, key: KeyEvent, now: Instant) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let plain = key.modifiers.is_empty();
        let n = self.world.buffers.len();
        match key.code {
            KeyCode::Char(c @ '1'..='9') if alt => self.switch(c as usize - '1' as usize),
            KeyCode::Char('a') if alt => self.cycle_unread(true),
            KeyCode::F(5) if plain => self.switch((self.current + n - 1) % n),
            KeyCode::F(6) if plain => self.switch((self.current + 1) % n),
            KeyCode::F(1) if plain => self.run_command(Cmd::Help, "", now),
            KeyCode::F(2) if plain => self.run_command(Cmd::Palette, "", now),
            KeyCode::F(4) if plain => self.run_command(Cmd::Dialogs, "", now),
            KeyCode::F(3) if plain => {
                if self.sidebar && self.focus == Focus::Sidebar {
                    self.focus_composer();
                } else {
                    self.show_tab(self.tab);
                }
            }
            _ => return false,
        }
        true
    }

    /// The default keyboard: the composer takes every key that is not a
    /// navigation key of the thing that has the focus. Typing never runs
    /// anything by accident.
    fn chat_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        if self.focus == Focus::Sidebar && self.sidebar {
            if self.sidebar_nav_key(key, now) {
                return true;
            }
            // Text wins: whatever the list does not own is typed.
            self.focus = Focus::Chat;
        }
        if key.code == KeyCode::Esc {
            if !self.menu_items().is_empty() {
                self.menu.dismissed = true;
                self.menu.text.clone_from(&self.input);
            } else if self.search.is_some() {
                self.search = None;
                self.scroll = 0;
            }
            return true;
        }
        self.insert_key(key, now)
    }

    fn sidebar_nav_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return false;
        }
        let rows = self.rows();
        let at = self.picked(&rows).and_then(|r| rows.iter().position(|x| *x == r)).unwrap_or(0);
        match key.code {
            KeyCode::Down => self.pick = rows.get((at + 1).min(rows.len().saturating_sub(1))).copied(),
            KeyCode::Up => self.pick = rows.get(at.saturating_sub(1)).copied(),
            KeyCode::Home => self.pick = rows.first().copied(),
            KeyCode::End => self.pick = rows.last().copied(),
            KeyCode::Left => self.cycle_tab(false),
            KeyCode::Right => self.cycle_tab(true),
            KeyCode::Enter => self.activate_row(now),
            KeyCode::Esc => self.focus = Focus::Chat,
            _ => return false,
        }
        true
    }

    fn cycle_tab(&mut self, forward: bool) {
        let order = [Tab::Radar, Tab::Friends, Tab::Go];
        let n = order.len();
        let i = order.iter().position(|t| *t == self.tab).unwrap_or(0);
        self.tab = order[if forward { (i + 1) % n } else { (i + n - 1) % n }];
        self.pick = None;
    }

    /// Enter on a sidebar row: a person opens the menu of what can be done
    /// to them (the row's usual action first), a seat or an AO set acts.
    fn activate_row(&mut self, now: Instant) {
        let rows = self.rows();
        match self.picked(&rows) {
            Some(Row::Avatar(id)) => self.open_actions(id, Some(PersonAct::Inspect)),
            Some(Row::Friend(id)) => self.open_actions(id, Some(PersonAct::Im)),
            Some(Row::Person(id)) => self.open_actions(id, Some(PersonAct::TeleportTo)),
            _ => self.default_action(now),
        }
    }

    /// The row's usual action, as a double-click or the Open button does it:
    /// inspect an avatar, IM a friend, sit, teleport in front, pick an AO set.
    pub fn default_action(&mut self, now: Instant) {
        self.answering(|app| app.default_action_now(now));
    }

    fn default_action_now(&mut self, now: Instant) {
        let rows = self.rows();
        match self.picked(&rows) {
            Some(Row::Avatar(id)) => self.open_inspect(id),
            Some(Row::Friend(id)) => self.open_im(id),
            Some(Row::Sit(id)) => self.sit(id),
            Some(Row::Person(id)) => self.teleport_in_front(id),
            Some(Row::AoSet(i)) => {
                let changes = self.ao.select(now, i);
                self.animate(changes);
            }
            None => {}
        }
    }

    pub fn open_actions(&mut self, id: Uuid, first: Option<PersonAct>) {
        self.world.ask_name(id);
        let mut items = if id == self.agent() {
            vec![PersonAct::Inspect]
        } else {
            vec![
                PersonAct::Inspect,
                PersonAct::Im,
                PersonAct::Pay,
                PersonAct::Walk,
                PersonAct::TeleportTo,
                PersonAct::OfferTp,
                PersonAct::RequestTp,
            ]
        };
        if let Some(first) = first.filter(|f| items.contains(f)) {
            items.retain(|a| *a != first);
            items.insert(0, first);
        }
        self.overlay = Overlay::Actions {
            target: id,
            items,
            selected: 0,
        };
        self.dirty = true;
    }

    fn actions_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let Overlay::Actions { target, items, selected } = &mut self.overlay else {
            return false;
        };
        let target = *target;
        let free = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let pick = match key.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
                return true;
            }
            KeyCode::Up => {
                *selected = selected.saturating_sub(1);
                return true;
            }
            KeyCode::Down => {
                *selected = (*selected + 1).min(items.len().saturating_sub(1));
                return true;
            }
            KeyCode::Enter => items.get(*selected).copied(),
            KeyCode::Char(c) if free => PersonAct::from_key(c).filter(|a| items.contains(a)),
            _ => None,
        };
        if let Some(act) = pick {
            self.overlay = Overlay::None;
            self.person_act(target, act, now);
        }
        true
    }

    /// Does `act` to `id`: the one place the sidebar buttons, the actions
    /// menu, Inspect and the keys of the vim keymap all end up.
    pub fn person_act(&mut self, id: Uuid, act: PersonAct, now: Instant) {
        self.answering(|app| app.person_act_now(id, act, now));
    }

    fn person_act_now(&mut self, id: Uuid, act: PersonAct, now: Instant) {
        if act != PersonAct::OfferTp {
            self.overlay = Overlay::None;
        }
        match act {
            PersonAct::Inspect => self.open_inspect(id),
            PersonAct::Im => self.open_im(id),
            PersonAct::Pay => self.open_pay(id, None),
            PersonAct::Walk => self.walk_to(id, now),
            PersonAct::TeleportTo => self.teleport_in_front(id),
            PersonAct::OfferTp => self.offer_teleport(id, ""),
            // The message is typed, as in Firestorm's request dialog.
            PersonAct::RequestTp => {
                self.open_im(id);
                self.compose_if_empty("/tprequest ");
            }
        }
        self.dirty = true;
    }

    /// The sidebar buttons: `act` on the selected person.
    pub fn act_on_picked(&mut self, act: PersonAct, now: Instant) {
        let rows = self.rows();
        if let Some(Row::Avatar(id) | Row::Friend(id) | Row::Person(id)) = self.picked(&rows) {
            self.person_act(id, act, now);
        }
    }

    // ---- the `/command` menu ----------------------------------------------

    /// The word after the slash while the line is still only that word.
    fn menu_prefix(&self) -> Option<&str> {
        let rest = self.input.strip_prefix('/')?;
        if rest.chars().any(char::is_whitespace) || rest.chars().next().is_some_and(|c| !c.is_ascii_alphabetic()) {
            return None;
        }
        Some(rest)
    }

    fn is_known_command(&self, word: &str) -> bool {
        commands::find(word).is_some() || self.config.macros.contains_key(&word.to_lowercase())
    }

    /// Commands (and macros) the half-typed word could become; empty when
    /// there is nothing to offer or it is not on screen.
    pub fn menu_items(&self) -> Vec<commands::Suggestion> {
        let typing = self.overlay == Overlay::None && !self.searching && self.focus == Focus::Chat;
        let in_front = self.config.keys == Keymap::Chat || self.mode == Mode::Insert;
        if !typing || !in_front || (self.menu.dismissed && self.menu.text == self.input) {
            return Vec::new();
        }
        self.menu_prefix()
            .map_or_else(Vec::new, |word| commands::suggestions(word, &self.config.macros))
    }

    /// Called after the line changes: back to the first row for a new word,
    /// and a menu put away comes back once the line is not the same.
    fn refresh_menu(&mut self) {
        let prefix = self.menu_prefix().unwrap_or_default().to_owned();
        if self.menu.prefix != prefix {
            self.menu.prefix = prefix;
            self.menu.selected = 0;
        }
        if self.menu.dismissed && self.menu.text != self.input {
            self.menu.dismissed = false;
        }
    }

    /// Tab, Enter on a half-typed word, or a click: the chosen row's name.
    pub fn menu_complete(&mut self) -> bool {
        let items = self.menu_items();
        let Some(pick) = items.get(self.menu.selected.min(items.len().saturating_sub(1))) else {
            return false;
        };
        let line = format!("/{} ", pick.name);
        self.compose(&line);
        true
    }

    pub fn menu_pick(&mut self, index: usize) {
        self.menu.selected = index;
        self.menu_complete();
    }

    fn toggle_tab(&mut self, tab: Tab) {
        if self.sidebar && self.focus == Focus::Sidebar && self.tab == tab {
            self.focus = Focus::Chat;
        } else {
            self.sidebar = true;
            self.focus = Focus::Sidebar;
            self.tab = tab;
            self.pick = None;
        }
    }

    fn normal_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        match key.code {
            KeyCode::Char('i') | KeyCode::Enter => {
                self.mode = Mode::Insert;
                self.focus = Focus::Chat;
            }
            KeyCode::Esc => {
                self.focus = Focus::Chat;
                self.search = None;
            }
            KeyCode::Char(c @ '1'..='9') => self.switch(c as usize - '1' as usize),
            KeyCode::Tab => self.cycle_unread(true),
            KeyCode::BackTab => self.cycle_unread(false),
            KeyCode::Char('[') => {
                let n = self.world.buffers.len();
                self.switch((self.current + n - 1) % n);
            }
            KeyCode::Char(']') => self.switch((self.current + 1) % self.world.buffers.len()),
            KeyCode::Char('r') => self.toggle_tab(Tab::Radar),
            KeyCode::Char('a') => self.toggle_tab(Tab::Go),
            KeyCode::Char('f') => self.toggle_tab(Tab::Friends),
            KeyCode::Char('p') => {
                let id = self.im_target().or(self.inspect).unwrap_or(self.agent());
                self.open_inspect(id);
            }
            KeyCode::Char('$') => {
                if let Some(id) = self.im_target().or(self.inspect).filter(|id| *id != self.agent()) {
                    self.open_pay(id, None);
                }
            }
            KeyCode::Char('s') => {
                self.sidebar = !self.sidebar;
                if !self.sidebar {
                    self.focus = Focus::Chat;
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                let changes = self.ao.step(now, key.code == KeyCode::Char('n'));
                self.animate(changes);
            }
            KeyCode::Char('A') => {
                let changes = self.ao.toggle(now);
                self.animate(changes);
            }
            KeyCode::Char('S') => {
                let changes = self.ao.toggle_sits(now);
                self.animate(changes);
            }
            KeyCode::Char('C') => {
                let changes = self.ao.toggle_cycle(now);
                self.animate(changes);
            }
            KeyCode::Char('o') => {
                self.overlay = Overlay::Palette {
                    query: String::new(),
                    selected: 0,
                    filter: Filter::Outfits,
                }
            }
            KeyCode::Char('d') => self.open_dialog(None),
            KeyCode::Char('x') => self.stand(),
            KeyCode::Char('z') => self.set_afk(!self.afk, false),
            KeyCode::Char('/') => {
                self.searching = true;
                self.search = Some(String::new());
            }
            KeyCode::Char('?') => self.overlay = Overlay::Help { scroll: 0 },
            KeyCode::Char('c') => self.close_buffer(),
            KeyCode::Char('k') => self.scroll += 1,
            KeyCode::Char('j') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageUp => self.scroll += PAGE,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(PAGE),
            KeyCode::Char('g') => self.scroll = usize::MAX / 2,
            KeyCode::Char('G') => self.scroll = 0,
            _ => return false,
        }
        true
    }

    /// People one can teleport in front of: in the region, within shout
    /// range, with a known height.
    pub fn go_people(&self) -> Vec<world::Nearby> {
        self.world
            .radar()
            .into_iter()
            .filter(|n| n.distance <= GO_RANGE && self.world.in_front_of(n.id).is_some())
            .collect()
    }

    /// The rows of the sidebar tab in front, in display order.
    pub fn rows(&self) -> Vec<Row> {
        match self.tab {
            Tab::Radar => self.world.radar().into_iter().map(|n| Row::Avatar(n.id)).collect(),
            Tab::Friends => self
                .friends
                .sorted(|id| self.world.list_name(id))
                .into_iter()
                .map(Row::Friend)
                .collect(),
            Tab::Go => self
                .world
                .sit_targets(self.config.far)
                .into_iter()
                .map(|t| Row::Sit(t.id))
                .chain(self.go_people().into_iter().map(|n| Row::Person(n.id)))
                .chain((0..self.ao.sets.len()).map(Row::AoSet))
                .collect(),
        }
    }

    /// The selected row: the picked target while it is listed, else the
    /// first row. The display and the keys both go through here.
    pub fn picked(&self, rows: &[Row]) -> Option<Row> {
        self.pick.filter(|p| rows.contains(p)).or_else(|| rows.first().copied())
    }

    fn sidebar_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let rows = self.rows();
        let row = self.picked(&rows);
        let at = row.and_then(|r| rows.iter().position(|x| *x == r)).unwrap_or(0);
        let person = match row {
            Some(Row::Avatar(id) | Row::Friend(id) | Row::Person(id)) => Some(id),
            _ => None,
        };
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.pick = rows.get((at + 1).min(rows.len().saturating_sub(1))).copied();
            }
            KeyCode::Char('k') | KeyCode::Up => self.pick = rows.get(at.saturating_sub(1)).copied(),
            KeyCode::Char('g') | KeyCode::Home => self.pick = rows.first().copied(),
            KeyCode::Char('G') | KeyCode::End => self.pick = rows.last().copied(),
            KeyCode::Char('h') | KeyCode::Char('l') => {
                let order = [Tab::Radar, Tab::Friends, Tab::Go];
                let n = order.len();
                let i = order.iter().position(|t| *t == self.tab).unwrap_or(0);
                self.tab = order[if key.code == KeyCode::Char('l') {
                    (i + 1) % n
                } else {
                    (i + n - 1) % n
                }];
                self.pick = None;
            }
            KeyCode::Esc => self.focus = Focus::Chat,
            KeyCode::Enter => self.default_action(now),
            KeyCode::Char('p') if person.is_some() => {
                if let Some(id) = person {
                    self.open_inspect(id);
                }
            }
            KeyCode::Char('w') if person.is_some() => {
                if let Some(id) = person {
                    self.walk_to(id, now);
                }
            }
            KeyCode::Char('m') if person.is_some() => {
                if let Some(id) = person {
                    self.open_im(id);
                }
            }
            KeyCode::Char('t') if person.is_some() => {
                if let Some(id) = person {
                    self.offer_teleport(id, "");
                }
            }
            KeyCode::Char('T') if person.is_some() => {
                if let Some(id) = person {
                    self.open_im(id);
                    self.compose_if_empty("/tprequest ");
                }
            }
            KeyCode::Char('$') if person.is_some() => {
                if let Some(id) = person {
                    self.open_pay(id, None);
                }
            }
            _ => return false,
        }
        true
    }

    fn open_inspect(&mut self, id: Uuid) {
        self.inspect = Some(id);
        self.world.ask_name(id);
        self.overlay = Overlay::Inspect { scroll: 0 };
    }

    // ---- L$ balance and payments -----------------------------------------

    /// Requests a fresh balance from the simulator (clicking the header balance
    /// or opening Pay before the initial reply arrives).
    pub fn request_balance(&mut self) {
        if !self.offline {
            self.out.push(NetCommand::RequestBalance);
        }
    }

    pub fn open_pay(&mut self, to: Uuid, preset_amount: Option<i32>) {
        if to.is_nil() || to == self.agent() {
            return;
        }
        if !self.rlva.can_pay() {
            self.system(tr!("tui-rlva-blocked"));
            return;
        }
        self.world.ask_name(to);
        if self.balance.is_none() {
            self.request_balance();
        }
        let amount = preset_amount
            .filter(|a| *a > 0)
            .or((self.last_pay_amount > 0).then_some(self.last_pay_amount))
            .map(|a| a.to_string())
            .unwrap_or_default();
        self.overlay = Overlay::Pay(PayOverlay {
            to,
            amount,
            message: String::new(),
            field: PayField::Amount,
            stage: PayStage::Edit,
        });
    }

    pub fn pay_set_quick_amount(&mut self, amount: i32) {
        if let Overlay::Pay(pay) = &mut self.overlay
            && pay.stage == PayStage::Edit
            && amount > 0
        {
            pay.amount = amount.to_string();
            pay.field = PayField::Amount;
            self.dirty = true;
        }
    }

    pub fn pay_select_field(&mut self, field: PayField) {
        let can_im = match &self.overlay {
            Overlay::Pay(pay) => self.rlva.can_im(pay.to),
            _ => false,
        };
        if let Overlay::Pay(pay) = &mut self.overlay
            && pay.stage == PayStage::Edit
            && (field == PayField::Amount || can_im)
        {
            pay.field = field;
            self.dirty = true;
        }
    }

    fn slash_pay(&mut self, args: &str) {
        let args = args.trim();
        if args.is_empty() {
            match self.im_target().filter(|id| *id != self.agent()) {
                Some(to) => self.open_pay(to, None),
                None => self.system(tr!("tui-usage-pay")),
            }
            return;
        }
        if let Some(amount) = parse_pay_amount(args)
            && let Some(to) = self.im_target().filter(|id| *id != self.agent())
        {
            self.open_pay(to, Some(amount));
            return;
        }
        if let Some((head, tail)) = args.rsplit_once(' ')
            && let Some(amount) = parse_pay_amount(tail)
            && let Some(to) = self.find_person(head).filter(|id| *id != self.agent())
        {
            self.open_pay(to, Some(amount));
            return;
        }
        match self.find_person(args).filter(|id| *id != self.agent()) {
            Some(to) => self.open_pay(to, None),
            None => self.system(tr!("tui-usage-pay")),
        }
    }

    fn on_balance(&mut self, balance: i32, now: Instant) {
        if let Some(old) = self.balance
            && balance != old
        {
            self.balance_change = Some((balance.saturating_sub(old), now));
        }
        self.balance = Some(balance);
        if let Overlay::Pay(pay) = &mut self.overlay {
            match pay.stage {
                PayStage::Sending { amount, .. } => {
                    pay.stage = PayStage::Sent {
                        amount,
                        balance: Some(balance),
                    };
                }
                PayStage::Sent { amount, balance: None } => {
                    pay.stage = PayStage::Sent {
                        amount,
                        balance: Some(balance),
                    };
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_money_transaction(
        &mut self,
        id: Uuid,
        success: bool,
        kind: i32,
        source: Uuid,
        source_group: bool,
        dest: Uuid,
        dest_group: bool,
        amount: i32,
        item: &str,
        description: &str,
    ) {
        if let Overlay::Pay(pay) = &mut self.overlay
            && kind == aurora_net::trans::GIFT
            && !dest_group
            && dest == pay.to
            && let PayStage::Sending { amount: sent_amount, .. } = pay.stage
        {
            pay.stage = if success {
                PayStage::Sent {
                    amount: sent_amount,
                    balance: None,
                }
            } else {
                let reason = description.trim();
                PayStage::Failed(if reason.is_empty() {
                    tr!("ui-pay-failed").to_owned()
                } else {
                    reason.to_owned()
                })
            };
        }
        if !id.is_nil() {
            if self.recent_transactions.contains(&id) {
                return;
            }
            if self.recent_transactions.len() >= MAX_RECENT_TRANSACTIONS {
                self.recent_transactions.pop_front();
            }
            self.recent_transactions.push_back(id);
        }
        let me = self.agent();
        let sent = source == me;
        let other = if sent { dest } else { source };
        if !success || amount <= 0 || (!sent && (dest != me || dest_group)) || other == me {
            return;
        }
        let other_is_group = if sent { dest_group } else { source_group };
        if !other.is_nil() && !other_is_group {
            self.world.ask_name(other);
        }
        let amount_str = aurora_i18n::integer(i64::from(amount));
        // "Payment" is the simulator's sentinel for an empty gift message
        // (reason_from_transaction_type, indra/newview/llviewermessage.cpp).
        let raw_msg = if item == "Payment" { "" } else { item.trim() };
        if kind == aurora_net::trans::GIFT && !source_group && !dest_group && !other.is_nil() {
            let name = self.world.chat_name(other);
            // FIRE-21803: hide payment message when RLVa blocks IMs from payer.
            let msg = if !sent && !self.rlva.can_recv_im(other) { "" } else { raw_msg };
            let text = match (sent, msg.is_empty()) {
                (true, true) => tr!("world-payments-you-paid", name = name, amount = amount_str),
                (true, false) => tr!(
                    "world-payments-you-paid-message",
                    name = name,
                    amount = amount_str,
                    message = msg.to_owned()
                ),
                (false, true) => tr!("world-payments-paid-you", name = name, amount = amount_str),
                (false, false) => tr!(
                    "world-payments-paid-you-message",
                    name = name,
                    amount = amount_str,
                    message = msg.to_owned()
                ),
            };
            self.system(text.clone());
            if let Some(buf) = self.world.find(BufferKind::Im(other)) {
                self.world.buffers[buf].push(
                    Line {
                        time: clock(),
                        who: String::new(),
                        speaker: None,
                        text,
                        kind: LineKind::System,
                        mention: false,
                    },
                    buf == self.current || sent,
                );
            }
        } else if !sent {
            let text = if !other.is_nil() && !source_group {
                let name = self.world.chat_name(other);
                let reason = match kind {
                    aurora_net::trans::OBJECT_SALE | aurora_net::trans::PAY_OBJECT if !item.trim().is_empty() => {
                        tr!("world-payments-for-item", item = item.trim().to_owned())
                    }
                    aurora_net::trans::LAND_SALE => tr!("world-payments-for-land").to_owned(),
                    aurora_net::trans::LAND_PASS_SALE => tr!("world-payments-for-land-pass").to_owned(),
                    aurora_net::trans::GROUP_LAND_DEED => tr!("world-payments-for-land-deed").to_owned(),
                    _ => String::new(),
                };
                if reason.is_empty() {
                    tr!("world-payments-paid-you", name = name, amount = amount_str)
                } else {
                    tr!("world-payments-paid-you-reason", name = name, amount = amount_str, reason = reason)
                }
            } else if !description.trim().is_empty() {
                description.trim().to_owned()
            } else {
                format!("{}: +{}", tr!("world-payments-received-title"), format_lindens(amount))
            };
            self.system(text);
        }
    }

    fn pay_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(pay) = (match &self.overlay {
            Overlay::Pay(p) => Some(p.clone()),
            _ => None,
        }) else {
            return false;
        };
        let can_im = self.rlva.can_im(pay.to);
        match pay.stage {
            PayStage::Edit => {
                if !can_im && let Overlay::Pay(p) = &mut self.overlay {
                    p.message.clear();
                    p.field = PayField::Amount;
                }
                match key.code {
                    KeyCode::Esc => self.overlay = Overlay::None,
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            p.field = if p.field == PayField::Amount && can_im {
                                PayField::Message
                            } else {
                                PayField::Amount
                            };
                        }
                    }
                    KeyCode::Enter => {
                        if !self.rlva.can_pay() {
                            if let Overlay::Pay(p) = &mut self.overlay {
                                p.stage = PayStage::Failed(tr!("tui-rlva-blocked").to_owned());
                            }
                            return true;
                        }
                        if let Some(amount) = parse_pay_amount(&pay.amount)
                            && self.balance.is_some_and(|b| b >= amount)
                            && let Overlay::Pay(p) = &mut self.overlay
                        {
                            p.stage = PayStage::Confirm(amount);
                        }
                    }
                    KeyCode::Backspace => {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            match p.field {
                                PayField::Amount => {
                                    p.amount.pop();
                                }
                                PayField::Message => {
                                    p.message.pop();
                                }
                            }
                        }
                    }
                    KeyCode::Char('u') if ctrl => {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            match p.field {
                                PayField::Amount => p.amount.clear(),
                                PayField::Message => p.message.clear(),
                            }
                        }
                    }
                    KeyCode::Char(c) if !ctrl && !alt => {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            match p.field {
                                PayField::Amount if c.is_ascii_digit() => push_pay_digit(&mut p.amount, c),
                                PayField::Message if can_im && p.message.len() + c.len_utf8() <= PAY_MESSAGE_BYTES => {
                                    p.message.push(c);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            PayStage::Confirm(amount) => match key.code {
                KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('n') | KeyCode::Char('N') => {
                    if let Overlay::Pay(p) = &mut self.overlay {
                        p.stage = PayStage::Edit;
                    }
                }
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if !self.rlva.can_pay() {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            p.stage = PayStage::Failed(tr!("tui-rlva-blocked").to_owned());
                        }
                        return true;
                    }
                    if !self.balance.is_some_and(|b| b >= amount) {
                        if let Overlay::Pay(p) = &mut self.overlay {
                            p.stage = PayStage::Failed(tr!("common-insufficient-or-unknown-balance").to_owned());
                        }
                        return true;
                    }
                    self.last_pay_amount = amount;
                    let message = if can_im { pay.message.trim().to_owned() } else { String::new() };
                    self.out.push(NetCommand::PayResident {
                        to: pay.to,
                        group: false,
                        amount,
                        message,
                    });
                    if let Overlay::Pay(p) = &mut self.overlay {
                        p.stage = PayStage::Sending { amount, since: now };
                    }
                }
                _ => {}
            },
            PayStage::Sending { .. } => {
                if key.code == KeyCode::Esc {
                    self.overlay = Overlay::None;
                }
            }
            PayStage::Sent { .. } | PayStage::Failed(_) => match key.code {
                KeyCode::Esc | KeyCode::Enter => self.overlay = Overlay::None,
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    if let Overlay::Pay(p) = &mut self.overlay {
                        p.message.clear();
                        p.field = PayField::Amount;
                        p.stage = PayStage::Edit;
                    }
                }
                _ => {}
            },
        }
        true
    }

    /// Their IM buffer, ready to type in.
    fn open_im(&mut self, id: Uuid) {
        let i = self.im_buffer(id);
        self.switch(i);
        self.focus_composer();
    }

    // ---- prompts and palette --------------------------------------------

    fn open_dialog(&mut self, after: Option<u64>) {
        let next = match after {
            Some(id) => {
                let i = self.dialogs.items.iter().position(|p| p.id == id).map_or(0, |i| i + 1);
                self.dialogs.items.get(i).or_else(|| self.dialogs.items.front())
            }
            None => self.dialogs.items.front(),
        };
        self.overlay = match next {
            Some(p) => Overlay::Dialog {
                id: p.id,
                text: String::new(),
            },
            None => Overlay::None,
        };
    }

    fn answer(&mut self, id: u64, answer: Answer) {
        if let Some(prompt) = self.dialogs.items.iter().find(|p| p.id == id)
            && let Kind::Url { url } = &prompt.kind
            && answer == Answer::Yes
            && (!(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(char::is_control))
        {
            self.system(tr!("tui-url-invalid"));
            return;
        }
        let Some(prompt) = self.dialogs.take(id) else { return };
        if matches!(prompt.kind, Kind::Lure { .. }) && answer == Answer::Yes && !self.rlva.can_accept_lure() {
            self.system(tr!("tui-rlva-blocked"));
        } else if let Kind::TeleportRequest { from } = prompt.kind {
            // Desktop Aurora's answer_teleport_invite: Yes sends an offer;
            // declining a request sends no packet.
            if answer == Answer::Yes {
                if self.rlva.can_accept_teleport_request(from) {
                    self.offer_teleport(from, "");
                } else {
                    self.system(tr!("tui-rlva-blocked"));
                }
            }
        } else if let Kind::Url { url } = &prompt.kind {
            if answer == Answer::Yes {
                self.open_urls.push(url.clone());
            }
        } else {
            let folder = match prompt.kind {
                Kind::Offer { asset_type, .. } => self.inv.find_typed(asset_type as i32).unwrap_or(self.inv.root),
                _ => Uuid::nil(),
            };
            self.out.extend(dialogs::answer(&prompt, &answer, folder));
        }
        self.open_dialog(None);
        if self.input.is_empty() {
            return;
        }
        // Back to the sentence being typed rather than the next prompt.
        self.overlay = Overlay::None;
    }

    fn dialog_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let Overlay::Dialog { id, text } = &mut self.overlay else {
            return false;
        };
        let id = *id;
        let Some(prompt) = self.dialogs.items.iter().find(|p| p.id == id) else {
            self.overlay = Overlay::None;
            return true;
        };
        match &prompt.kind {
            Kind::TextBox { .. } => match key.code {
                KeyCode::Esc => self.overlay = Overlay::None,
                KeyCode::Enter => {
                    let t = std::mem::take(text);
                    let a = if t.is_empty() { Answer::Ignore } else { Answer::Text(t) };
                    self.answer(id, a);
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Tab => self.open_dialog(Some(id)),
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
                _ => {}
            },
            Kind::Menu { buttons, .. } => {
                let count = buttons.len();
                let yes_no = dialogs::yes_no(buttons);
                match key.code {
                    KeyCode::Enter if count > 0 => self.answer(id, Answer::Button(yes_no.map_or(0, |(yes, _)| yes))),
                    KeyCode::Esc => {
                        if let Some((_, no)) = yes_no {
                            self.answer(id, Answer::Button(no));
                        } else {
                            self.overlay = Overlay::None;
                        }
                    }
                    KeyCode::Char('x') => self.answer(id, Answer::Ignore),
                    KeyCode::Char('d') | KeyCode::Tab | KeyCode::F(4) => self.open_dialog(Some(id)),
                    KeyCode::Char(c) => {
                        if let Some(i) = dialogs::index_of_key(c).filter(|i| *i < count) {
                            self.answer(id, Answer::Button(i));
                        }
                    }
                    _ => {}
                }
            }
            Kind::Url { url } if key.code == KeyCode::Char('c') && key.modifiers.is_empty() => {
                self.copy_urls.push(url.clone());
            }
            _ => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => self.answer(id, Answer::Yes),
                KeyCode::Char('n') | KeyCode::Esc => self.answer(id, Answer::No),
                KeyCode::Char('x') => self.answer(id, Answer::Ignore),
                KeyCode::Char('d') | KeyCode::Tab | KeyCode::F(4) => self.open_dialog(Some(id)),
                _ => {}
            },
        }
        let _ = now;
        true
    }

    fn palette_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let Overlay::Palette { query, selected, filter } = &mut self.overlay else {
            return false;
        };
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => *selected += 1,
            KeyCode::Backspace => {
                query.pop();
                *selected = 0;
            }
            KeyCode::Enter => {
                let (q, s, f) = (query.clone(), *selected, *filter);
                let matches = self.palette_matches(&q, f);
                self.overlay = Overlay::None;
                if let Some(e) = matches.get(s.min(matches.len().saturating_sub(1))) {
                    self.run_action(e.action.clone(), now);
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.push(c);
                *selected = 0;
            }
            _ => {}
        }
        true
    }
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(p, _)| p)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn push_pay_digit(amount: &mut String, digit: char) {
    if amount == "0" {
        amount.clear();
    }
    if amount.is_empty() && digit == '0' {
        return;
    }
    if amount.len() < PAY_AMOUNT_DIGITS {
        amount.push(digit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_walk_to_controls_arrival_cancel_and_stall() {
        use crate::world::Seen;
        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        let person = Uuid::from_u128(99);
        app.world.seen(
            app.world.region,
            &[Seen {
                full_id: person,
                local_id: 99,
                avatar: true,
                position: Vec3::new(10.0, 0.0, 0.0),
                ..Default::default()
            }],
        );
        app.out.clear();
        app.walk_to(person, now);
        assert!(app.walking());
        assert_eq!(app.controls().control_flags & control::AT_POS, control::AT_POS);
        assert_eq!(app.next_deadline(), Some(now + WALK_TICK));
        assert!(!app.out.iter().any(|c| matches!(c, NetCommand::TeleportTo { .. })));
        app.world.position = app.walk.as_ref().unwrap().position;
        app.tick(now + WALK_TICK);
        assert!(!app.walking());
        assert_eq!(app.controls().control_flags & control::AT_POS, 0);
        assert!(app.out.iter().any(|c| matches!(c, NetCommand::OneShotControl(control::STOP))));

        app.world.position = Vec3::ZERO;
        app.walk_to(person, now);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), now);
        assert!(!app.walking());
        app.walk_to(person, now);
        app.tick(now + WALK_STALL);
        assert!(!app.walking(), "blocked paths must not walk indefinitely");
        assert_eq!(app.controls().control_flags & control::AT_POS, 0);
        app.walk_to(person, now);
        app.on_net(
            NetEvent::MainRegionChanged {
                handle: app.world.region + 256,
            },
            now,
        );
        assert!(!app.walking());
    }

    #[test]
    fn tui_walk_to_requires_precise_range_and_standing() {
        use crate::world::Seen;
        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), true, now);
        let person = Uuid::from_u128(99);
        for (position, allowed) in [
            (Vec3::new(100.01, 0.0, 0.0), false),
            (Vec3::new(100.0, 0.0, 0.0), true),
            (Vec3::new(25.0, 0.0, 0.0), true),
            (Vec3::new(10.0, 0.0, 3.0), false),
        ] {
            app.world.seen(
                app.world.region,
                &[Seen {
                    full_id: person,
                    local_id: 99,
                    avatar: true,
                    position,
                    ..Default::default()
                }],
            );
            app.walk_to(person, now);
            assert_eq!(app.walking(), allowed);
            app.stop_walk("test");
        }
        app.world.seen(
            app.world.region,
            &[Seen {
                full_id: person,
                local_id: 99,
                avatar: true,
                position: Vec3::new(10.0, 0.0, 0.0),
                ..Default::default()
            }],
        );
        app.ao.state = Some(crate::ao::State::GroundSit);
        app.walk_to(person, now);
        assert!(!app.walking());
        app.ao.state = Some(crate::ao::State::Standing);
        app.walk_to(person, now);
        assert!(app.walking());
        app.ao.state = Some(crate::ao::State::Sitting);
        app.tick(now + WALK_TICK);
        assert!(!app.walking());
        app.ao.state = Some(crate::ao::State::Standing);
        app.walk_to(person, now);
        app.set_afk(true, false);
        assert!(!app.walking());
    }

    #[test]
    fn tui_long_walk_continues_past_thirty_seconds_when_making_progress() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let person = Uuid::from_u128(99);
        app.world.seen(
            app.world.region,
            &[crate::world::Seen {
                full_id: person,
                local_id: 99,
                avatar: true,
                position: Vec3::new(100.0, 0.0, 0.0),
                ..Default::default()
            }],
        );
        app.walk_to(person, now);
        for second in 1..=35 {
            app.world.position = Vec3::new(second as f32 * 0.5, 0.0, 0.0);
            app.update_walk(now + Duration::from_secs(second));
        }
        assert!(app.walking());
    }

    #[test]
    fn tui_ao_loads_stands_when_login_skeleton_precedes_inventory_capabilities() {
        use crate::ao::State;
        use aurora_llsd::{Llsd, llsd_map};
        use aurora_net::inventory::{FolderContents, InvItem};
        use std::sync::Arc;

        for capability in ["InventoryAPIv3", "FetchInventoryDescendents2"] {
            let now = Instant::now();
            let mut login = crate::login::offline();
            login.inventory_root = Uuid::from_u128(10);
            let skeleton = [
                (10, 0, "My Inventory"),
                (11, 10, "#Firestorm"),
                (12, 11, "#AO"),
                (13, 12, "Test:SO:**"),
                (14, 13, "Standing:CY"),
            ]
            .into_iter()
            .map(|(id, parent, name)| {
                llsd_map! {
                    "folder_id" => Uuid::from_u128(id),
                    "parent_id" => Uuid::from_u128(parent),
                    "name" => name,
                }
            })
            .collect();
            login.raw = llsd_map! { "inventory-skeleton" => Llsd::Array(skeleton) };
            let mut app = App::new(&login, Config::default(), false, now);
            assert!(app.inv.pending.is_empty(), "login must not mark unfetchable folders pending");
            assert!(!app.out.iter().any(|cmd| matches!(cmd, NetCommand::FetchInventory { .. })));
            app.on_net(
                NetEvent::AvatarAnimations {
                    avatar: app.agent(),
                    anims: vec![(State::Standing.motion(), 1)],
                    sources: vec![],
                },
                now,
            );
            // An unsolicited inventory update must not bypass the same gate.
            app.on_net(NetEvent::InventoryItems(vec![]), now);
            assert!(app.inv.pending.is_empty());
            app.out.clear();
            let caps = Arc::new(HashMap::from([(capability.into(), "https://example.invalid/inventory".into())]));
            app.on_net(
                NetEvent::Capabilities {
                    handle: app.world.region + 1,
                    caps: caps.clone(),
                },
                now,
            );
            assert!(app.inv.pending.is_empty(), "a neighbour's capabilities do not enable our inventory");
            app.on_net(
                NetEvent::Capabilities {
                    handle: app.world.region,
                    caps: caps.clone(),
                },
                now,
            );
            let requested: Vec<_> = app
                .out
                .iter()
                .filter_map(|cmd| match cmd {
                    NetCommand::FetchInventory { folders, owner, library } => {
                        assert_eq!(*owner, app.agent());
                        assert!(!library);
                        Some(folders.clone())
                    }
                    _ => None,
                })
                .flatten()
                .collect();
            assert_eq!(requested, (11..=14).map(Uuid::from_u128).collect::<Vec<_>>());
            app.out.clear();
            app.on_net(
                NetEvent::Capabilities {
                    handle: app.world.region,
                    caps,
                },
                now,
            );
            assert!(!app.out.iter().any(|cmd| matches!(cmd, NetCommand::FetchInventory { .. })));

            let original = Uuid::from_u128(20);
            let stand = Uuid::from_u128(21);
            app.on_net(
                NetEvent::InventoryContents(vec![FolderContents {
                    folder_id: Uuid::from_u128(14),
                    owner_id: app.agent(),
                    version: 1,
                    folders: vec![],
                    items: vec![InvItem {
                        id: Uuid::from_u128(22),
                        parent: Uuid::from_u128(14),
                        name: "Stand".into(),
                        asset_type: inventory::AT_LINK,
                        inv_type: 19,
                        asset_id: original,
                        ..Default::default()
                    }],
                }]),
                now,
            );
            assert!(
                app.out
                    .iter()
                    .any(|cmd| matches!(cmd, NetCommand::FetchItems { items, .. } if items == &[original]))
            );
            app.out.clear();
            app.on_net(
                NetEvent::InventoryItems(vec![InvItem {
                    id: original,
                    parent: login.inventory_root,
                    asset_type: inventory::AT_ANIMATION,
                    asset_id: stand,
                    name: "Stand".into(),
                    ..Default::default()
                }]),
                now,
            );
            assert!(app.out.iter().any(|cmd| matches!(
                cmd,
                NetCommand::AgentAnimationChanges { changes }
                    if changes == &vec![(State::Standing.motion(), false), (stand, true)]
            )));
            app.on_net(
                NetEvent::AvatarAnimations {
                    avatar: app.agent(),
                    anims: vec![(stand, 1)],
                    sources: vec![],
                },
                now,
            );
            assert_eq!(app.ao.status(), Some(("Test".into(), "Stand".into())));
        }
    }

    #[test]
    fn tui_failed_inventory_is_reported_without_hammering_and_retries_in_next_region() {
        use aurora_net::inventory::InvFolder;
        use std::sync::Arc;

        for caps_first in [false, true] {
            let now = Instant::now();
            let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
            let folder = Uuid::from_u128(10);
            app.inv.apply_folders(&[InvFolder {
                id: folder,
                parent: app.inv.root,
                name: "My Outfits".into(),
                type_default: inventory::FT_MY_OUTFITS,
                ..Default::default()
            }]);
            let caps = Arc::new(HashMap::from([(
                "InventoryAPIv3".into(),
                "https://example.invalid/inventory".into(),
            )]));
            app.on_net(
                NetEvent::Capabilities {
                    handle: app.world.region,
                    caps: caps.clone(),
                },
                now,
            );
            assert!(app.inv.pending.contains(&folder));
            app.out.clear();
            app.on_net(
                NetEvent::InventoryFetchFailed {
                    folders: vec![folder],
                    too_big: false,
                    status: Some(503),
                    read_scope: None,
                },
                now,
            );
            assert!(!app.inv.pending.contains(&folder));
            assert!(app.inv.failed.contains(&folder));
            let system = app.world.find(BufferKind::System).expect("system buffer");
            assert_eq!(
                app.world.buffers[system].lines.back().expect("failure notification").text,
                tr!("inventory-move-loading-failed")
            );
            app.fetch_folders();
            assert!(!app.out.iter().any(|cmd| matches!(cmd, NetCommand::FetchInventory { .. })));
            let next_region = app.world.region + 1;
            if caps_first {
                app.on_net(
                    NetEvent::Capabilities {
                        handle: next_region,
                        caps: caps.clone(),
                    },
                    now,
                );
                assert!(!app.out.iter().any(|cmd| matches!(cmd, NetCommand::FetchInventory { .. })));
            }
            app.on_net(NetEvent::MainRegionChanged { handle: next_region }, now);
            if !caps_first {
                app.on_net(NetEvent::Capabilities { handle: next_region, caps }, now);
            }
            assert!(app.inv.failed.is_empty());
            assert!(
                app.out
                    .iter()
                    .any(|cmd| matches!(cmd, NetCommand::FetchInventory { folders, .. } if folders == &[folder]))
            );
        }
    }

    #[test]
    fn tui_retries_inventory_refusal_from_an_expired_capability() {
        use aurora_net::inventory::InvFolder;
        use std::sync::Arc;

        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        let folder = Uuid::from_u128(10);
        app.inv.apply_folders(&[InvFolder {
            id: folder,
            parent: app.inv.root,
            name: "My Outfits".into(),
            type_default: inventory::FT_MY_OUTFITS,
            ..Default::default()
        }]);
        let caps = Arc::new(HashMap::from([(
            "InventoryAPIv3".into(),
            "https://example.invalid/inventory".into(),
        )]));
        let next_region = app.world.region + 1;
        app.on_net(
            NetEvent::Capabilities {
                handle: app.world.region,
                caps: caps.clone(),
            },
            now,
        );
        assert!(app.inv.pending.contains(&folder));
        app.on_net(NetEvent::MainRegionChanged { handle: next_region }, now);
        app.on_net(NetEvent::Capabilities { handle: next_region, caps }, now);
        app.out.clear();

        let old_scope = Arc::new(());
        let read_scope = Arc::downgrade(&old_scope);
        drop(old_scope);
        app.on_net(
            NetEvent::InventoryFetchFailed {
                folders: vec![folder],
                too_big: true,
                status: Some(403),
                read_scope: Some(read_scope),
            },
            now,
        );

        assert!(app.inv.pending.contains(&folder));
        assert!(!app.inv.failed.contains(&folder));
        assert!(
            app.out
                .iter()
                .any(|cmd| matches!(cmd, NetCommand::FetchInventory { folders, .. } if folders == &[folder]))
        );
    }

    #[test]
    fn tui_animation_signals_drive_outbound_ao_and_seat_stops() {
        use crate::ao::{Set, Slot, State};
        use crate::world::Seen;

        let now = Instant::now();
        let login = crate::login::offline();
        let mut app = App::new(&login, Config::default(), false, now);
        let agent = app.agent();
        let stand = Uuid::from_u128(100);
        app.ao.set_sets(vec![Set {
            id: Uuid::from_u128(10),
            name: "Test AO".into(),
            sits: true,
            default: true,
            states: HashMap::from([(
                State::Standing,
                Slot {
                    anims: vec![("Stand".into(), stand)],
                    ..Default::default()
                },
            )]),
        }]);
        app.out.clear();
        app.on_net(
            NetEvent::AvatarAnimations {
                avatar: agent,
                anims: vec![(State::Standing.motion(), 1)],
                sources: vec![],
            },
            now,
        );
        assert!(matches!(
            app.out.as_slice(),
            [NetCommand::AgentAnimationChanges { changes }]
                if changes == &vec![(State::Standing.motion(), false), (stand, true)]
        ));
        let seat = Uuid::from_u128(200);
        let sit = Uuid::from_u128(201);
        app.world.seen(
            app.world.region,
            &[
                Seen {
                    full_id: agent,
                    local_id: 1,
                    parent_id: 2,
                    avatar: true,
                    ..Default::default()
                },
                Seen {
                    full_id: seat,
                    local_id: 2,
                    ..Default::default()
                },
            ],
        );
        app.on_net(
            NetEvent::AvatarAnimations {
                avatar: agent,
                anims: vec![(sit, 1), (State::Sitting.motion(), 1)],
                sources: vec![seat],
            },
            now,
        );
        app.out.clear();
        // A simulator parent update or a region change must flush the world's
        // source stops through the same command path as the AO.
        app.on_net(
            NetEvent::MainRegionChanged {
                handle: app.world.region + 1,
            },
            now,
        );
        assert!(matches!(
            app.out.as_slice(),
            [NetCommand::AgentAnimationChanges { changes }] if changes == &vec![(sit, false)]
        ));
    }

    #[test]
    fn tui_vim_inspect_popup_preserves_sidebar_and_opens_im() {
        let now = Instant::now();
        let config = Config {
            keys: Keymap::Vim,
            ..Config::default()
        };
        let mut app = App::new(&crate::login::offline(), config, false, now);
        let friend = Uuid::from_u128(77);
        app.friends.form(friend);
        app.tab = Tab::Friends;
        app.pick = Some(Row::Friend(friend));
        app.mode = Mode::Normal;
        app.focus = Focus::Sidebar;
        app.sidebar = true;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.on_key(key(KeyCode::Char('p')), now);
        assert_eq!(app.overlay, Overlay::Inspect { scroll: 0 });
        assert_eq!(app.inspect, Some(friend));
        app.on_key(key(KeyCode::PageDown), now);
        assert_eq!(app.overlay, Overlay::Inspect { scroll: PAGE });
        app.on_paste("not composer input", now);
        assert!(app.input.is_empty());
        app.on_key(key(KeyCode::Esc), now);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.tab, Tab::Friends);
        assert_eq!(app.pick, Some(Row::Friend(friend)));
        assert_eq!(app.focus, Focus::Sidebar);
        app.on_key(key(KeyCode::Char('l')), now);
        assert_eq!(app.tab, Tab::Go);
        app.on_key(key(KeyCode::Char('l')), now);
        assert_eq!(app.tab, Tab::Radar);
        app.on_key(key(KeyCode::Char('l')), now);
        assert_eq!(app.tab, Tab::Friends);
        app.on_key(key(KeyCode::Char('p')), now);
        app.on_key(key(KeyCode::Char('m')), now);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.world.buffers[app.current].kind, BufferKind::Im(friend));
        assert_eq!(app.mode, Mode::Insert);
    }

    #[test]
    fn tui_load_url_waits_for_confirmation_and_rejects_unsafe_schemes() {
        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        app.input = "draft".into();
        let event = |url: &str| NetEvent::LoadUrl {
            object_name: "Test object".into(),
            object_id: Uuid::from_u128(10),
            owner_id: Uuid::from_u128(11),
            owner_is_group: false,
            message: "Visit this page".into(),
            url: url.into(),
        };
        app.on_net(event("https://example.invalid/page"), now);
        assert_eq!(app.overlay, Overlay::None);
        let prompt = app.dialogs.items.front().expect("queued link");
        assert!(prompt.title.contains("Test object"));
        assert_eq!(prompt.body, "Visit this page\nhttps://example.invalid/page");
        let id = prompt.id;
        app.open_dialog(None);
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE), now);
        assert_eq!(app.copy_urls, ["https://example.invalid/page"]);
        assert!(app.open_urls.is_empty());
        assert!(matches!(app.overlay, Overlay::Dialog { id: current, .. } if current == id));
        assert_eq!(app.dialogs.len(), 1);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), now);
        assert!(app.dialogs.is_empty());
        assert!(app.open_urls.is_empty());

        app.on_net(event("https://example.invalid/page"), now);
        app.open_dialog(None);
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
        assert_eq!(app.open_urls, ["https://example.invalid/page"]);
        assert!(app.dialogs.is_empty());
        assert_ne!(id, 0);

        app.open_urls.clear();
        for unsafe_url in ["file:///etc/passwd", "https://example.invalid/\nother"] {
            app.on_net(event(unsafe_url), now);
            app.open_dialog(None);
            app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE), now);
            assert!(app.open_urls.is_empty());
            assert_eq!(app.dialogs.len(), 1);
            app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE), now);
        }
    }

    #[test]
    fn tui_url_copy_failure_is_visible_in_the_current_chat() {
        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        app.url_copy_failed("write failed");
        let local = app.world.find(BufferKind::Local).expect("local chat");
        let line = app.world.buffers[local].lines.back().expect("error line");
        assert_eq!(line.text, tr!("tui-url-copy-failed", reason = "write failed"));
    }

    #[test]
    fn tui_plan_local_prefixes() {
        let p = plan_local("/w psst", 0).unwrap();
        assert_eq!((p.channel, p.chat_type, p.body.as_str()), (0, ChatType::Whisper, "psst"));
        let p = plan_local("/3 attack", 0).unwrap();
        assert_eq!((p.channel, p.body.as_str()), (3, "attack"));
        let p = plan_local("/-999 x", 0).unwrap();
        assert_eq!(p.channel, -999);
        let p = plan_local("// again", 3).unwrap();
        assert_eq!((p.channel, p.body.as_str()), (3, "again"));
        assert!(plan_local("// again", 0).is_err());
        let p = plan_local(":waves", 0).unwrap();
        assert!(p.emote);
        assert_eq!(p.body, "waves");
        let p = plan_local("::)", 0).unwrap();
        assert!(!p.emote);
        assert_eq!(p.body, ":)");
        let p = plan_local("/me smiles", 0).unwrap();
        assert!(p.emote);
        assert_eq!(p.body, "smiles");
        let p = plan_local("/s /me roars", 0).unwrap();
        assert_eq!((p.chat_type, p.emote), (ChatType::Shout, true));
        let p = plan_local("/notacommand hi", 0).unwrap();
        assert_eq!((p.channel, p.body.as_str()), (0, "/notacommand hi"));
    }

    #[test]
    fn tui_fuzzy_and_session_ids() {
        assert!(fuzzy("rp", "Roleplay outfit").is_some());
        assert!(fuzzy("zz", "Roleplay").is_none());
        assert!(fuzzy("ro", "Roleplay").unwrap() < fuzzy("ro", "Casual roleplay").unwrap());
        let (a, b) = (Uuid::from_u128(5), Uuid::from_u128(3));
        assert_eq!(p2p_session(a, b), p2p_session(b, a));
        assert_eq!(
            permission_names(0x10 | 0x4),
            "PERMISSION_TAKE_CONTROLS, PERMISSION_TRIGGER_ANIMATION"
        );
    }

    #[test]
    fn tui_boundaries() {
        let s = "aé😀";
        assert_eq!(next_boundary(s, 1), 3);
        assert_eq!(prev_boundary(s, 7), 3);
        assert_eq!(prev_boundary(s, 0), 0);
    }

    #[test]
    fn tui_keyword_alerts_and_chat_log_capture_incoming_chat() {
        let now = Instant::now();
        let mut app = chat_app(now);
        app.config.keywords = crate::config::Keywords::Custom(vec!["dragon".into()]);
        let (sender, received) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        let resident = Uuid::from_u128(123);
        let message = |text: &str| ChatMessage {
            region: None,
            from_name: "Example".into(),
            source_id: resident,
            owner_id: resident,
            source_type: ChatSourceType::Agent,
            chat_type: ChatType::Normal,
            position: Vec3::ZERO,
            message: text.into(),
        };
        app.on_net(NetEvent::Chat(message("A DRAGON arrives")), now);
        assert!(app.world.buffers[0].lines.back().unwrap().mention);
        assert!(app.bell);
        let next_entry = || {
            received
                .try_iter()
                .find_map(|job| match job {
                    chat_log::Job::Append(entry) => Some(entry),
                    _ => None,
                })
                .unwrap()
        };
        let entry = next_entry();
        assert_eq!(entry.kind, BufferKind::Local);
        assert_eq!(entry.line.text, "A DRAGON arrives");

        app.bell = false;
        app.config.keywords = crate::config::Keywords::Off;
        app.on_net(NetEvent::Chat(message("dragon")), now);
        assert!(!app.world.buffers[0].lines.back().unwrap().mention);
        assert!(!app.bell);

        app.config.keywords = crate::config::Keywords::Custom(vec!["dragon".into()]);
        let session = Uuid::from_u128(456);
        app.groups.insert(session, "Example Group".into());
        let im = InstantMessage {
            from_agent_id: resident,
            from_name: "Example".into(),
            to_agent_id: app.agent(),
            dialog: im::NOTHING_SPECIAL,
            session_id: Uuid::from_u128(444),
            message: "private".into(),
            offline: false,
            from_group: false,
            binary_bucket: Vec::new(),
            timestamp: 0,
        };
        app.on_net(NetEvent::InstantMessage(im.clone()), now);
        app.bell = false;
        app.on_net(
            NetEvent::InstantMessage(InstantMessage {
                dialog: im::SESSION_SEND,
                session_id: session,
                message: "a Dragon".into(),
                from_group: true,
                ..im
            }),
            now,
        );
        let group = app.world.find(BufferKind::Session(session)).unwrap();
        assert!(app.world.buffers[group].lines.back().unwrap().mention);
        assert!(app.bell);
        assert_eq!(next_entry().kind, BufferKind::Local);
        assert_eq!(next_entry().kind, BufferKind::Im(resident));
        assert_eq!(next_entry().kind, app.world.buffers[group].kind);
    }

    #[test]
    fn tui_chat_log_desktop_handoff_restores_and_persists_both_sides() {
        use aurora_net::chat_service::{HistoryRow, TimeUuidKey, UUID_EPOCH, direct_conversation_id, format_time_uuid};
        use chat_log::{chat_service, conversations, desktop};
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let timeout = Duration::from_secs(10);
        let peer = Uuid::from_u128(17);
        let long = format!("/me {}", "waves ".repeat(220));
        for (shared, archived, outgoing) in [
            (false, false, "/me  waves\n  another line"),
            (true, false, "/me  waves\n  another line"),
            (false, true, "/me  waves\n  another line"),
            (true, true, long.as_str()),
        ] {
            let root = Fixture(std::env::temp_dir().join(format!("aurora-tui-handoff-{}", Uuid::new_v4())));
            let login = crate::login::offline();
            let agent = login.agent_id;
            if shared {
                let dir = root.0.join("offline_resident");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("chat.txt"), "").unwrap();
            }
            let mut desktop = desktop::ChatLog::default();
            desktop.set_folder(Some(root.0.clone()));
            desktop.set_sharing(shared);
            desktop.set_grid("agni".into());
            desktop.login_named(agent, Some((&login.first_name, &login.last_name)));
            assert!(desktop.settle(timeout));
            desktop.poll_conversations();
            let transcript_dir = desktop.dir().unwrap().to_path_buf();
            desktop.conversations.log(conversations::Conversation {
                time: conversations::now(),
                kind: conversations::Kind::Private,
                name: "Jane Doe".into(),
                history_file: "Jane Doe".into(),
                session: p2p_session(agent, peer),
                participant: peer,
                offline: false,
            });
            desktop.append_peer(
                Some(peer),
                "Jane Doe",
                SystemTime::now() - Duration::from_secs(86400),
                "Jane Doe",
                "desktop earlier",
            );
            desktop.logout();
            assert!(desktop.flush(timeout));
            let metadata_before = std::fs::read(transcript_dir.join("conversation.log")).ok();
            let archive_dir = chat_service::storage::folder(&root.0.join(agent.to_string()), "agni");
            let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
            let make_row = |offset: i64, from: Uuid, name: &str, text: &str| {
                let secs = (now_secs as i64 + offset) as u64;
                let key = TimeUuidKey {
                    ticks: UUID_EPOCH + secs * 10_000_000,
                    tail: [i8::MIN, 0, 0, 0, 0, 0, 0, 0],
                };
                HistoryRow {
                    conversation_id: direct_conversation_id(agent, peer),
                    msg_id: format_time_uuid(&key),
                    key,
                    from_id: from,
                    from_name: name.into(),
                    message: text.into(),
                    dialog: 0,
                    created_at: chrono::DateTime::from_timestamp(secs as i64, 0)
                        .unwrap()
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string(),
                }
            };
            let old = make_row(-100, peer, "Jane Doe", "service earlier");
            let parts = aurora_net::message_split::message_parts(outgoing);
            let sent: Vec<_> = parts
                .iter()
                .enumerate()
                .map(|(index, part)| make_row(index as i64, agent, "Offline Resident", part))
                .collect();
            let reply = make_row(sent.len() as i64, peer, "Jane Doe", "tui reply");
            if archived {
                let mut storage = chat_service::storage::Storage::new(archive_dir.clone(), agent);
                let prepared = storage.prepare_archive(peer, 0).unwrap();
                assert!(
                    storage
                        .publish_rows(peer, std::slice::from_ref(&old), false, prepared.summary)
                        .is_some()
                );
            }
            let writer = chat_log::Writer::start(&root.0, Some(&root.0), agent, &login.first_name, &login.last_name, "agni").unwrap();
            let mut app = App::new(
                &login,
                Config {
                    chat_log: true,
                    ..Config::default()
                },
                false,
                Instant::now(),
            );
            app.chat_log = Some(writer.sender.clone());
            app.world.set_legacy_name(peer, "Jane", "Doe");
            let index = app.im_buffer(peer);
            app.switch(index);
            app.sync_log_buffers();
            loop {
                let loaded = writer.loaded.recv_timeout(timeout).unwrap();
                let private = loaded.kind == BufferKind::Im(peer);
                app.restore_chat_history(loaded);
                if private {
                    break;
                }
            }
            assert!(app.world.buffers[index].lines.iter().any(|line| line.text == "desktop earlier"));
            if archived {
                assert!(app.world.buffers[index].lines.iter().any(|line| line.text == "service earlier"));
            }
            assert!(!app.world.buffers[index].unread);
            assert!(!app.bell);
            app.send_im(peer, outgoing, Instant::now());
            app.on_im(InstantMessage {
                from_agent_id: peer,
                from_name: "Jane Doe".into(),
                to_agent_id: agent,
                dialog: im::NOTHING_SPECIAL,
                session_id: p2p_session(agent, peer),
                message: "tui reply".into(),
                offline: false,
                from_group: false,
                binary_bucket: Vec::new(),
                timestamp: 0,
            });
            if archived {
                writer
                    .sender
                    .send(chat_log::Job::Mutes(aurora_net::MuteListSource::ServerEmpty))
                    .unwrap();
                writer
                    .sender
                    .send(chat_log::Job::Context(Some(chat_service::Context {
                        region_id: Uuid::from_u128(91),
                        list_url: "https://example.invalid/list".into(),
                        history_url: "https://example.invalid/history".into(),
                    })))
                    .unwrap();
                loop {
                    if let aurora_net::NetCommand::ChatServiceRequest { id, body, .. } = writer.requests.recv_timeout(timeout).unwrap() {
                        let history_request = body.is_some();
                        let response = if history_request {
                            let mut messages = aurora_llsd::Llsd::new_array();
                            for row in std::iter::once(&reply).chain(sent.iter().rev()).chain(std::iter::once(&old)) {
                                let mut message = aurora_llsd::Llsd::new_map();
                                message.insert("conversation_id", row.conversation_id.clone());
                                message.insert("msg_id", row.msg_id.clone());
                                message.insert("from_id", row.from_id.to_string());
                                message.insert("from_name", row.from_name.clone());
                                message.insert("message", row.message.clone());
                                message.insert("dialog", row.dialog);
                                message.insert("created_at", row.created_at.clone());
                                messages.push(message);
                            }
                            let mut page = aurora_llsd::Llsd::new_map();
                            page.insert("conversation_id", direct_conversation_id(agent, peer));
                            page.insert("limit", 100);
                            page.insert("messages", messages);
                            page
                        } else {
                            let mut entry = aurora_llsd::Llsd::new_map();
                            entry.insert("conversation_type", "direct");
                            entry.insert("conversation_id", direct_conversation_id(agent, peer));
                            entry.insert("other_participant_id", peer.to_string());
                            entry.insert("last_msg_id", reply.msg_id.clone());
                            let mut list = aurora_llsd::Llsd::new_array();
                            list.push(entry);
                            list
                        };
                        writer
                            .sender
                            .send(chat_log::Job::Response {
                                id,
                                status: 200,
                                body: Some(response),
                            })
                            .unwrap();
                        if history_request {
                            break;
                        }
                    }
                }
                loop {
                    app.restore_chat_history(writer.loaded.recv_timeout(timeout).unwrap());
                    if app
                        .log_histories
                        .get(&BufferKind::Im(peer))
                        .is_some_and(|h| h.latest_service_key() == reply.key)
                    {
                        break;
                    }
                }
                assert_eq!(
                    app.world.buffers[index]
                        .lines
                        .iter()
                        .filter(|line| line.text == "tui reply")
                        .count(),
                    1
                );
                assert_eq!(
                    app.world.buffers[index]
                        .lines
                        .iter()
                        .filter(|line| line.text == App::emote_split(outgoing).0)
                        .count(),
                    1
                );
                assert_eq!(app.world.buffers[index].lines.len(), 4);
            }
            app.chat_log = None;
            writer.finish().unwrap();
            let mut reopened = desktop::ChatLog::default();
            reopened.set_folder(Some(root.0.clone()));
            reopened.set_sharing(shared);
            reopened.set_grid("agni".into());
            reopened.login_named(agent, Some((&login.first_name, &login.last_name)));
            assert!(reopened.settle(timeout));
            let storage = chat_service::storage::Storage::new(archive_dir, agent);
            let read = chat_service::ViewRead {
                epoch: 0,
                include_service: true,
                archive_serial: 0,
                deleted_before_ticks: 0,
                preview: Vec::new(),
            };
            let rows =
                chat_service::stitch::read_stitched(&storage, agent, peer, reopened.family_of(Some(peer), "Jane Doe"), &read, 200).messages;
            let texts: Vec<_> = rows.iter().map(|row| row.message.as_str()).collect();
            let mut expected = vec!["desktop earlier"];
            if archived {
                expected.push("service earlier");
                expected.extend(parts.iter().copied());
            } else {
                expected.push(outgoing);
            }
            expected.push("tui reply");
            assert_eq!(texts, expected, "shared={shared}, archived={archived}");
            let paths = chat_log::names::all_candidate_files(&transcript_dir, Some(peer), "Jane Doe");
            let plaintext = chat_log::store::read_combined_files(&paths);
            assert_eq!(plaintext.iter().filter(|line| line.text == outgoing).count(), 1);
            if shared {
                assert_eq!(std::fs::read(transcript_dir.join("conversation.log")).ok(), metadata_before);
            } else {
                let index = conversations::parse_file(
                    &std::fs::read(transcript_dir.join("conversation.log")).unwrap(),
                    conversations::now(),
                )
                .0;
                assert!(
                    index
                        .iter()
                        .any(|entry| entry.session == p2p_session(agent, peer) && entry.history_file == "Jane Doe")
                );
            }
            reopened.logout();
            assert!(reopened.flush(timeout));
        }
    }

    #[test]
    fn tui_chat_log_keeps_saved_messages_raw_emotes_and_desktop_speaker_names() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, received) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        let peer = Uuid::from_u128(17);
        app.world.set_legacy_name(peer, "Jane", "Doe");
        let name = app.world.names.get_mut(&peer).unwrap();
        name.username = "jane.doe".into();
        name.display_name = "Starlight".into();
        name.is_default = false;
        let packet = InstantMessage {
            from_agent_id: peer,
            from_name: "Jane Doe".into(),
            to_agent_id: app.agent(),
            dialog: im::NOTHING_SPECIAL,
            session_id: p2p_session(app.agent(), peer),
            message: "/me  waves\n\n  indented".into(),
            offline: true,
            from_group: false,
            binary_bucket: Vec::new(),
            timestamp: 1_767_268_800,
        };
        app.on_im(packet.clone());
        app.on_im(InstantMessage {
            dialog: im::FROM_TASK,
            from_name: "Object".into(),
            ..packet.clone()
        });
        app.groups.insert(Uuid::from_u128(18), "Example group".into());
        app.on_net(
            NetEvent::SessionInvite(aurora_net::social::SessionInvite {
                session: Uuid::from_u128(18),
                from: peer,
                from_name: "Jane Doe".into(),
                session_name: "Example group".into(),
                message: packet.message.clone(),
                offline: true,
                timestamp: packet.timestamp,
            }),
            now,
        );
        let entries: Vec<_> = received
            .try_iter()
            .filter_map(|job| match job {
                chat_log::Job::Append(entry) => Some(entry),
                _ => None,
            })
            .collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].original.as_ref().unwrap().0, "Starlight (Jane Doe)");
        for entry in &entries {
            let text = &entry.original.as_ref().unwrap().1;
            assert!(text.starts_with("(Saved "));
            assert!(text.ends_with("/me  waves\n\n  indented"));
        }
        let model = app.log_models.get(&BufferKind::Im(peer)).unwrap();
        assert_eq!(model[0].original_text.as_deref(), Some(packet.message.as_str()));
        assert_eq!(model[0].time_source, Some(chat_log::service::message::TimeSource::Sent));
        assert_eq!(model[0].timestamp, Some(packet.timestamp as i32));
    }

    #[test]
    fn tui_chat_log_logs_offers_and_notices_but_not_command_replies() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, received) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        let peer = Uuid::from_u128(17);
        let group = Uuid::from_u128(18);
        app.world.set_legacy_name(peer, "Jane", "Doe");
        app.groups.insert(group, "Example group".into());
        app.offer_teleport(peer, "join us");
        app.request_teleport(peer, "may I visit?");
        let mut bucket = vec![0, 0];
        bucket.extend(group.as_bytes());
        bucket.push(0);
        app.on_im(InstantMessage {
            from_agent_id: peer,
            from_name: "Jane Doe".into(),
            to_agent_id: app.agent(),
            dialog: im::GROUP_NOTICE,
            session_id: Uuid::from_u128(19),
            message: "Subject|First line\n\n  body".into(),
            offline: false,
            from_group: false,
            binary_bucket: bucket,
            timestamp: 0,
        });
        app.answering(|app| app.system("not a transcript message"));
        let entries: Vec<_> = received
            .try_iter()
            .filter_map(|job| match job {
                chat_log::Job::Append(entry) => Some(entry),
                _ => None,
            })
            .collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].kind, BufferKind::Im(peer));
        assert!(entries[0].original.as_ref().unwrap().1.contains("join us"));
        assert!(entries[1].original.as_ref().unwrap().1.contains("secondlife:///app/agent/"));
        assert_eq!(entries[2].stem, "Example group (group)");
        assert!(entries[2].original.as_ref().unwrap().1.contains("\nSubject\nFirst line\n\n  body"));
        assert!(app.world.find(BufferKind::Session(group)).is_none());
    }

    #[test]
    fn tui_chat_log_ignores_history_from_a_closed_chat_generation() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, _) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        let peer = Uuid::from_u128(17);
        app.world.set_legacy_name(peer, "Jane", "Doe");
        let index = app.im_buffer(peer);
        app.switch(index);
        app.sync_log_buffers();
        let generation = app.log_generations[&BufferKind::Im(peer)];
        app.close_buffer();
        let index = app.im_buffer(peer);
        app.sync_log_buffers();
        assert_ne!(generation, app.log_generations[&BufferKind::Im(peer)]);
        app.restore_chat_history(chat_log::Loaded {
            kind: BufferKind::Im(peer),
            generation,
            entries: Vec::new(),
            direct: Some(vec![chat_log::service::message::HistoryMessage {
                message: "stale".into(),
                is_history: true,
                ..Default::default()
            }]),
        });
        assert!(app.world.buffers[index].lines.is_empty());
    }

    #[test]
    fn tui_chat_log_restores_history_before_live_lines_without_relogging() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, received) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        app.sync_log_buffers();
        let generation = received
            .try_iter()
            .find_map(|job| match job {
                chat_log::Job::Load {
                    kind: BufferKind::Local,
                    generation,
                    ..
                } => Some(generation),
                _ => None,
            })
            .expect("nearby history request");
        app.push_line(0, App::line("Example".into(), "live".into(), LineKind::Say, false));
        app.restore_chat_history(chat_log::Loaded {
            kind: BufferKind::Local,
            generation,
            entries: vec![chat_log::format::parse_line("[2026/01/01 12:00]  Example: earlier").unwrap()],
            direct: None,
        });
        let lines = &app.world.buffers[0].lines;
        assert_eq!(lines[0].text, "earlier");
        assert_eq!(lines[1].text, "live");
        assert_eq!(received.try_iter().filter(|job| matches!(job, chat_log::Job::Append(_))).count(), 1);
    }

    #[test]
    fn tui_chat_log_records_whispers_in_viewer_format() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, received) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        let resident = Uuid::from_u128(123);
        app.on_net(
            NetEvent::Chat(ChatMessage {
                region: None,
                from_name: "Example".into(),
                source_id: resident,
                owner_id: resident,
                source_type: ChatSourceType::Agent,
                chat_type: ChatType::Whisper,
                position: Vec3::ZERO,
                message: "hello".into(),
            }),
            now,
        );
        let entry = received
            .try_iter()
            .find_map(|job| match job {
                chat_log::Job::Append(entry) => Some(entry),
                _ => None,
            })
            .unwrap();
        assert_eq!(entry.original, Some(("Example".into(), "whispers: hello".into())));
    }

    #[test]
    fn tui_login_and_chat_names_wait_for_display_name_capability() {
        use std::sync::Arc;

        let now = Instant::now();
        let mut login = crate::login::offline();
        login.agent_id = Uuid::from_u128(100);
        login.first_name = "Cody".into();
        login.last_name = "Woodhen".into();
        let mut app = App::new(&login, Config::default(), false, now);

        // Immediately at login: full legacy name ("Cody Woodhen"), never bare "Cody".
        assert_eq!(app.world.chat_name(app.agent()), "Cody Woodhen");
        assert_eq!(app.world.list_name(app.agent()), "Cody Woodhen");

        // First tick before Capabilities: GetDisplayNames must not fire and fail early.
        app.tick(now);
        assert!(!app.out.iter().any(|c| matches!(c, NetCommand::RequestDisplayNames(_))));
        app.out.clear();

        // Chat arrives from Ney before GetDisplayNames is ready: starts with legacy
        // name, then upgrades to "Display Name (username)" once capabilities + reply arrive.
        let ney = Uuid::parse_str("d8f7f157-068a-4555-9ee4-ba9821fbe9bc").expect("uuid");
        app.on_net(
            NetEvent::Chat(ChatMessage {
                region: Some(app.world.region),
                from_name: "Fae Charm".into(),
                source_id: ney,
                owner_id: ney,
                source_type: ChatSourceType::Agent,
                chat_type: ChatType::Normal,
                position: Vec3::ZERO,
                message: "(( hi Carter! ))".into(),
            }),
            now,
        );
        assert_eq!(app.world.buffers[0].lines.back().expect("line").who, "Fae Charm");

        let mut caps = HashMap::new();
        caps.insert("GetDisplayNames".into(), "https://example.invalid/cap".into());
        app.on_net(
            NetEvent::Capabilities {
                handle: app.world.region,
                caps: Arc::new(caps),
            },
            now,
        );
        app.tick(now);
        assert!(
            app.out
                .iter()
                .any(|c| { matches!(c, NetCommand::RequestDisplayNames(ids) if ids.contains(&app.agent()) && ids.contains(&ney)) })
        );

        app.on_net(
            NetEvent::DisplayNames {
                names: vec![
                    aurora_net::AvatarNameData {
                        id: app.agent(),
                        username: "cody.woodhen".into(),
                        display_name: "Carter Cole".into(),
                        legacy_first: "Cody".into(),
                        legacy_last: "Woodhen".into(),
                        is_default: false,
                        next_update: 0.0,
                    },
                    aurora_net::AvatarNameData {
                        id: ney,
                        username: "fae.charm".into(),
                        display_name: "иєу кσяνíη иєρєnthє".into(),
                        legacy_first: "Fae".into(),
                        legacy_last: "Charm".into(),
                        is_default: false,
                        next_update: 0.0,
                    },
                ],
                bad_ids: Vec::new(),
                max_age: Some(3600),
            },
            now,
        );

        // Status / chat uses Display Name (username); lists keep clean Legacy Name.
        assert_eq!(app.world.chat_name(app.agent()), "Carter Cole (cody.woodhen)");
        assert_eq!(app.world.list_name(ney), "Fae Charm");
        assert_eq!(
            app.world.buffers[0].lines.back().expect("line").who,
            "иєу кσяνíη иєρєnthє (fae.charm)"
        );
        // Mention matching now knows "Carter" too, and /im matches display, legacy, or username.
        assert!(world::mentions("hey Carter!", &app.my_names));
        app.friends.form(ney);
        assert_eq!(app.find_person("иєу"), Some(ney));
        assert_eq!(app.find_person("fae.charm"), Some(ney));
        assert_eq!(app.find_person("Fae Charm"), Some(ney));
    }

    #[test]
    fn tui_linden_balance_updates_receives_and_deduplicates_transactions() {
        let now = Instant::now();
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        let agent = app.agent();
        let alice = Uuid::from_u128(42);
        app.world.set_legacy_name(alice, "Alice", "Resident");
        let im_idx = app.im_buffer(alice);

        app.on_net(NetEvent::Balance(1000), now);
        assert_eq!(app.balance, Some(1000));
        assert_eq!(app.balance_change, None);

        let tx_id = Uuid::from_u128(999);
        let tx = NetEvent::MoneyTransaction {
            id: tx_id,
            success: true,
            kind: aurora_net::trans::GIFT,
            source: alice,
            source_group: false,
            dest: agent,
            dest_group: false,
            amount: 75,
            item: "Coffee!".into(),
            description: "Alice paid you L$75".into(),
        };
        app.on_net(tx.clone(), now);
        app.on_net(NetEvent::Balance(1075), now);
        assert_eq!(app.balance, Some(1075));
        assert_eq!(app.balance_change, Some((75, now)));

        let sys = app.world.find(BufferKind::System).expect("system");
        let expected = tr!(
            "world-payments-paid-you-message",
            name = "Alice",
            amount = "75",
            message = "Coffee!"
        );
        assert_eq!(app.world.buffers[sys].lines.back().expect("sys line").text, expected);
        assert_eq!(app.world.buffers[im_idx].lines.back().expect("im line").text, expected);
        assert!(app.world.buffers[im_idx].unread);

        // Duplicate transaction id must not double-log.
        let sys_count = app.world.buffers[sys].lines.len();
        app.on_net(tx, now);
        assert_eq!(app.world.buffers[sys].lines.len(), sys_count);

        // Delta flash clears after TTL.
        app.tick(now + BALANCE_DELTA_TTL);
        assert_eq!(app.balance_change, None);

        // "Payment" sentinel is omitted as empty message; RLVa @recvim hides custom text.
        app.rlva = Rlva::new(true);
        app.rlva.handle(Uuid::from_u128(50), "@recvim=n", None);
        app.on_net(
            NetEvent::MoneyTransaction {
                id: Uuid::from_u128(1000),
                success: true,
                kind: aurora_net::trans::GIFT,
                source: alice,
                source_group: false,
                dest: agent,
                dest_group: false,
                amount: 10,
                item: "Secret".into(),
                description: "paid".into(),
            },
            now,
        );
        assert_eq!(
            app.world.buffers[sys].lines.back().expect("rlva line").text,
            tr!("world-payments-paid-you", name = "Alice", amount = "10")
        );
    }

    #[test]
    fn tui_pay_resident_flow_confirmation_receipt_and_rlva() {
        let now = Instant::now();
        let config = Config {
            keys: Keymap::Vim,
            ..Config::default()
        };
        let mut app = App::new(&crate::login::offline(), config, false, now);
        let friend = Uuid::from_u128(77);
        app.friends.form(friend);
        app.world.set_legacy_name(friend, "Bob", "Resident");
        app.on_net(NetEvent::Balance(250), now);
        app.out.clear();

        // Open Pay via sidebar `$` on Friends tab.
        app.tab = Tab::Friends;
        app.sidebar = true;
        app.focus = Focus::Sidebar;
        app.mode = Mode::Normal;
        app.pick = Some(Row::Friend(friend));
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.on_key(key(KeyCode::Char('$')), now);
        assert!(matches!(
            &app.overlay,
            Overlay::Pay(PayOverlay { to, stage: PayStage::Edit, .. }) if *to == friend
        ));

        // Typing an amount over balance cannot advance to confirm.
        for c in ['5', '0', '0'] {
            app.on_key(key(KeyCode::Char(c)), now);
        }
        app.on_key(key(KeyCode::Enter), now);
        assert!(matches!(&app.overlay, Overlay::Pay(PayOverlay { stage: PayStage::Edit, .. })));

        // Quick chip + message + confirm sends PayResident.
        app.pay_set_quick_amount(20);
        app.on_key(key(KeyCode::Tab), now);
        for c in "Thanks".chars() {
            app.on_key(key(KeyCode::Char(c)), now);
        }
        app.on_key(key(KeyCode::Enter), now);
        assert!(matches!(
            &app.overlay,
            Overlay::Pay(PayOverlay {
                stage: PayStage::Confirm(20),
                ..
            })
        ));
        app.on_key(key(KeyCode::Char('y')), now);
        assert!(matches!(
            &app.overlay,
            Overlay::Pay(PayOverlay {
                stage: PayStage::Sending { amount: 20, .. },
                ..
            })
        ));
        assert!(app.out.iter().any(|cmd| matches!(
            cmd,
            NetCommand::PayResident { to, group: false, amount: 20, message }
                if *to == friend && message == "Thanks"
        )));

        // Simulator replies with transaction + updated balance.
        app.on_net(
            NetEvent::MoneyTransaction {
                id: Uuid::from_u128(501),
                success: true,
                kind: aurora_net::trans::GIFT,
                source: app.agent(),
                source_group: false,
                dest: friend,
                dest_group: false,
                amount: 20,
                item: "Thanks".into(),
                description: String::new(),
            },
            now,
        );
        app.on_net(NetEvent::Balance(230), now);
        assert!(matches!(
            &app.overlay,
            Overlay::Pay(PayOverlay {
                stage: PayStage::Sent {
                    amount: 20,
                    balance: Some(230)
                },
                ..
            })
        ));
        assert_eq!(app.balance, Some(230));
        assert_eq!(app.balance_change, Some((-20, now)));
        app.on_key(key(KeyCode::Enter), now);
        assert_eq!(app.overlay, Overlay::None);

        // Last paid amount is remembered on next open via `/pay`; RLVa @pay blocks opening.
        app.input = "/pay Bob".into();
        app.submit(now);
        assert!(matches!(
            &app.overlay,
            Overlay::Pay(PayOverlay { amount, .. }) if amount == "20"
        ));
        app.rlva = Rlva::new(true);
        let obj = Uuid::from_u128(88);
        let effects = app.rlva.handle(obj, "@pay=n", None).expect("rlva");
        app.apply_rlva(effects, now);
        assert_eq!(app.overlay, Overlay::None);
        app.open_pay(friend, Some(5));
        assert_eq!(app.overlay, Overlay::None);
    }
    // ---- the modeless keyboard and the command registry ------------------

    fn press(app: &mut App, code: KeyCode, now: Instant) {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE), now);
    }

    fn type_text(app: &mut App, text: &str, now: Instant) {
        for c in text.chars() {
            press(app, KeyCode::Char(c), now);
        }
    }

    fn chat_app(now: Instant) -> App {
        let mut app = App::new(&crate::login::offline(), Config::default(), false, now);
        app.out.clear();
        app
    }

    #[test]
    fn tui_storage_status_and_paths_are_visible_without_logging_or_sending_them() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let (sender, jobs) = crossbeam_channel::unbounded();
        app.chat_log = Some(sender);
        app.storage_paths = vec![
            "Configuration: /synthetic/config.toml".into(),
            "Transcripts: /synthetic/logs".into(),
        ];
        app.storage_status(app.storage_paths[1].clone());
        assert!(
            app.world.buffers[app.current]
                .lines
                .iter()
                .any(|line| line.text == app.storage_paths[1])
        );
        assert_eq!(last_line(&app, BufferKind::Local), tr!("tui-paths-hint"));
        type_text(&mut app, "/paths", now);
        press(&mut app, KeyCode::Enter, now);
        for path in &app.storage_paths {
            assert!(app.world.buffers[app.current].lines.iter().any(|line| &line.text == path));
        }
        assert!(jobs.is_empty(), "local diagnostics must not be written to conversation transcripts");
        assert!(app.out.is_empty(), "local diagnostics must not be sent to the grid");
    }

    #[test]
    fn tui_teleport_commands_dispatch_exactly_with_names_or_im_messages() {
        let now = Instant::now();
        let peer = Uuid::from_u128(77);
        for (command, request) in [("tpoffer", false), ("tprequest", true)] {
            for keys in [Keymap::Chat, Keymap::Vim] {
                let mut app = chat_app(now);
                app.config.keys = keys;
                app.mode = Mode::Insert;
                app.friends.form(peer);
                app.friends.set_online(&[peer], true);
                app.world.set_legacy_name(peer, "Example", "Resident");
                type_text(&mut app, &format!("/{command} Example"), now);
                press(&mut app, KeyCode::Enter, now);
                let matches_command = |c: &NetCommand, expected: &str| match c {
                    NetCommand::OfferTeleport { to, message } => !request && to == &[peer] && message == expected,
                    NetCommand::SendImDialog {
                        to,
                        dialog,
                        id,
                        message,
                        bucket,
                    } => {
                        request && *to == peer && *dialog == im::TELEPORT_REQUEST && id.is_nil() && message == expected && bucket.is_empty()
                    }
                    _ => false,
                };
                let default_message = if request { "" } else { tr!("tui-lure-message") };
                assert!(
                    app.out.iter().any(|c| matches_command(c, default_message)),
                    "{command}: {:?}",
                    app.out
                );
                assert!(!app.out.iter().any(|c| matches!(c, NetCommand::TeleportToRegion { .. })));
                assert!(
                    !app.world.buffers[app.current]
                        .lines
                        .iter()
                        .any(|line| line.text == tr!("tui-usage-tp"))
                );

                app.out.clear();
                type_text(&mut app, &format!("/{command} {peer} Come over"), now);
                press(&mut app, KeyCode::Enter, now);
                assert!(app.out.iter().any(|c| matches_command(c, "Come over")));
                for invalid in [Uuid::nil(), app.agent()] {
                    app.out.clear();
                    type_text(&mut app, &format!("/{command} {invalid}"), now);
                    press(&mut app, KeyCode::Enter, now);
                    assert!(app.out.is_empty());
                }

                app.open_im(peer);
                app.out.clear();
                type_text(&mut app, &format!("/{command} Can we meet?"), now);
                press(&mut app, KeyCode::Enter, now);
                assert!(
                    app.out.iter().any(|c| matches_command(c, "Can we meet?")),
                    "{command}: {:?}",
                    app.out
                );
            }
        }
    }

    #[test]
    fn tui_teleport_request_can_be_accepted_end_to_end_without_a_grid() {
        let now = Instant::now();
        let mut requester = chat_app(now);
        let mut login = crate::login::offline();
        login.agent_id = Uuid::from_u128(2);
        let mut receiver = App::new(&login, Config::default(), true, now);
        receiver.out.clear();
        requester.compose(&format!("/tprequest {} Please invite me", receiver.agent()));
        press(&mut requester, KeyCode::Enter, now);
        let request = requester
            .out
            .iter()
            .find_map(|c| match c {
                NetCommand::SendImDialog { to, dialog, message, .. } if *to == receiver.agent() => Some((*dialog, message.clone())),
                _ => None,
            })
            .expect("request packet");
        let packet = InstantMessage {
            from_agent_id: requester.agent(),
            from_name: "Example Resident".into(),
            to_agent_id: receiver.agent(),
            dialog: request.0,
            session_id: Uuid::nil(),
            message: request.1,
            offline: false,
            from_group: false,
            binary_bucket: Vec::new(),
            timestamp: 0,
        };
        receiver.on_im(packet.clone());
        assert!(receiver.bell);
        assert!(matches!(receiver.dialogs.items.front().unwrap().kind, Kind::TeleportRequest { from } if from == requester.agent()));
        receiver.open_dialog(None);
        press(&mut receiver, KeyCode::Enter, now);
        assert!(receiver.dialogs.is_empty());
        assert!(
            receiver
                .out
                .iter()
                .any(|c| matches!(c, NetCommand::OfferTeleport { to, .. } if to == &[requester.agent()]))
        );

        let lure = Uuid::from_u128(88);
        requester.on_im(InstantMessage {
            from_agent_id: receiver.agent(),
            to_agent_id: requester.agent(),
            dialog: im::LURE_USER,
            session_id: lure,
            message: "Come over".into(),
            ..packet.clone()
        });
        requester.open_dialog(None);
        press(&mut requester, KeyCode::Enter, now);
        assert!(
            requester
                .out
                .iter()
                .any(|c| matches!(c, NetCommand::AcceptLure { lure_id, godlike: false } if *lure_id == lure))
        );

        receiver.out.clear();
        receiver.on_im(packet.clone());
        receiver.open_dialog(None);
        press(&mut receiver, KeyCode::Esc, now);
        assert!(!receiver.out.iter().any(|c| matches!(c, NetCommand::OfferTeleport { .. })));

        receiver.on_im(packet.clone());
        receiver.open_dialog(None);
        receiver.rlva.handle(Uuid::from_u128(99), "@tprequest=n", None);
        press(&mut receiver, KeyCode::Enter, now);
        assert!(!receiver.out.iter().any(|c| matches!(c, NetCommand::OfferTeleport { .. })));
        receiver.on_im(packet.clone());
        assert!(receiver.dialogs.is_empty(), "restricted requests do not open a prompt");
        receiver
            .rlva
            .handle(Uuid::from_u128(99), &format!("@tprequest:{}=add", requester.agent()), None);
        receiver.on_im(packet);
        receiver.open_dialog(None);
        press(&mut receiver, KeyCode::Enter, now);
        assert!(
            receiver
                .out
                .iter()
                .any(|c| matches!(c, NetCommand::OfferTeleport { to, .. } if to == &[requester.agent()]))
        );
    }

    fn spoken(app: &App) -> Vec<String> {
        app.out
            .iter()
            .filter_map(|c| match c {
                NetCommand::Chat {
                    message,
                    chat_type: ChatType::Normal,
                    ..
                } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    /// Nothing but the typing indicator went out.
    fn only_typing(app: &App) -> bool {
        app.out.iter().all(|c| {
            matches!(
                c,
                NetCommand::Chat {
                    chat_type: ChatType::StartTyping | ChatType::StopTyping,
                    ..
                }
            )
        })
    }

    fn last_line(app: &App, kind: BufferKind) -> String {
        let i = app.world.find(kind).expect("buffer");
        app.world.buffers[i].lines.back().map(|l| l.text.clone()).unwrap_or_default()
    }

    #[test]
    fn tui_command_word_leaves_chat_syntax_alone() {
        assert_eq!(command_word("home"), Some("home"));
        assert_eq!(command_word("pay Bob 10"), Some("pay"));
        assert_eq!(command_word("Tp"), Some("Tp"));
        for chat in ["w hi", "s", "me waves", "ME waves", "3 attack", "/shrug", "", " x", "home!", "me'"] {
            assert_eq!(command_word(chat), None, "{chat:?}");
        }
    }

    #[test]
    fn tui_typing_is_text_after_escape_a_click_or_in_the_sidebar() {
        let now = Instant::now();
        let mut app = chat_app(now);
        press(&mut app, KeyCode::Esc, now);
        type_text(&mut app, "stand", now);
        assert_eq!(app.input, "stand");
        assert_eq!(app.overlay, Overlay::None);
        assert!(only_typing(&app), "typing a word must not run a command: {:?}", app.out);

        app.input.clear();
        app.cursor = 0;
        app.show_tab(Tab::Go);
        assert_eq!(app.focus, Focus::Sidebar);
        type_text(&mut app, "hello", now);
        assert_eq!(app.input, "hello", "a key the list does not own is typed");
        assert_eq!(app.focus, Focus::Chat);
        assert_eq!(app.mode, Mode::Insert, "there is no mode to leave");
        assert_eq!(app.tab, Tab::Go);
    }

    #[test]
    fn tui_unknown_slash_word_is_refused_in_the_chat_in_front() {
        let now = Instant::now();
        let mut app = chat_app(now);
        app.input = "/zzz hello".into();
        app.submit(now);
        assert!(spoken(&app).is_empty(), "{:?}", app.out);
        assert_eq!(last_line(&app, BufferKind::Local), tr!("tui-unknown-command", word = "zzz"));

        app.input = "/hom".into();
        app.submit(now);
        assert_eq!(
            last_line(&app, BufferKind::Local),
            tr!("tui-unknown-command-suggest", word = "hom", suggestion = "home")
        );
        assert!(spoken(&app).is_empty());
    }

    #[test]
    fn tui_slash_chat_syntax_is_still_sent_and_say_is_literal() {
        let now = Instant::now();
        let mut app = chat_app(now);
        for line in ["/me waves", "/3 attack", "/say /bow", "hello"] {
            app.input = line.into();
            app.submit(now);
        }
        let sent: Vec<_> = app
            .out
            .iter()
            .chain(app.paced.iter().map(|(_, c)| c))
            .filter_map(|c| match c {
                NetCommand::Chat { message, channel, .. } => Some((message.as_str(), *channel)),
                _ => None,
            })
            .collect();
        assert!(sent.contains(&("waves", 0)) || sent.contains(&("/me waves", 0)), "{sent:?}");
        assert!(sent.contains(&("attack", 3)), "{sent:?}");
        assert!(sent.contains(&("/bow", 0)), "{sent:?}");
        assert!(sent.contains(&("hello", 0)), "{sent:?}");
    }

    #[test]
    fn tui_slash_menu_completes_and_stays_out_of_the_way() {
        let now = Instant::now();
        let mut app = chat_app(now);
        assert!(app.menu_items().is_empty(), "a bare composer has no menu");
        type_text(&mut app, "/ho", now);
        assert_eq!(app.menu_items().first().map(|s| s.name.as_str()), Some("home"));

        // Enter finishes a half-typed command instead of running it.
        press(&mut app, KeyCode::Enter, now);
        assert_eq!(app.input, "/home ");
        assert!(only_typing(&app), "{:?}", app.out);

        // Tab does the same; the menu is gone once the word has arguments.
        app.input.clear();
        app.cursor = 0;
        type_text(&mut app, "/who", now);
        press(&mut app, KeyCode::Tab, now);
        assert_eq!(app.input, "/who ");
        assert!(app.menu_items().is_empty());

        // Esc puts the menu away until the line changes.
        app.input.clear();
        app.cursor = 0;
        type_text(&mut app, "/p", now);
        assert!(!app.menu_items().is_empty());
        press(&mut app, KeyCode::Esc, now);
        assert!(app.menu_items().is_empty());
        assert_eq!(app.input, "/p");
        type_text(&mut app, "a", now);
        assert!(!app.menu_items().is_empty());

        // Chat syntax gets no menu.
        for line in ["/w ", "/3", "//", "/me "] {
            app.input = line.into();
            app.cursor = line.len();
            assert!(app.menu_items().is_empty(), "{line}");
        }
    }

    #[test]
    fn tui_alt_digits_and_function_keys_switch_chats_without_a_mode() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let im = app.world.buffer(BufferKind::Im(Uuid::from_u128(5)), || "Bob".into());
        assert_eq!(im, 2, "Local, System, then the IM");
        app.on_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT), now);
        assert_eq!(app.current, 2);
        press(&mut app, KeyCode::F(5), now);
        assert_eq!(app.current, 1);
        press(&mut app, KeyCode::F(6), now);
        assert_eq!(app.current, 2);
        press(&mut app, KeyCode::F(1), now);
        assert!(matches!(app.overlay, Overlay::Help { .. }));
        press(&mut app, KeyCode::Esc, now);
        assert_eq!(app.overlay, Overlay::None);
        press(&mut app, KeyCode::F(2), now);
        assert!(matches!(app.overlay, Overlay::Palette { .. }));
        press(&mut app, KeyCode::Esc, now);
        press(&mut app, KeyCode::F(3), now);
        assert_eq!(app.focus, Focus::Sidebar);
        press(&mut app, KeyCode::F(3), now);
        assert_eq!(app.focus, Focus::Chat);
    }

    #[test]
    fn tui_chat_drafts_and_history_follow_their_buffers() {
        let now = Instant::now();
        let mut app = chat_app(now);
        type_text(&mut app, "local draft", now);
        app.cursor = 5;
        let im = app.world.buffer(BufferKind::Im(Uuid::from_u128(5)), || "Bob".into());
        app.switch(im);
        assert!(app.input.is_empty());
        type_text(&mut app, "im draft", now);
        app.switch(0);
        assert_eq!((&app.input[..], app.cursor), ("local draft", 5));
        app.switch(im);
        assert_eq!(app.input, "im draft");
        app.close_buffer();
        assert_ne!(app.input, "im draft");
        app.switch(0);
        assert_eq!((&app.input[..], app.cursor), ("local draft", 5));
        let reopened = app.world.buffer(BufferKind::Im(Uuid::from_u128(5)), || "Bob".into());
        app.switch(reopened);
        assert!(app.input.is_empty());
    }

    #[test]
    fn tui_preparing_a_command_never_overwrites_a_chat_draft() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let friend = Uuid::from_u128(77);
        let im = app.im_buffer(friend);
        app.switch(im);
        type_text(&mut app, "a message", now);
        app.switch(0);
        app.person_act(friend, PersonAct::RequestTp, now);
        assert_eq!(app.world.buffers[app.current].kind, BufferKind::Im(friend));
        assert_eq!(app.input, "a message");
        app.run_action(Action::Command(Cmd::Walk), now);
        assert_eq!(app.input, "a message");
    }

    #[test]
    fn tui_shift_arrows_move_the_cursor_through_wrapped_input() {
        let now = Instant::now();
        let mut app = chat_app(now);
        app.composer_width = 6;
        app.input = "first second third".to_owned();
        app.cursor = "first seco".len();
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT), now);
        assert_eq!(app.cursor, "firs".len());
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT), now);
        assert_eq!(app.cursor, "first seco".len());
        app.input = "a bbbbbbbbb".into();
        app.cursor = "a bbbb".len();
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT), now);
        assert!(app.cursor < "a ".len(), "up reaches the shorter preceding row");
    }

    #[test]
    fn tui_dialog_defaults_declines_and_f4_preserve_the_draft() {
        let now = Instant::now();
        let mut app = chat_app(now);
        app.input = "draft".into();
        app.cursor = app.input.len();
        let sender = "127.0.0.1:1234".parse().expect("local address");
        let menu = |buttons: &[&str]| Kind::Menu {
            sender,
            object: Uuid::from_u128(77),
            channel: 42,
            buttons: buttons.iter().map(|s| (*s).to_owned()).collect(),
        };
        app.dialogs.push("test".into(), String::new(), menu(&["No", "Yes"]));
        app.on_key(KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE), now);
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
        assert!(
            app.out
                .iter()
                .any(|c| matches!(c, NetCommand::ScriptDialogReply { index: 1, label, .. } if label == "Yes"))
        );
        assert_eq!(app.input, "draft");
        app.dialogs.push("test".into(), String::new(), menu(&["No", "Yes"]));
        app.on_key(KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE), now);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), now);
        assert!(
            app.out
                .iter()
                .any(|c| matches!(c, NetCommand::ScriptDialogReply { index: 0, label, .. } if label == "No"))
        );
        app.dialogs.push("test".into(), String::new(), menu(&["A", "B"]));
        app.on_key(KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE), now);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), now);
        assert_eq!(app.dialogs.len(), 1);
        app.on_key(KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE), now);
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
        assert!(
            app.out
                .iter()
                .any(|c| matches!(c, NetCommand::ScriptDialogReply { index: 0, label, .. } if label == "A"))
        );
        assert_eq!(app.input, "draft");
    }

    #[test]
    fn tui_actions_menu_opens_from_the_keyboard_and_takes_a_letter_or_enter() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let friend = Uuid::from_u128(77);
        app.friends.form(friend);
        app.world.set_legacy_name(friend, "Bob", "Resident");
        app.show_tab(Tab::Friends);
        press(&mut app, KeyCode::Down, now);
        press(&mut app, KeyCode::Enter, now);
        let Overlay::Actions { target, items, .. } = app.overlay.clone() else {
            panic!("expected the actions menu, got {:?}", app.overlay);
        };
        assert_eq!(target, friend);
        assert_eq!(items.first(), Some(&PersonAct::Im), "a friend's usual action leads");
        assert!(items.contains(&PersonAct::Pay) && items.contains(&PersonAct::OfferTp));

        press(&mut app, KeyCode::Esc, now);
        assert_eq!(app.overlay, Overlay::None);

        press(&mut app, KeyCode::Enter, now);
        type_text(&mut app, "p", now);
        assert!(matches!(app.overlay, Overlay::Pay(PayOverlay { to, .. }) if to == friend));
        press(&mut app, KeyCode::Esc, now);

        app.show_tab(Tab::Friends);
        press(&mut app, KeyCode::Enter, now);
        press(&mut app, KeyCode::Enter, now);
        assert_eq!(app.world.buffers[app.current].kind, BufferKind::Im(friend));
        assert_eq!(app.focus, Focus::Chat);
    }

    #[test]
    fn tui_commands_cover_what_the_old_keys_did() {
        let now = Instant::now();
        let mut app = chat_app(now);
        let run = |app: &mut App, line: &str| {
            app.input = line.into();
            app.submit(now);
        };
        run(&mut app, "/sidebar off");
        assert!(!app.sidebar);
        run(&mut app, "/sidebar");
        assert!(app.sidebar);
        run(&mut app, "/go");
        assert_eq!((app.tab, app.focus), (Tab::Go, Focus::Sidebar));
        run(&mut app, "/friends");
        assert_eq!(app.tab, Tab::Friends);
        run(&mut app, "/radar");
        assert_eq!(app.tab, Tab::Radar);
        run(&mut app, "/find hello");
        assert_eq!(app.search.as_deref(), Some("hello"));
        run(&mut app, "/palette tp");
        assert!(matches!(&app.overlay, Overlay::Palette { query, .. } if query == "tp"));
        app.overlay = Overlay::None;
        run(&mut app, "/help");
        assert!(matches!(app.overlay, Overlay::Help { .. }));
        app.overlay = Overlay::None;
        run(&mut app, "/help pay");
        assert!(
            last_line(&app, BufferKind::Local).starts_with("/pay"),
            "{}",
            last_line(&app, BufferKind::Local)
        );
        run(&mut app, "/dialogs");
        assert_eq!(last_line(&app, BufferKind::Local), tr!("tui-no-dialogs"));
        run(&mut app, "/ao off");
        assert!(!app.ao.enabled);
        run(&mut app, "/ao on");
        assert!(app.ao.enabled);
        run(&mut app, "/ao nonsense");
        assert_eq!(last_line(&app, BufferKind::Local), tr!("tui-usage-ao"));
    }

    #[test]
    fn tui_vim_keymap_keeps_its_modes() {
        let now = Instant::now();
        let config = Config {
            keys: Keymap::Vim,
            ..Config::default()
        };
        let mut app = App::new(&crate::login::offline(), config, false, now);
        assert_eq!(app.mode, Mode::Insert);
        press(&mut app, KeyCode::Esc, now);
        assert_eq!(app.mode, Mode::Normal);
        press(&mut app, KeyCode::Char('i'), now);
        assert_eq!(app.mode, Mode::Insert);
        press(&mut app, KeyCode::Esc, now);
        press(&mut app, KeyCode::Char('a'), now);
        assert_eq!((app.tab, app.focus), (Tab::Go, Focus::Sidebar));
    }
}
