//! Рисование экрана: шапка, лента, статус, ввод, подсказка.
//!
//! Экран ничего не знает о ядре: он показывает только то, что лежит в
//! [`App`]. Автопрокрутка считается по реально отрисованным строкам, поэтому
//! последняя строка ленты не уезжает под нижнюю рамку.

use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::app::{App, Role};

/// Спиннер ожидания.
const SPINNER: [char; 4] = ['|', '/', '-', '\\'];

/// Нарисовать всё окно.
pub(crate) fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let completion_rows = app
        .completion()
        .map_or(0, |(items, _)| items.len().min(5) as u16 + 2);
    let chunks = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(3),
        Constraint::Length(completion_rows),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);

    draw_header(frame, app, chunks[0]);
    draw_feed(frame, app, chunks[1]);
    draw_completions(frame, app, chunks[2]);
    draw_status(frame, app, chunks[3]);
    draw_input(frame, app, chunks[4]);
    draw_hints(frame, app, chunks[5]);
}

fn draw_completions(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let Some((items, selected)) = app.completion() else {
        return;
    };
    if items.is_empty() || area.height < 3 {
        return;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Tab: варианты ")
        .title_style(Style::default().fg(Color::DarkGray));
    let inner = usize::from(area.width.saturating_sub(2)).max(1);
    let visible = usize::from(area.height.saturating_sub(2));
    let lines: Vec<Line<'static>> = items
        .iter()
        .take(visible)
        .enumerate()
        .map(|(position, item)| {
            let marker = if position == selected { "› " } else { "  " };
            let style = if position == selected {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            Line::from(Span::styled(
                clip_chars(&format!("{marker}{} — {}", item.insert, item.hint), inner),
                style,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_header(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let header = app.header();
    let version = if header.version.is_empty() {
        "версия неизвестна"
    } else {
        &header.version
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(format!(" IXI {version} · {} команд ", header.commands))
        .title_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    let model = header
        .model
        .clone()
        .unwrap_or_else(|| "не названа".to_string());
    let profile = if header.profile.is_empty() {
        "неизвестен".to_string()
    } else {
        header.profile.clone()
    };
    let core = if header.core.is_empty() {
        "неизвестно"
    } else {
        &header.core
    };
    let lines = vec![
        Line::from(vec![
            Span::styled("модель: ", Style::default().fg(Color::DarkGray)),
            Span::raw(model),
            Span::styled(" · VRAM: ", Style::default().fg(Color::DarkGray)),
            Span::raw(header.vram.clone()),
        ]),
        Line::from(vec![
            Span::styled("профиль: ", Style::default().fg(Color::DarkGray)),
            Span::raw(profile),
            Span::styled(" · ядро: ", Style::default().fg(Color::DarkGray)),
            Span::raw(core.to_string()),
        ]),
        Line::from(vec![
            Span::styled("данные: ", Style::default().fg(Color::DarkGray)),
            Span::raw(header.data_dir.clone()),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_feed(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" лента ")
        .title_style(Style::default().fg(Color::DarkGray));
    let inner_width = usize::from(area.width.saturating_sub(2)).max(1);
    let inner_height = usize::from(area.height.saturating_sub(2)).max(1);
    let lines = feed_lines(app, inner_width);
    let offset = lines
        .len()
        .saturating_sub(inner_height)
        .saturating_sub(app.scroll_back());
    let paragraph = Paragraph::new(lines)
        .block(block)
        .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0));
    frame.render_widget(paragraph, area);
}

fn draw_status(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let mut status = app.status();
    if status.is_empty() {
        status = "готово".to_string();
    }
    let (marker, style) = match app.busy() {
        Some(elapsed) => {
            let frame_index = (elapsed.as_millis() / 120) as usize % SPINNER.len();
            (
                SPINNER[frame_index],
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )
        }
        None => ('·', Style::default().fg(Color::DarkGray)),
    };
    let line = Line::from(vec![
        Span::styled(format!(" {marker} "), style),
        Span::styled(status, style),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_input(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let (input, cursor) = app.input();
    let chars: Vec<char> = input.chars().collect();
    let available = usize::from(area.width.saturating_sub(2)).max(1);
    let start = if cursor >= available {
        cursor + 1 - available
    } else {
        0
    };
    let end = (start + available).min(chars.len());
    let window: String = chars[start..end].iter().collect();
    let cursor_in_window = cursor.saturating_sub(start);
    let (before, after) = split_at_char(&window, cursor_in_window);
    let mut spans = vec![Span::styled(
        " › ",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )];
    spans.push(Span::raw(before.to_string()));
    let cursor_char = after.chars().next();
    spans.push(Span::styled(
        cursor_char.map_or_else(|| " ".to_string(), |c| c.to_string()),
        Style::default().add_modifier(Modifier::REVERSED),
    ));
    if cursor_char.is_some() {
        spans.push(Span::raw(after.chars().skip(1).collect::<String>()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_hints(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let hints = if app.completion().is_some() {
        " Tab — перебрать · Enter — принять · Esc — закрыть"
    } else {
        " / — команды · Tab — дополнить · ↑↓ — история · PgUp/PgDn — лента · ctrl+c — отмена/выход"
    };
    frame.render_widget(
        Paragraph::new(hints).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

/// Обрезать строку по ширине в символах, не разрывая байты.
fn clip_chars(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(width.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}

/// Собрать строки ленты с учётом ширины: префикс роли, обёртка, отступ.
fn feed_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if app.entries().is_empty() {
        lines.push(Line::from(Span::styled(
            "  напишите просьбу или /help",
            Style::default().fg(Color::DarkGray),
        )));
        return lines;
    }
    for entry in app.entries() {
        let (prefix, color) = match entry.role {
            Role::User => ("вы › ", Color::Cyan),
            Role::Assistant => ("ixi › ", Color::Green),
            Role::Action => ("  · ", Color::DarkGray),
            Role::System => ("  · ", Color::Yellow),
            Role::Error => ("  ! ", Color::Red),
        };
        let style = Style::default().fg(color);
        let indent = " ".repeat(prefix.chars().count());
        for (index, row) in wrap_text(&entry.text, width.saturating_sub(prefix.chars().count()))
            .into_iter()
            .enumerate()
        {
            let lead = if index == 0 { prefix } else { indent.as_str() };
            lines.push(Line::from(vec![
                Span::styled(lead.to_string(), style),
                Span::styled(row, style),
            ]));
        }
    }
    lines
}

/// Перенос по словам; слишком длинное слово режется по ширине.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.trim().is_empty() {
            rows.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut current_len = 0usize;
        for word in paragraph.split_whitespace() {
            let word_len = word.chars().count();
            if current_len > 0 && current_len + 1 + word_len > width {
                rows.push(current.clone());
                current.clear();
                current_len = 0;
            }
            if word_len > width {
                if !current.is_empty() {
                    rows.push(current.clone());
                    current.clear();
                }
                let mut chunk = String::new();
                for character in word.chars() {
                    if chunk.chars().count() == width {
                        rows.push(chunk.clone());
                        chunk.clear();
                    }
                    chunk.push(character);
                }
                current = chunk;
                current_len = current.chars().count();
                continue;
            }
            if current_len > 0 {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(word);
            current_len += word_len;
        }
        rows.push(current);
    }
    rows
}

/// Разделить строку по позиции в символах.
fn split_at_char(text: &str, at: usize) -> (&str, &str) {
    let index = text
        .char_indices()
        .nth(at)
        .map_or(text.len(), |(index, _)| index);
    text.split_at(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_never_exceeds_the_width() {
        let text = "ядро отвечает по-русски и не выходит за рамки ленты";
        for width in 1..=12 {
            for row in wrap_text(text, width) {
                assert!(
                    row.chars().count() <= width,
                    "ширина {width}: «{row}» длиннее строки"
                );
            }
        }
    }

    #[test]
    fn long_word_is_split_instead_of_overflowing() {
        let rows = wrap_text("оченьдлинноесловобезпробелов", 6);
        assert!(rows.len() > 1);
        assert_eq!(rows.concat(), "оченьдлинноесловобезпробелов");
    }

    #[test]
    fn explicit_newlines_start_a_new_row() {
        assert_eq!(wrap_text("первая\nвторая", 40), vec!["первая", "вторая"]);
    }

    #[test]
    fn split_at_char_respects_multibyte_text() {
        let (before, after) = split_at_char("привет", 2);
        assert_eq!(before, "пр");
        assert_eq!(after, "ивет");
    }
}
