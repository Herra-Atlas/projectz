//! A small Markdown-to-ratatui renderer for assistant messages.
//!
//! Deliberately lean: headings, fenced code, lists, quotes, inline code, bold
//! and italic. That covers what models actually write in a terminal and needs no
//! extra parser dependency. Tables and links are rendered as their source text
//! rather than dropped.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

const HEADING: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const CODE: Style = Style::new().fg(Color::Yellow);
const QUIET: Style = Style::new().fg(Color::DarkGray);

pub fn render_markdown(source: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in source.split('\n') {
        let line = raw.trim_end();
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            lines.push(Line::styled(
                format!("  {line}"),
                CODE,
            ));
            continue;
        }
        if line.trim().is_empty() {
            lines.push(Line::default());
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
            .or_else(|| line.strip_prefix("# "))
        {
            lines.push(Line::from(inline_spans(rest, HEADING)));
            continue;
        }
        if matches!(line.trim(), "---" | "***" | "___") {
            lines.push(Line::styled("──────────", QUIET));
            continue;
        }
        if let Some(rest) = line.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ", QUIET)];
            spans.extend(inline_spans(rest, QUIET.add_modifier(Modifier::ITALIC)));
            lines.push(Line::from(spans));
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
        {
            let mut spans = vec![Span::styled("• ", QUIET)];
            spans.extend(inline_spans(rest, Style::default()));
            lines.push(Line::from(spans));
            continue;
        }
        if let Some((prefix, rest)) = numbered_item(line) {
            let mut spans = vec![Span::styled(prefix.to_string(), QUIET)];
            spans.extend(inline_spans(rest, Style::default()));
            lines.push(Line::from(spans));
            continue;
        }
        lines.push(Line::from(inline_spans(line, Style::default())));
    }
    lines
}

fn numbered_item(line: &str) -> Option<(&str, &str)> {
    let digits = line
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 || !line[digits..].starts_with(". ") {
        return None;
    }
    Some((&line[..digits + 2], &line[digits + 2..]))
}

fn inline_spans(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buffer = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                if end > 0 {
                    flush(&mut spans, &mut buffer, base);
                    spans.push(Span::styled(
                        after[..end].to_string(),
                        base.add_modifier(Modifier::BOLD),
                    ));
                    rest = &after[end + 2..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                if end > 0 {
                    flush(&mut spans, &mut buffer, base);
                    spans.push(Span::styled(after[..end].to_string(), base.fg(Color::Yellow)));
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix('*') {
            if let Some(end) = after.find('*') {
                if end > 0 {
                    flush(&mut spans, &mut buffer, base);
                    spans.push(Span::styled(
                        after[..end].to_string(),
                        base.add_modifier(Modifier::ITALIC),
                    ));
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        if let Some(character) = rest.chars().next() {
            buffer.push(character);
            rest = &rest[character.len_utf8()..];
        } else {
            break;
        }
    }
    flush(&mut spans, &mut buffer, base);
    if spans.is_empty() {
        spans.push(Span::raw(""));
    }
    spans
}

fn flush(spans: &mut Vec<Span<'static>>, buffer: &mut String, base: Style) {
    if !buffer.is_empty() {
        spans.push(Span::styled(std::mem::take(buffer), base));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_fences_become_their_own_lines_and_do_not_render_markup() {
        let lines = render_markdown("before\n```rust\nlet **x** = 1;\n```\nafter");
        assert_eq!(lines.len(), 3);
        let code = lines[1].spans[0].content.to_string();
        assert!(code.contains("let **x** = 1;"), "{code}");
    }

    #[test]
    fn inline_markup_is_split_into_styled_spans() {
        let spans = inline_spans("a **b** `c` *d*", Style::default());
        let text: Vec<&str> = spans.iter().map(|span| span.content.as_ref()).collect();
        assert_eq!(text, vec!["a ", "b", " ", "c", " ", "d"]);
    }
}
