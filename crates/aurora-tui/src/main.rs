use aurora_i18n::tr;
use aurora_net::{AssetConnections, NetClient};
use aurora_tui::{
    app::App,
    auth, chat_log,
    cli::{self, Parsed},
    login,
    profile::Profile,
    ui,
};
use crossbeam_channel::{Sender, after, never, select, unbounded};
use crossterm::{
    clipboard::CopyToClipboard,
    event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyEventKind},
    execute,
};
use std::io::{self, IsTerminal, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Sessions of this front end are counted apart from the desktop viewer's.
const CHANNEL: &str = "Aurora Viewer (TUI)";
/// The status line (ping, AO timers) refreshes at most this often when idle.
const TICK: Duration = Duration::from_secs(1);
/// Bursts of updates in a busy region redraw at most 20 times a second.
const MIN_FRAME: Duration = Duration::from_millis(50);

fn main() -> std::process::ExitCode {
    aurora_i18n::select("default", None);
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("aurora-tui: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let args = match cli::parse(std::env::args().skip(1)) {
        Ok(Parsed::Run(args)) => {
            aurora_i18n::select("default", args.language.as_deref());
            *args
        }
        Ok(Parsed::Version) => {
            println!("aurora-tui {}", aurora_version::version());
            return Ok(());
        }
        Ok(Parsed::Help(language)) => {
            aurora_i18n::select("default", language.as_deref());
            println!("{}", tr!("tui-help"));
            return Ok(());
        }
        Ok(Parsed::Notices) => {
            print!(
                "{}\n{}",
                include_str!("../../../NOTICE.md"),
                include_str!("../../../THIRD-PARTY-LICENSES.md")
            );
            return Ok(());
        }
        Err(error) => return Err(io::Error::other(tr!("tui-arguments", error = error))),
    };
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(tr!("tui-terminal-required")));
    }
    aurora_net::login::set_channel(CHANNEL);
    let (profile, mut config) = Profile::start(&args, &Profile::config_root()?, || auth::prompt_line(tr!("tui-login-account")))?;
    profile.init_logging();
    if let Some(far) = args.far {
        config.far = far;
    }
    if let Some(kbps) = args.bandwidth {
        config.bandwidth = kbps;
    }
    let grid = if args.offline {
        "offline".to_owned()
    } else {
        args.grid
            .clone()
            .or_else(|| config.grid.clone())
            .unwrap_or_else(|| aurora_net::login::SL_MAIN_GRID.to_owned())
    };
    let rlva = args.rlva || config.rlva;
    log::info!(
        "aurora-tui {} profile {} ({})",
        aurora_version::version(),
        profile.name,
        profile.data.display()
    );

    let (net, login) = if args.offline {
        (None, Arc::new(login::offline()))
    } else {
        chat_log::begin_clock();
        login::prepare();
        let net = NetClient::new(AssetConnections::Limited).map_err(io::Error::other)?;
        net.set_bandwidth(config.bandwidth);
        let account = config.account.clone();
        let start = login::start_location(&args.location).map_err(io::Error::other)?;
        let login = login::run(&net, &grid, account, start)?;
        (Some(net), login)
    };
    let now = Instant::now();
    if !args.offline {
        chat_log::login_clock(&login.raw);
    }
    let mut app = App::new(&login, config, rlva, now);
    let cache_root = if args.profile_dir.is_some() {
        profile.cache.join("store")
    } else {
        aurora_tui::inventory::Inventory::cache_root()
    };
    let agent = app.agent();
    let inventory_cache = (!args.offline).then(|| app.inv.start_cache(&cache_root, agent, &grid));
    let chat_log = if app.config.chat_log {
        let accounts = chat_log::desktop_accounts();
        let selected = app.config.chat_log_location.as_deref().map(std::path::Path::new);
        let writer = chat_log::Writer::start(
            &accounts,
            selected,
            app.agent(),
            &login.first_name,
            &login.last_name,
            &chat_log::grid_name(&grid, args.offline),
        )?;
        app.chat_log = Some(writer.sender.clone());
        Some(writer)
    } else {
        None
    };
    let log_errors = chat_log.as_ref().map_or_else(never, |writer| writer.errors.clone());
    let log_loaded = chat_log.as_ref().map_or_else(never, |writer| writer.loaded.clone());
    let log_requests = chat_log.as_ref().map_or_else(never, |writer| writer.requests.clone());
    app.storage_paths = vec![
        tr!(
            "tui-path-global-config",
            path = profile.config.join("config.toml").display().to_string()
        ),
        tr!(
            "tui-path-profile-config",
            path = profile.preferences.join("config.toml").display().to_string()
        ),
        tr!("tui-path-state", path = profile.data.display().to_string()),
        tr!("tui-path-cache-directory", path = cache_root.display().to_string()),
        tr!("tui-path-instance-lock", path = profile.lock_path.display().to_string()),
        tr!("tui-path-diagnostic-log", path = profile.log_path().display().to_string()),
    ];
    app.storage_paths.push(match inventory_cache {
        Some(path) => tr!("tui-path-inventory-cache", path = path.display().to_string()),
        None => tr!("tui-path-inventory-cache-offline").to_owned(),
    });
    let transcript_path = match &chat_log {
        Some(writer) => tr!("tui-path-chat-logs", path = writer.directory.display().to_string()),
        None => tr!("tui-path-chat-logs-disabled").to_owned(),
    };
    app.storage_paths.push(transcript_path.clone());
    for path in &app.storage_paths {
        log::info!("{path}");
    }
    app.storage_status(transcript_path);
    app.sync_log_buffers();
    app.offline = net.is_none();
    if app.offline {
        app.world.system(tr!("tui-offline-preview"), app.current);
    }

    let mut terminal = ratatui::try_init()?;
    let result = execute!(io::stdout(), EnableBracketedPaste, EnableMouseCapture)
        .and_then(|()| event_loop(&mut terminal, &mut app, net.as_ref(), log_errors, log_loaded, log_requests));
    let inventory_saved = std::mem::take(&mut app.inv).save_cache();
    let paste_result = execute!(io::stdout(), DisableBracketedPaste, DisableMouseCapture);
    let restore_result = ratatui::try_restore();
    app.chat_log = None;
    let log_result = chat_log.map_or(Ok(()), chat_log::Writer::finish);
    if let Some(saved) = inventory_saved
        && saved.recv_timeout(Duration::from_secs(5)).is_err()
    {
        log::warn!("inventory cache save did not finish before exit");
    }
    let errors: Vec<_> = [result, paste_result, restore_result, log_result]
        .into_iter()
        .filter_map(Result::err)
        .map(|error| error.to_string())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(errors.join("; ")))
    }
}

fn flush(app: &mut App, net: Option<&NetClient>, url_results: &Sender<(String, String)>) {
    let commands = std::mem::take(&mut app.out);
    if let Some(net) = net {
        for command in commands {
            net.send(command);
        }
        net.set_controls(app.controls());
    }
    for url in std::mem::take(&mut app.open_urls) {
        let results = url_results.clone();
        let thread_url = url.clone();
        if let Err(error) = std::thread::Builder::new().name("tui-open-url".into()).spawn(move || {
            let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            let result = std::process::Command::new(program)
                .arg(&thread_url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            let error = match result {
                Ok(status) if status.success() => return,
                Ok(status) => status.to_string(),
                Err(error) => error.to_string(),
            };
            let _ = results.send((thread_url, error));
        }) {
            app.url_open_failed(&url, &error.to_string());
        }
    }
    for url in std::mem::take(&mut app.copy_urls) {
        if let Err(error) = copy_url(&mut io::stdout(), &url) {
            app.url_copy_failed(&error.to_string());
        }
    }
}

fn copy_url(out: &mut impl Write, url: &str) -> io::Result<()> {
    execute!(out, CopyToClipboard::to_clipboard_from(url))
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    net: Option<&NetClient>,
    mut log_errors: crossbeam_channel::Receiver<()>,
    mut log_loaded: crossbeam_channel::Receiver<chat_log::Loaded>,
    mut log_requests: crossbeam_channel::Receiver<aurora_net::NetCommand>,
) -> io::Result<()> {
    let (input_tx, input_rx) = unbounded();
    let (url_tx, url_rx) = unbounded();
    // crossterm's read blocks: the thread sleeps until a key, a paste or a
    // resize, and the main loop wakes only for those, the network or a timer.
    std::thread::Builder::new().name("tui-input".into()).spawn(move || {
        while let Ok(event) = event::read() {
            if input_tx.send(event).is_err() {
                break;
            }
        }
    })?;
    let events = net.map_or_else(never, |n| n.events.clone());
    let mut last_draw = Instant::now() - MIN_FRAME;
    let mut next_tick = Instant::now() + TICK;
    let mut last_clock = aurora_tui::world::clock();
    let mut mouse = ui::MouseMap::default();
    app.dirty = true;
    flush(app, net, &url_tx);
    while !app.quit {
        let now = Instant::now();
        if app.dirty && now >= last_draw + MIN_FRAME {
            app.composer_width = usize::from(terminal.size()?.width.saturating_sub(2)).max(1);
            terminal.draw(|frame| ui::draw_with_mouse(frame, app, &mut mouse))?;
            app.dirty = false;
            last_draw = now;
        }
        if app.bell {
            app.bell = false;
            let mut out = io::stdout();
            out.write_all(b"\x07")?;
            out.flush()?;
        }
        let mut deadline = app.next_deadline().map_or(next_tick, |d| d.min(next_tick));
        if app.dirty {
            deadline = deadline.min(last_draw + MIN_FRAME);
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        select! {
            recv(events) -> event => match event {
                Ok((_, event)) => {
                    app.on_net(event, Instant::now());
                    // Take the rest of a burst before drawing once.
                    while let Ok((_, event)) = events.try_recv() {
                        app.on_net(event, Instant::now());
                    }
                }
                Err(_) => app.quit = true,
            },
            recv(input_rx) -> event => match event {
                Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                    if app.on_key(key, Instant::now()) {
                        app.dirty = true;
                    }
                }
                Ok(Event::Paste(text)) => app.on_paste(&text, Instant::now()),
                Ok(Event::Mouse(event)) => mouse.on_mouse(app, event, Instant::now()),
                Ok(Event::Resize(..)) => {
                    mouse = ui::MouseMap::default();
                    app.dirty = true;
                }
                Ok(_) => {}
                Err(_) => app.quit = true,
            },
            recv(url_rx) -> result => {
                if let Ok((url, reason)) = result {
                    app.url_open_failed(&url, &reason);
                }
            },
            recv(log_errors) -> _ => {
                app.chat_log_failed();
                log_errors = never();
            },
            recv(log_loaded) -> result => match result {
                Ok(loaded) => app.restore_chat_history(loaded),
                Err(_) => log_loaded = never(),
            },
            recv(log_requests) -> request => match request {
                Ok(aurora_net::NetCommand::RequestNames(ids)) => { for id in ids { app.world.ask_name(id); } },
                Ok(request) => app.out.push(request),
                Err(_) => log_requests = never(),
            },
            recv(after(wait)) -> _ => {}
        }
        let now = Instant::now();
        app.tick(now);
        app.sync_log_buffers();
        if now >= next_tick {
            next_tick = now + TICK;
            let clock = aurora_tui::world::clock();
            if clock != last_clock {
                last_clock = clock;
                app.dirty = true;
            }
            if let Some(net) = net {
                let ping = net.stats.snapshot().ping_ms;
                if ping != app.ping {
                    app.ping = ping;
                    app.dirty = true;
                }
            }
        }
        flush(app, net, &url_tx);
    }
    Ok(())
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn tui_copy_url_sends_encoded_text_to_terminal_clipboard() {
        let mut output = Vec::new();
        copy_url(&mut output, "https://example.invalid/").expect("write clipboard sequence");
        assert_eq!(output, b"\x1b]52;c;aHR0cHM6Ly9leGFtcGxlLmludmFsaWQv\x1b\\");

        output.clear();
        copy_url(&mut output, "a\n\x1b").expect("write clipboard sequence");
        assert_eq!(output, b"\x1b]52;c;YQob\x1b\\");
    }

    #[test]
    fn tui_copy_url_propagates_write_errors() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("write failed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert!(copy_url(&mut Broken, "https://example.invalid/").is_err());
    }
}
