//! Draws the terminal interface: transcript, input row, status bar and modals.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use super::input::InputBuffer;
use super::markdown::render_markdown;
use super::state::{mode_label, permission_label, ActivityRow, CliState, Modal, Transcript};

const PROMPT: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const SYSTEM: Style = Style::new().fg(Color::Yellow);
const ERROR: Style = Style::new().fg(Color::Red);
const QUIET: Style = Style::new().fg(Color::DarkGray);

pub fn draw(frame: &mut Frame, state: &CliState) {
    let area = frame.area();
    let chunks = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    draw_transcript(frame, state, chunks[0]);
    draw_input(frame, state, chunks[1]);
    draw_status(frame, state, chunks[2]);
    if let Some(modal) = &state.modal {
        draw_modal(frame, modal, area);
    }
}

fn draw_transcript(frame: &mut Frame, state: &CliState, area: Rect) {
    let lines = transcript_lines(state);
    // `Paragraph::line_count` is behind an unstable feature in ratatui 0.29.
    // Counting self-wrapped lines from each line's character count is enough
    // for scrolling (wide CJK glyphs can make the estimate off by a row).
    let width = area.width.max(1) as usize;
    let total: usize = lines
        .iter()
        .map(|line| {
            let chars: usize = line.spans.iter().map(|span| span.content.chars().count()).sum();
            if chars == 0 {
                1
            } else {
                chars.div_ceil(width)
            }
        })
        .sum();
    let max_scroll = total.saturating_sub(area.height as usize);
    let offset = max_scroll
        .saturating_sub(state.scroll_up)
        .min(u16::MAX as usize) as u16;
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .scroll((offset, 0));
    frame.render_widget(paragraph, area);
}

fn transcript_lines(state: &CliState) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for item in &state.transcript {
        match item {
            Transcript::User(text) => {
                for (index, raw) in text.split('\n').enumerate() {
                    let prefix = if index == 0 { "> " } else { "  " };
                    lines.push(Line::from(vec![
                        Span::styled(prefix.to_string(), PROMPT),
                        Span::raw(raw.to_string()),
                    ]));
                }
                lines.push(Line::default());
            }
            Transcript::Assistant(turn) => {
                for row in &turn.activity {
                    lines.push(activity_line(row, state.tick));
                }
                if !turn.content.trim().is_empty() {
                    lines.extend(render_markdown(&turn.content));
                }
                if turn.running && turn.content.trim().is_empty() && turn.activity.is_empty() {
                    lines.push(Line::styled("  …", QUIET));
                }
                if !turn.running || !turn.content.trim().is_empty() || !turn.activity.is_empty() {
                    lines.push(Line::default());
                }
            }
            Transcript::System(text) => {
                for raw in text.lines() {
                    lines.push(Line::from(vec![
                        Span::styled("• ", SYSTEM),
                        Span::styled(raw.to_string(), SYSTEM),
                    ]));
                }
            }
            Transcript::Error(text) => {
                for raw in text.lines() {
                    lines.push(Line::styled(format!("✖ {raw}"), ERROR));
                }
            }
        }
    }
    lines
}

fn activity_line(row: &ActivityRow, tick: usize) -> Line<'static> {
    let marker = if row.running {
        spinner(tick)
    } else if row.failed {
        "✖"
    } else {
        "·"
    };
    let style = if row.failed { ERROR } else { QUIET };
    let mut spans = vec![
        Span::styled(format!("  {marker} "), style),
        Span::styled(row.label.clone(), style),
    ];
    let detail = row.detail.trim_end_matches([':', ' ']);
    if !detail.is_empty() && detail != row.label {
        spans.push(Span::styled(format!(": {detail}"), style));
    }
    if !row.outcome.is_empty() {
        spans.push(Span::styled(format!(" — {}", row.outcome), style));
    }
    Line::from(spans)
}

fn draw_input(frame: &mut Frame, state: &CliState, area: Rect) {
    let line = Line::from(buffer_spans(&state.input, "> "));
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_status(frame: &mut Frame, state: &CliState, area: Rect) {
    let model = state.provider_summary();
    let effort = if state.effort.trim().is_empty() {
        "default".to_string()
    } else {
        state.effort.clone()
    };
    let workspace = state
        .workspace_display()
        .map(|path| short_path(&path, 24))
        .unwrap_or_else(|| "no workspace".to_string());
    let mut parts = vec![
        mode_label(state.mode).to_string(),
        permission_label(state.permission).to_string(),
        model,
        format!("effort:{effort}"),
        format!("ws:{workspace}"),
        format!("ctx:{}", state.context_meter()),
    ];
    if let Some(running) = &state.running {
        parts.push(format!(
            "{} {}",
            spinner(state.tick),
            phase_label(&running.phase)
        ));
    }
    if state.scroll_up > 0 {
        parts.push(format!("↑{} lines", state.scroll_up));
    }
    let status = parts.join(" · ");
    let width = area.width as usize;
    let shown: String = status.chars().take(width).collect();
    let padded = format!("{shown:<width$}");
    frame.render_widget(
        Paragraph::new(Line::styled(
            padded,
            Style::default()
                .fg(Color::Black)
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )),
        area,
    );
}

fn draw_modal(frame: &mut Frame, modal: &Modal, area: Rect) {
    let mut lines = Vec::new();
    let title = match modal {
        Modal::Approval { .. } => " Permission required ",
        Modal::Question { .. } => " Agent question ",
    };
    match modal {
        Modal::Approval {
            label,
            detail,
            command,
            ..
        } => {
            lines.push(Line::styled(
                label.clone(),
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
            if !command.trim().is_empty() {
                lines.push(Line::raw(command.clone()));
            }
            let extra = detail.trim();
            if !extra.is_empty() && extra != command.trim() {
                lines.push(Line::styled(extra.to_string(), QUIET));
            }
            lines.push(Line::default());
            lines.push(Line::styled(
                "[y] Allow    [n] Deny    [Esc] Deny",
                Style::default().add_modifier(Modifier::BOLD),
            ));
        }
        Modal::Question {
            question,
            options,
            input,
            ..
        } => {
            lines.push(Line::styled(
                question.clone(),
                Style::default().add_modifier(Modifier::BOLD),
            ));
            for option in options {
                lines.push(Line::styled(format!("  • {option}"), QUIET));
            }
            lines.push(Line::default());
            lines.push(Line::from(buffer_spans(input, "> ")));
            lines.push(Line::styled(
                "Enter to answer    Esc to skip",
                QUIET,
            ));
        }
    }
    let width = area.width.saturating_sub(4).clamp(30, 76);
    let height = (lines.len() as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }),
        inner,
    );
}

fn buffer_spans(input: &InputBuffer, prompt: &'static str) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(prompt.to_string(), PROMPT)];
    let before = &input.text[..input.cursor.min(input.text.len())];
    let cursor_char = input.text[input.cursor.min(input.text.len())..].chars().next();
    let after_start = input.cursor.min(input.text.len()) + cursor_char.map(char::len_utf8).unwrap_or(0);
    spans.push(Span::raw(before.to_string()));
    spans.push(Span::styled(
        cursor_char.map(|character| character.to_string()).unwrap_or_else(|| " ".to_string()),
        Style::default().add_modifier(Modifier::REVERSED),
    ));
    if after_start <= input.text.len() {
        spans.push(Span::raw(input.text[after_start..].to_string()));
    }
    spans
}

fn spinner(tick: usize) -> &'static str {
    const FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
    FRAMES[tick % FRAMES.len()]
}

fn phase_label(phase: &str) -> String {
    match phase {
        "thinking" => "thinking".to_string(),
        "using_tools" => "using tools".to_string(),
        "searching" => "searching".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "working".to_string(),
    }
}

fn short_path(path: &str, max_chars: usize) -> String {
    if path.chars().count() <= max_chars {
        return path.to_string();
    }
    let tail: String = path
        .chars()
        .rev()
        .take(max_chars.saturating_sub(1))
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("…{tail}")
}
