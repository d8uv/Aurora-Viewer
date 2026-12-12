//! Opt-in desktop-compatible chat transcripts, written off the terminal thread.
//! Upstream source inclusions and their headless compatibility shims live here.

// Include upstream modules unchanged, including operations the TUI does not use.
#[path = "../../aurora-viewer/src/atomic_file.rs"]
#[allow(dead_code)]
pub(crate) mod atomic_file;
#[allow(dead_code, unfulfilled_lint_expectations)]
pub mod desktop {
    include!(concat!(env!("OUT_DIR"), "/desktop_chat_log.rs"));
}
pub use desktop::{conversations, format, import, names, place, service, store};
#[path = "../../aurora-viewer/src/world/chat_service/mod.rs"]
#[allow(dead_code, unfulfilled_lint_expectations)]
pub mod chat_service;
pub mod avatar_names {
    pub use crate::world::AvatarName;
    include!(concat!(env!("OUT_DIR"), "/desktop_names.rs"));

    pub fn transcript_name(name: &AvatarName) -> String {
        name.complete(&NameOptions::default())
    }
}
#[path = "../../aurora-viewer/src/ui/bars/clock.rs"]
#[allow(dead_code)]
pub(crate) mod clock;
#[path = "../../aurora-viewer/src/world/dialog_names.rs"]
#[allow(dead_code)]
pub mod dialog_names;
#[path = "../../aurora-viewer/src/legacy_profile.rs"]
#[allow(dead_code)]
pub mod legacy_profile;
#[path = "../../aurora-viewer/src/world/rlva/legacy_strings.rs"]
#[allow(dead_code)]
pub mod legacy_strings;
#[path = "../../aurora-viewer/src/slurl.rs"]
#[allow(dead_code)]
pub(crate) mod links;
#[path = "../../aurora-viewer/src/world/mutes.rs"]
#[allow(dead_code)]
pub(crate) mod mutes;
#[path = "../../aurora-viewer/src/save_retry.rs"]
#[allow(dead_code)]
pub(crate) mod save_retry;

pub(crate) mod disk_io {
    #[derive(Debug, PartialEq, Eq)]
    pub enum Origin {
        Logs,
        Other,
        Textures,
        Meshes,
        Objects,
        Inventory,
    }

    pub fn read(_: Origin, _: usize) {}
    pub fn written(_: Origin, _: usize) {}
}

#[allow(dead_code)]
pub(crate) mod settings {
    pub fn config_dir() -> std::path::PathBuf {
        crate::desktop_paths::default_config_root()
    }
    #[derive(Clone, Copy)]
    pub enum GridChoice {
        SecondLife,
        SecondLifeBeta,
        Custom,
    }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub enum ClockZone {
        #[default]
        Slt,
        Local,
    }
    #[derive(Clone, Copy, Default)]
    pub enum ClockFormat {
        #[default]
        Auto,
        H12,
        H24,
    }
    #[derive(Clone, Copy, Default)]
    pub struct SystemIsland {
        pub clock: bool,
        pub ping: bool,
        pub fps: bool,
        pub media: bool,
        pub clock_zone: ClockZone,
        pub clock_seconds: bool,
        pub clock_format: ClockFormat,
    }
    pub fn accounts_dir() -> std::path::PathBuf {
        directories::ProjectDirs::from("org", "Aurora", "AuroraViewer")
            .map(|dirs| dirs.config_dir().join("accounts"))
            .unwrap_or_else(|| std::path::PathBuf::from("accounts"))
    }
}

pub(crate) mod inventory_offers {
    pub fn item_label(item: &str) -> String {
        if item.is_empty() {
            aurora_i18n::tr!("world-mod-an-object").to_owned()
        } else {
            format!("«\u{a0}{}\u{a0}»", super::dialog_names::shown(item))
        }
    }
}

pub(crate) mod teleport_invites {
    pub fn agent_link(id: uuid::Uuid) -> String {
        format!("secondlife:///app/agent/{id}/completename")
    }
}

pub(crate) mod notifications {
    pub use crate::dialogs::im;
}

pub(crate) mod status {
    pub const AUTO_RESPONSE: u8 = crate::dialogs::im::BUSY_AUTO_RESPONSE;
}

pub(crate) mod grids {
    pub fn target(grid: &str, region: &str) -> String {
        format!("hop://{grid}/{}", super::links::encode(region))
    }

    pub fn authority(input: &str) -> Option<String> {
        let input = input.trim();
        let address = if input.contains("://") {
            input.to_owned()
        } else {
            format!("http://{input}")
        };
        let url = reqwest::Url::parse(&address).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.host_str().is_none()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        Some(url.origin().ascii_serialization().split_once("://")?.1.to_owned())
    }
}

use crate::world::{BufferKind, Line, LineKind};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::io;
use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

pub fn desktop_accounts() -> std::path::PathBuf {
    settings::accounts_dir()
}

pub fn begin_clock() {
    clock::begin_login();
    aurora_net::caps::on_grid_date(clock::grid_reply_date);
}

pub fn login_clock(raw: &aurora_llsd::Llsd) {
    clock::set_grid_time(&raw["seconds_since_epoch"].to_string_value());
}

pub mod semantics {
    use super as chat_log;
    include!(concat!(env!("OUT_DIR"), "/desktop_saved.rs"));
    include!(concat!(env!("OUT_DIR"), "/desktop_notice.rs"));
    include!(concat!(env!("OUT_DIR"), "/desktop_presence.rs"));
}

pub fn grid_name(grid: &str, offline: bool) -> String {
    let choice = if grid == aurora_net::login::SL_MAIN_GRID {
        settings::GridChoice::SecondLife
    } else if grid == aurora_net::login::SL_BETA_GRID {
        settings::GridChoice::SecondLifeBeta
    } else {
        settings::GridChoice::Custom
    };
    desktop::grid_name(&choice, grid, offline)
}

pub struct Entry {
    pub kind: BufferKind,
    pub stem: String,
    pub line: Line,
    pub original: Option<(String, String)>,
    pub time: SystemTime,
}

pub enum Job {
    Append(Entry),
    Load {
        kind: BufferKind,
        stem: String,
        generation: u64,
    },
    Conversation(conversations::Conversation),
    Context(Option<chat_service::Context>),
    Response {
        id: u64,
        status: u16,
        body: Option<aurora_llsd::Llsd>,
    },
    Name {
        id: uuid::Uuid,
        name: crate::world::AvatarName,
    },
    Mutes(aurora_net::MuteListSource),
    Read(uuid::Uuid),
    Close(uuid::Uuid),
}

pub struct Loaded {
    pub kind: BufferKind,
    pub generation: u64,
    pub entries: Vec<format::Entry>,
    pub direct: Option<Vec<service::message::HistoryMessage>>,
}

pub struct Writer {
    pub directory: std::path::PathBuf,
    pub sender: Sender<Job>,
    pub errors: Receiver<()>,
    pub loaded: Receiver<Loaded>,
    pub requests: Receiver<aurora_net::NetCommand>,
    thread: JoinHandle<io::Result<()>>,
}

impl Writer {
    pub fn start(
        default_accounts: &Path,
        selected: Option<&Path>,
        agent: uuid::Uuid,
        first: &str,
        last: &str,
        grid: &str,
    ) -> io::Result<Self> {
        let default_accounts = default_accounts.to_path_buf();
        let selected = selected.map(Path::to_path_buf);
        let (first, last, grid) = (first.to_owned(), last.to_owned(), grid.to_owned());
        let (sender, entries) = unbounded::<Job>();
        let (error_tx, errors) = unbounded();
        let (loaded_tx, loaded) = unbounded();
        let (request_tx, requests) = unbounded();
        let (ready, initialized) = crossbeam_channel::bounded(1);
        let thread = thread::Builder::new().name("tui-chat-log".into()).spawn(move || {
            let account = legacy_profile::Account {
                first: names::clean_file_name(&first),
                last: names::clean_file_name(&last),
                grid: grid.clone(),
            };
            let shared = selected
                .as_ref()
                .is_some_and(|root| matches!(place::check(root, agent, Some(&account)), place::FolderCheck::Legacy { .. }));
            let mut log = desktop::ChatLog::default();
            log.cfg.log_nearby = true;
            log.cfg.import_at_login = false;
            log.set_folder(Some(selected.unwrap_or_else(|| default_accounts.clone())));
            log.set_sharing(shared);
            log.set_grid(grid.clone());
            log.login_named(agent, Some((&first, &last)));
            let timeout = Duration::from_secs(5);
            let setup = if log.settle(timeout) {
                log.dir()
                    .ok_or_else(|| io::Error::other("transcript folder unavailable"))
                    .and_then(|dir| {
                        std::fs::create_dir_all(dir)?;
                        Ok(dir.to_path_buf())
                    })
            } else {
                Err(io::Error::other("transcript placement timed out"))
            };
            let failed = setup.is_err();
            let _ = ready.send(setup);
            if failed {
                return Err(io::Error::other("transcript folder unavailable"));
            }
            let archive_dir = chat_service::storage::folder(&default_accounts.join(agent.to_string()), &grid);
            let storage = std::sync::Arc::new(std::sync::Mutex::new(chat_service::storage::Storage::new(archive_dir, agent)));
            let mut service = Service::new(agent, request_tx, storage);
            let (read_tx, read_rx) = unbounded::<(uuid::Uuid, u64, chat_service::stitch::ReadResult)>();
            loop {
                log.poll_conversations();
                for (peer, generation, result) in read_rx.try_iter() {
                    if result.maintenance_needed {
                        service.manager.view_read_damaged(result.epoch, peer, result.archive_serial);
                    }
                    if !service.views.get(&peer).is_some_and(|(_, token)| *token == generation) {
                        continue;
                    }
                    if result.epoch != service.manager.epoch() || service.manager.history_suppressed() {
                        continue;
                    }
                    let snapshot = service.manager.snapshot(peer);
                    if result.archive_serial != snapshot.archive_serial || result.included_service != snapshot.service_presentation_allowed
                    {
                        if !service.reload.contains(&peer) {
                            service.reload.push(peer);
                        }
                        continue;
                    }
                    let entries = result
                        .messages
                        .iter()
                        .map(|message| format::Entry {
                            stamp: message.datetime.clone(),
                            time: None,
                            from: message.from.clone(),
                            text: message.message.clone(),
                        })
                        .collect();
                    let _ = loaded_tx.send(Loaded {
                        kind: BufferKind::Im(peer),
                        generation,
                        entries,
                        direct: Some(result.messages),
                    });
                }
                service.poll(&mut log);
                let job = if let Some(peer) = service.reload.pop() {
                    let Some((stem, generation)) = service.views.get(&peer).cloned() else {
                        continue;
                    };
                    Job::Load {
                        kind: BufferKind::Im(peer),
                        stem,
                        generation,
                    }
                } else {
                    match entries.recv_timeout(Duration::from_millis(100)) {
                        Ok(job) => job,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    }
                };
                match job {
                    Job::Append(entry) => {
                        if let BufferKind::Im(peer) = entry.kind {
                            service.manager.note_activity(peer, std::time::Instant::now(), &service.env);
                        }
                        append(&mut log, agent, &entry);
                        if !log.flush(timeout) {
                            let _ = error_tx.send(());
                            return Err(io::Error::other("transcript write did not finish"));
                        }
                    }
                    Job::Conversation(mut conversation) => {
                        conversation.history_file = log.conversation_history_file(conversation.session, &conversation.history_file);
                        log.conversations.log(conversation);
                    }
                    Job::Context(context) => service.manager.set_context(context),
                    Job::Response { id, status, body } => service.manager.on_response(id, status, body),
                    Job::Name { id, name } => {
                        log.conversations
                            .rename(conversations::private_session(agent, id), &avatar_names::transcript_name(&name));
                        service.env.names.insert(id, name.clone());
                        service.manager.name_resolved(id, Some(name));
                    }
                    Job::Mutes(source) => {
                        service.env.mutes.on_server(source, None);
                        service.manager.set_gates(chat_service::Gates {
                            consent: true,
                            mute_list_server_loaded: service.env.mutes.is_loaded_from_server(),
                        });
                    }
                    Job::Read(session) => log.conversations.read(session),
                    Job::Close(peer) => {
                        service.views.remove(&peer);
                        service.reload.retain(|id| *id != peer);
                    }
                    Job::Load { kind, stem, generation } => {
                        let peer = match kind {
                            BufferKind::Im(id) => Some(id),
                            _ => None,
                        };
                        let family = log.family_of(peer, &stem);
                        let read = peer.and_then(|peer| {
                            if !service.views.contains_key(&peer) {
                                service.manager.prioritize(peer, false, &service.env);
                            }
                            service.views.insert(peer, (stem.clone(), generation));
                            service.manager.begin_view_read(peer, std::time::Instant::now(), &service.env)
                        });
                        let storage = service.storage.clone();
                        let reply = loaded_tx.clone();
                        let read_done = read_tx.clone();
                        if !log.run_job(move || {
                            let entries = if let Some(peer) = peer {
                                let storage = storage.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(read) = read {
                                    let result = chat_service::stitch::read_stitched(
                                        &storage,
                                        agent,
                                        peer,
                                        family,
                                        &read,
                                        chat_service::stitch::SESSION_LIMIT,
                                    );
                                    let _ = read_done.send((peer, generation, result));
                                }
                                return;
                            } else if let Some(family) = family {
                                if family.shared {
                                    store::read_combined_tail(&names::all_candidate_files(&family.dir, None, &family.stem))
                                } else {
                                    names::existing_file(&family.dir, &family.stem, None)
                                        .and_then(|path| store::read_tail(&path).ok())
                                        .unwrap_or_default()
                                }
                            } else {
                                Vec::new()
                            };
                            let _ = reply.send(Loaded {
                                kind,
                                generation,
                                entries,
                                direct: None,
                            });
                        }) {
                            let _ = error_tx.send(());
                            return Err(io::Error::other("history read could not be queued"));
                        }
                    }
                }
            }
            service.manager.stop();
            log.logout();
            if log.flush(timeout) {
                Ok(())
            } else {
                Err(io::Error::other("transcript shutdown did not finish"))
            }
        })?;
        let directory = initialized
            .recv()
            .map_err(|_| io::Error::other("chat log initialization stopped"))??;
        Ok(Self {
            directory,
            sender,
            errors,
            loaded,
            requests,
            thread,
        })
    }

    pub fn finish(self) -> io::Result<()> {
        drop(self.sender);
        self.thread.join().map_err(|_| io::Error::other("chat log worker stopped"))?
    }
}

fn append(log: &mut desktop::ChatLog, agent: uuid::Uuid, entry: &Entry) {
    let peer = match entry.kind {
        BufferKind::Im(id) => Some(id),
        _ => None,
    };
    let who = if entry.line.kind == LineKind::System && entry.line.who.is_empty() {
        format::SYSTEM_FROM
    } else {
        &entry.line.who
    };
    let text = if entry.line.kind == LineKind::Emote {
        let separator = if entry.line.text.starts_with('\'') { "" } else { " " };
        format!("/me{separator}{}", entry.line.text)
    } else {
        entry.line.text.clone()
    };
    let (who, text) = entry
        .original
        .as_ref()
        .map_or((who, text.as_str()), |(from, text)| (from.as_str(), text.as_str()));
    let who = if who.trim().is_empty() { format::SYSTEM_FROM } else { who };
    log.append_peer(peer, &entry.stem, entry.time, who, text);
    let session = match entry.kind {
        BufferKind::Im(id) => conversations::private_session(agent, id),
        BufferKind::Session(id) => id,
        _ => return,
    };
    if let Some(mut conversation) = log.conversations.list.iter().find(|c| c.session == session).cloned() {
        conversation.time = clock::grid_time(entry.time)
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        log.conversations.log(conversation);
    }
}

#[derive(Default)]
struct ServiceEnv {
    names: std::collections::HashMap<uuid::Uuid, crate::world::AvatarName>,
    mutes: mutes::MuteList,
}

impl chat_service::Env for ServiceEnv {
    fn is_muted(&self, id: uuid::Uuid) -> bool {
        self.mutes.is_muted_id(&id)
    }
    fn is_muted_name(&self, id: uuid::Uuid, name: &str) -> bool {
        self.mutes.is_muted(&id, name, 0)
    }
    fn cached_name(&self, id: uuid::Uuid) -> Option<crate::world::AvatarName> {
        self.names.get(&id).cloned()
    }
}

struct Service {
    manager: chat_service::Manager,
    env: ServiceEnv,
    storage: std::sync::Arc<std::sync::Mutex<chat_service::storage::Storage>>,
    requests: Sender<aurora_net::NetCommand>,
    views: std::collections::HashMap<uuid::Uuid, (String, u64)>,
    reload: Vec<uuid::Uuid>,
}

impl Service {
    fn new(
        agent: uuid::Uuid,
        requests: Sender<aurora_net::NetCommand>,
        storage: std::sync::Arc<std::sync::Mutex<chat_service::storage::Storage>>,
    ) -> Self {
        let mut env = ServiceEnv::default();
        env.mutes.reset(agent);
        let _ = requests.send(env.mutes.request(None));
        let mut manager = chat_service::Manager::new();
        manager.start(agent, true);
        manager.set_gates(chat_service::Gates {
            consent: true,
            mute_list_server_loaded: false,
        });
        Self {
            manager,
            env,
            storage,
            requests,
            views: Default::default(),
            reload: Vec::new(),
        }
    }

    fn storage_job<T: Send + 'static>(
        &self,
        log: &mut desktop::ChatLog,
        job: impl FnOnce(&mut chat_service::storage::Storage) -> T + Send + 'static,
    ) -> Option<T> {
        let storage = self.storage.clone();
        let (send, receive) = crossbeam_channel::bounded(1);
        if !log.run_job(move || {
            let mut storage = storage.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let _ = send.send(job(&mut storage));
        }) {
            return None;
        }
        receive.recv_timeout(Duration::from_secs(5)).ok()
    }

    fn poll(&mut self, log: &mut desktop::ChatLog) {
        use chat_service::Action;
        for _ in 0..8 {
            let actions = self.manager.poll(std::time::Instant::now(), &self.env);
            if actions.is_empty() {
                break;
            }
            for action in actions {
                match action {
                    Action::Http { id, url, body } => {
                        let _ = self.requests.send(aurora_net::NetCommand::ChatServiceRequest { id, url, body });
                    }
                    Action::LoadState { ticket } => {
                        let (state, masks) = self
                            .storage_job(log, |s| (s.load_state(), s.load_masks()))
                            .unwrap_or((chat_service::StateLoad::Unsafe, None));
                        self.manager.masks_loaded(ticket, masks.as_deref());
                        self.manager.state_loaded(ticket, state);
                    }
                    Action::SaveMasks(contents) => {
                        if self.storage_job(log, move |s| s.write_masks(&contents)) != Some(true) {
                            log::warn!("could not save chat service masks");
                        }
                    }
                    Action::ListArchives { ticket } => {
                        let (ids, any) = self.storage_job(log, |s| s.enumerate()).unwrap_or_default();
                        self.manager.archives_listed(ticket, ids, any);
                    }
                    Action::PrepareArchive {
                        ticket,
                        resident,
                        deleted_before_ticks,
                    } => {
                        let prepared = self
                            .storage_job(log, move |s| s.prepare_archive(resident, deleted_before_ticks))
                            .flatten();
                        self.manager.archive_prepared(ticket, prepared);
                    }
                    Action::PublishRows {
                        ticket,
                        resident,
                        rows,
                        append,
                        expected,
                    } => {
                        let summary = self
                            .storage_job(log, move |s| s.publish_rows(resident, &rows, append, expected))
                            .flatten();
                        self.manager.rows_published(ticket, summary);
                    }
                    Action::UpdateIndex { ticket, entries } => {
                        let ok = self.storage_job(log, move |s| s.regenerate_index(&entries)).unwrap_or(false);
                        self.manager.index_updated(ticket, ok);
                    }
                    Action::ResolveName(id) => {
                        if let Some(name) = self.env.names.get(&id).cloned() {
                            self.manager.name_resolved(id, Some(name));
                        } else {
                            let _ = self.requests.send(aurora_net::NetCommand::RequestNames(vec![id]));
                        }
                    }
                    Action::SnapshotChanged(id) => {
                        if self.views.contains_key(&id) && !self.reload.contains(&id) {
                            self.reload.push(id);
                        }
                    }
                    Action::StyleUpdate | Action::ClearSessionsForDeletion => {
                        self.reload = self.views.keys().copied().collect();
                    }
                    Action::ConversationLogEntry {
                        resident,
                        newest_unix_secs,
                    } => {
                        if let Some(identity) = log.identity() {
                            let session = conversations::private_session(identity.agent, resident);
                            if let Some(mut entry) = log.conversations.list.iter().find(|c| c.session == session).cloned() {
                                if let Some(time) = newest_unix_secs {
                                    entry.time = time as i64;
                                }
                                log.conversations.log_service(entry);
                            }
                        }
                    }
                    Action::BeginDeleteState { ticket, click_ticks } => {
                        let boundary = self.storage_job(log, move |s| s.begin_delete_state(click_ticks)).flatten();
                        self.manager.delete_state_written(ticket, boundary);
                    }
                    Action::SweepTranscripts { ticket } => {
                        let sweep = log.service_sweep();
                        let ok = self
                            .storage_job(log, move |s| {
                                matches!(sweep.map(|w| w.run()), Some(Ok(_))) && s.sweep_service_artifacts()
                            })
                            .unwrap_or(false);
                        self.manager.transcripts_swept(ticket, ok);
                    }
                    Action::WriteState {
                        ticket,
                        boundary,
                        cleanup_pending,
                    } => {
                        let ok = self
                            .storage_job(log, move |s| s.write_state(boundary, cleanup_pending))
                            .unwrap_or(false);
                        self.manager.state_written(ticket, ok);
                    }
                    Action::TranscriptCreated | Action::ConversationsListed(_) | Action::DeleteFinished { .. } => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::LineKind;
    use uuid::Uuid;

    #[test]
    fn tui_chat_logs_are_per_chat_appended_and_drained_on_exit() {
        let dir = std::env::temp_dir().join(format!("aurora-chat-log-{}", Uuid::new_v4()));
        let agent = Uuid::from_u128(42);
        let grid = "example.invalid";
        let writer = Writer::start(&dir, None, agent, "Example", "Resident", grid).unwrap();
        let log_dir = dir.join(agent.to_string()).join("chat_logs").join(names::clean_file_name(grid));
        assert_eq!(writer.directory, log_dir);
        let line = Line {
            time: String::new(),
            who: "Example".into(),
            speaker: None,
            text: "hello\nworld".into(),
            kind: LineKind::Say,
            mention: false,
        };
        let im = BufferKind::Im(Uuid::from_u128(17));
        for kind in [BufferKind::Local, im, BufferKind::Local] {
            writer
                .sender
                .send(Job::Append(Entry {
                    kind,
                    stem: if kind == BufferKind::Local { "chat" } else { "Jane Doe" }.into(),
                    line: line.clone(),
                    original: None,
                    time: SystemTime::UNIX_EPOCH,
                }))
                .unwrap();
        }
        writer.finish().unwrap();
        let local = std::fs::read_to_string(log_dir.join("chat.txt")).unwrap().replace("\r\n", "\n");
        let private = std::fs::read_to_string(log_dir.join("Jane Doe.txt")).unwrap().replace("\r\n", "\n");
        let expected = format::format_line(Some(&format::stamp(SystemTime::UNIX_EPOCH, true)), "Example", "hello\nworld");
        assert_eq!(local.matches(&expected).count(), 2);
        assert_eq!(private.matches(&expected).count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tui_chat_log_unwritable_local_transcript_does_not_stop_private_logging() {
        let dir = std::env::temp_dir().join(format!("aurora-chat-log-{}", Uuid::new_v4()));
        let agent = Uuid::from_u128(42);
        let writer = Writer::start(&dir, None, agent, "Example", "Resident", "test").unwrap();
        let log_dir = dir.join(agent.to_string()).join("chat_logs").join("test");
        std::fs::create_dir(log_dir.join("chat.txt")).unwrap();
        writer
            .sender
            .send(Job::Append(Entry {
                kind: BufferKind::Local,
                stem: "chat".into(),
                line: Line {
                    time: String::new(),
                    who: "Example".into(),
                    speaker: None,
                    text: "hello".into(),
                    kind: LineKind::Say,
                    mention: false,
                },
                original: None,
                time: SystemTime::UNIX_EPOCH,
            }))
            .unwrap();
        writer
            .sender
            .send(Job::Append(Entry {
                kind: BufferKind::Im(Uuid::from_u128(17)),
                stem: "Jane Doe".into(),
                line: Line {
                    time: String::new(),
                    who: "Example".into(),
                    speaker: None,
                    text: "private".into(),
                    kind: LineKind::Say,
                    mention: false,
                },
                original: None,
                time: SystemTime::UNIX_EPOCH,
            }))
            .unwrap();
        writer.finish().unwrap();
        assert!(std::fs::read_to_string(log_dir.join("Jane Doe.txt")).unwrap().contains("private"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tui_chat_log_reads_and_appends_a_shared_dated_file_without_changing_metadata() {
        let root = std::env::temp_dir().join(format!("aurora-shared-chat-{}", Uuid::new_v4()));
        let account = root.join("example_resident");
        std::fs::create_dir_all(&account).unwrap();
        let peer = Uuid::from_u128(17);
        let dated = names::file_path(&account, "Jane Doe", Some(names::local_date())).unwrap();
        std::fs::write(&dated, "[2026/01/01 12:00]  Jane Doe: old message\n").unwrap();
        let metadata = account.join("conversation.log");
        std::fs::write(&metadata, "leave this metadata unchanged\n").unwrap();
        let writer = Writer::start(&root, Some(&root), Uuid::from_u128(42), "Example", "Resident", "agni").unwrap();
        writer
            .sender
            .send(Job::Load {
                kind: BufferKind::Im(peer),
                stem: "Jane Doe".into(),
                generation: 1,
            })
            .unwrap();
        let history = writer.loaded.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.entries[0].text, "old message");
        writer
            .sender
            .send(Job::Append(Entry {
                kind: BufferKind::Im(peer),
                stem: "Jane Doe".into(),
                line: Line {
                    time: String::new(),
                    who: "Example".into(),
                    speaker: None,
                    text: "new message".into(),
                    kind: LineKind::Say,
                    mention: false,
                },
                original: None,
                time: SystemTime::UNIX_EPOCH,
            }))
            .unwrap();
        writer.finish().unwrap();
        let transcript = std::fs::read_to_string(dated).unwrap();
        assert!(transcript.contains("old message"));
        assert!(transcript.contains("new message"));
        assert_eq!(std::fs::read_to_string(metadata).unwrap(), "leave this metadata unchanged\n");
        std::fs::remove_dir_all(root).unwrap();
    }
}
