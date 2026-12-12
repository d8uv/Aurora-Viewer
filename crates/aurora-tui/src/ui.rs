//! Drawing: a pure function of `App`, called only when something changed.
//! Fits an 80x24 pane: the buffer rail folds away under 100 columns and the
//! sidebar takes at most half the width.

use crate::app::{
    App, Focus, Mode, Overlay, PAY_QUICK_AMOUNTS, PayField, PayOverlay, PayStage, PersonAct, Row, Tab, format_lindens, parse_pay_amount,
};
use crate::commands::{self, Cmd};
use crate::config::Keymap;
use crate::dialogs::{self, Kind};
use crate::world::{Band, BufferKind, Line as ChatLine, LineKind};
use aurora_i18n::tr;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap},
};
use std::time::{Duration, Instant};

pub(crate) mod bars {
    pub(crate) use crate::chat_log::clock;
}
pub(crate) mod land {
    include!(concat!(env!("OUT_DIR"), "/desktop_months.rs"));
}

#[cfg(test)]
pub(crate) mod search {
    pub fn event_hours(start: i64, minutes: u32, zone: crate::settings::ClockZone) -> String {
        let at = |t| {
            let local = t + super::bars::clock::offset(zone, t);
            (local.div_euclid(86400), local.rem_euclid(86400) / 60)
        };
        let (day, from) = at(start);
        let first = format!("{:02}:{:02}", from / 60, from % 60);
        if minutes == 0 {
            return first;
        }
        let (end_day, to) = at(start + i64::from(minutes) * 60);
        let range = format!("{first}–{:02}:{:02}", to / 60, to % 60);
        if day == end_day {
            range
        } else {
            format!("{range} (+{})", end_day - day)
        }
    }
}
const RAIL_MIN_WIDTH: u16 = 100;
const RAIL_WIDTH: u16 = 24;
const RAIL_WIDE_MIN_WIDTH: u16 = 130;
const RAIL_WIDE_WIDTH: u16 = 28;
const SIDEBAR_WIDTH: u16 = 36;
const MAX_COMPOSER_ROWS: u16 = 8;

// Aurora Viewer dark palette (docs/BRANDING.md). Main content panes keep
// Color::Reset backgrounds so translucent terminals (like Zellij) stay
// transparent while chrome bars, highlights and modals use crisp surfaces.
const BAR: Color = Color::Rgb(27, 30, 38);
const PANEL: Color = Color::Rgb(33, 37, 47);
const FIELD: Color = Color::Rgb(22, 25, 33);
const RAISED: Color = Color::Rgb(48, 53, 68);
const MENTION_BG: Color = Color::Rgb(49, 36, 74);
const BORDER: Color = Color::Rgb(62, 68, 86);
const VIOLET: Color = Color::Rgb(139, 92, 246);
const VIOLET_LIGHT: Color = Color::Rgb(167, 139, 250);
const VIOLET_PALE: Color = Color::Rgb(196, 181, 253);
const INDIGO_LIGHT: Color = Color::Rgb(129, 140, 248);
const TEAL: Color = Color::Rgb(94, 234, 212);
const INK: Color = Color::Rgb(232, 237, 251);
const MUTED: Color = Color::Rgb(154, 166, 198);
const MUTED_DIM: Color = Color::Rgb(111, 123, 160);
const ON_ACCENT: Color = Color::Rgb(255, 255, 255);
const ON_BRIGHT: Color = Color::Rgb(15, 23, 42);
const SUCCESS: Color = Color::Rgb(74, 222, 128);
const WARN: Color = Color::Rgb(251, 146, 60);
const DANGER: Color = Color::Rgb(248, 113, 113);
const AMBER: Color = Color::Rgb(252, 211, 77);
const ROSE: Color = Color::Rgb(244, 114, 182);

const NICK_PALETTE: [Color; 8] = [
    VIOLET_LIGHT,
    Color::Rgb(125, 211, 252), // sky
    Color::Rgb(134, 239, 172), // mint
    Color::Rgb(253, 186, 116), // peach
    ROSE,
    AMBER,
    INDIGO_LIGHT,
    Color::Rgb(192, 132, 252), // orchid
];

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Buffer(usize),
    Tab(Tab),
    Row(Row),
    Composer,
    Input {
        start: usize,
        end: usize,
    },
    Send,
    Chats,
    Transcript,
    Sidebar,
    Key(KeyCode),
    Palette(usize),
    /// A row of the `/command` menu above the composer.
    Menu(usize),
    /// A row of the actions menu of a person.
    Action(usize),
    Cmd(Cmd),
    /// `/ao <this>`.
    Ao(&'static str),
    /// A button that acts on the selected person.
    Act(PersonAct),
    /// The row's usual action.
    Open,
    Balance,
    PayQuick(i32),
    PayField(PayField),
}

/// Hit regions from the last rendered frame, not from a guessed terminal size.
#[derive(Default)]
pub struct MouseMap {
    targets: Vec<(Rect, Target)>,
    last_click: Option<(Target, Instant)>,
    overlay: Option<std::mem::Discriminant<Overlay>>,
    dialog: Option<u64>,
    pay_stage: Option<std::mem::Discriminant<PayStage>>,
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
        let pay_stage = match &app.overlay {
            Overlay::Pay(pay) => Some(std::mem::discriminant(&pay.stage)),
            _ => None,
        };
        if self.overlay != Some(std::mem::discriminant(&app.overlay))
            || self.dialog != dialog
            || self.pay_stage != pay_stage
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
                    (
                        Overlay::Palette { .. }
                        | Overlay::Notecard { .. }
                        | Overlay::Inspect { .. }
                        | Overlay::Help { .. }
                        | Overlay::Actions { .. },
                        _,
                    ) => {
                        if up {
                            KeyCode::Up
                        } else {
                            KeyCode::Down
                        }
                    }
                    (Overlay::None, Target::Row(_) | Target::Sidebar | Target::Tab(_)) => {
                        app.focus_sidebar();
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
                        app.focus_sidebar();
                        app.pick = None;
                    }
                    Target::Row(row) => {
                        if !app.rows().contains(&row) {
                            return;
                        }
                        app.pick = Some(row);
                        app.focus_sidebar();
                        if double {
                            app.default_action(now);
                        }
                    }
                    Target::Composer => app.focus_composer(),
                    Target::Input { start, end } => {
                        if !app.input.is_char_boundary(start) || !app.input.is_char_boundary(end) {
                            return;
                        }
                        let rect = self.targets.iter().find(|(_, t)| *t == target).map(|(r, _)| *r);
                        let column = rect.map_or(0, |r| usize::from(event.column.saturating_sub(r.x)));
                        app.cursor = cursor_at_column(&app.input, start, end, column);
                        app.focus_composer();
                    }
                    Target::Send => {
                        app.focus_composer();
                        app.submit(now);
                    }
                    Target::Chats => {
                        app.overlay = Overlay::Palette {
                            query: String::new(),
                            selected: 0,
                            filter: crate::app::Filter::Buffers,
                        };
                    }
                    Target::Transcript => app.focus_composer(),
                    Target::Key(code) => {
                        app.on_key(key(code), now);
                    }
                    Target::Menu(i) => app.menu_pick(i),
                    Target::Action(i) => {
                        if let Overlay::Actions { selected, .. } = &mut app.overlay {
                            *selected = i;
                            app.on_key(key(KeyCode::Enter), now);
                        }
                    }
                    Target::Cmd(cmd) => app.run_command(cmd, "", now),
                    Target::Ao(args) => app.ao_command(args, now),
                    Target::Act(act) => app.act_on_picked(act, now),
                    Target::Open => app.default_action(now),
                    Target::Palette(i) => {
                        if let Overlay::Palette { selected, .. } = &mut app.overlay {
                            *selected = i;
                            app.on_key(key(KeyCode::Enter), now);
                        }
                    }
                    Target::Balance => app.request_balance(),
                    Target::PayQuick(amount) => app.pay_set_quick_amount(amount),
                    Target::PayField(field) => app.pay_select_field(field),
                    Target::Sidebar => {}
                }
                app.dirty = true;
            }
            _ => {}
        }
    }
}

fn dim() -> Style {
    Style::new().fg(MUTED_DIM)
}

fn on_off(on: bool) -> &'static str {
    if on { tr!("tui-on") } else { tr!("tui-off") }
}

fn hash_bytes(bytes: &[u8]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h as usize
}

fn nick_color(line: &ChatLine) -> Color {
    match line.kind {
        LineKind::Own => TEAL,
        LineKind::Object => SUCCESS,
        LineKind::OwnerSay => WARN,
        LineKind::System => MUTED,
        LineKind::Say | LineKind::Emote => {
            let h = match line.speaker {
                Some((id, _)) => hash_bytes(id.as_bytes()),
                None => hash_bytes(line.who.as_bytes()),
            };
            NICK_PALETTE[h % NICK_PALETTE.len()]
        }
    }
}

/// Splits "Display Name (username) whispers" into ("Display Name", " (username)", " whispers")
/// so the parenthesized account suffix can be styled more softly than the display name.
fn split_speaker_name(who: &str) -> (&str, &str, &str) {
    if let Some(open) = who.rfind(" (") {
        let rest = &who[open + 2..];
        if let Some(close) = rest.find(')') {
            let inner = &rest[..close];
            if !inner.is_empty() && !inner.chars().any(char::is_whitespace) {
                let end = open + 2 + close + 1;
                return (&who[..open], &who[open..end], &who[end..]);
            }
        }
    }
    (who, "", "")
}

/// Truncates `text` to fit within `max_width` terminal columns, appending `…`.
fn truncate_display(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".to_owned();
    }
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let mut buf = [0; 4];
        let cw = Span::raw(&*ch.encode_utf8(&mut buf)).width();
        if width + cw >= max_width {
            break;
        }
        out.push(ch);
        width += cw;
    }
    out.push('…');
    out
}

fn buffer_sigil(kind: BufferKind) -> (&'static str, Color) {
    match kind {
        BufferKind::Local => ("#", TEAL),
        BufferKind::System => ("·", MUTED_DIM),
        BufferKind::Session(_) => ("#", VIOLET_LIGHT),
        BufferKind::Im(_) => ("@", INDIGO_LIGHT),
    }
}

fn inset_horizontal(area: Rect, pad: u16) -> Rect {
    if area.width <= pad.saturating_mul(2) {
        return area;
    }
    Rect::new(area.x + pad, area.y, area.width - pad * 2, area.height)
}

fn draw_rule(frame: &mut Frame, area: Rect, color: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(area.width))).style(Style::new().fg(color)),
        area,
    );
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
    mouse.pay_stage = match &app.overlay {
        Overlay::Pay(pay) => Some(std::mem::discriminant(&pay.stage)),
        _ => None,
    };
    if let Overlay::Palette { query, .. } = &app.overlay {
        mouse.query.clone_from(query);
    }
    let area = frame.area();
    let rows = crate::composer::rows(&app.input, usize::from(area.width.saturating_sub(2)));
    let max_rows = area.height.saturating_sub(6).clamp(1, MAX_COMPOSER_ROWS);
    let composer_rows = u16::try_from(rows.len()).unwrap_or(u16::MAX).clamp(1, max_rows);
    let [status, body, composer, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(composer_rows.saturating_add(1)),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_status(frame, app, status, mouse);
    let mut center = body;
    if area.width >= RAIL_MIN_WIDTH {
        let rail_w = if area.width >= RAIL_WIDE_MIN_WIDTH {
            RAIL_WIDE_WIDTH
        } else {
            RAIL_WIDTH
        };
        let [rail, rest] = Layout::horizontal([Constraint::Length(rail_w), Constraint::Min(10)]).areas(center);
        draw_rail(frame, app, rail, mouse);
        center = rest;
    }
    if app.sidebar {
        let width = SIDEBAR_WIDTH.min(center.width / 2);
        let [chat, side] = Layout::horizontal([Constraint::Min(10), Constraint::Length(width)]).areas(center);
        draw_sidebar(frame, app, side, mouse);
        center = chat;
    }
    let [transcript, typing] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(center);
    draw_transcript(frame, app, transcript);
    mouse.add(transcript, Target::Transcript);
    draw_typing(frame, app, typing);
    mouse.add(composer, Target::Composer);
    draw_composer(frame, app, composer, mouse);
    draw_navigation_hints(frame, hints);
    draw_command_menu(frame, app, composer, mouse);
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
        Overlay::Inspect { scroll } => draw_inspect(frame, app, *scroll, mouse),
        Overlay::Pay(pay) => draw_pay(frame, app, pay, mouse),
        Overlay::Actions { target, items, selected } => draw_actions(frame, app, *target, items, *selected, mouse),
        Overlay::Help { scroll } => {
            let text = commands::help_text(app.config.keys == Keymap::Vim);
            let lines: Vec<Line> = text.lines().map(|l| Line::raw(l.to_owned())).collect();
            draw_text_overlay(frame, tr!("tui-help-title"), lines, *scroll, tr!("tui-help-hint"), mouse);
        }
    }
}

fn draw_navigation_hints(frame: &mut Frame, area: Rect) {
    let full = tr!("tui-navigation-hints");
    let compact = tr!("tui-navigation-hints-compact");
    let minimal = tr!("tui-navigation-hints-minimal");
    let hint = if Line::raw(full).width() <= usize::from(area.width) {
        full
    } else if Line::raw(compact).width() <= usize::from(area.width) {
        compact
    } else {
        minimal
    };
    frame.render_widget(Paragraph::new(hint).style(Style::new().fg(VIOLET_LIGHT).bg(BAR)), area);
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let bar_style = Style::new().bg(BAR).fg(INK);
    frame.render_widget(Block::new().style(bar_style), area);

    let w = &app.world;
    let p = w.self_position();
    let me = w.chat_name(app.agent());
    let (display, user_paren, tail) = split_speaker_name(&me);

    let mut left = Vec::new();
    let mut dialog_rect = None;
    if !app.dialogs.is_empty() {
        let badge = format!(" {} ", tr!("tui-dialog-short", count = app.dialogs.len() as i64));
        let width = Span::raw(&badge).width() as u16;
        left.push(Span::styled(
            badge,
            Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD),
        ));
        dialog_rect = Some(Rect::new(area.x, area.y, width.min(area.width), 1));
    }
    left.extend([
        Span::styled(" ◈ ", Style::new().fg(VIOLET_LIGHT).bg(BAR)),
        Span::styled(display.to_owned(), Style::new().fg(INK).bg(BAR).add_modifier(Modifier::BOLD)),
    ]);
    if !user_paren.is_empty() {
        left.push(Span::styled(user_paren.to_owned(), Style::new().fg(MUTED).bg(BAR)));
    }
    if !tail.is_empty() {
        left.push(Span::styled(tail.to_owned(), Style::new().fg(MUTED).bg(BAR)));
    }
    left.push(Span::styled(" │ ", Style::new().fg(BORDER).bg(BAR)));
    if !w.region_name.is_empty() {
        left.push(Span::styled(w.region_name.clone(), Style::new().fg(VIOLET_PALE).bg(BAR)));
        left.push(Span::styled(" ", Style::new().bg(BAR)));
    }
    left.push(Span::styled(
        format!("({:.0}, {:.0}, {:.0})", p.x, p.y, p.z),
        Style::new().fg(MUTED).bg(BAR),
    ));

    left.push(Span::styled(" │ ", Style::new().fg(BORDER).bg(BAR)));
    left.push(Span::styled(
        if app.ao.enabled {
            tr!("tui-status-ao-on")
        } else {
            tr!("tui-status-ao-off")
        },
        Style::new().fg(if app.ao.enabled { TEAL } else { MUTED }).bg(BAR),
    ));
    if app.rlva.active() {
        left.push(Span::styled("  ", Style::new().bg(BAR)));
        left.push(Span::styled(
            format!(" RLVa {} ", app.rlva.count()),
            Style::new().fg(ON_BRIGHT).bg(WARN).add_modifier(Modifier::BOLD),
        ));
    }
    if app.afk {
        left.push(Span::styled("  ", Style::new().bg(BAR)));
        left.push(Span::styled(
            format!(" {} ", tr!("tui-status-afk")),
            Style::new().fg(ON_BRIGHT).bg(AMBER).add_modifier(Modifier::BOLD),
        ));
    }

    let mut right = vec![Span::styled(" ", Style::new().bg(BAR))];
    let mut balance_span_w = 0u16;
    if let Some(balance) = app.balance {
        let start_w = Line::from(right.clone()).width() as u16;
        right.push(Span::styled(
            format!("{} ", aurora_i18n::currency()),
            Style::new().fg(AMBER).bg(BAR).add_modifier(Modifier::BOLD),
        ));
        right.push(Span::styled(
            aurora_i18n::integer(i64::from(balance.max(0))),
            Style::new().fg(INK).bg(BAR).add_modifier(Modifier::BOLD),
        ));
        if let Some((delta, _)) = app.balance_change
            && delta != 0
        {
            let (sign, color) = if delta > 0 { ("+", SUCCESS) } else { ("-", DANGER) };
            let mag = aurora_i18n::integer(i64::from(delta).abs());
            right.push(Span::styled(
                format!(" {sign}{mag}"),
                Style::new().fg(color).bg(BAR).add_modifier(Modifier::BOLD),
            ));
        }
        balance_span_w = (Line::from(right.clone()).width() as u16).saturating_sub(start_w);
        right.push(Span::styled(" │ ", Style::new().fg(BORDER).bg(BAR)));
    }
    right.push(Span::styled(crate::world::clock(), Style::new().fg(INK).bg(BAR)));
    right.push(Span::styled(" SLT", Style::new().fg(MUTED_DIM).bg(BAR)));
    right.push(Span::styled(" │ ", Style::new().fg(BORDER).bg(BAR)));
    if app.offline {
        right.push(Span::styled(
            format!("● {} ", tr!("tui-status-offline")),
            Style::new().fg(DANGER).bg(BAR).add_modifier(Modifier::BOLD),
        ));
    } else {
        let dot = if app.ping < 150 {
            SUCCESS
        } else if app.ping < 300 {
            AMBER
        } else {
            WARN
        };
        right.push(Span::styled("● ", Style::new().fg(dot).bg(BAR)));
        right.push(Span::styled(format!("{}ms ", app.ping), Style::new().fg(MUTED).bg(BAR)));
    }
    let right_line = Line::from(right);
    let right_w = right_line.width() as u16;

    if area.width > right_w.saturating_add(16) {
        let left_area = Rect::new(area.x, area.y, area.width - right_w, 1);
        let right_area = Rect::new(area.right() - right_w, area.y, right_w, 1);
        frame.render_widget(Paragraph::new(Line::from(left)).style(bar_style), left_area);
        frame.render_widget(Paragraph::new(right_line).style(bar_style), right_area);
        if balance_span_w > 0 {
            let bx = right_area.x.saturating_add(1);
            let avail = right_area.right().saturating_sub(bx);
            if avail > 0 {
                mouse.add(Rect::new(bx, right_area.y, balance_span_w.min(avail), 1), Target::Balance);
            }
        }
        if let Some(rect) = dialog_rect {
            let clipped = rect.intersection(left_area);
            if clipped.width > 0 {
                mouse.add(clipped, Target::Cmd(Cmd::Dialogs));
            }
        }
    } else {
        frame.render_widget(Paragraph::new(Line::from(left)).style(bar_style), area);
        if let Some(rect) = dialog_rect {
            mouse.add(rect, Target::Cmd(Cmd::Dialogs));
        }
    }
}

fn draw_rail(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    let block = Block::new().borders(Borders::RIGHT).border_style(Style::new().fg(BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let [head, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);

    let unread_count = app.world.buffers.iter().filter(|b| b.unread || b.mention).count();
    let mut head_spans = vec![Span::styled(
        format!(" {} ", tr!("tui-buffers")),
        Style::new().fg(VIOLET_LIGHT).add_modifier(Modifier::BOLD),
    )];
    if unread_count > 0 {
        head_spans.push(Span::styled(
            format!("{unread_count} "),
            Style::new().fg(AMBER).add_modifier(Modifier::BOLD),
        ));
    }
    let used = Line::from(head_spans.clone()).width();
    let fill = usize::from(head.width).saturating_sub(used);
    if fill > 0 {
        head_spans.push(Span::styled("─".repeat(fill), Style::new().fg(BORDER)));
    }
    frame.render_widget(Paragraph::new(Line::from(head_spans)), head);

    if list.height == 0 {
        return;
    }
    let width = usize::from(list.width);
    let top = (app.current + 1).saturating_sub(usize::from(list.height));
    let lines: Vec<Line> = app
        .world
        .buffers
        .iter()
        .enumerate()
        .skip(top)
        .take(usize::from(list.height))
        .map(|(i, b)| {
            let active = i == app.current;
            let bg = if active { RAISED } else { Color::Reset };
            let number = if i < 9 { char::from(b'1' + i as u8) } else { ' ' };
            let (sigil, sigil_color) = buffer_sigil(b.kind);
            let badge = if b.mention {
                ("!", ROSE)
            } else if b.unread {
                ("●", AMBER)
            } else {
                (" ", MUTED_DIM)
            };
            // Prefix: bar(1) + num(1) + sp(1) + sigil(1) + sp(1) = 5; suffix: sp(1) + badge(1) + sp(1) = 3.
            let name_budget = width.saturating_sub(8);
            let title = truncate_display(&b.title, name_budget);
            let title_w = Span::raw(&title).width();
            let pad = width.saturating_sub(5 + title_w + 3);
            let title_style = if b.mention && !active {
                Style::new().fg(ROSE).bg(bg).add_modifier(Modifier::BOLD)
            } else if active || b.unread {
                Style::new().fg(INK).bg(bg).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(MUTED).bg(bg)
            };
            let bar = if active {
                Span::styled("▎", Style::new().fg(VIOLET).bg(bg))
            } else {
                Span::styled(" ", Style::new().bg(bg))
            };
            let num_style = Style::new().fg(if active { VIOLET_LIGHT } else { MUTED_DIM }).bg(bg);
            Line::from(vec![
                bar,
                Span::styled(format!("{number} "), num_style),
                Span::styled(format!("{sigil} "), Style::new().fg(sigil_color).bg(bg)),
                Span::styled(title, title_style),
                Span::styled(" ".repeat(pad + 1), Style::new().bg(bg)),
                Span::styled(badge.0, Style::new().fg(badge.1).bg(bg).add_modifier(Modifier::BOLD)),
                Span::styled(" ", Style::new().bg(bg)),
            ])
        })
        .collect();
    for (y, i) in (top..app.world.buffers.len()).take(usize::from(list.height)).enumerate() {
        mouse.add(Rect::new(list.x, list.y + y as u16, list.width, 1), Target::Buffer(i));
    }
    frame.render_widget(Paragraph::new(lines), list);
}

fn chat_lines(line: &ChatLine) -> Vec<Line<'static>> {
    let row_bg = if line.mention { MENTION_BG } else { Color::Reset };
    let gutter = if line.mention {
        Span::styled("▎", Style::new().fg(VIOLET).bg(row_bg))
    } else {
        Span::raw(" ")
    };
    let time = Span::styled(format!("{} ", line.time), Style::new().fg(MUTED_DIM).bg(row_bg));
    let color = nick_color(line);
    let body_style = match line.kind {
        LineKind::System => Style::new().fg(if line.mention { INK } else { MUTED }).bg(row_bg),
        LineKind::Emote => Style::new()
            .fg(if line.mention { INK } else { VIOLET_PALE })
            .bg(row_bg)
            .add_modifier(Modifier::ITALIC),
        _ => Style::new().fg(INK).bg(row_bg),
    };
    let (display, user_paren, tail) = split_speaker_name(&line.who);
    let emote_sep = if line.text.starts_with('\'') { "" } else { " " };

    line.text
        .split('\n')
        .enumerate()
        .map(|(index, raw)| {
            let text = raw.strip_suffix('\r').unwrap_or(raw);
            if index > 0 && text.is_empty() {
                return Line::raw("");
            }
            let mut spans = Vec::new();
            if index == 0 {
                spans.push(gutter.clone());
                spans.push(time.clone());
                match line.kind {
                    LineKind::System => {
                        spans.push(Span::styled("· ", Style::new().fg(MUTED_DIM).bg(row_bg)));
                    }
                    LineKind::Emote => {
                        spans.push(Span::styled("* ", Style::new().fg(color).bg(row_bg)));
                        spans.push(Span::styled(
                            display.to_owned(),
                            Style::new().fg(color).bg(row_bg).add_modifier(Modifier::BOLD | Modifier::ITALIC),
                        ));
                        if !user_paren.is_empty() {
                            spans.push(Span::styled(
                                user_paren.to_owned(),
                                Style::new().fg(MUTED).bg(row_bg).add_modifier(Modifier::ITALIC),
                            ));
                        }
                        if !tail.is_empty() {
                            spans.push(Span::styled(
                                tail.to_owned(),
                                Style::new().fg(MUTED).bg(row_bg).add_modifier(Modifier::ITALIC),
                            ));
                        }
                        if !emote_sep.is_empty() {
                            spans.push(Span::styled(emote_sep, body_style));
                        }
                    }
                    _ => {
                        if line.kind == LineKind::OwnerSay {
                            spans.push(Span::styled("◆ ", Style::new().fg(WARN).bg(row_bg)));
                        }
                        spans.push(Span::styled(
                            display.to_owned(),
                            Style::new().fg(color).bg(row_bg).add_modifier(Modifier::BOLD),
                        ));
                        if !user_paren.is_empty() {
                            spans.push(Span::styled(user_paren.to_owned(), Style::new().fg(MUTED).bg(row_bg)));
                        }
                        if !tail.is_empty() {
                            spans.push(Span::styled(tail.to_owned(), Style::new().fg(MUTED).bg(row_bg)));
                        }
                        spans.push(Span::styled(": ", Style::new().fg(MUTED_DIM).bg(row_bg)));
                    }
                }
            } else {
                spans.push(gutter.clone());
                spans.push(Span::styled("      ", Style::new().bg(row_bg)));
            }
            spans.push(Span::styled(text.to_owned(), body_style));
            let mut out = Line::from(spans);
            if line.mention {
                out = out.style(Style::new().bg(MENTION_BG));
            }
            out
        })
        .collect()
}

fn draw_transcript(frame: &mut Frame, app: &App, area: Rect) {
    let Some(buffer) = app.world.buffers.get(app.current) else {
        return;
    };
    if area.height == 0 || area.width == 0 {
        return;
    }
    let [head, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);

    let base_title = match buffer.kind {
        BufferKind::Im(id) => app.world.chat_name(id),
        _ => buffer.title.clone(),
    };
    let searching = app.search.is_some();
    let title = match &app.search {
        Some(q) => tr!("tui-search", title = base_title, query = q.clone()),
        None => base_title,
    };
    let (sigil, sigil_color) = buffer_sigil(buffer.kind);
    let scroll_tag = (app.scroll > 0).then(|| format!(" ↑ {} ", app.scroll));
    let scroll_w = scroll_tag.as_deref().map_or(0, |s| Span::raw(s).width());

    let mut head_spans = vec![
        Span::raw(" "),
        Span::styled(sigil, Style::new().fg(sigil_color).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(
            title,
            Style::new().fg(if searching { AMBER } else { INK }).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    let used = Line::from(head_spans.clone()).width();
    let rule_w = usize::from(head.width).saturating_sub(used + scroll_w + usize::from(scroll_w > 0));
    if rule_w > 0 {
        head_spans.push(Span::styled("─".repeat(rule_w), Style::new().fg(BORDER)));
    }
    if let Some(tag) = scroll_tag {
        head_spans.push(Span::raw(" "));
        head_spans.push(Span::styled(tag, Style::new().fg(ON_BRIGHT).bg(AMBER).add_modifier(Modifier::BOLD)));
    }
    frame.render_widget(Paragraph::new(Line::from(head_spans)), head);

    let inner = inset_horizontal(body, 1);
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
        .flat_map(chat_lines)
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
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("  ✎ ", Style::new().fg(TEAL)),
            Span::styled(text, Style::new().fg(TEAL).add_modifier(Modifier::ITALIC)),
        ])),
        area,
    );
}

fn cursor_at_column(text: &str, start: usize, end: usize, column: usize) -> usize {
    crate::composer::at_column(text, &(start..end), column)
}

fn draw_composer(frame: &mut Frame, app: &App, area: Rect, mouse: &mut MouseMap) {
    let [head, input] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
    // Only the vim keymap has modes to name.
    let mode = (app.config.keys == Keymap::Vim).then(|| match app.mode {
        Mode::Insert => (tr!("tui-insert"), Style::new().fg(ON_BRIGHT).bg(TEAL)),
        Mode::Normal => (tr!("tui-normal"), Style::new().fg(ON_ACCENT).bg(VIOLET)),
    });
    let typing = app.composer_has_focus();
    let buffer = &app.world.buffers[app.current];
    let (sigil, sigil_color) = buffer_sigil(buffer.kind);
    let mut spans = Vec::new();
    if let Some((label, style)) = mode {
        spans.push(Span::styled(format!(" {label} "), style.add_modifier(Modifier::BOLD)));
        spans.push(Span::styled("  ", Style::new().bg(BAR)));
    } else {
        spans.push(Span::styled(" ", Style::new().bg(BAR)));
    }
    spans.push(Span::styled(
        format!("{sigil} "),
        Style::new().fg(sigil_color).bg(BAR).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(
        buffer.title.clone(),
        Style::new().fg(INK).bg(BAR).add_modifier(Modifier::BOLD),
    ));
    if !app.dialogs.is_empty() && app.overlay == Overlay::None {
        let count = app.dialogs.len() as i64;
        let waiting = if app.config.keys == Keymap::Vim {
            tr!("tui-dialog-waiting", count = count)
        } else {
            tr!("tui-dialog-pending", count = count)
        };
        spans.push(Span::styled("  ", Style::new().bg(BAR)));
        spans.push(Span::styled(
            format!(" ● {waiting} "),
            Style::new().fg(AMBER).bg(MENTION_BG).add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(BAR)), head);
    let chats_x = head.x + mode.map_or(0, |(label, _)| Span::raw(label).width() as u16 + 2) + 1;
    let send_label = format!(" ↵ {} ", tr!("tui-action-send"));
    let send_width = (Span::raw(&send_label).width() as u16).min(head.width);
    let chats = Rect::new(
        chats_x,
        head.y,
        head.right().saturating_sub(send_width).saturating_sub(chats_x),
        head.height,
    );
    if chats.width > 0 {
        mouse.add(chats, Target::Chats);
    }
    let send = Rect::new(head.right().saturating_sub(send_width), head.y, send_width, head.height);
    let send_style = if app.input.is_empty() {
        Style::new().fg(MUTED).bg(RAISED)
    } else {
        Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD)
    };
    frame.render_widget(Paragraph::new(send_label).style(send_style), send);
    mouse.add(send, Target::Send);

    let field_style = Style::new().bg(FIELD).fg(INK);
    frame.render_widget(Block::new().style(field_style), input);
    let width = usize::from(input.width.saturating_sub(2));
    let rows = crate::composer::rows(&app.input, width);
    let row = crate::composer::cursor_row(&rows, app.cursor);
    let col = crate::composer::column(&app.input, rows[row].start, app.cursor);
    let visible = usize::from(input.height);
    let first = row.saturating_sub(visible.saturating_sub(1));
    for (i, range) in rows.iter().enumerate() {
        if i >= first && i < first + visible {
            let rect = Rect::new(
                input.x.saturating_add(2),
                input.y + (i - first) as u16,
                input.width.saturating_sub(2),
                1,
            )
            .intersection(input);
            mouse.add(
                rect,
                Target::Input {
                    start: range.start,
                    end: range.end,
                },
            );
        }
    }
    let prompt_style = Style::new()
        .fg(if typing { VIOLET_LIGHT } else { MUTED_DIM })
        .bg(FIELD)
        .add_modifier(Modifier::BOLD);
    let placeholder = app.input.is_empty() && typing && app.overlay == Overlay::None;
    let shown: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .map(|(i, r)| {
            let text = if placeholder && i == 0 {
                Span::styled(tr!("tui-composer-hint"), Style::new().fg(MUTED_DIM).bg(FIELD))
            } else {
                Span::styled(app.input[r.clone()].to_owned(), field_style)
            };
            Line::from(vec![Span::styled(if i == 0 { "❯ " } else { "  " }, prompt_style), text])
        })
        .collect();
    frame.render_widget(Paragraph::new(shown).style(field_style), input);
    if typing && app.overlay == Overlay::None && !app.searching && input.height > 0 && input.width > 0 {
        let x = input.x + 2 + u16::try_from(col).unwrap_or(0);
        let y = input.y + u16::try_from(row - first).unwrap_or(0);
        frame.set_cursor_position(Position::new(x.min(input.right().saturating_sub(1)), y));
    }
}

/// The commands (and macros) a half-typed `/word` could be, over the bottom of
/// the transcript. Every row is clickable; Tab or Enter completes the chosen one.
fn draw_command_menu(frame: &mut Frame, app: &App, composer: Rect, mouse: &mut MouseMap) {
    let items = app.menu_items();
    if items.is_empty() || composer.width < 12 {
        return;
    }
    let rows = items.len().min(8).min(usize::from(composer.y.saturating_sub(2)));
    if rows == 0 {
        return;
    }
    let area = Rect::new(composer.x, composer.y - rows as u16 - 1, composer.width.min(84), rows as u16 + 1);
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(Style::new().bg(PANEL)), area);
    let selected = app.menu.selected.min(items.len() - 1);
    let top = (selected + 1).saturating_sub(rows);
    let typed = |i: usize| match items[i].usage.as_str() {
        "" => format!("/{}", items[i].name),
        usage => format!("/{} {usage}", items[i].name),
    };
    let column = (0..items.len())
        .map(|i| Span::raw(typed(i)).width())
        .max()
        .unwrap_or(0)
        .min(usize::from(area.width) * 2 / 3);
    for (row, i) in (top..items.len()).take(rows).enumerate() {
        let rect = Rect::new(area.x, area.y + row as u16, area.width, 1);
        let on = i == selected;
        let bg = if on { RAISED } else { PANEL };
        let label = truncate_display(&typed(i), column);
        let pad = " ".repeat(column.saturating_sub(Span::raw(&label).width()) + 2);
        let room = usize::from(area.width).saturating_sub(column + 5);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(if on { " ▎" } else { "  " }, Style::new().fg(VIOLET).bg(bg)),
                Span::styled(
                    label,
                    Style::new()
                        .fg(if on { VIOLET_PALE } else { VIOLET_LIGHT })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(pad, Style::new().bg(bg)),
                Span::styled(truncate_display(&items[i].help, room), Style::new().fg(MUTED).bg(bg)),
            ]))
            .style(Style::new().bg(bg)),
            rect,
        );
        mouse.add(rect, Target::Menu(i));
    }
    let hint = Rect::new(area.x, area.bottom() - 1, area.width, 1);
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("  {}", tr!("tui-command-menu-hint")),
            Style::new().fg(MUTED_DIM).bg(PANEL),
        )),
        hint,
    );
}

/// What can be done to a person: letter or arrows and Enter, or a click.
fn draw_actions(frame: &mut Frame, app: &App, target: uuid::Uuid, items: &[PersonAct], selected: usize, mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(4).min(44);
    let height = (items.len() as u16).saturating_add(2);
    let title = truncate_display(&app.world.chat_name(target), usize::from(width).saturating_sub(6));
    let inner = overlay_block(frame, &title, tr!("tui-actions-hint"), width, height, mouse);
    for (i, act) in items.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        let rect = Rect::new(inner.x, inner.y + i as u16, inner.width, 1);
        let on = i == selected;
        let bg = if on { RAISED } else { PANEL };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {} ", act.key()),
                    Style::new().fg(VIOLET_LIGHT).bg(RAISED).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {}", act.label()),
                    Style::new()
                        .fg(INK)
                        .bg(bg)
                        .add_modifier(if on { Modifier::BOLD } else { Modifier::empty() }),
                ),
            ]))
            .style(Style::new().bg(bg)),
            rect,
        );
        mouse.add(rect, Target::Action(i));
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
    let radar_count = app.world.radar().len();
    let online_friends = app
        .friends
        .ids()
        .filter(|id| app.friends.get(*id).is_some_and(|f| f.online))
        .count();
    let tabs = [
        (Tab::Radar, Cmd::Radar, radar_count),
        (Tab::Friends, Cmd::Friends, online_friends),
        (Tab::Go, Cmd::Go, 0),
    ];
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(Style::new().fg(if focused { VIOLET } else { BORDER }));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let key = |k: &'static str| (app.config.keys == Keymap::Vim).then_some(k);
    let buttons: Vec<(Option<&str>, &str, Target)> = if app.tab == Tab::Go {
        vec![
            (key("↵"), tr!("tui-action-open"), Target::Open),
            (key("w"), "/walk", Target::Act(PersonAct::Walk)),
            (key("Esc"), "/stop", Target::Cmd(Cmd::Stop)),
            (key("A"), "/ao", Target::Ao("")),
            (key("S"), "/ao sits", Target::Ao("sits")),
            (key("C"), "/ao cycle", Target::Ao("cycle")),
            (key("N"), "/ao prev", Target::Ao("prev")),
            (key("n"), "/ao next", Target::Ao("next")),
        ]
    } else {
        vec![
            (key("w"), "/walk", Target::Act(PersonAct::Walk)),
            (key("p"), "/who", Target::Act(PersonAct::Inspect)),
            (key("m"), "/im", Target::Act(PersonAct::Im)),
            (key("$"), "/pay", Target::Act(PersonAct::Pay)),
            (key("t"), "/tpoffer", Target::Act(PersonAct::OfferTp)),
            (key("T"), "/tprequest", Target::Act(PersonAct::RequestTp)),
        ]
    };
    let button_width = inset_horizontal(inner, 1).width;
    let action_height = button_rows(button_width, &buttons).saturating_add(2);
    let [tab_area, rule_area, content, actions_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(action_height),
    ])
    .areas(inner);

    let mut x = tab_area.x.saturating_add(1);
    let mut tab_spans = vec![Span::raw(" ")];
    for (idx, (tab, cmd, count)) in tabs.into_iter().enumerate() {
        if idx > 0 {
            tab_spans.push(Span::raw(" "));
            x = x.saturating_add(1);
        }
        let active = tab == app.tab;
        let style = if active && focused {
            Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD)
        } else if active {
            Style::new().fg(VIOLET_LIGHT).bg(RAISED).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(MUTED)
        };
        let label = if count > 0 {
            format!("{} {count} ", commands::spec(cmd).name)
        } else {
            format!("{} ", commands::spec(cmd).name)
        };
        let width = Span::raw(&label).width() as u16 + 2;
        let avail = tab_area.right().saturating_sub(x);
        if avail > 0 {
            let rect = Rect::new(x, tab_area.y, width.min(avail), tab_area.height);
            mouse.add(rect, Target::Tab(tab));
        }
        x = x.saturating_add(width);
        tab_spans.push(Span::styled(" ", style));
        tab_spans.push(Span::styled("/", style.fg(if active && focused { VIOLET_PALE } else { MUTED_DIM })));
        tab_spans.push(Span::styled(label, style));
    }
    frame.render_widget(Paragraph::new(Line::from(tab_spans)), tab_area);

    draw_rule(frame, rule_area, BORDER);

    let inner = inset_horizontal(content, 1);
    let rows = app.rows();
    let pick = app.picked(&rows).filter(|_| focused);
    let mut hits = Vec::new();
    let (lines, selected_row) = match app.tab {
        Tab::Radar => radar_lines(app, pick, &mut hits),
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

    let [act_rule, act_hint, act_body] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(actions_area);
    draw_rule(frame, act_rule, BORDER);
    let hint = if !focused {
        tr!("tui-sidebar-focus-hint")
    } else if app.config.keys == Keymap::Vim {
        tr!("tui-sidebar-vim-hint")
    } else if matches!(pick, Some(Row::Avatar(_) | Row::Friend(_) | Row::Person(_))) {
        tr!("tui-sidebar-person-hint")
    } else {
        tr!("tui-sidebar-row-hint")
    };
    frame.render_widget(Paragraph::new(hint).style(Style::new().fg(VIOLET_LIGHT)), act_hint);
    draw_buttons(frame, inset_horizontal(act_body, 1), mouse, focused, &buttons);
}

fn button_rows(width: u16, buttons: &[(Option<&str>, &str, Target)]) -> u16 {
    if width == 0 || buttons.is_empty() {
        return 0;
    }
    let mut x = 0u16;
    let mut rows = 1u16;
    for (hint, label, _) in buttons {
        let w = button_width(*hint, label);
        if x > 0 && x.saturating_add(w) > width {
            rows = rows.saturating_add(1);
            x = 0;
        }
        x = x.saturating_add(w).saturating_add(2);
    }
    rows
}

fn button_width(hint: Option<&str>, label: &str) -> u16 {
    let width = Span::raw(label).width() + hint.map_or(2, |hint| Span::raw(hint).width() + 3);
    u16::try_from(width).unwrap_or(u16::MAX)
}

fn draw_buttons(frame: &mut Frame, area: Rect, mouse: &mut MouseMap, active: bool, buttons: &[(Option<&str>, &str, Target)]) {
    if buttons.is_empty() || area.height == 0 || area.width == 0 {
        return;
    }
    let mut x = area.x;
    let mut y = area.y;
    let label_fg = if active { INK } else { MUTED };
    for (hint, label, target) in buttons {
        let spans = match hint {
            Some(hint) => vec![
                Span::styled(
                    format!(" {hint} "),
                    Style::new().fg(VIOLET_LIGHT).bg(RAISED).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {label}"), Style::new().fg(label_fg)),
            ],
            None => vec![Span::styled(format!(" {label} "), Style::new().fg(label_fg).bg(RAISED))],
        };
        let w = button_width(*hint, label);
        if x > area.x && x.saturating_add(w) > area.right() {
            y = y.saturating_add(1);
            x = area.x;
        }
        if y >= area.bottom() {
            break;
        }
        let avail = area.right().saturating_sub(x);
        if avail == 0 {
            break;
        }
        let rect = Rect::new(x, y, w.min(avail), 1);
        frame.render_widget(Paragraph::new(Line::from(spans)), rect);
        mouse.add(rect, *target);
        x = x.saturating_add(w).saturating_add(2);
    }
}

fn draw_modal_actions(frame: &mut Frame, area: Rect, mouse: &mut MouseMap, actions: &[(&str, &str, KeyCode, bool)]) {
    if actions.is_empty() || area.height == 0 || area.width == 0 {
        return;
    }
    let mut x = area.x;
    let mut y = area.y;
    for (key_hint, label, code, primary) in actions {
        let key_text = format!(" {key_hint} ");
        let label_text = format!(" {label} ");
        let w = (Span::raw(&key_text).width() + Span::raw(&label_text).width()) as u16;
        if x > area.x && x.saturating_add(w) > area.right() {
            y = y.saturating_add(1);
            x = area.x;
        }
        if y >= area.bottom() {
            break;
        }
        let avail = area.right().saturating_sub(x);
        if avail == 0 {
            break;
        }
        let rect = Rect::new(x, y, w.min(avail), 1);
        let (key_style, lbl_style) = if *primary {
            (
                Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD),
                Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD),
            )
        } else {
            (
                Style::new().fg(VIOLET_LIGHT).bg(RAISED).add_modifier(Modifier::BOLD),
                Style::new().fg(INK).bg(RAISED),
            )
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(key_text, key_style),
                Span::styled(label_text, lbl_style),
            ])),
            rect,
        );
        mouse.add(rect, Target::Key(*code));
        x = x.saturating_add(w).saturating_add(2);
    }
}

fn header(text: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled("▸ ", Style::new().fg(VIOLET)),
        Span::styled(text.to_owned(), Style::new().fg(VIOLET_LIGHT).add_modifier(Modifier::BOLD)),
    ])
}

/// Where someone is, in words; "about" when only the coarse map knows.
fn place(n: &crate::world::Nearby) -> String {
    let place = crate::world::describe(n.offset.as_vec3());
    if n.coarse { tr!("tui-place-about", place = place) } else { place }
}

/// Pushes a styled row, noting its line when it is the selected one.
fn push_styled_row(
    lines: &mut Vec<Line<'static>>,
    selected_row: &mut Option<usize>,
    mut spans: Vec<Span<'static>>,
    selected: bool,
    hits: &mut Vec<(usize, Row)>,
    row: Row,
) {
    hits.push((lines.len(), row));
    if selected {
        *selected_row = Some(lines.len());
    }
    let mut out = Vec::with_capacity(spans.len() + 1);
    if selected {
        out.push(Span::styled("▎", Style::new().fg(VIOLET).bg(RAISED)));
        for span in spans.drain(..) {
            out.push(Span::styled(span.content, span.style.bg(RAISED)));
        }
        lines.push(Line::from(out).style(Style::new().bg(RAISED)));
    } else {
        out.push(Span::raw(" "));
        out.extend(spans);
        lines.push(Line::from(out));
    }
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
            if band.is_some() {
                lines.push(Line::raw(""));
            }
            band = Some(b);
            lines.push(header(band_label(b)));
        }
        let selected = pick == Some(Row::Avatar(n.id));
        let dot_color = NICK_PALETTE[hash_bytes(n.id.as_bytes()) % NICK_PALETTE.len()];
        let mut spans = vec![
            Span::styled("● ", Style::new().fg(dot_color)),
            Span::styled(
                n.name.clone(),
                Style::new()
                    .fg(INK)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
            Span::styled(format!(", {}", place(n)), Style::new().fg(MUTED)),
        ];
        if n.sitting {
            spans.push(Span::styled(format!(", {}", tr!("tui-flag-sitting")), Style::new().fg(AMBER)));
        }
        if n.typing {
            spans.push(Span::styled(
                format!(", {}", tr!("tui-flag-typing")),
                Style::new().fg(TEAL).add_modifier(Modifier::ITALIC),
            ));
        }
        push_styled_row(&mut lines, &mut selected_row, spans, selected, hits, Row::Avatar(n.id));
    }
    (lines, selected_row)
}

fn friends_lines(app: &App, pick: Option<Row>, hits: &mut Vec<(usize, Row)>) -> (Vec<Line<'static>>, Option<usize>) {
    if app.friends.is_empty() {
        return (vec![Line::styled(tr!("tui-friends-empty"), dim())], None);
    }
    let sorted = app.friends.sorted(|id| app.world.list_name(id));
    let online_count = sorted.iter().filter(|id| app.friends.get(**id).is_some_and(|f| f.online)).count();
    let offline_count = sorted.len().saturating_sub(online_count);
    let mut lines = Vec::new();
    let mut selected_row = None;
    let mut section = None;
    for id in sorted {
        let online = app.friends.get(id).is_some_and(|f| f.online);
        if section != Some(online) {
            if section.is_some() {
                lines.push(Line::raw(""));
            }
            section = Some(online);
            if online {
                lines.push(Line::from(vec![
                    Span::styled("● ", Style::new().fg(SUCCESS)),
                    Span::styled(
                        tr!("tui-friends-online", count = online_count as i64),
                        Style::new().fg(TEAL).add_modifier(Modifier::BOLD),
                    ),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::styled("○ ", Style::new().fg(MUTED_DIM)),
                    Span::styled(
                        tr!("tui-friends-offline", count = offline_count as i64),
                        Style::new().fg(MUTED_DIM).add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
        }
        let selected = pick == Some(Row::Friend(id));
        let (dot, dot_color, name_fg, state) = if online {
            ("● ", SUCCESS, INK, tr!("tui-friend-state-online"))
        } else {
            (
                "○ ",
                MUTED_DIM,
                if selected { INK } else { MUTED_DIM },
                tr!("tui-friend-state-offline"),
            )
        };
        let spans = vec![
            Span::styled(dot, Style::new().fg(dot_color)),
            Span::styled(
                app.world.list_name(id),
                Style::new()
                    .fg(name_fg)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
            Span::styled(format!(", {state}"), Style::new().fg(MUTED_DIM)),
        ];
        push_styled_row(&mut lines, &mut selected_row, spans, selected, hits, Row::Friend(id));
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
            lines.push(Line::styled(n.display_label(), Style::new().fg(INK).add_modifier(Modifier::BOLD)));
            let account = n.account_line();
            if !account.is_empty() {
                lines.push(Line::styled(account, Style::new().fg(TEAL)));
            }
        }
        None => lines.push(Line::styled(w.list_name(id), Style::new().fg(INK).add_modifier(Modifier::BOLD))),
    }
    if !id.is_nil() {
        lines.push(Line::styled(id.to_string(), Style::new().fg(MUTED_DIM)));
    }
    if let Some(f) = app.friends.get(id) {
        let (dot, color, state) = if f.online {
            ("● ", SUCCESS, tr!("tui-friend-state-online"))
        } else {
            ("○ ", MUTED_DIM, tr!("tui-friend-state-offline"))
        };
        lines.push(Line::from(vec![
            Span::styled(dot, Style::new().fg(color)),
            Span::styled(state.to_owned(), Style::new().fg(if f.online { INK } else { MUTED })),
        ]));
    }
    if id != me
        && let Some(n) = w.radar().into_iter().find(|n| n.id == id)
    {
        lines.push(Line::styled(place(&n), Style::new().fg(MUTED)));
        if n.sitting {
            lines.push(Line::styled(tr!("tui-inspect-sitting"), Style::new().fg(AMBER)));
        }
    }
    lines.push(Line::raw(""));
    lines.push(header(tr!("tui-inspect-titler")));
    let titler = w.titler(id);
    if titler.is_empty() {
        lines.push(Line::styled(tr!("tui-inspect-no-titler"), dim()));
    }
    for text in titler {
        lines.extend(text.lines().map(|l| Line::styled(l.to_owned(), Style::new().fg(INK))));
        lines.push(Line::raw(""));
    }
    lines
}

fn draw_inspect(frame: &mut Frame, app: &App, scroll: usize, mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(4).min(70);
    let height = frame.area().height.saturating_sub(4).min(24);
    let inner = overlay_block(frame, tr!("tui-tab-inspect"), tr!("tui-inspect-hint"), width, height, mouse);
    let [body, act_rule, actions] = Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    let paragraph = Paragraph::new(inspect_lines(app))
        .style(Style::new().bg(PANEL).fg(INK))
        .wrap(Wrap { trim: false });
    let top = scroll.min(paragraph.line_count(body.width.max(1)).saturating_sub(usize::from(body.height)));
    frame.render_widget(paragraph.scroll((u16::try_from(top).unwrap_or(u16::MAX), 0)), body);
    if body.width > 0 && body.height > 0 {
        frame.set_cursor_position(Position::new(body.x, body.y));
    }
    draw_rule(frame, act_rule, BORDER);
    let id = app.inspect.unwrap_or_else(|| app.agent());
    let mut inspect_actions = vec![
        ("m", tr!("tui-action-im"), KeyCode::Char('m'), true),
        ("t", tr!("tui-action-offer"), KeyCode::Char('t'), false),
        ("T", tr!("tui-action-request"), KeyCode::Char('T'), false),
    ];
    if id != app.agent() {
        inspect_actions.push(("$", tr!("tui-action-pay"), KeyCode::Char('$'), false));
        inspect_actions.push(("w", tr!("tui-action-walk"), KeyCode::Char('w'), false));
    }
    draw_modal_actions(frame, actions, mouse, &inspect_actions);
}

fn draw_pay(frame: &mut Frame, app: &App, pay: &PayOverlay, mouse: &mut MouseMap) {
    let hint = match &pay.stage {
        PayStage::Edit => tr!("tui-pay-hint"),
        PayStage::Confirm(_) => tr!("tui-pay-confirm-hint"),
        PayStage::Sending { .. } => tr!("tui-close-hint"),
        PayStage::Sent { .. } | PayStage::Failed(_) => tr!("tui-pay-done-hint"),
    };
    let width = frame.area().width.saturating_sub(4).min(60);
    let height: u16 = match &pay.stage {
        PayStage::Edit => 15,
        PayStage::Confirm(_) => 11,
        PayStage::Sending { .. } => 8,
        PayStage::Sent { .. } | PayStage::Failed(_) => 11,
    }
    .min(frame.area().height.saturating_sub(2).max(5));
    let inner = overlay_block(frame, tr!("ui-pay-resident"), hint, width, height, mouse);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Recipient header line: full identity + online/nearby badge on the right.
    let name = app.world.chat_name(pay.to);
    let (display, user_paren, _) = split_speaker_name(&name);
    let status_badge = if let Some(friend) = app.friends.get(pay.to) {
        if friend.online {
            Some(("● ", tr!("tui-friend-state-online"), SUCCESS))
        } else {
            Some(("○ ", tr!("tui-friend-state-offline"), MUTED_DIM))
        }
    } else if app.world.radar().iter().any(|n| n.id == pay.to) {
        Some(("◎ ", tr!("tui-tab-radar"), TEAL))
    } else {
        None
    };

    let [header_area, header_rule, body, footer_rule, actions_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    let mut recipient_spans = vec![
        Span::styled("◈ ", Style::new().fg(VIOLET_LIGHT).bg(PANEL)),
        Span::styled(display.to_owned(), Style::new().fg(INK).bg(PANEL).add_modifier(Modifier::BOLD)),
    ];
    if !user_paren.is_empty() {
        recipient_spans.push(Span::styled(user_paren.to_owned(), Style::new().fg(MUTED).bg(PANEL)));
    }
    if let Some((dot, label, color)) = status_badge {
        let badge = Line::from(vec![
            Span::styled(dot, Style::new().fg(color).bg(PANEL)),
            Span::styled(label, Style::new().fg(if color == MUTED_DIM { MUTED_DIM } else { MUTED }).bg(PANEL)),
        ]);
        let badge_w = badge.width() as u16;
        if header_area.width > badge_w.saturating_add(12) {
            let [left_h, right_h] = Layout::horizontal([Constraint::Min(10), Constraint::Length(badge_w)]).areas(header_area);
            frame.render_widget(Paragraph::new(Line::from(recipient_spans)).style(Style::new().bg(PANEL)), left_h);
            frame.render_widget(Paragraph::new(badge).style(Style::new().bg(PANEL)), right_h);
        } else {
            frame.render_widget(
                Paragraph::new(Line::from(recipient_spans)).style(Style::new().bg(PANEL)),
                header_area,
            );
        }
    } else {
        frame.render_widget(
            Paragraph::new(Line::from(recipient_spans)).style(Style::new().bg(PANEL)),
            header_area,
        );
    }
    draw_rule(frame, header_rule, BORDER);
    draw_rule(frame, footer_rule, BORDER);

    match &pay.stage {
        PayStage::Edit => {
            let can_im = app.rlva.can_im(pay.to);
            let parsed = parse_pay_amount(&pay.amount);
            let affordable = parsed.is_some_and(|a| app.balance.is_some_and(|b| b >= a));

            let [amt_lbl, amt_field, chips_area, _gap, msg_lbl, msg_field, summary_area] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(1),
            ])
            .areas(body);

            let amt_focused = pay.field == PayField::Amount;
            let msg_focused = pay.field == PayField::Message && can_im;

            frame.render_widget(
                Paragraph::new(Line::styled(
                    tr!("ui-pay-terminal-amount"),
                    Style::new()
                        .fg(if amt_focused { VIOLET_PALE } else { MUTED })
                        .add_modifier(if amt_focused { Modifier::BOLD } else { Modifier::empty() }),
                ))
                .style(Style::new().bg(PANEL)),
                amt_lbl,
            );

            let field_style = Style::new().bg(FIELD).fg(INK);
            let amt_prefix = format!(" {} ❯ ", aurora_i18n::currency());
            let amt_prefix_w = Span::raw(&amt_prefix).width() as u16;
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        amt_prefix,
                        Style::new()
                            .fg(if amt_focused { AMBER } else { MUTED_DIM })
                            .bg(FIELD)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(pay.amount.clone(), field_style.add_modifier(Modifier::BOLD)),
                ]))
                .style(field_style),
                amt_field,
            );
            mouse.add(amt_field, Target::PayField(PayField::Amount));

            // Clickable quick-amount chips: L$ 1, L$ 5, L$ 10, L$ 20.
            let mut chip_x = chips_area.x;
            for quick in PAY_QUICK_AMOUNTS {
                let selected = parsed == Some(quick);
                let label = format!(" {} ", format_lindens(quick));
                let w = Span::raw(&label).width() as u16;
                let avail = chips_area.right().saturating_sub(chip_x);
                if avail == 0 || chips_area.height == 0 {
                    break;
                }
                let rect = Rect::new(chip_x, chips_area.y, w.min(avail), 1);
                let chip_style = if selected {
                    Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(INK).bg(RAISED)
                };
                frame.render_widget(Paragraph::new(Span::styled(label, chip_style)), rect);
                mouse.add(rect, Target::PayQuick(quick));
                chip_x = chip_x.saturating_add(w).saturating_add(1);
            }

            frame.render_widget(
                Paragraph::new(Line::styled(
                    tr!("ui-pay-classic-message"),
                    Style::new()
                        .fg(if msg_focused { VIOLET_PALE } else { MUTED })
                        .add_modifier(if msg_focused { Modifier::BOLD } else { Modifier::empty() }),
                ))
                .style(Style::new().bg(PANEL)),
                msg_lbl,
            );

            let msg_prefix = " ❯ ";
            let msg_prefix_w = Span::raw(msg_prefix).width() as u16;
            if can_im {
                let msg_span = if pay.message.is_empty() && !msg_focused {
                    Span::styled(tr!("ui-pay-message-hint"), Style::new().fg(MUTED_DIM).bg(FIELD))
                } else {
                    Span::styled(pay.message.clone(), field_style)
                };
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            msg_prefix,
                            Style::new()
                                .fg(if msg_focused { VIOLET_LIGHT } else { MUTED_DIM })
                                .bg(FIELD)
                                .add_modifier(Modifier::BOLD),
                        ),
                        msg_span,
                    ]))
                    .style(field_style),
                    msg_field,
                );
                mouse.add(msg_field, Target::PayField(PayField::Message));
            } else {
                frame.render_widget(
                    Paragraph::new(Line::styled(
                        format!(" {}", tr!("tui-pay-message-blocked")),
                        Style::new().fg(WARN).bg(FIELD),
                    ))
                    .style(Style::new().bg(FIELD)),
                    msg_field,
                );
            }

            // Place terminal cursor on the active input field.
            if amt_focused && amt_field.width > 0 && amt_field.height > 0 {
                let cx = amt_field
                    .x
                    .saturating_add(amt_prefix_w)
                    .saturating_add(Span::raw(&pay.amount).width() as u16)
                    .min(amt_field.right().saturating_sub(1));
                frame.set_cursor_position(Position::new(cx, amt_field.y));
            } else if msg_focused && msg_field.width > 0 && msg_field.height > 0 {
                let cx = msg_field
                    .x
                    .saturating_add(msg_prefix_w)
                    .saturating_add(Span::raw(&pay.message).width() as u16)
                    .min(msg_field.right().saturating_sub(1));
                frame.set_cursor_position(Position::new(cx, msg_field.y));
            }

            // Balance & after-payment summary.
            let summary_line = match (app.balance, parsed) {
                (Some(bal), Some(amt)) if bal >= amt => Line::from(vec![
                    Span::styled(format!("{} ", tr!("ui-pay-balance")), Style::new().fg(MUTED).bg(PANEL)),
                    Span::styled(format_lindens(bal), Style::new().fg(INK).bg(PANEL).add_modifier(Modifier::BOLD)),
                    Span::styled("  →  ", Style::new().fg(MUTED_DIM).bg(PANEL)),
                    Span::styled(format!("{} ", tr!("ui-pay-after")), Style::new().fg(MUTED).bg(PANEL)),
                    Span::styled(
                        format_lindens(bal - amt),
                        Style::new().fg(TEAL).bg(PANEL).add_modifier(Modifier::BOLD),
                    ),
                ]),
                (Some(bal), Some(amt)) => {
                    let missing = format_lindens(amt - bal);
                    Line::from(vec![
                        Span::styled(format!("{} ", tr!("ui-pay-balance")), Style::new().fg(MUTED).bg(PANEL)),
                        Span::styled(format_lindens(bal), Style::new().fg(INK).bg(PANEL).add_modifier(Modifier::BOLD)),
                        Span::styled("  ·  ", Style::new().fg(BORDER).bg(PANEL)),
                        Span::styled(
                            tr!("ui-pay-missing", amount = missing),
                            Style::new().fg(DANGER).bg(PANEL).add_modifier(Modifier::BOLD),
                        ),
                    ])
                }
                (Some(bal), None) => Line::from(vec![
                    Span::styled(format!("{} ", tr!("ui-pay-balance")), Style::new().fg(MUTED).bg(PANEL)),
                    Span::styled(format_lindens(bal), Style::new().fg(INK).bg(PANEL).add_modifier(Modifier::BOLD)),
                ]),
                (None, _) => Line::from(vec![Span::styled(
                    tr!("common-insufficient-or-unknown-balance"),
                    Style::new().fg(WARN).bg(PANEL),
                )]),
            };
            frame.render_widget(
                Paragraph::new(summary_line)
                    .style(Style::new().bg(PANEL))
                    .wrap(Wrap { trim: false }),
                summary_area,
            );

            let pay_label = match parsed {
                Some(amt) => tr!("ui-pay-amount", amount = format_lindens(amt)),
                None => tr!("tui-action-pay").to_owned(),
            };
            draw_modal_actions(
                frame,
                actions_area,
                mouse,
                &[
                    ("↵", pay_label.as_str(), KeyCode::Enter, affordable),
                    ("Esc", tr!("common-cancel"), KeyCode::Esc, false),
                ],
            );
        }
        PayStage::Confirm(amount) => {
            let formatted = format_lindens(*amount);
            let mut lines = vec![
                Line::raw(""),
                Line::styled(
                    tr!("ui-pay-confirm", amount = formatted.clone(), name = display.to_owned()),
                    Style::new().fg(INK).bg(PANEL).add_modifier(Modifier::BOLD),
                ),
            ];
            let trimmed = pay.message.trim();
            if !trimmed.is_empty() && app.rlva.can_im(pay.to) {
                lines.push(Line::from(vec![
                    Span::styled(format!("{} ", tr!("ui-pay-classic-message")), Style::new().fg(MUTED_DIM).bg(PANEL)),
                    Span::styled(trimmed.to_owned(), Style::new().fg(MUTED).bg(PANEL)),
                ]));
            }
            if let Some(bal) = app.balance {
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    Span::styled(format!("{} ", tr!("ui-pay-balance")), Style::new().fg(MUTED).bg(PANEL)),
                    Span::styled(format_lindens(bal), Style::new().fg(INK).bg(PANEL)),
                    Span::styled("  →  ", Style::new().fg(MUTED_DIM).bg(PANEL)),
                    Span::styled(
                        format_lindens(bal.saturating_sub(*amount)),
                        Style::new().fg(TEAL).bg(PANEL).add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
            frame.render_widget(Paragraph::new(lines).style(Style::new().bg(PANEL)).wrap(Wrap { trim: false }), body);
            let pay_label = tr!("ui-pay-amount", amount = formatted);
            draw_modal_actions(
                frame,
                actions_area,
                mouse,
                &[
                    ("y", pay_label.as_str(), KeyCode::Char('y'), true),
                    ("n", tr!("common-cancel"), KeyCode::Char('n'), false),
                ],
            );
        }
        PayStage::Sending { amount, .. } => {
            let lines = vec![
                Line::raw(""),
                Line::from(vec![
                    Span::styled("⋯ ", Style::new().fg(VIOLET_LIGHT).bg(PANEL).add_modifier(Modifier::BOLD)),
                    Span::styled(tr!("ui-pay-sending"), Style::new().fg(INK).bg(PANEL)),
                ]),
                Line::styled(format!("  {}", format_lindens(*amount)), Style::new().fg(AMBER).bg(PANEL)),
            ];
            frame.render_widget(Paragraph::new(lines).style(Style::new().bg(PANEL)).wrap(Wrap { trim: false }), body);
            draw_modal_actions(frame, actions_area, mouse, &[("Esc", tr!("common-close"), KeyCode::Esc, false)]);
        }
        PayStage::Sent { amount, balance } => {
            let mut lines = vec![
                Line::raw(""),
                Line::from(vec![
                    Span::styled("✓ ", Style::new().fg(SUCCESS).bg(PANEL).add_modifier(Modifier::BOLD)),
                    Span::styled(
                        tr!("ui-pay-sent", amount = format_lindens(*amount), name = display.to_owned()),
                        Style::new().fg(SUCCESS).bg(PANEL).add_modifier(Modifier::BOLD),
                    ),
                ]),
            ];
            let trimmed = pay.message.trim();
            if !trimmed.is_empty() && app.rlva.can_im(pay.to) {
                lines.push(Line::styled(format!("  {trimmed}"), Style::new().fg(MUTED).bg(PANEL)));
            }
            if let Some(bal) = balance.or(app.balance) {
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    tr!("ui-pay-new-balance", amount = format_lindens(bal)),
                    Style::new().fg(TEAL).bg(PANEL).add_modifier(Modifier::BOLD),
                ));
            }
            frame.render_widget(Paragraph::new(lines).style(Style::new().bg(PANEL)).wrap(Wrap { trim: false }), body);
            draw_modal_actions(
                frame,
                actions_area,
                mouse,
                &[
                    ("a", tr!("ui-pay-again"), KeyCode::Char('a'), false),
                    ("↵", tr!("common-close"), KeyCode::Enter, true),
                ],
            );
        }
        PayStage::Failed(reason) => {
            let mut lines = vec![
                Line::raw(""),
                Line::from(vec![
                    Span::styled("✕ ", Style::new().fg(DANGER).bg(PANEL).add_modifier(Modifier::BOLD)),
                    Span::styled(tr!("ui-pay-failed"), Style::new().fg(DANGER).bg(PANEL).add_modifier(Modifier::BOLD)),
                ]),
            ];
            if !reason.is_empty() && reason != tr!("ui-pay-failed") {
                lines.push(Line::raw(""));
                lines.push(Line::styled(reason.clone(), Style::new().fg(MUTED).bg(PANEL)));
            }
            frame.render_widget(Paragraph::new(lines).style(Style::new().bg(PANEL)).wrap(Wrap { trim: false }), body);
            draw_modal_actions(
                frame,
                actions_area,
                mouse,
                &[
                    ("a", tr!("ui-pay-again"), KeyCode::Char('a'), false),
                    ("Esc", tr!("common-close"), KeyCode::Esc, true),
                ],
            );
        }
    }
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
        let selected = pick == Some(Row::Sit(t.id));
        let spans = vec![
            Span::styled("◇ ", Style::new().fg(VIOLET_PALE)),
            Span::styled(
                t.label.clone(),
                Style::new()
                    .fg(INK)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
            Span::styled(format!(", {}", crate::world::describe(t.offset)), Style::new().fg(MUTED)),
        ];
        push_styled_row(&mut lines, &mut selected_row, spans, selected, hits, Row::Sit(t.id));
    }
    lines.push(Line::raw(""));
    lines.push(header(tr!("tui-go-people")));
    if app.walking() {
        lines.push(Line::styled(tr!("tui-walk-active"), Style::new().fg(TEAL)));
    }
    let people = app.go_people();
    if people.is_empty() {
        lines.push(Line::styled(tr!("tui-radar-empty"), dim()));
    }
    for n in &people {
        let selected = pick == Some(Row::Person(n.id));
        let spans = vec![
            Span::styled("◎ ", Style::new().fg(TEAL)),
            Span::styled(
                n.name.clone(),
                Style::new()
                    .fg(INK)
                    .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
            Span::styled(format!(", {}", place(n)), Style::new().fg(MUTED)),
        ];
        push_styled_row(&mut lines, &mut selected_row, spans, selected, hits, Row::Person(n.id));
    }
    lines.push(Line::raw(""));
    lines.push(header(tr!("tui-go-ao")));
    lines.push(Line::styled(
        tr!("tui-ao-state", enabled = on_off(app.ao.enabled), sits = on_off(app.ao.sits)),
        Style::new().fg(MUTED),
    ));
    if let Some((set, anim)) = app.ao.status() {
        lines.push(Line::styled(tr!("tui-status-ao", set = set, anim = anim), Style::new().fg(TEAL)));
    }
    if let Some(cycle) = app.ao.cycle() {
        let mode = if !cycle.cycle {
            tr!("ao-cycle-off").to_owned()
        } else if cycle.seconds > 0.0 {
            tr!("ao-switches-every", time = tr!("ao-stop-seconds", count = f64::from(cycle.seconds)))
        } else {
            tr!("tui-ao-cycle-entry").to_owned()
        };
        lines.push(Line::styled(tr!("tui-ao-cycle-status", mode = mode), Style::new().fg(MUTED)));
    }
    if app.ao.sets.is_empty() {
        lines.push(Line::styled(tr!("tui-ao-none"), dim()));
    }
    for (i, set) in app.ao.sets.iter().enumerate() {
        let active = i == app.ao.selected;
        let selected = pick == Some(Row::AoSet(i));
        let text = if active {
            tr!("tui-ao-set-active", name = set.name.clone())
        } else {
            set.name.clone()
        };
        let spans = vec![
            Span::styled(
                if active { "● " } else { "○ " },
                Style::new().fg(if active { TEAL } else { MUTED_DIM }),
            ),
            Span::styled(
                text,
                Style::new()
                    .fg(if active || selected { INK } else { MUTED })
                    .add_modifier(if active || selected { Modifier::BOLD } else { Modifier::empty() }),
            ),
        ];
        push_styled_row(&mut lines, &mut selected_row, spans, selected, hits, Row::AoSet(i));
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
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(VIOLET).bg(PANEL))
        .style(Style::new().bg(PANEL).fg(INK))
        .padding(Padding::horizontal(1))
        .title(Span::styled(
            format!(" {title} "),
            Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Span::styled(format!(" {hint} "), Style::new().fg(MUTED).bg(PANEL)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if area.width >= 6 && area.height > 0 {
        let close = Rect::new(area.right() - 4, area.y, 3, 1);
        frame.render_widget(
            Paragraph::new(" × ").style(Style::new().fg(MUTED).bg(RAISED).add_modifier(Modifier::BOLD)),
            close,
        );
        mouse.add(close, Target::Key(KeyCode::Esc));
    }
    inner
}

fn draw_dialog(frame: &mut Frame, app: &App, id: u64, text: &str, mouse: &mut MouseMap) {
    let Some((index, prompt)) = app.dialogs.items.iter().enumerate().find(|(_, p)| p.id == id) else {
        return;
    };
    let lines: Vec<Line> = prompt
        .body
        .lines()
        .map(|l| Line::styled(l.to_owned(), Style::new().fg(INK)))
        .collect();
    let hint = match &prompt.kind {
        Kind::Menu { buttons, .. } if dialogs::yes_no(buttons).is_some() => tr!("tui-yes-no-menu-hint"),
        Kind::Menu { .. } => tr!("tui-menu-default-hint"),
        Kind::TextBox { .. } => tr!("tui-textbox-hint"),
        Kind::Url { .. } => tr!("tui-url-default-hint"),
        _ => tr!("tui-prompt-default-hint"),
    };
    let title = format!("{} ({}/{})", prompt.title, index + 1, app.dialogs.len());
    let width = frame.area().width.saturating_sub(4).min(72);
    let paragraph = Paragraph::new(lines)
        .style(Style::new().bg(PANEL).fg(INK))
        .wrap(Wrap { trim: false });
    let body_height = paragraph.line_count(width.saturating_sub(4).max(1));
    let controls_height = match &prompt.kind {
        Kind::Menu { buttons, .. } => buttons.len().div_ceil(3) as u16,
        Kind::TextBox { .. } => 2,
        Kind::Url { .. } => 2,
        _ => 1,
    };
    let height = (body_height as u16).saturating_add(controls_height).saturating_add(5);
    let inner = overlay_block(frame, &title, hint, width, height, mouse);
    let [body, rule, controls] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1), Constraint::Length(controls_height)]).areas(inner);
    frame.render_widget(paragraph, body);
    draw_rule(frame, rule, BORDER);
    match &prompt.kind {
        Kind::Menu { buttons, .. } => {
            for (y, row) in dialogs::menu_rows(buttons.len()).into_iter().enumerate() {
                let cols = Layout::horizontal([Constraint::Ratio(1, 3); 3])
                    .spacing(1)
                    .split(Rect::new(controls.x, controls.y + y as u16, controls.width, 1).intersection(controls));
                for (col, i) in row.into_iter().enumerate() {
                    let hk = dialogs::hotkey(i);
                    let default = dialogs::yes_no(buttons).map_or(0, |(yes, _)| yes) == i;
                    let lbl = truncate_display(&buttons[i], usize::from(cols[col].width).saturating_sub(5));
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled(
                                format!(" {hk} "),
                                Style::new().fg(ON_ACCENT).bg(VIOLET).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(" {lbl} "),
                                Style::new()
                                    .fg(if default { ON_ACCENT } else { INK })
                                    .bg(if default { VIOLET } else { RAISED }),
                            ),
                        ]))
                        .style(Style::new().bg(RAISED)),
                        cols[col],
                    );
                    mouse.add(cols[col], Target::Key(KeyCode::Char(hk)));
                }
            }
        }
        Kind::TextBox { .. } => {
            let [input, send] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(controls);
            let field_style = Style::new().bg(FIELD).fg(INK);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("❯ ", Style::new().fg(VIOLET_LIGHT).bg(FIELD).add_modifier(Modifier::BOLD)),
                    Span::styled(text.to_owned(), field_style),
                ]))
                .style(field_style),
                input,
            );
            frame.set_cursor_position(Position::new(
                (input.x + 2 + Span::raw(text).width() as u16).min(input.right().saturating_sub(1)),
                input.y,
            ));
            draw_modal_actions(frame, send, mouse, &[("↵", tr!("tui-action-send"), KeyCode::Enter, true)]);
        }
        Kind::Url { .. } => draw_modal_actions(
            frame,
            controls,
            mouse,
            &[
                ("↵/y", tr!("tui-url-open"), KeyCode::Char('y'), true),
                ("c", tr!("tui-url-copy"), KeyCode::Char('c'), false),
                ("Esc/n", tr!("tui-no"), KeyCode::Char('n'), false),
            ],
        ),
        _ => draw_modal_actions(
            frame,
            controls,
            mouse,
            &[
                ("↵/y", tr!("tui-yes"), KeyCode::Char('y'), true),
                ("Esc/n", tr!("tui-no"), KeyCode::Char('n'), false),
            ],
        ),
    }
}

fn draw_palette(frame: &mut Frame, query: &str, selected: usize, matches: &[crate::app::Entry], mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(4).min(72);
    let height = frame.area().height.saturating_sub(4).min(20);
    let inner = overlay_block(frame, tr!("tui-palette"), tr!("tui-palette-hint"), width, height, mouse);
    let [input, rule, list] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let field_style = Style::new().bg(FIELD).fg(INK);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("❯ ", Style::new().fg(VIOLET_LIGHT).bg(FIELD).add_modifier(Modifier::BOLD)),
            Span::styled(query.to_owned(), field_style),
        ]))
        .style(field_style),
        input,
    );
    frame.set_cursor_position(Position::new(
        (input.x + 2 + Span::raw(query).width() as u16).min(input.right().saturating_sub(1)),
        input.y,
    ));
    draw_rule(frame, rule, BORDER);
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
            if i == selected {
                Line::from(vec![
                    Span::styled("▎", Style::new().fg(VIOLET).bg(RAISED)),
                    Span::styled(format!(" {:<10}", e.kind), Style::new().fg(VIOLET_PALE).bg(RAISED)),
                    Span::styled(e.label.clone(), Style::new().fg(INK).bg(RAISED).add_modifier(Modifier::BOLD)),
                    Span::styled(palette_hint(&e.hint), Style::new().fg(MUTED).bg(RAISED)),
                ])
                .style(Style::new().bg(RAISED))
            } else {
                Line::from(vec![
                    Span::styled(" ", Style::new().bg(PANEL)),
                    Span::styled(format!(" {:<10}", e.kind), Style::new().fg(MUTED_DIM).bg(PANEL)),
                    Span::styled(e.label.clone(), Style::new().fg(INK).bg(PANEL)),
                    Span::styled(palette_hint(&e.hint), Style::new().fg(MUTED_DIM).bg(PANEL)),
                ])
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).style(Style::new().bg(PANEL)), list);
}

fn palette_hint(hint: &str) -> String {
    if hint.is_empty() { String::new() } else { format!("  {hint}") }
}

fn draw_text_overlay(frame: &mut Frame, title: &str, lines: Vec<Line>, scroll: usize, hint: &str, mouse: &mut MouseMap) {
    let width = frame.area().width.saturating_sub(2).min(84);
    let height = frame.area().height.saturating_sub(2);
    let inner = overlay_block(frame, title, hint, width, height, mouse);
    let text = Text::from(lines);
    frame.render_widget(
        Paragraph::new(text)
            .style(Style::new().bg(PANEL).fg(INK))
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

    #[test]
    fn tui_walk_actions_are_clickable_and_cancelable() {
        use uuid::Uuid;
        let now = Instant::now();
        let mut app = app();
        let person = Uuid::from_u128(99);
        app.world.seen(
            app.world.region,
            &[crate::world::Seen {
                full_id: person,
                local_id: 99,
                avatar: true,
                position: glam::Vec3::new(10.0, 0.0, 0.0),
                ..Default::default()
            }],
        );
        app.tab = Tab::Go;
        app.pick = Some(Row::Person(person));
        let mut mouse = MouseMap::default();
        render_mouse(&app, &mut mouse, 100, 30);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Act(PersonAct::Walk),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(app.walking());
        render_mouse(&app, &mut mouse, 100, 30);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Cmd(Cmd::Stop),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(!app.walking());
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
    fn tui_transcript_renders_multiline_chat_with_blank_lines() {
        let mut app = app();
        app.on_net(
            aurora_net::NetEvent::Chat(aurora_net::ChatMessage {
                region: Some(app.world.region),
                from_name: "Test Resident".into(),
                source_id: uuid::Uuid::from_u128(123),
                owner_id: uuid::Uuid::from_u128(123),
                source_type: aurora_net::ChatSourceType::Agent,
                chat_type: aurora_net::ChatType::Normal,
                position: glam::Vec3::ZERO,
                message: "first\r\nsecond\n\nfourth".into(),
            }),
            Instant::now(),
        );
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 10)).expect("test backend");
        terminal.draw(|frame| draw_transcript(frame, &app, frame.area())).expect("draw");
        let buffer = terminal.backend().buffer();
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(1).contains("Test: first"));
        assert!(row(2).contains("second"));
        assert!(row(3).trim().is_empty());
        assert!(row(4).contains("fourth"));
    }

    #[test]
    fn tui_mouse_switches_buffers_scrolls_and_sends() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        let index = app.world.buffer(BufferKind::Im(uuid::Uuid::from_u128(77)), || "Friend".into());
        app.input = "local draft".into();
        app.cursor = app.input.len();
        render_mouse(&app, &mut mouse, 120, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Buffer(index),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.current, index);
        assert!(app.input.is_empty());
        app.input = "IM draft".into();
        app.cursor = app.input.len();
        render_mouse(&app, &mut mouse, 120, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Buffer(0),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.input, "local draft");
        render_mouse(&app, &mut mouse, 120, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Buffer(index),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.input, "IM draft");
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
    fn tui_composer_expands_and_keeps_each_visible_row_clickable() {
        let mut app = app();
        app.input = "one\ntwo\nthree\nfour".into();
        app.cursor = app.input.len();
        let mut mouse = MouseMap::default();
        render_mouse(&app, &mut mouse, 80, 24);
        let inputs: Vec<_> = mouse
            .targets
            .iter()
            .filter(|(_, target)| matches!(target, Target::Input { .. }))
            .collect();
        assert_eq!(inputs.len(), 4);
        let out = screen(80, 24, &app);
        assert!(out.contains("one") && out.contains("four"), "{out}");
        for (width, height) in [(1, 1), (12, 5), (30, 12)] {
            render_mouse(&app, &mut mouse, width, height);
        }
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
    fn tui_mouse_opens_only_the_accepted_url() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        let url = "https://example.invalid/";
        let id = app
            .dialogs
            .push("Link".into(), format!("Visit\n{url}"), Kind::Url { url: url.into() });
        app.overlay = Overlay::Dialog { id, text: String::new() };
        render_mouse(&app, &mut mouse, 40, 24);
        assert!(mouse.targets.iter().any(|(_, target)| *target == Target::Key(KeyCode::Char('c'))));
        assert!(mouse.targets.iter().any(|(_, target)| *target == Target::Key(KeyCode::Char('n'))));
        render_mouse(&app, &mut mouse, 80, 24);
        assert!(app.open_urls.is_empty());
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Char('c')),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.copy_urls, [url]);
        assert!(app.open_urls.is_empty());
        assert!(matches!(app.overlay, Overlay::Dialog { id: current, .. } if current == id));
        render_mouse(&app, &mut mouse, 80, 24);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Char('y')),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.open_urls, [url]);
        assert!(app.dialogs.is_empty());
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
    fn tui_mouse_inspect_is_modal_and_returns_to_selected_friend() {
        let mut app = app();
        let mut mouse = MouseMap::default();
        let now = Instant::now();
        let friend = uuid::Uuid::from_u128(77);
        app.friends.form(friend);
        app.world.set_legacy_name(friend, "Test", "Resident");
        app.tab = Tab::Friends;
        app.sidebar = true;
        app.focus = Focus::Sidebar;
        app.mode = Mode::Normal;
        app.pick = Some(Row::Friend(friend));
        render_mouse(&app, &mut mouse, 120, 40);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Act(PersonAct::Inspect),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.overlay, Overlay::Inspect { scroll: 0 });
        let text = screen(120, 40, &app);
        assert!(text.contains(&friend.to_string()), "{text}");
        assert!(text.contains(tr!("tui-inspect-no-titler")), "{text}");
        render_mouse(&app, &mut mouse, 120, 40);
        assert!(
            !mouse
                .targets
                .iter()
                .any(|(_, t)| matches!(t, Target::Row(_) | Target::Tab(_) | Target::Send))
        );
        mouse_event(&mut mouse, &mut app, Target::Sidebar, MouseEventKind::ScrollDown, now);
        assert_eq!(app.overlay, Overlay::Inspect { scroll: 1 });
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Esc),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.tab, Tab::Friends);
        assert_eq!(app.pick, Some(Row::Friend(friend)));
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
    fn tui_navigation_hints_follow_focus_and_work_without_the_chat_rail() {
        let now = Instant::now();
        let mut app = app();
        let friend = uuid::Uuid::from_u128(77);
        app.friends.form(friend);
        app.world.set_legacy_name(friend, "Bob", "Resident");
        app.sidebar = true;
        app.tab = Tab::Friends;
        app.input = "a draft".into();
        let unfocused = screen(80, 24, &app);
        assert!(unfocused.contains("F5/F6") && unfocused.contains("F3"), "{unfocused}");
        assert!(
            unfocused.contains("/radar") && unfocused.contains("/friends") && unfocused.contains("/go"),
            "{unfocused}"
        );
        assert!(unfocused.contains(tr!("tui-sidebar-focus-hint")), "{unfocused}");

        app.on_key(KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE), now);
        let focused = screen(80, 24, &app);
        assert!(focused.contains("Enter actions"), "{focused}");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
        assert!(matches!(app.overlay, Overlay::Actions { target, .. } if target == friend));
        let menu = screen(80, 24, &app);
        assert!(
            menu.contains(tr!("tui-action-walk")) && menu.contains(tr!("tui-tab-inspect")),
            "{menu}"
        );
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), now);
        app.on_key(KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE), now);
        assert_eq!(app.current, 1);
        assert!(app.input.is_empty());
        app.on_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE), now);
        assert_eq!(app.input, "a draft");

        let mut vim = App::new(&crate::login::offline(), crate::config::Config::default(), false, now);
        vim.config.keys = Keymap::Vim;
        vim.show_tab(Tab::Friends);
        let text = screen(80, 24, &vim);
        assert!(text.contains("Enter open") && !text.contains("Enter actions"), "{text}");
        let narrow = screen(30, 12, &app);
        assert!(narrow.contains("F5/F6"), "{narrow}");
    }

    #[test]
    fn tui_sidebar_commands_remain_clickable_in_both_keymaps() {
        let now = Instant::now();
        for keys in [Keymap::Chat, Keymap::Vim] {
            let mut app = app();
            app.config.keys = keys;
            let friend = uuid::Uuid::from_u128(77);
            app.friends.form(friend);
            app.world.set_legacy_name(friend, "Bob", "Resident");
            app.show_tab(Tab::Friends);
            let mut mouse = MouseMap::default();
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).expect("test backend");
            terminal.draw(|frame| draw_with_mouse(frame, &app, &mut mouse)).expect("draw");
            let buffer = terminal.backend().buffer();
            for tab in [Tab::Radar, Tab::Friends, Tab::Go] {
                let rect = mouse.targets.iter().find(|(_, target)| *target == Target::Tab(tab)).expect("tab").0;
                let slash = &buffer[(rect.x + 1, rect.y)];
                let name = &buffer[(rect.x + 2, rect.y)];
                assert_eq!(slash.symbol(), "/");
                assert_ne!(slash.fg, name.fg);
            }
            let out = screen(80, 24, &app);
            for label in [
                "/radar",
                "/friends",
                "/go",
                "/walk",
                "/who",
                "/im",
                "/pay",
                "/tpoffer",
                "/tprequest",
            ] {
                assert!(out.contains(label), "{label}: {out}");
            }
            mouse_event(
                &mut mouse,
                &mut app,
                Target::Act(PersonAct::Inspect),
                MouseEventKind::Down(MouseButton::Left),
                now,
            );
            assert!(matches!(app.overlay, Overlay::Inspect { .. }));
            assert_eq!(app.inspect, Some(friend));
            app.overlay = Overlay::None;
            render_mouse(&app, &mut mouse, 80, 24);
            mouse_event(
                &mut mouse,
                &mut app,
                Target::Tab(Tab::Go),
                MouseEventKind::Down(MouseButton::Left),
                now,
            );
            let out = screen(80, 24, &app);
            for label in ["/walk", "/stop", "/ao", "/ao sits", "/ao cycle", "/ao prev", "/ao next"] {
                assert!(out.contains(label), "{label}: {out}");
            }
            render_mouse(&app, &mut mouse, 80, 24);
            for arg in ["", "sits", "cycle", "prev", "next"] {
                assert!(mouse.targets.iter().any(|(_, target)| *target == Target::Ao(arg)), "{arg}: {out}");
            }
        }
    }

    #[test]
    fn tui_sidebar_divider_and_buttons_fit_the_bottom_of_the_list() {
        for keys in [Keymap::Chat, Keymap::Vim] {
            for tab in [Tab::Friends, Tab::Go] {
                for (width, height) in [(80, 24), (120, 40)] {
                    let mut app = app();
                    app.config.keys = keys;
                    app.sidebar = true;
                    app.tab = tab;
                    let mut mouse = MouseMap::default();
                    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).expect("test backend");
                    terminal.draw(|frame| draw_with_mouse(frame, &app, &mut mouse)).expect("draw");
                    let sidebar = mouse.targets.iter().find(|(_, t)| *t == Target::Sidebar).expect("sidebar").0;
                    let last = if tab == Tab::Go {
                        Target::Ao("next")
                    } else {
                        Target::Act(PersonAct::RequestTp)
                    };
                    let button = mouse.targets.iter().find(|(_, t)| *t == last).expect("last button").0;
                    assert_eq!(button.bottom(), sidebar.bottom());
                    let buffer = terminal.backend().buffer();
                    let hint = tr!("tui-sidebar-focus-hint");
                    let hint_y = (sidebar.y..sidebar.bottom())
                        .find(|&y| {
                            let line: String = (sidebar.x..sidebar.right()).map(|x| buffer[(x, y)].symbol()).collect();
                            line.contains(hint)
                        })
                        .expect("focus hint");
                    assert!(hint_y > sidebar.y);
                    assert_eq!(buffer[(sidebar.x + 1, hint_y - 1)].symbol(), "─");
                }
            }
        }
    }

    #[test]
    fn tui_speaker_split_and_truncation() {
        assert_eq!(
            split_speaker_name("Goddess Sublime (xrelaxationx)"),
            ("Goddess Sublime", " (xrelaxationx)", "")
        );
        assert_eq!(
            split_speaker_name("Öℓєтнєα вυттєявυη (olethea.rabbit) whispers"),
            ("Öℓєтнєα вυттєявυη", " (olethea.rabbit)", " whispers")
        );
        assert_eq!(split_speaker_name("Danika Fireheart"), ("Danika Fireheart", "", ""));
        assert_eq!(split_speaker_name("Object (two words)"), ("Object (two words)", "", ""));
        assert_eq!(truncate_display("Local", 10), "Local");
        assert_eq!(truncate_display("! The 305 ! - Roleplay Community", 15), "! The 305 ! - …");
        assert_eq!(truncate_display("日本語テスト", 5), "日本…");
        assert_eq!(truncate_display("abc", 1), "…");
        assert_eq!(truncate_display("abc", 0), "");
    }

    #[test]
    fn tui_renders_aurora_layout_and_friends_sections() {
        let now = Instant::now();
        let mut app = app();
        let alice = uuid::Uuid::from_u128(10);
        let bob = uuid::Uuid::from_u128(11);
        app.friends.form(alice);
        app.friends.form(bob);
        app.friends.set_online(&[alice], true);
        app.world.set_legacy_name(alice, "Alice", "Online");
        app.world.set_legacy_name(bob, "Bob", "Offline");
        app.tab = Tab::Friends;
        app.sidebar = true;
        let out = screen(130, 30, &app);
        assert!(out.contains("SLT"), "{out}");
        assert!(out.contains(&tr!("tui-friends-online", count = 1)), "{out}");
        assert!(out.contains(&tr!("tui-friends-offline", count = 1)), "{out}");
        assert!(out.contains("Alice Online"), "{out}");
        assert!(out.contains("Bob Offline"), "{out}");
        let _ = now;
    }

    #[test]
    fn tui_go_shows_ao_details_and_clickable_controls_but_header_stays_compact() {
        use crate::ao::{Cycle, Set, Slot, State};
        use std::collections::HashMap;
        use uuid::Uuid;

        let mut app = app();
        let now = Instant::now();
        let animation = Uuid::from_u128(100);
        app.ao.enabled = true;
        app.ao.set_sets(vec![Set {
            id: Uuid::from_u128(10),
            name: "Test AO".into(),
            sits: true,
            default: true,
            states: HashMap::from([(
                State::Standing,
                Slot {
                    cycle: Cycle::parse(&["CY"]),
                    anims: vec![("Stand A".into(), animation), ("Stand B".into(), Uuid::from_u128(101))],
                },
            )]),
        }]);
        app.ao.update(now, Some(&[State::Standing.motion()]));
        app.ao.update(now, Some(&[Uuid::from_u128(101)]));
        app.tab = Tab::Go;
        app.sidebar = true;
        app.focus = Focus::Sidebar;
        app.mode = Mode::Normal;
        for (width, height) in [(80, 24), (120, 40)] {
            let text = screen(width, height, &app);
            let header = text.lines().next().expect("header");
            assert!(header.contains(tr!("tui-status-ao-on")), "{text}");
            assert!(!header.contains("Test AO") && !header.contains("Stand B"), "{text}");
            assert!(text.contains("Stand B") && text.contains(tr!("tui-ao-cycle-entry")), "{text}");
            let mut mouse = MouseMap::default();
            render_mouse(&app, &mut mouse, width, height);
            for arg in ["", "sits", "cycle", "prev", "next"] {
                assert!(mouse.targets.iter().any(|(_, target)| *target == Target::Ao(arg)), "{arg}: {text}");
            }
        }
        let mut mouse = MouseMap::default();
        render_mouse(&app, &mut mouse, 120, 40);
        mouse_event(&mut mouse, &mut app, Target::Ao(""), MouseEventKind::Down(MouseButton::Left), now);
        assert!(!app.ao.enabled);
        assert!(
            screen(120, 40, &app)
                .lines()
                .next()
                .expect("header")
                .contains(tr!("tui-status-ao-off"))
        );
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Ao("sits"),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(!app.ao.sits);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Ao("cycle"),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(!app.ao.cycle().expect("cycle").cycle);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Ao("cycle"),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert_eq!(app.ao.cycle().expect("cycle").seconds, 30.0);
    }

    #[test]
    fn tui_renders_small_and_large_panes() {
        let now = std::time::Instant::now();
        let login = crate::login::offline();
        let mut app = crate::app::App::new(&login, crate::config::Config::default(), false, now);
        app.offline = true;
        app.on_paste(&"word ".repeat(300), now);
        let small = screen(80, 24, &app);
        assert!(!small.contains(tr!("tui-insert")), "the modeless keymap shows no mode: {small}");
        let vim = crate::config::Config {
            keys: Keymap::Vim,
            ..Default::default()
        };
        let vim_app = crate::app::App::new(&login, vim, false, now);
        assert!(screen(80, 24, &vim_app).contains(tr!("tui-insert")));
        assert!(!small.contains("1500B") && !small.contains("parts"), "{small}");
        let large = screen(120, 40, &app);
        assert!(large.contains(tr!("tui-buffer-local")), "{large}");

        let friend = uuid::Uuid::from_u128(7);
        app.friends.form(friend);
        app.friends.set_online(&[friend], true);
        app.sidebar = true;
        for (tab, expect) in [
            (Tab::Radar, tr!("tui-radar-empty").to_owned()),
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
        app.inspect = Some(friend);
        app.overlay = Overlay::Inspect { scroll: 0 };
        for (width, height) in [(1, 1), (20, 8), (80, 24), (120, 40)] {
            render_mouse(&app, &mut MouseMap::default(), width, height);
        }
    }

    #[test]
    fn tui_header_balance_and_pay_modal_render_and_respond_to_mouse() {
        let mut app = app();
        let now = Instant::now();
        let friend = uuid::Uuid::from_u128(91);
        app.friends.form(friend);
        app.friends.set_online(&[friend], true);
        app.world.set_legacy_name(friend, "Alice", "Resident");
        app.on_net(aurora_net::NetEvent::Balance(1250), now);
        app.on_net(aurora_net::NetEvent::Balance(1300), now);
        app.tab = Tab::Friends;
        app.sidebar = true;
        app.focus = Focus::Sidebar;
        app.mode = Mode::Normal;
        app.pick = Some(Row::Friend(friend));

        let text = screen(120, 30, &app);
        let header = text.lines().next().expect("header");
        assert!(header.contains("L$ 1,300"), "{header}");
        assert!(header.contains("+50"), "{header}");
        assert!(header.contains("SLT"), "{header}");

        // Clicking the header balance requests an update; clicking `$ Pay` opens the modal.
        let mut mouse = MouseMap::default();
        render_mouse(&app, &mut mouse, 120, 30);
        app.out.clear();
        mouse_event(&mut mouse, &mut app, Target::Balance, MouseEventKind::Down(MouseButton::Left), now);
        assert!(app.out.iter().any(|c| matches!(c, aurora_net::NetCommand::RequestBalance)));

        mouse_event(
            &mut mouse,
            &mut app,
            Target::Act(PersonAct::Pay),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        assert!(matches!(app.overlay, Overlay::Pay(_)));

        // Click a quick-amount chip, verify preview, then confirm and verify receipt rendering.
        render_mouse(&app, &mut mouse, 100, 30);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::PayQuick(10),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        let modal = screen(100, 30, &app);
        assert!(modal.contains("Alice"), "{modal}");
        assert!(modal.contains("L$ 1,300"), "{modal}");
        assert!(modal.contains("L$ 1,290"), "{modal}");
        for (width, height) in [(1, 1), (20, 8), (80, 24), (120, 40)] {
            render_mouse(&app, &mut MouseMap::default(), width, height);
        }

        render_mouse(&app, &mut mouse, 100, 30);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Enter),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        let confirm = screen(100, 30, &app);
        assert!(
            confirm.contains(&tr!("ui-pay-confirm", amount = "L$ 10", name = "Alice")),
            "{confirm}"
        );

        render_mouse(&app, &mut mouse, 100, 30);
        mouse_event(
            &mut mouse,
            &mut app,
            Target::Key(KeyCode::Char('y')),
            MouseEventKind::Down(MouseButton::Left),
            now,
        );
        let sending = screen(100, 30, &app);
        assert!(sending.contains(tr!("ui-pay-sending")), "{sending}");

        app.on_net(aurora_net::NetEvent::Balance(1290), now);
        let sent = screen(100, 30, &app);
        assert!(sent.contains(&tr!("ui-pay-sent", amount = "L$ 10", name = "Alice")), "{sent}");
        assert!(sent.contains(&tr!("ui-pay-new-balance", amount = "L$ 1,290")), "{sent}");
    }
}
