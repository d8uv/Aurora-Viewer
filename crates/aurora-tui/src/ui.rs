//! Drawing: a pure function of `App`, called only when something changed.
//! Fits an 80x24 pane: the buffer rail folds away under 100 columns and the
//! sidebar takes at most half the width.

use crate::app::{App, Focus, Mode, Overlay, Row, Tab};
use crate::dialogs::{self, Kind};
use crate::world::{Band, BufferKind, Line as ChatLine, LineKind};
use aurora_i18n::tr;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

const RAIL_MIN_WIDTH: u16 = 100;
const RAIL_WIDTH: u16 = 20;
const SIDEBAR_WIDTH: u16 = 34;
const COMPOSER_ROWS: usize = 2;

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
        draw_rail(frame, app, rail);
        center = rest;
    }
    if app.sidebar {
        let width = SIDEBAR_WIDTH.min(center.width / 2);
        let [chat, side] = Layout::horizontal([Constraint::Min(10), Constraint::Length(width)]).areas(center);
        draw_sidebar(frame, app, side);
        center = chat;
    }
    draw_transcript(frame, app, center);
    draw_typing(frame, app, typing);
    draw_composer(frame, app, composer);
    match &app.overlay {
        Overlay::None => {}
        Overlay::Dialog { id, text } => draw_dialog(frame, app, *id, text),
        Overlay::Palette { query, selected, filter } => {
            let matches = app.palette_matches(query, *filter);
            draw_palette(frame, query, *selected, &matches);
        }
        Overlay::Notecard { title, text, scroll } => {
            let lines: Vec<Line> = text.lines().map(|l| Line::raw(l.to_owned())).collect();
            draw_text_overlay(frame, title, lines, *scroll, tr!("tui-notecard-hint"));
        }
        Overlay::Help => {
            let lines: Vec<Line> = tr!("tui-keys").lines().map(|l| Line::raw(l.to_owned())).collect();
            draw_text_overlay(frame, tr!("tui-help-title"), lines, 0, tr!("tui-close-hint"));
        }
    }
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let w = &app.world;
    let p = w.self_position();
    let mut spans = vec![
        Span::styled(w.name_of(app.agent()), Style::new().add_modifier(Modifier::BOLD)),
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
        Paragraph::new(Line::from(spans)).style(Style::new().add_modifier(Modifier::REVERSED)),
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

fn draw_rail(frame: &mut Frame, app: &App, area: Rect) {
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
            Line::styled(format!("{number}{}{}", buffer_marker(b), b.title), style)
        })
        .collect();
    let block = Block::new().borders(Borders::RIGHT).border_style(dim());
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn chat_line(line: &ChatLine) -> Line<'static> {
    let time = Span::styled(format!("{} ", line.time), dim());
    let (body, style) = match line.kind {
        LineKind::System => (line.text.clone(), dim()),
        LineKind::Emote => (format!("{} {}", line.who, line.text), Style::new().add_modifier(Modifier::ITALIC)),
        LineKind::Own => (format!("{}: {}", line.who, line.text), Style::new().fg(Color::Cyan)),
        LineKind::Object => (format!("{}: {}", line.who, line.text), Style::new().fg(Color::Green)),
        LineKind::OwnerSay => (format!("{}: {}", line.who, line.text), Style::new().fg(Color::Yellow)),
        LineKind::Say => (format!("{}: {}", line.who, line.text), Style::new()),
    };
    let style = if line.mention {
        style.fg(Color::Magenta).add_modifier(Modifier::BOLD)
    } else {
        style
    };
    Line::from(vec![time, Span::styled(body, style)])
}

fn draw_transcript(frame: &mut Frame, app: &App, area: Rect) {
    let Some(buffer) = app.world.buffers.get(app.current) else {
        return;
    };
    let title = match &app.search {
        Some(q) => tr!("tui-search", title = buffer.title.clone(), query = q.clone()),
        None => buffer.title.clone(),
    };
    let block = Block::new().title(Span::styled(title, Style::new().add_modifier(Modifier::BOLD)));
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

fn draw_composer(frame: &mut Frame, app: &App, area: Rect) {
    let [head, input] = Layout::vertical([Constraint::Length(1), Constraint::Length(COMPOSER_ROWS as u16)]).areas(area);
    let (mode, mode_style) = match app.mode {
        Mode::Insert => (tr!("tui-insert"), Style::new().fg(Color::Black).bg(Color::Green)),
        Mode::Normal => (tr!("tui-normal"), Style::new().fg(Color::Black).bg(Color::Blue)),
    };
    let mut spans = vec![
        Span::styled(format!(" {mode} "), mode_style.add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(app.world.buffers[app.current].title.clone(), dim()),
    ];
    if let Some((bytes, parts)) = app.badge() {
        let style = if parts > 1 { Style::new().fg(Color::Yellow) } else { dim() };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!("[{}]", tr!("tui-composer", bytes = bytes as i64, parts = parts as i64)),
            style,
        ));
    }
    if !app.dialogs.is_empty() && app.overlay == Overlay::None {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(tr!("tui-dialog-waiting", count = app.dialogs.len() as i64), accent()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), head);
    let width = usize::from(input.width.saturating_sub(2));
    let (rows, row, col) = wrap_input(&app.input, app.cursor, width);
    let first = row.saturating_sub(COMPOSER_ROWS - 1);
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

fn draw_sidebar(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == Focus::Sidebar;
    let tabs: Vec<Span> = [
        (Tab::Radar, tr!("tui-tab-radar")),
        (Tab::Inspect, tr!("tui-tab-inspect")),
        (Tab::Friends, tr!("tui-tab-friends")),
        (Tab::Go, tr!("tui-tab-go")),
    ]
    .into_iter()
    .map(|(tab, label)| {
        let style = if tab == app.tab {
            Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            dim()
        };
        Span::styled(format!(" {label} "), style)
    })
    .collect();
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(if focused { accent() } else { dim() })
        .title(Line::from(tabs));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = app.rows();
    let pick = app.picked(&rows).filter(|_| focused);
    let (lines, selected_row) = match app.tab {
        Tab::Radar => radar_lines(app, pick),
        Tab::Inspect => (inspect_lines(app), None),
        Tab::Friends => friends_lines(app, pick),
        Tab::Go => go_lines(app, pick),
    };
    // Rows wrap on a narrow pane: scroll by wrapped height, so the selected
    // row stays in view.
    let width = usize::from(inner.width.max(1));
    let heights: Vec<usize> = lines.iter().map(|l| l.width().max(1).div_ceil(width)).collect();
    let top = selected_row.map_or(0, |row| {
        let end: usize = heights[..=row.min(heights.len().saturating_sub(1))].iter().sum();
        end.saturating_sub(usize::from(inner.height))
    });
    // The terminal cursor sits on the selected row, where screen readers
    // and magnifiers follow it.
    if let Some(row) = selected_row.filter(|_| app.overlay == Overlay::None && inner.height > 0) {
        let y = heights[..row].iter().sum::<usize>().saturating_sub(top);
        let y = inner.y + u16::try_from(y).unwrap_or(0).min(inner.height - 1);
        frame.set_cursor_position(Position::new(inner.x, y));
    }
    let top = u16::try_from(top).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((top, 0)), inner);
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
fn push_row(lines: &mut Vec<Line<'static>>, selected_row: &mut Option<usize>, text: String, selected: bool) {
    if selected {
        *selected_row = Some(lines.len());
    }
    lines.push(Line::styled(text, selected_style(selected)));
}

fn radar_lines(app: &App, pick: Option<Row>) -> (Vec<Line<'static>>, Option<usize>) {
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
        push_row(&mut lines, &mut selected_row, text, pick == Some(Row::Avatar(n.id)));
    }
    (lines, selected_row)
}

fn friends_lines(app: &App, pick: Option<Row>) -> (Vec<Line<'static>>, Option<usize>) {
    if app.friends.is_empty() {
        return (vec![Line::styled(tr!("tui-friends-empty"), dim())], None);
    }
    let mut lines = Vec::new();
    let mut selected_row = None;
    for id in app.friends.sorted(|id| app.world.name_of(id)) {
        let online = app.friends.get(id).is_some_and(|f| f.online);
        let state = if online {
            tr!("tui-friend-state-online")
        } else {
            tr!("tui-friend-state-offline")
        };
        let text = format!("{}, {state}", app.world.name_of(id));
        push_row(&mut lines, &mut selected_row, text, pick == Some(Row::Friend(id)));
    }
    (lines, selected_row)
}

fn inspect_lines(app: &App) -> Vec<Line<'static>> {
    let me = app.agent();
    let id = app.inspect.unwrap_or(me);
    let w = &app.world;
    let mut lines = Vec::new();
    let (display, username) = w.names.get(&id).cloned().unwrap_or_else(|| (w.name_of(id), String::new()));
    lines.push(Line::styled(display, Style::new().add_modifier(Modifier::BOLD)));
    if !username.is_empty() {
        lines.push(Line::styled(username, dim()));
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

fn go_lines(app: &App, pick: Option<Row>) -> (Vec<Line<'static>>, Option<usize>) {
    let mut lines = Vec::new();
    let mut selected_row = None;
    lines.push(header(tr!("tui-sit-targets")));
    let targets = app.world.sit_targets(app.config.far);
    if targets.is_empty() {
        lines.push(Line::styled(tr!("tui-no-sit-targets"), dim()));
    }
    for t in &targets {
        let text = format!("{}, {}", t.label, crate::world::describe(t.offset));
        push_row(&mut lines, &mut selected_row, text, pick == Some(Row::Sit(t.id)));
    }
    lines.push(header(tr!("tui-go-people")));
    let people = app.go_people();
    if people.is_empty() {
        lines.push(Line::styled(tr!("tui-radar-empty"), dim()));
    }
    for n in &people {
        let text = format!("{}, {}", n.name, place(n));
        push_row(&mut lines, &mut selected_row, text, pick == Some(Row::Person(n.id)));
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
        push_row(&mut lines, &mut selected_row, text, pick == Some(Row::AoSet(i)));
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

fn overlay_block(frame: &mut Frame, title: &str, hint: &str, width: u16, height: u16) -> Rect {
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_style(accent())
        .title(Span::styled(format!(" {title} "), Style::new().add_modifier(Modifier::BOLD)))
        .title_bottom(Span::styled(format!(" {hint} "), dim()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}

fn draw_dialog(frame: &mut Frame, app: &App, id: u64, text: &str) {
    let Some((index, prompt)) = app.dialogs.items.iter().enumerate().find(|(_, p)| p.id == id) else {
        return;
    };
    let mut lines: Vec<Line> = prompt.body.lines().map(|l| Line::raw(l.to_owned())).collect();
    lines.push(Line::raw(""));
    let hint = match &prompt.kind {
        Kind::Menu { buttons, .. } => {
            for row in dialogs::menu_rows(buttons.len()) {
                let spans: Vec<Span> = row
                    .into_iter()
                    .flat_map(|i| {
                        [
                            Span::styled(format!("[{}]", dialogs::hotkey(i)), accent()),
                            Span::raw(format!(" {:<14}", buttons[i])),
                        ]
                    })
                    .collect();
                lines.push(Line::from(spans));
            }
            tr!("tui-menu-hint")
        }
        Kind::TextBox { .. } => {
            lines.push(Line::from(vec![Span::styled("> ", accent()), Span::raw(text.to_owned())]));
            tr!("tui-textbox-hint")
        }
        _ => tr!("tui-prompt-hint"),
    };
    let title = format!("{} ({}/{})", prompt.title, index + 1, app.dialogs.len());
    let width = frame.area().width.saturating_sub(4).min(70);
    let height = u16::try_from(lines.len() + 2).unwrap_or(u16::MAX).max(6);
    let inner = overlay_block(frame, &title, hint, width, height.saturating_add(4));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    if let Kind::TextBox { .. } = prompt.kind {
        let last = inner.bottom().saturating_sub(1);
        let x = inner.x + 2 + Span::raw(text).width() as u16;
        frame.set_cursor_position(Position::new(x.min(inner.right().saturating_sub(1)), last.min(inner.y + height)));
    }
}

fn draw_palette(frame: &mut Frame, query: &str, selected: usize, matches: &[crate::app::Entry]) {
    let width = frame.area().width.saturating_sub(4).min(70);
    let height = frame.area().height.saturating_sub(4).min(20);
    let inner = overlay_block(frame, tr!("tui-palette"), tr!("tui-palette-hint"), width, height);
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

fn draw_text_overlay(frame: &mut Frame, title: &str, lines: Vec<Line>, scroll: usize, hint: &str) {
    let width = frame.area().width.saturating_sub(2).min(84);
    let height = frame.area().height.saturating_sub(2);
    let inner = overlay_block(frame, title, hint, width, height);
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
        assert!(small.contains("1500B -> 2 parts"), "{small}");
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
        }
    }
}
