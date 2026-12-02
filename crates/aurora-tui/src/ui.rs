//! Drawing: a pure function of `App`, called only when something changed.
//! Fits an 80x24 pane: the buffer rail folds away under 100 columns and the
//! sidebar takes at most half the width.

use crate::app::{App, Focus, Mode, Overlay, Row, Tab};
use crate::dialogs::{self, Kind};
use crate::world::{Band, BufferKind, Line as ChatLine, LineKind};
use aurora_i18n::tr;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use std::time::{Duration, Instant};

const RAIL_MIN_WIDTH: u16 = 100;
const RAIL_WIDTH: u16 = 26;
const SIDEBAR_WIDTH: u16 = 46;
const COMPOSER_ROWS: usize = 2;

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Buffer(usize),
    Tab(Tab),
    Row(Row),
    Composer,
    Input { start: usize, end: usize },
    Send,
    Chats,
    Transcript,
    Sidebar,
    Key(KeyCode),
    Palette(usize),
}

/// Hit regions from the last rendered frame, not from a guessed terminal size.
#[derive(Default)]
pub struct MouseMap {
    targets: Vec<(Rect, Target)>,
    last_click: Option<(Target, Instant)>,
    overlay: Option<std::mem::Discriminant<Overlay>>,
    dialog: Option<u64>,
    query: String,
}

impl MouseMap {
    fn add(&mut self, area: Rect, target: Target) {
        self.targets.push((area, target));
    }

    pub fn on_mouse(&mut self, app: &mut App, event: MouseEvent, now: Instant) {
        let dialog = match app.overlay {
            Overlay::Dialog { id, .. } => Some(id),
            _ => None,
        };
        if self.overlay != Some(std::mem::discriminant(&app.overlay))
            || self.dialog != dialog
            || matches!(&app.overlay, Overlay::Palette { query, .. } if *query != self.query)
        {
            app.dirty = true;
            return;
        }
        let Some(target) = self
            .targets
            .iter()
            .rev()
            .find(|(r, _)| r.contains(Position::new(event.column, event.row)))
            .map(|(_, t)| *t)
        else {
            return;
        };
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                app.note_activity(now);
                let up = event.kind == MouseEventKind::ScrollUp;
                let code = match (&app.overlay, target) {
                    (Overlay::Palette { .. } | Overlay::Notecard { .. }, _) => {
                        if up {
                            KeyCode::Up
                        } else {
                            KeyCode::Down
                        }
                    }
                    (Overlay::None, Target::Row(_) | Target::Sidebar | Target::Tab(_)) => {
                        app.focus = Focus::Sidebar;
                        app.mode = Mode::Normal;
                        if up { KeyCode::Up } else { KeyCode::Down }
                    }
                    (Overlay::None, Target::Buffer(_)) => {
                        app.switch(if up {
                            app.current.saturating_sub(1)
                        } else {
                            (app.current + 1).min(app.world.buffers.len().saturating_sub(1))
                        });
                        return;
                    }
                    (Overlay::None, _) => {
                        if up {
                            KeyCode::PageUp
                        } else {
                            KeyCode::PageDown
                        }
                    }
                    _ => return,
                };
                app.on_key(key(code), now);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                app.note_activity(now);
                app.searching = false;
                let double = self
                    .last_click
                    .is_some_and(|(t, at)| t == target && now.duration_since(at) < Duration::from_millis(400));
                self.last_click = if double { None } else { Some((target, now)) };
                match target {
                    Target::Buffer(i) => app.switch(i),
                    Target::Tab(tab) => {
                        app.tab = tab;
                        app.focus = Focus::Sidebar;
                        app.mode = Mode::Normal;
                        app.pick = None;
                    }
                    Target::Row(row) => {
                        if !app.rows().contains(&row) {
                            return;
                        }
                        app.pick = Some(row);
                        app.focus = Focus::Sidebar;
                        app.mode = Mode::Normal;
                        if double {
                            app.on_key(key(KeyCode::Enter), now);
                        }
                    }
                    Target::Composer => {
                        app.focus = Focus::Chat;
                        app.mode = Mode::Insert;
                    }
                    Target::Input { start, end } => {
                        if !app.input.is_char_boundary(start) || !app.input.is_char_boundary(end) {
                            return;
                        }
                        let rect = self.targets.iter().find(|(_, t)| *t == target).map(|(r, _)| *r);
                        let column = rect.map_or(0, |r| usize::from(event.column.saturating_sub(r.x)));
                        app.cursor = cursor_at_column(&app.input, start, end, column);
                        app.focus = Focus::Chat;
                        app.mode = Mode::Insert;
                    }
                    Target::Send => {
                        app.mode = Mode::Insert;
                        app.focus = Focus::Chat;
                        app.on_key(key(KeyCode::Enter), now);
                    }
                    Target::Chats => {
                        app.overlay = Overlay::Palette {
                            query: String::new(),
                            selected: 0,
                            filter: crate::app::Filter::Buffers,
                        };
                    }
                    Target::Transcript => {
                        app.focus = Focus::Chat;
                    }
                    Target::Key(code) => {
                        if app.overlay == Overlay::None {
                            app.focus = Focus::Sidebar;
                            app.mode = Mode::Normal;
                        }
                        app.on_key(key(code), now);
                    }
                    Target::Palette(i) => {
                        if let Overlay::Palette { selected, .. } = &mut app.overlay {
                            *selected = i;
                            app.on_key(key(KeyCode::Enter), now);
                        }
                    }
                    Target::Sidebar => {}
                }
                app.dirty = true;
            }
            _ => {}
        }
    }
}

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

fn accent() -> Style {
    Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)
}

fn on_off(on: bool) -> &'static str {
    if on { tr!("tui-on") } else { tr!("tui-off") }
}

pub fn draw(frame: &mut Frame, app: &App) {
    draw_with_mouse(frame, app, &mut MouseMap::default());
}

pub fn draw_with_mouse(frame: &mut Frame, app: &App, mouse: &mut MouseMap) {
    mouse.targets.clear();
    mouse.overlay = Some(std::mem::discriminant(&app.overlay));
    mouse.dialog = match app.overlay {
        Overlay::Dialog { id, .. } => Some(id),
        _ => None,
    };
    if let Overlay::Palette { query, .. } = &app.overlay {
        mouse.query.clone_from(query);
    }
    let area = frame.area();
    let [status, body, typing, composer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(3),
    ])
    .areas(area);
    draw_status(frame, app, status);
    let mut center = body;
    if area.width >= RAIL_MIN_WIDTH {
        let [rail, rest] = Layout::horizontal([Constraint::Length(RAIL_WIDTH), Constraint::Min(10)]).areas(center);
        draw_rail(frame, app, rail, mouse);
        center = rest;
    }
    if app.sidebar {
        let width = SIDEBAR_WIDTH.min(center.width / 2);
        let [chat, side] = Layout::horizontal([Constraint::Min(10), Constraint::Length(width)]).areas(center);
        draw_sidebar(frame, app, side, mouse);
        center = chat;
    }
    draw_transcript(frame, app, center);
    mouse.add(center, Target::Transcript);
    draw_typing(frame, app, typing);
    mouse.add(composer, Target::Composer);
    draw_composer(frame, app, composer, mouse);
    if app.overlay != Overlay::None {
        mouse.targets.clear();
        mouse.add(area, Target::Sidebar);
    }
    match &app.overlay {
        Overlay::None => {}
        Overlay::Dialog { id, text } => draw_dialog(frame, app, *id, text, mouse),
        Overlay::Palette { query, selected, filter } => {
            let matches = app.palette_matches(query, *filter);
            draw_palette(frame, query, *selected, &matches, mouse);
        }
        Overlay::Notecard { title, text, scroll } => {
            let lines: Vec<Line> = text.lines().map(|l| Line::raw(l.to_owned())).collect();
            draw_text_overlay(frame, title, lines, *scroll, tr!("tui-notecard-hint"), mouse);
        }
        Overlay::Help => {
            let lines: Vec<Line> = tr!("tui-keys").lines().map(|l| Line::raw(l.to_owned())).collect();
            draw_text_overlay(frame, tr!("tui-help-title"), lines, 0, tr!("tui-close-hint"), mouse);
        }
    }
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let w = &app.world;
    let p = w.self_position();
    let mut spans = vec![
        Span::styled(w.chat_name(app.agent()), Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::raw(format!("{} ({:.0},{:.0},{:.0})", w.region_name, p.x, p.y, p.z)),
    ];
    let mut tag = |text: String, style: Style| {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(format!("[{text}]"), style));
    };
    if let Some((set, anim)) = app.ao.status().filter(|_| app.ao.enabled) {
        tag(tr!("tui-status-ao", set = set, anim = anim), Style::new().fg(Color::Cyan));
    }
    if app.rlva.active() {
        tag(format!("RLVa {}", app.rlva.count()), Style::new().fg(Color::Yellow));
    }
    if app.afk {
        tag(tr!("tui-status-afk").to_owned(), Style::new().fg(Color::Yellow));
    }
    if !app.dialogs.is_empty() {
        tag(tr!("tui-status-dialogs", count = app.dialogs.len() as i64), accent());
    }
    if app.offline {
        tag(
            tr!("tui-status-offline").to_owned(),
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        );
    } else {
        tag(format!("{}ms", app.ping), dim());
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(Color::DarkGray).fg(Color::White)),
        area,
    );
}

fn buffer_marker(b: &crate::world::Buffer) -> char {
    if b.mention {
        '!'
    } else if b.unread {
        '*'
    } else {
        ' '
    }
}

fn draw_rail(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    let lines: Vec<Line> = app
        .world
        .buffers
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let number = if i < 9 { char::from(b'1' + i as u8) } else { ' ' };
            let style = if i == app.current {
                Style::new().add_modifier(Modifier::REVERSED)
            } else if b.mention {
                accent()
            } else if b.unread {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            Line::styled(format!(" {number}{} {}", buffer_marker(b), b.title), style)
        })
        .collect();
    let block = Block::new().borders(Borders::RIGHT).border_style(dim()).title(tr!("tui-buffers"));
    let inner = block.inner(area);
    let top = (app.current + 1).saturating_sub(usize::from(inner.height));
    for (y, i) in (top..app.world.buffers.len()).take(usize::from(inner.height)).enumerate() {
        mouse.add(Rect::new(inner.x, inner.y + y as u16, inner.width, 1), Target::Buffer(i));
    }
    frame.render_widget(
        Paragraph::new(lines).block(block).scroll((top.min(u16::MAX as usize) as u16, 0)),
        area,
    );
}

fn chat_line(line: &ChatLine) -> Line<'static> {
    let time = Span::styled(format!("{} ", line.time), dim());
    let style = match line.kind {
        LineKind::System => dim(),
        LineKind::Emote => Style::new().add_modifier(Modifier::ITALIC),
        _ => Style::new(),
    };
    let style = if line.mention { accent() } else { style };
    if line.kind == LineKind::System {
        return Line::from(vec![time, Span::styled(line.text.clone(), style)]);
    }
    let sender = match line.kind {
        LineKind::Own => Color::Cyan,
        LineKind::Object => Color::Green,
        LineKind::OwnerSay => Color::Yellow,
        _ => Color::White,
    };
    let separator = if line.kind == LineKind::Emote {
        if line.text.starts_with('\'') { "" } else { " " }
    } else {
        ": "
    };
    Line::from(vec![
        time,
        Span::styled(format!("{}{separator}", line.who), style.fg(sender).add_modifier(Modifier::BOLD)),
        Span::styled(line.text.clone(), style),
    ])
}

fn draw_transcript(frame: &mut Frame, app: &App, area: Rect) {
    let Some(buffer) = app.world.buffers.get(app.current) else {
        return;
    };
    let base_title = match buffer.kind {
        BufferKind::Im(id) => app.world.chat_name(id),
        _ => buffer.title.clone(),
    };
    let title = match &app.search {
        Some(q) => tr!("tui-search", title = base_title, query = q.clone()),
        None => base_title,
    };
    let block = Block::new()
        .padding(ratatui::widgets::Padding::horizontal(1))
        .title(Span::styled(title, Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let query = app.search.as_deref().filter(|q| !q.is_empty()).map(str::to_lowercase);
    let height = usize::from(inner.height);
    // Only the tail that can show: each logical line takes at least one row.
    let keep = height.saturating_add(app.scroll).min(buffer.lines.len());
    let lines: Vec<Line> = buffer
        .lines
        .iter()
        .filter(|l| {
            query
                .as_ref()
                .is_none_or(|q| l.text.to_lowercase().contains(q) || l.who.to_lowercase().contains(q))
        })
        .rev()
        .take(keep)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(chat_line)
        .collect();
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let total = paragraph.line_count(inner.width);
    let bottom = total.saturating_sub(height);
    let top = bottom.saturating_sub(app.scroll.min(bottom));
    let top = u16::try_from(top).unwrap_or(u16::MAX);
    frame.render_widget(paragraph.scroll((top, 0)), inner);
}

fn draw_typing(frame: &mut Frame, app: &App, area: Rect) {
    let buffer = &app.world.buffers[app.current];
    let names = match buffer.kind {
        BufferKind::Local => app.world.typing_nearby(),
        _ if buffer.typing => vec![buffer.title.clone()],
        _ => Vec::new(),
    };
    if names.is_empty() {
        return;
    }
    let text = tr!("tui-typing", names = names.join(", "));
    frame.render_widget(Paragraph::new(Span::styled(text, dim().add_modifier(Modifier::ITALIC))), area);
}

/// Wraps `text` into rows of `width` columns, and finds where `cursor`
/// (a byte index) falls: (rows, cursor row, cursor column).
fn wrap_input(text: &str, cursor: usize, width: usize) -> (Vec<String>, usize, usize) {
    let width = width.max(1);
    let mut rows = vec![String::new()];
    let mut col = 0;
    let mut at = (0, 0);
    for (i, c) in text.char_indices() {
        if i == cursor {
            at = (rows.len() - 1, col);
        }
        if c == '\n' {
            rows.push(String::new());
            col = 0;
            continue;
        }
        let mut buf = [0; 4];
        let w = Span::raw(&*c.encode_utf8(&mut buf)).width();
        if col + w > width {
            rows.push(String::new());
            col = 0;
            if i == cursor {
                at = (rows.len() - 1, 0);
            }
        }
        if let Some(row) = rows.last_mut() {
            row.push(c);
        }
        col += w;
    }
    if cursor >= text.len() {
        if col >= width {
            rows.push(String::new());
            col = 0;
        }
        at = (rows.len() - 1, col);
    }
    (rows, at.0, at.1)
}

fn cursor_at_column(text: &str, start: usize, end: usize, column: usize) -> usize {
    let mut x = 0;
    for (offset, ch) in text[start..end].char_indices() {
        let w = Span::raw(ch.to_string()).width();
        if x + w > column {
            return start + offset;
        }
        x += w;
    }
    end
}

fn draw_composer(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    let [head, input] = Layout::vertical([Constraint::Length(1), Constraint::Length(COMPOSER_ROWS as u16)]).areas(area);
    let (mode, mode_style) = match app.mode {
        Mode::Insert => (tr!("tui-insert"), Style::new().fg(Color::Black).bg(Color::Green)),
        Mode::Normal => (tr!("tui-normal"), Style::new().fg(Color::Black).bg(Color::Blue)),
    };
    let mut spans = vec![
        Span::styled(format!(" {mode} "), mode_style.add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(format!("[{}]", app.world.buffers[app.current].title), Style::new().fg(Color::White)),
    ];
    if !app.dialogs.is_empty() && app.overlay == Overlay::None {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(tr!("tui-dialog-waiting", count = app.dialogs.len() as i64), accent()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(Color::DarkGray)), head);
    let chats_x = head.x + Span::raw(mode).width() as u16 + 3;
    let chats = Rect::new(chats_x, head.y, head.right().saturating_sub(chats_x), head.height);
    mouse.add(chats, Target::Chats);
    let send_width = (Span::raw(tr!("tui-action-send")).width() as u16 + 4).min(head.width);
    let send = Rect::new(head.right().saturating_sub(send_width), head.y, send_width, head.height);
    frame.render_widget(Paragraph::new(format!(" [{}] ", tr!("tui-action-send"))).style(accent()), send);
    mouse.add(send, Target::Send);
    let width = usize::from(input.width.saturating_sub(2));
    let (rows, row, col) = wrap_input(&app.input, app.cursor, width);
    let first = row.saturating_sub(COMPOSER_ROWS - 1);
    let mut start = 0;
    for (i, text) in rows.iter().enumerate() {
        let end = start + text.len();
        if i >= first && i < first + COMPOSER_ROWS {
            let rect = Rect::new(
                input.x.saturating_add(2),
                input.y + (i - first) as u16,
                input.width.saturating_sub(2),
                1,
            )
            .intersection(input);
            mouse.add(rect, Target::Input { start, end });
        }
        start = end + usize::from(app.input.as_bytes().get(end) == Some(&b'\n'));
    }
    let shown: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(first)
        .take(COMPOSER_ROWS)
        .map(|(i, r)| Line::from(vec![Span::styled(if i == 0 { "> " } else { "  " }, dim()), Span::raw(r.clone())]))
        .collect();
    frame.render_widget(Paragraph::new(shown), input);
    if app.mode == Mode::Insert && app.overlay == Overlay::None && !app.searching {
        let x = input.x + 2 + u16::try_from(col).unwrap_or(0);
        let y = input.y + u16::try_from(row - first).unwrap_or(0);
        frame.set_cursor_position(Position::new(x.min(input.right().saturating_sub(1)), y));
    }
}

fn band_label(band: Band) -> &'static str {
    match band {
        Band::Whisper => tr!("tui-band-whisper"),
        Band::Say => tr!("tui-band-say"),
        Band::Shout => tr!("tui-band-shout"),
        Band::Region => tr!("tui-band-region"),
    }
}

fn draw_sidebar(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    let focused = app.focus == Focus::Sidebar;
    mouse.add(area, Target::Sidebar);
    let tabs = [
        (Tab::Radar, tr!("tui-tab-radar")),
        (Tab::Inspect, tr!("tui-tab-inspect")),
        (Tab::Friends, tr!("tui-tab-friends")),
        (Tab::Go, tr!("tui-tab-go")),
    ];
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(if focused { accent() } else { dim() });
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [tab_area, content, actions] = Layout::vertical([Constraint::Length(1), Constraint::Min(0), Constraint::Length(2)]).areas(inner);
    let mut x = tab_area.x;
    let spans: Vec<Span> = tabs
        .into_iter()
        .map(|(tab, label)| {
            let style = if tab == app.tab {
                Style::new().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                dim()
            };
            let text = format!(" {label} ");
            let width = Span::raw(&text).width() as u16;
            mouse.add(
                Rect::new(x, tab_area.y, width.min(tab_area.right().saturating_sub(x)), tab_area.height),
                Target::Tab(tab),
            );
            x = x.saturating_add(width);
            Span::styled(text, style)
        })
        .collect();
    frame.render_widget(Paragraph::new(Line::from(spans)), tab_area);
    let inner = content;
    let rows = app.rows();
    let pick = app.picked(&rows).filter(|_| focused);
    let mut hits = Vec::new();
    let (lines, selected_row) = match app.tab {
        Tab::Radar => radar_lines(app, pick, &mut hits),
        Tab::Inspect => (inspect_lines(app), None),
        Tab::Friends => friends_lines(app, pick, &mut hits),
        Tab::Go => go_lines(app, pick, &mut hits),
    };
    // Rows wrap on a narrow pane: scroll by wrapped height, so the selected
    // row stays in view.
    let width = usize::from(inner.width.max(1));
    let heights: Vec<usize> = lines
        .iter()
        .map(|l| Paragraph::new(l.clone()).wrap(Wrap { trim: false }).line_count(width as u16))
        .collect();
    let top = selected_row.map_or(0, |row| {
        let end: usize = heights[..=row.min(heights.len().saturating_sub(1))].iter().sum();
        end.saturating_sub(usize::from(inner.height))
    });
    for (line, row) in hits {
        let start = heights[..line].iter().sum::<usize>();
        let end = start + heights[line];
        let y = start.saturating_sub(top).min(usize::from(inner.height));
        let bottom = end.saturating_sub(top).min(usize::from(inner.height));
        if bottom > y {
            mouse.add(
                Rect::new(inner.x, inner.y + y as u16, inner.width, (bottom - y) as u16),
                Target::Row(row),
            );
        }
    }
    // The terminal cursor sits on the selected row, where screen readers
    // and magnifiers follow it.
    if let Some(row) = selected_row.filter(|_| app.overlay == Overlay::None && inner.height > 0) {
        let y = heights[..row].iter().sum::<usize>().saturating_sub(top);
        let y = inner.y + u16::try_from(y).unwrap_or(0).min(inner.height - 1);
        frame.set_cursor_position(Position::new(inner.x, y));
    }
    let top = u16::try_from(top).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((top, 0)), inner);
    draw_actions(
        frame,
        actions,
        mouse,
        &[
            (tr!("tui-action-open"), KeyCode::Enter),
            (tr!("tui-action-im"), KeyCode::Char('m')),
            (tr!("tui-action-offer"), KeyCode::Char('t')),
            (tr!("tui-action-request"), KeyCode::Char('T')),
        ],
    );
}

fn draw_actions(frame: &mut Frame, area: Rect, mouse: &mut MouseMap, actions: &[(&str, KeyCode)]) {
    if actions.is_empty() || area.height == 0 {
        return;
    }
    let width = (area.width / actions.len().min(2) as u16).max(1);
    for (i, (label, key)) in actions.iter().enumerate() {
        let rect = Rect::new(area.x + (i % 2) as u16 * width, area.y + (i / 2) as u16, width, 1).intersection(area);
        frame.render_widget(Paragraph::new(format!("[{label}]")).style(accent()), rect);
        mouse.add(rect, Target::Key(*key));
    }
}

fn selected_style(selected: bool) -> Style {
    if selected {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new()
    }
}

fn header(text: &str) -> Line<'static> {
    Line::styled(text.to_owned(), dim().add_modifier(Modifier::BOLD))
}

/// Where someone is, in words; "about" when only the coarse map knows.
fn place(n: &crate::world::Nearby) -> String {
    let place = crate::world::describe(n.offset.as_vec3());
    if n.coarse { tr!("tui-place-about", place = place) } else { place }
}

/// Pushes a row, noting its line when it is the selected one.
fn push_row(
    lines: &mut Vec<Line<'static>>,
    selected_row: &mut Option<usize>,
    text: String,
    selected: bool,
    hits: &mut Vec<(usize, Row)>,
    row: Row,
) {
    hits.push((lines.len(), row));
    if selected {
        *selected_row = Some(lines.len());
    }
    lines.push(Line::styled(text, selected_style(selected)));
}

fn radar_lines(app: &App, pick: Option<Row>, hits: &mut Vec<(usize, Row)>) -> (Vec<Line<'static>>, Option<usize>) {
    let radar = app.world.radar();
    if radar.is_empty() {
        return (vec![Line::styled(tr!("tui-radar-empty"), dim())], None);
    }
    let mut lines = Vec::new();
    let mut band = None;
    let mut selected_row = None;
    for n in &radar {
        let b = Band::of(n.distance);
        if band != Some(b) {
            band = Some(b);
            lines.push(header(band_label(b)));
        }
        let mut text = format!("{}, {}", n.name, place(n));
        if n.sitting {
            text = format!("{text}, {}", tr!("tui-flag-sitting"));
        }
        if n.typing {
            text = format!("{text}, {}", tr!("tui-flag-typing"));
        }
        push_row(
            &mut lines,
            &mut selected_row,
            text,
            pick == Some(Row::Avatar(n.id)),
            hits,
            Row::Avatar(n.id),
        );
    }
    (lines, selected_row)
}

fn friends_lines(app: &App, pick: Option<Row>, hits: &mut Vec<(usize, Row)>) -> (Vec<Line<'static>>, Option<usize>) {
    if app.friends.is_empty() {
        return (vec![Line::styled(tr!("tui-friends-empty"), dim())], None);
    }
    let mut lines = Vec::new();
    let mut selected_row = None;
    for id in app.friends.sorted(|id| app.world.list_name(id)) {
        let online = app.friends.get(id).is_some_and(|f| f.online);
        let state = if online {
            tr!("tui-friend-state-online")
        } else {
            tr!("tui-friend-state-offline")
        };
        let text = format!("{}, {state}", app.world.list_name(id));
        push_row(
            &mut lines,
            &mut selected_row,
            text,
            pick == Some(Row::Friend(id)),
            hits,
            Row::Friend(id),
        );
    }
    (lines, selected_row)
}

fn inspect_lines(app: &App) -> Vec<Line<'static>> {
    let me = app.agent();
    let id = app.inspect.unwrap_or(me);
    let w = &app.world;
    let mut lines = Vec::new();
    match w.names.get(&id) {
        Some(n) => {
            lines.push(Line::styled(n.display_label(), Style::new().add_modifier(Modifier::BOLD)));
            let account = n.account_line();
            if !account.is_empty() {
                lines.push(Line::styled(account, dim()));
            }
        }
        None => lines.push(Line::styled(w.list_name(id), Style::new().add_modifier(Modifier::BOLD))),
    }
    if !id.is_nil() {
        lines.push(Line::styled(id.to_string(), dim()));
    }
    if let Some(f) = app.friends.get(id) {
        lines.push(Line::raw(if f.online {
            tr!("tui-friend-state-online")
        } else {
            tr!("tui-friend-state-offline")
        }));
    }
    if id != me
        && let Some(n) = w.radar().into_iter().find(|n| n.id == id)
    {
        lines.push(Line::raw(place(&n)));
        if n.sitting {
            lines.push(Line::raw(tr!("tui-inspect-sitting")));
        }
    }
    lines.push(Line::raw(""));
    lines.push(header(tr!("tui-inspect-titler")));
    let titler = w.titler(id);
    if titler.is_empty() {
        lines.push(Line::styled(tr!("tui-inspect-no-titler"), dim()));
    }
    for text in titler {
        lines.extend(text.lines().map(|l| Line::raw(l.to_owned())));
        lines.push(Line::raw(""));
    }
    lines
}

fn go_lines(app: &App, pick: Option<Row>, hits: &mut Vec<(usize, Row)>) -> (Vec<Line<'static>>, Option<usize>) {
    let mut lines = Vec::new();
    let mut selected_row = None;
    lines.push(header(tr!("tui-sit-targets")));
    let targets = app.world.sit_targets(app.config.far);
    if targets.is_empty() {
        lines.push(Line::styled(tr!("tui-no-sit-targets"), dim()));
    }
    for t in &targets {
        let text = format!("{}, {}", t.label, crate::world::describe(t.offset));
        push_row(
            &mut lines,
            &mut selected_row,
            text,
            pick == Some(Row::Sit(t.id)),
            hits,
            Row::Sit(t.id),
        );
    }
    lines.push(header(tr!("tui-go-people")));
    let people = app.go_people();
    if people.is_empty() {
        lines.push(Line::styled(tr!("tui-radar-empty"), dim()));
    }
    for n in &people {
        let text = format!("{}, {}", n.name, place(n));
        push_row(
            &mut lines,
            &mut selected_row,
            text,
            pick == Some(Row::Person(n.id)),
            hits,
            Row::Person(n.id),
        );
    }
    lines.push(header(tr!("tui-go-ao")));
    lines.push(Line::raw(tr!(
        "tui-ao-state",
        enabled = on_off(app.ao.enabled),
        sits = on_off(app.ao.sits)
    )));
    if app.ao.sets.is_empty() {
        lines.push(Line::styled(tr!("tui-ao-none"), dim()));
    }
    for (i, set) in app.ao.sets.iter().enumerate() {
        let text = if i == app.ao.selected {
            tr!("tui-ao-set-active", name = set.name.clone())
        } else {
            set.name.clone()
        };
        push_row(
            &mut lines,
            &mut selected_row,
            text,
            pick == Some(Row::AoSet(i)),
            hits,
            Row::AoSet(i),
        );
    }
    (lines, selected_row)
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn overlay_block(frame: &mut Frame, title: &str, hint: &str, width: u16, height: u16, mouse: &mut MouseMap) -> Rect {
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_style(accent())
        .title(Span::styled(format!(" {title} "), Style::new().add_modifier(Modifier::BOLD)))
        .title_bottom(Span::styled(format!(" {hint} "), dim()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if area.width >= 5 && area.height > 0 {
        let close = Rect::new(area.right() - 4, area.y, 3, 1);
        frame.render_widget(Paragraph::new("[x]").style(accent()), close);
        mouse.add(close, Target::Key(KeyCode::Esc));
    }
    inner
}

fn draw_dialog(frame: &mut Frame, app: &App, id: u64, text: &str, mouse: &mut MouseMap) {
    let Some((index, prompt)) = app.dialogs.items.iter().enumerate().find(|(_, p)| p.id == id) else {
        return;
    };
    let lines: Vec<Line> = prompt.body.lines().map(|l| Line::raw(l.to_owned())).collect();
    let hint = match &prompt.kind {
        Kind::Menu { .. } => tr!("tui-menu-hint"),
        Kind::TextBox { .. } => tr!("tui-textbox-hint"),
        _ => tr!("tui-prompt-hint"),
    };
    let title = format!("{} ({}/{})", prompt.title, index + 1, app.dialogs.len());
    let width = frame.area().width.saturating_sub(4).min(70);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let body_height = paragraph.line_count(width.saturating_sub(2).max(1));
    let controls_height = match &prompt.kind {
        Kind::Menu { buttons, .. } => buttons.len().div_ceil(3) as u16,
        _ => 2,
    };
    let height = (body_height as u16).saturating_add(controls_height).saturating_add(4);
    let inner = overlay_block(frame, &title, hint, width, height, mouse);
    let [body, controls] = Layout::vertical([Constraint::Min(0), Constraint::Length(controls_height)]).areas(inner);
    frame.render_widget(paragraph, body);
    match &prompt.kind {
        Kind::Menu { buttons, .. } => {
            for (y, row) in dialogs::menu_rows(buttons.len()).into_iter().enumerate() {
                let cols = Layout::horizontal([Constraint::Ratio(1, 3); 3])
                    .split(Rect::new(controls.x, controls.y + y as u16, controls.width, 1).intersection(controls));
                for (col, i) in row.into_iter().enumerate() {
                    frame.render_widget(
                        Paragraph::new(format!("[{}] {}", dialogs::hotkey(i), buttons[i])).style(accent()),
                        cols[col],
                    );
                    mouse.add(cols[col], Target::Key(KeyCode::Char(dialogs::hotkey(i))));
                }
            }
        }
        Kind::TextBox { .. } => {
            let [input, send] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(controls);
            frame.render_widget(Paragraph::new(format!("> {text}")), input);
            frame.set_cursor_position(Position::new(
                (input.x + 2 + Span::raw(text).width() as u16).min(input.right().saturating_sub(1)),
                input.y,
            ));
            draw_actions(frame, send, mouse, &[(tr!("tui-action-send"), KeyCode::Enter)]);
        }
        _ => draw_actions(
            frame,
            controls,
            mouse,
            &[(tr!("tui-yes"), KeyCode::Char('y')), (tr!("tui-no"), KeyCode::Char('n'))],
        ),
    }
}

fn draw_palette(frame: &mut Frame, query: &str, selected: usize, matches: &[crate::app::Entry], mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(4).min(70);
    let height = frame.area().height.saturating_sub(4).min(20);
    let inner = overlay_block(frame, tr!("tui-palette"), tr!("tui-palette-hint"), width, height, mouse);
    let [input, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![Span::styled("> ", accent()), Span::raw(query.to_owned())])),
        input,
    );
    frame.set_cursor_position(Position::new(input.x + 2 + Span::raw(query).width() as u16, input.y));
    if matches.is_empty() {
        frame.render_widget(Paragraph::new(Span::styled(tr!("tui-no-match"), dim())), list);
        return;
    }
    let rows = usize::from(list.height);
    let top = (selected + 1).saturating_sub(rows);
    let lines: Vec<Line> = matches
        .iter()
        .enumerate()
        .skip(top)
        .take(rows)
        .map(|(i, e)| {
            mouse.add(Rect::new(list.x, list.y + (i - top) as u16, list.width, 1), Target::Palette(i));
            let style = if i == selected {
                Style::new().add_modifier(Modifier::REVERSED)
            } else {
                Style::new()
            };
            Line::from(vec![
                Span::styled(format!("{:<10}", e.kind), dim()),
                Span::styled(e.label.clone(), style),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), list);
}

fn draw_text_overlay(frame: &mut Frame, title: &str, lines: Vec<Line>, scroll: usize, hint: &str, mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(2).min(84);
    let height = frame.area().height.saturating_sub(2);
    let inner = overlay_block(frame, title, hint, width, height, mouse);
    let text = Text::from(lines);
    frame.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(&crate::login::offline(), crate::config::Config::default(), false, Instant::now())
    }

    fn render_mouse(app: &App, mouse: &mut MouseMap, width: u16, height: u16) {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).expect("test backend");
        terminal.draw(|frame| draw_with_mouse(frame, app, mouse)).expect("draw");
    }

    fn mouse_event(mouse: &mut MouseMap, app: &mut App, target: Target, kind: MouseEventKind, now: Instant) {
        let rect = mouse.targets.iter().find(|(_, t)| *t == target).expect("visible target").0;
        mouse.on_mouse(
            app,
            MouseEvent {
                kind,
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            },
            now,
        );
    }

    #[test]
    fn tui_mouse_switches_buffers_scrolls_and_sends() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        let index = app.world.buffer(BufferKind::Im(uuid::Uuid::from_u128(77)), || "Friend".into());
        render_mouse(&app, &mut mouse, 120, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Buffer(index),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.current, index);
        mouse_event(&mut mouse, &mut app, Target::Transcript, MouseEventKind::ScrollUp, now);
        assert!(app.scroll > 0);
        mouse_event(&mut mouse, &mut app, Target::Transcript, MouseEventKind::ScrollDown, now);
        assert_eq!(app.scroll, 0);
        app.switch(0);
        app.input = "hello".into();
        app.cursor = app.input.len();
        app.out.clear();
        render_mouse(&app, &mut mouse, 120, 24);
        mouse_event(&mut mouse, &mut app, Target::Send, MouseEventKind::Down(MouseButton::Left), now);
        assert!(app.input.is_empty());
        assert!(
            app.out
                .iter()
                .any(|c| matches!(c, aurora_net::NetCommand::Chat { message, channel: 0, .. } if message == "hello"))
        );
    }

    #[test]
    fn tui_mouse_wrapped_rows_select_before_activating() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        for n in 1..10 {
            let id = uuid::Uuid::from_u128(n);
            app.friends.form(id);
            app.world
                .set_legacy_name(id, &format!("Friend {n}: {}", "long name ".repeat(5)), "");
        }
        app.tab = Tab::Friends;
        app.sidebar = true;
        render_mouse(&app, &mut mouse, 80, 24);
        let id = uuid::Uuid::from_u128(1);
        let target = Target::Row(Row::Friend(id));
        let rect = mouse.targets.iter().find(|(_, t)| *t == target).expect("friend").0;
        assert!(rect.height > 1);
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.bottom() - 1,
            modifiers: KeyModifiers::NONE,
        };
        app.out.clear();
        mouse.on_mouse(&mut app, click, now);
        assert_eq!(app.pick, Some(Row::Friend(id)));
        assert_eq!(app.current, 0);
        assert!(app.out.is_empty());
        render_mouse(&app, &mut mouse, 80, 24);
        mouse.on_mouse(&mut app, click, now + Duration::from_millis(100));
        assert_eq!(app.world.buffers[app.current].kind, BufferKind::Im(id));
        assert_eq!(app.mode, Mode::Insert);
    }

    #[test]
    fn tui_mouse_composer_uses_utf8_boundaries_and_ignores_stale_offsets() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        app.input = "日a\nbc".into();
        app.cursor = app.input.len();
        render_mouse(&app, &mut mouse, 80, 24);
        let target = Target::Input { start: 0, end: 4 };
        let rect = mouse.targets.iter().find(|(_, t)| *t == target).expect("input row").0;
        let mut event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 1,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        };
        mouse.on_mouse(&mut app, event, Instant::now());
        assert_eq!(app.cursor, 0);
        event.column += 1;
        mouse.on_mouse(&mut app, event, Instant::now());
        assert_eq!(app.cursor, "日".len());
        app.input.clear();
        app.cursor = 0;
        mouse.on_mouse(&mut app, event, Instant::now());
        assert_eq!(app.cursor, 0);
        assert_eq!(cursor_at_column("abc", 0, 3, 10), 3);
    }

    #[test]
    fn tui_mouse_dialog_blocks_background_and_answers_the_visible_button() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        let id = app.dialogs.push(
            "Dialog".into(),
            "A wrapped dialog body. ".repeat(15),
            Kind::Menu {
                sender: "127.0.0.1:13000".parse().expect("test address"),
                object: uuid::Uuid::from_u128(10),
                channel: -3,
                buttons: vec!["First".into(), "Second".into(), "Third".into(), "Fourth".into()],
            },
        );
        app.overlay = Overlay::Dialog { id, text: String::new() };
        render_mouse(&app, &mut mouse, 80, 24);
        assert!(
            !mouse
                .targets
                .iter()
                .any(|(_, t)| *t == Target::Send || matches!(t, Target::Row(_) | Target::Buffer(_)))
        );
        let first = mouse
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Key(KeyCode::Char('1')))
            .expect("first")
            .0;
        let fourth = mouse
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Key(KeyCode::Char('4')))
            .expect("fourth")
            .0;
        assert!(fourth.y < first.y);
        app.out.clear();
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Char('4')),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(matches!(&app.out[..], [aurora_net::NetCommand::ScriptDialogReply { label, .. }] if label == "Fourth"));
        app.out.clear();
        // The modal is gone but the next frame has not been drawn yet.
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Char('1')),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(app.out.is_empty());
    }

    #[test]
    fn tui_mouse_palette_selects_the_clicked_result() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let index = app.world.buffer(BufferKind::Im(uuid::Uuid::from_u128(77)), || "A friend".into());
        render_mouse(&app, &mut mouse, 80, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Chats,
            MouseEventKind::Down(MouseButton::Left),
            Instant::now(),
        );
        assert!(matches!(
            app.overlay,
            Overlay::Palette {
                filter: crate::app::Filter::Buffers,
                ..
            }
        ));
        assert!(
            app.entries(crate::app::Filter::Buffers)
                .iter()
                .all(|e| matches!(e.action, crate::app::Action::Buffer(_)))
        );
        render_mouse(&app, &mut mouse, 80, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Palette(0),
            MouseEventKind::Down(MouseButton::Left),
            Instant::now(),
        );
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.current, index);
    }

    #[test]
    fn tui_wrap_input_places_cursor() {
        let (rows, row, col) = wrap_input("hello world", 11, 5);
        assert_eq!(rows, ["hello", " worl", "d"]);
        assert_eq!((row, col), (2, 1));
        let (rows, row, col) = wrap_input("ab\ncd", 3, 10);
        assert_eq!(rows, ["ab", "cd"]);
        assert_eq!((row, col), (1, 0));
        let (_, row, col) = wrap_input("abcde", 5, 5);
        assert_eq!((row, col), (1, 0));
        let (_, row, col) = wrap_input("", 0, 5);
        assert_eq!((row, col), (0, 0));
    }

    #[test]
    fn tui_wrap_input_wide_chars() {
        let (rows, row, col) = wrap_input("日本語", "日本".len(), 4);
        assert_eq!(rows, ["日本", "語"]);
        assert_eq!((row, col), (1, 0));
    }

    fn screen(width: u16, height: u16, app: &crate::app::App) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).expect("test backend");
        terminal.draw(|frame| draw(frame, app)).expect("draw");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tui_renders_small_and_large_panes() {
        let now = std::time::Instant::now();
        let login = crate::login::offline();
        let mut app = crate::app::App::new(&login, crate::config::Config::default(), false, now);
        app.offline = true;
        app.on_paste(&"word ".repeat(300), now);
        let small = screen(80, 24, &app);
        assert!(small.contains(tr!("tui-insert")), "{small}");
        assert!(!small.contains("1500B") && !small.contains("parts"), "{small}");
        let large = screen(120, 40, &app);
        assert!(large.contains(tr!("tui-buffer-local")), "{large}");

        let friend = uuid::Uuid::from_u128(7);
        app.friends.form(friend);
        app.friends.set_online(&[friend], true);
        app.sidebar = true;
        for (tab, expect) in [
            (Tab::Radar, tr!("tui-radar-empty").to_owned()),
            (Tab::Inspect, tr!("tui-inspect-no-titler").to_owned()),
            (Tab::Friends, tr!("tui-friend-state-online").to_owned()),
            (Tab::Go, tr!("tui-sit-targets").to_owned()),
        ] {
            app.tab = tab;
            let text = screen(120, 40, &app);
            assert!(text.contains(&expect), "{text}");
            for (width, height) in [(1, 1), (20, 8), (80, 24)] {
                render_mouse(&app, &mut MouseMap::default(), width, height);
            }
        }
    }
}
