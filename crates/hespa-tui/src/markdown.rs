//! Lightweight, allocation-conscious Markdown → Ratatui `Line` renderer
//! with syntax highlighting, blockquotes, tables, and exact Unicode-width wrapping.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme::Theme;

/// Detected language family for lightweight fenced code block highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeLang {
    Rust,
    JsTs,
    Python,
    Bash,
    Json,
    Toml,
    Plain,
}

impl CodeLang {
    fn from_info(info: &str) -> Self {
        let token = info
            .split(|c: char| c.is_whitespace() || c == ',')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match token.as_str() {
            "rust" | "rs" => Self::Rust,
            "ts" | "tsx" | "typescript" | "js" | "jsx" | "javascript" | "mjs" | "cjs" => Self::JsTs,
            "py" | "python" | "python3" => Self::Python,
            "sh" | "bash" | "zsh" | "shell" | "console" => Self::Bash,
            "json" | "jsonc" => Self::Json,
            "toml" => Self::Toml,
            _ => Self::Plain,
        }
    }
}

/// Rich rendered Markdown output carrying per-row fenced code block indices
/// (for one-click `[copy]` hit-testing) alongside extracted code block payloads.
#[derive(Debug, Clone)]
pub struct RenderedMarkdown {
    pub lines: Vec<(Line<'static>, Option<usize>)>,
    pub code_blocks: Vec<String>,
}

/// Renders Markdown into styled Ratatui lines for the chat transcript.
pub fn render_markdown(input: &str, theme: &Theme) -> Vec<Line<'static>> {
    render_markdown_with_width(input, theme, None)
}

/// Renders Markdown into styled Ratatui lines with viewport-aware table width clamping.
pub fn render_markdown_with_width(
    input: &str,
    theme: &Theme,
    max_width: Option<usize>,
) -> Vec<Line<'static>> {
    render_markdown_rich(input, theme, max_width)
        .lines
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

/// Renders Markdown into styled Ratatui lines tagged with fenced code block indices
/// (on clickable `[copy]` headers and code rows) and returns all extracted code block contents.
pub fn render_markdown_rich(
    input: &str,
    theme: &Theme,
    max_width: Option<usize>,
) -> RenderedMarkdown {
    render_markdown_rich_with_copied(input, theme, max_width, None)
}

/// Renders Markdown into styled Ratatui lines, highlighting `copied_block_idx` as `[copied ✓]`.
pub fn render_markdown_rich_with_copied(
    input: &str,
    theme: &Theme,
    max_width: Option<usize>,
    copied_block_idx: Option<usize>,
) -> RenderedMarkdown {
    let parser = Parser::new_ext(
        input,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
    );

    let mut lines: Vec<(Line<'static>, Option<usize>)> = Vec::new();
    let mut code_blocks: Vec<String> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut in_code_block = false;
    let mut code_is_fenced = false;
    let mut code_lang_label = String::new();
    let mut code_lang = CodeLang::Plain;
    let mut code_buffer = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut strikethrough = false;
    let mut active_link_url: Option<String> = None;
    let mut link_label_buf = String::new();
    let mut heading_level: Option<HeadingLevel> = None;
    let mut heading_text = String::new();
    let mut quote_depth: usize = 0;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut just_pushed_list_bullet = false;

    // Table accumulation state.
    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_head: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    let push_blank_if_needed = |lines: &mut Vec<(Line<'static>, Option<usize>)>| {
        if lines
            .last()
            .is_some_and(|(l, _)| !l.spans.iter().all(|s| s.content.is_empty()))
        {
            lines.push((Line::from(""), None));
        }
    };

    let flush = |lines: &mut Vec<(Line<'static>, Option<usize>)>,
                 current: &mut Vec<Span<'static>>,
                 quote_depth: usize,
                 theme: &Theme| {
        if !current.is_empty() {
            let mut spans = Vec::with_capacity(current.len() + quote_depth + 1);
            spans.push(Span::raw("    "));
            for _ in 0..quote_depth {
                spans.push(Span::styled(
                    "▎ ",
                    Style::default().fg(theme.accent_secondary),
                ));
            }
            spans.append(current);
            lines.push((Line::from(spans), None));
        }
    };

    for event in parser {
        if in_table {
            match event {
                Event::Start(Tag::TableHead) => {
                    in_table_head = true;
                    current_row.clear();
                }
                Event::End(TagEnd::TableHead) => {
                    in_table_head = false;
                    table_head = std::mem::take(&mut current_row);
                }
                Event::Start(Tag::TableRow) => {
                    current_row.clear();
                }
                Event::End(TagEnd::TableRow) => {
                    table_rows.push(std::mem::take(&mut current_row));
                }
                Event::Start(Tag::TableCell) => {
                    current_cell.clear();
                }
                Event::End(TagEnd::TableCell) => {
                    current_row.push(std::mem::take(&mut current_cell).trim().to_owned());
                }
                Event::Text(t) | Event::Code(t) => {
                    current_cell.push_str(&t);
                }
                Event::SoftBreak | Event::HardBreak => {
                    current_cell.push(' ');
                }
                Event::End(TagEnd::Table) => {
                    // In pulldown-cmark, TableHead cells may come without TableRow wrapper.
                    if table_head.is_empty() && in_table_head && !current_row.is_empty() {
                        table_head = std::mem::take(&mut current_row);
                    }
                    for tbl_line in render_table(&table_head, &table_rows, theme, max_width) {
                        lines.push((tbl_line, None));
                    }
                    lines.push((Line::from(""), None));
                    table_head.clear();
                    table_rows.clear();
                    current_row.clear();
                    current_cell.clear();
                    in_table = false;
                    in_table_head = false;
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(Tag::Table(_)) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                in_table = true;
                table_head.clear();
                table_rows.clear();
                current_row.clear();
                current_cell.clear();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                quote_depth = quote_depth.saturating_sub(1);
                if quote_depth == 0 {
                    lines.push((Line::from(""), None));
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                push_blank_if_needed(&mut lines);
                heading_level = Some(level);
                heading_text.clear();
                if matches!(level, HeadingLevel::H2) {
                    current.push(Span::styled(
                        "▎ ",
                        Style::default().fg(theme.accent_secondary),
                    ));
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                let lvl = heading_level.take();
                flush(&mut lines, &mut current, quote_depth, theme);
                if matches!(lvl, Some(HeadingLevel::H1)) {
                    let rule_w = UnicodeWidthStr::width(heading_text.trim()).clamp(12, 54);
                    lines.push((
                        Line::from(Span::styled(
                            format!("    {}", "─".repeat(rule_w)),
                            Style::default().fg(theme.border_focus),
                        )),
                        None,
                    ));
                }
                heading_text.clear();
                lines.push((Line::from(""), None));
            }
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                if list_stack.is_empty() {
                    lines.push((Line::from(""), None));
                }
            }
            Event::Start(Tag::Strong) => bold = true,
            Event::End(TagEnd::Strong) => bold = false,
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Start(Tag::Strikethrough) => strikethrough = true,
            Event::End(TagEnd::Strikethrough) => strikethrough = false,
            Event::Start(Tag::Link { dest_url, .. }) => {
                active_link_url = Some(dest_url.to_string());
                link_label_buf.clear();
            }
            Event::End(TagEnd::Link) => {
                if let Some(url) = active_link_url.take() {
                    let trimmed_url = url.trim();
                    if !trimmed_url.is_empty() && link_label_buf.trim() != trimmed_url {
                        current.push(Span::styled(
                            format!(" ({trimmed_url})"),
                            Style::default().fg(theme.text_muted),
                        ));
                    }
                }
                link_label_buf.clear();
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                list_stack.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                list_stack.pop();
                just_pushed_list_bullet = false;
                if list_stack.is_empty() {
                    push_blank_if_needed(&mut lines);
                }
            }
            Event::Start(Tag::Item) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                let depth = list_stack.len().saturating_sub(1);
                let indent = "  ".repeat(depth);
                let bullet = match list_stack.last_mut() {
                    Some(Some(num)) => {
                        let current_num = *num;
                        *num = num.saturating_add(1);
                        format!("{indent}{current_num}. ")
                    }
                    _ => format!("{indent}• "),
                };
                current.push(Span::styled(
                    bullet,
                    Style::default()
                        .fg(theme.accent_secondary)
                        .add_modifier(Modifier::BOLD),
                ));
                just_pushed_list_bullet = true;
            }
            Event::TaskListMarker(checked) => {
                let depth = list_stack.len().saturating_sub(1);
                let indent = "  ".repeat(depth);
                if just_pushed_list_bullet {
                    current.pop();
                    just_pushed_list_bullet = false;
                }
                let (box_str, color) = if checked {
                    (format!("{indent}[✓] "), theme.success)
                } else {
                    (format!("{indent}[ ] "), theme.text_muted)
                };
                current.push(Span::styled(
                    box_str,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            Event::End(TagEnd::Item) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut lines, &mut current, quote_depth, theme);
                just_pushed_list_bullet = false;
                push_blank_if_needed(&mut lines);
                in_code_block = true;
                code_buffer.clear();
                match kind {
                    CodeBlockKind::Fenced(info) => {
                        code_is_fenced = true;
                        code_lang = CodeLang::from_info(&info);
                        code_lang_label = info.split_whitespace().next().unwrap_or("").to_owned();
                    }
                    CodeBlockKind::Indented => {
                        code_is_fenced = false;
                        code_lang = CodeLang::Plain;
                        code_lang_label.clear();
                    }
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                let cleaned_code = code_buffer.trim_end_matches('\n').to_owned();
                let block_tag = if code_is_fenced && !cleaned_code.is_empty() {
                    let idx = code_blocks.len();
                    code_blocks.push(cleaned_code);
                    Some(idx)
                } else {
                    None
                };
                let is_copied = block_tag.is_some() && block_tag == copied_block_idx;

                // Responsive card width: fits longest code line cleanly inside viewport
                // (4-col left gutter + 2-col right margin) so borders & background align flush.
                let max_box_width = max_width.map(|w| w.saturating_sub(6)).unwrap_or(76).max(28);
                let longest_code_line = code_buffer
                    .lines()
                    .map(UnicodeWidthStr::width)
                    .max()
                    .unwrap_or(0);
                let lang_pill_w = if code_lang_label.is_empty() {
                    0
                } else {
                    UnicodeWidthStr::width(code_lang_label.as_str()) + 3
                };
                let copy_label = if is_copied {
                    " [copied ✓] "
                } else {
                    " [copy] "
                };
                let copy_pill_w = if block_tag.is_some() {
                    UnicodeWidthStr::width(copy_label)
                } else {
                    0
                };
                let min_hdr_w = 3 + lang_pill_w + copy_pill_w + 4;
                let box_width = (longest_code_line + 4)
                    .max(min_hdr_w)
                    .max(40)
                    .min(max_box_width);
                let border_style = Style::default().fg(theme.border_focus).bg(theme.code_bg);
                let gutter_span = || Span::styled("    ", Style::default().bg(theme.bg));

                let mut header_spans = vec![gutter_span(), Span::styled("╭─ ", border_style)];
                let mut used_w = 3usize;
                if !code_lang_label.is_empty() {
                    header_spans.push(Span::styled(
                        format!(" {code_lang_label} "),
                        Style::default()
                            .fg(theme.accent_secondary)
                            .bg(theme.surface_elevated)
                            .add_modifier(Modifier::BOLD),
                    ));
                    header_spans.push(Span::styled(" ", border_style));
                    used_w += lang_pill_w;
                }
                let right_tail_w = if block_tag.is_some() {
                    copy_pill_w + 3
                } else {
                    1
                };
                let dash_count = box_width.saturating_sub(used_w + right_tail_w).max(1);
                header_spans.push(Span::styled("─".repeat(dash_count), border_style));
                if block_tag.is_some() {
                    header_spans.push(Span::styled(" ", border_style));
                    let pill_style = if is_copied {
                        Style::default()
                            .fg(theme.bg)
                            .bg(theme.success)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(theme.text)
                            .bg(theme.surface_elevated)
                            .add_modifier(Modifier::BOLD)
                    };
                    header_spans.push(Span::styled(copy_label.to_owned(), pill_style));
                    header_spans.push(Span::styled("─╮", border_style));
                } else {
                    header_spans.push(Span::styled("╮", border_style));
                }
                lines.push((
                    Line::from(header_spans).style(Style::default().bg(theme.bg)),
                    block_tag,
                ));

                // Wrap & pad every code row cleanly inside `box_width` so long lines never
                // escape the card and every row is clickable to copy the fenced block.
                let inner_code_w = box_width.saturating_sub(3).max(8);
                let raw_code_lines: Vec<&str> = if code_buffer.is_empty() {
                    vec![""]
                } else {
                    code_buffer.lines().collect()
                };
                for code_line in raw_code_lines {
                    let highlighted = highlight_code_line(code_line, code_lang, theme);
                    let wrapped_chunks = wrap_styled_spans_hard(highlighted, inner_code_w);
                    for chunk in wrapped_chunks {
                        let chunk_w: usize = chunk
                            .iter()
                            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                            .sum();
                        let pad = box_width.saturating_sub(2 + chunk_w);
                        let mut spans = vec![gutter_span(), Span::styled("│ ", border_style)];
                        spans.extend(chunk);
                        if pad > 0 {
                            spans.push(Span::styled(
                                " ".repeat(pad),
                                Style::default().bg(theme.code_bg),
                            ));
                        }
                        lines.push((
                            Line::from(spans).style(Style::default().bg(theme.bg)),
                            block_tag,
                        ));
                    }
                }

                let bottom_dashes = "─".repeat(box_width.saturating_sub(2).max(1));
                lines.push((
                    Line::from(vec![
                        gutter_span(),
                        Span::styled(format!("╰{bottom_dashes}╯"), border_style),
                    ])
                    .style(Style::default().bg(theme.bg)),
                    block_tag,
                ));
                code_buffer.clear();
                code_lang_label.clear();
                code_is_fenced = false;
                in_code_block = false;
                code_lang = CodeLang::Plain;
                lines.push((Line::from(""), None));
            }
            Event::Code(code) => {
                just_pushed_list_bullet = false;
                if heading_level.is_some() {
                    heading_text.push_str(&code);
                }
                if active_link_url.is_some() {
                    link_label_buf.push_str(&code);
                }
                current.push(Span::styled(
                    format!(" {code} "),
                    Style::default()
                        .fg(theme.accent_secondary)
                        .bg(theme.code_bg),
                ));
            }
            Event::Text(text) => {
                just_pushed_list_bullet = false;
                if in_code_block {
                    code_buffer.push_str(&text);
                } else {
                    if heading_level.is_some() {
                        heading_text.push_str(&text);
                    }
                    if active_link_url.is_some() {
                        link_label_buf.push_str(&text);
                    }
                    let mut style = Style::default().fg(if active_link_url.is_some() {
                        theme.accent_secondary
                    } else if quote_depth > 0 {
                        theme.text_muted
                    } else {
                        theme.text
                    });
                    if active_link_url.is_some() {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    if let Some(lvl) = heading_level {
                        style = match lvl {
                            HeadingLevel::H1 | HeadingLevel::H2 => {
                                style.fg(theme.text).add_modifier(Modifier::BOLD)
                            }
                            _ => style.fg(theme.accent).add_modifier(Modifier::BOLD),
                        };
                    }
                    if bold {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    if italic || quote_depth > 0 {
                        style = style.add_modifier(Modifier::ITALIC);
                    }
                    if strikethrough {
                        style = style.add_modifier(Modifier::CROSSED_OUT);
                    }
                    for (i, segment) in text.split('\n').enumerate() {
                        if i > 0 {
                            flush(&mut lines, &mut current, quote_depth, theme);
                        }
                        if !segment.is_empty() {
                            current.push(Span::styled(segment.to_owned(), style));
                        }
                    }
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                flush(&mut lines, &mut current, quote_depth, theme);
            }
            Event::Rule => {
                flush(&mut lines, &mut current, quote_depth, theme);
                lines.push((
                    Line::from(Span::styled(
                        "    ────────────────────────────────────",
                        Style::default().fg(theme.border),
                    )),
                    None,
                ));
                lines.push((Line::from(""), None));
            }
            _ => {}
        }
    }

    flush(&mut lines, &mut current, quote_depth, theme);
    while lines
        .last()
        .is_some_and(|(l, _)| l.spans.iter().all(|s| s.content.is_empty()))
    {
        lines.pop();
    }
    RenderedMarkdown { lines, code_blocks }
}

fn render_table(
    head: &[String],
    rows: &[Vec<String>],
    theme: &Theme,
    max_width: Option<usize>,
) -> Vec<Line<'static>> {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0).max(head.len());
    if col_count == 0 {
        return Vec::new();
    }

    let mut widths = vec![1usize; col_count];
    for (i, cell) in head.iter().enumerate() {
        if let Some(w) = widths.get_mut(i) {
            *w = (*w).max(UnicodeWidthStr::width(cell.as_str()));
        }
    }
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(UnicodeWidthStr::width(cell.as_str()));
            }
        }
    }

    // Clamp total table width (4-space margin + columns + ` │ ` separators) to viewport width
    // so wide Markdown tables never shatter across wrapped lines.
    let viewport_w = max_width.unwrap_or(104).max(16);
    let sep_w = 3 * col_count.saturating_sub(1);
    let max_cells_w = viewport_w.saturating_sub(4 + sep_w).max(col_count * 3);
    while widths.iter().sum::<usize>() > max_cells_w {
        let Some((widest_idx, &widest_val)) = widths.iter().enumerate().max_by_key(|&(_, w)| *w)
        else {
            break;
        };
        if widest_val <= 3 {
            break;
        }
        widths[widest_idx] = widest_val - 1;
    }

    let mut out = Vec::new();

    if !head.is_empty() {
        let mut h_spans = vec![Span::raw("    ")];
        for (i, &width) in widths.iter().enumerate() {
            if i > 0 {
                h_spans.push(Span::styled(" │ ", Style::default().fg(theme.border)));
            }
            let cell = head.get(i).map_or("", String::as_str);
            let fitted = fit_cell_width(cell, width);
            h_spans.push(Span::styled(
                fitted,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        out.push(Line::from(h_spans));

        let mut sep = String::from("    ");
        for (i, &width) in widths.iter().enumerate() {
            if i > 0 {
                sep.push_str("─┼─");
            }
            sep.push_str(&"─".repeat(width));
        }
        out.push(Line::from(Span::styled(
            sep,
            Style::default().fg(theme.border),
        )));
    }

    for row in rows {
        let mut r_spans = vec![Span::raw("    ")];
        for (i, &width) in widths.iter().enumerate() {
            if i > 0 {
                r_spans.push(Span::styled(" │ ", Style::default().fg(theme.border)));
            }
            let cell = row.get(i).map_or("", String::as_str);
            let fitted = fit_cell_width(cell, width);
            r_spans.push(Span::styled(fitted, Style::default().fg(theme.text)));
        }
        out.push(Line::from(r_spans));
    }

    out
}

fn fit_cell_width(cell: &str, target_w: usize) -> String {
    let cur_w = UnicodeWidthStr::width(cell);
    if cur_w <= target_w {
        let pad = target_w.saturating_sub(cur_w);
        return format!("{cell}{}", " ".repeat(pad));
    }
    if target_w == 0 {
        return String::new();
    }
    if target_w == 1 {
        return "…".to_owned();
    }
    let limit = target_w - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in cell.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    used += 1;
    let pad = target_w.saturating_sub(used);
    if pad > 0 {
        out.push_str(&" ".repeat(pad));
    }
    out
}

/// Lightweight per-line syntax highlighter for Rust, TS/JS, Python, Bash, JSON, TOML.
fn wrap_styled_spans_hard(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Vec<Span<'static>>> {
    let limit = max_w.max(1);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur_row: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;

    for span in spans {
        let style = span.style;
        let mut buf = String::new();
        for ch in span.content.chars() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if cur_w > 0 && cur_w + cw > limit {
                if !buf.is_empty() {
                    cur_row.push(Span::styled(std::mem::take(&mut buf), style));
                }
                rows.push(std::mem::take(&mut cur_row));
                cur_w = 0;
            }
            buf.push(ch);
            cur_w += cw;
        }
        if !buf.is_empty() {
            cur_row.push(Span::styled(buf, style));
        }
    }
    if !cur_row.is_empty() || rows.is_empty() {
        rows.push(cur_row);
    }
    rows
}

fn highlight_code_line(line: &str, lang: CodeLang, theme: &Theme) -> Vec<Span<'static>> {
    let base = Style::default().fg(theme.text).bg(theme.code_bg);
    if line.is_empty() {
        return vec![Span::styled(String::new(), base)];
    }

    if lang == CodeLang::Plain {
        return vec![Span::styled(line.to_owned(), base)];
    }

    let comment_style = Style::default()
        .fg(theme.text_muted)
        .bg(theme.code_bg)
        .add_modifier(Modifier::ITALIC);
    let string_style = Style::default().fg(theme.success).bg(theme.code_bg);
    let number_style = Style::default().fg(theme.warning).bg(theme.code_bg);
    let keyword_style = Style::default()
        .fg(theme.accent)
        .bg(theme.code_bg)
        .add_modifier(Modifier::BOLD);
    let type_style = Style::default()
        .fg(theme.accent_secondary)
        .bg(theme.code_bg);

    // TOML section header line like `[dependencies]`.
    if lang == CodeLang::Toml {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') && !trimmed.starts_with("[\"") {
            return vec![Span::styled(line.to_owned(), keyword_style)];
        }
    }

    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain_buf = String::new();

    let flush_plain = |spans: &mut Vec<Span<'static>>, buf: &mut String| {
        if !buf.is_empty() {
            spans.push(Span::styled(std::mem::take(buf), base));
        }
    };

    while i < len {
        let ch = chars[i];

        // Comments.
        let is_slash_comment = matches!(lang, CodeLang::Rust | CodeLang::JsTs | CodeLang::Json)
            && ch == '/'
            && i + 1 < len
            && chars[i + 1] == '/';
        let is_hash_comment =
            matches!(lang, CodeLang::Python | CodeLang::Bash | CodeLang::Toml) && ch == '#';
        if is_slash_comment || is_hash_comment {
            flush_plain(&mut spans, &mut plain_buf);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, comment_style));
            break;
        }

        // Strings: double-quoted, single-quoted (not Rust lifetime like `'a`), or backtick.
        let is_string_quote = ch == '"'
            || (ch == '`' && matches!(lang, CodeLang::JsTs | CodeLang::Bash))
            || (ch == '\''
                && matches!(
                    lang,
                    CodeLang::JsTs | CodeLang::Python | CodeLang::Bash | CodeLang::Toml
                ));
        if is_string_quote {
            flush_plain(&mut spans, &mut plain_buf);
            let quote = ch;
            let start = i;
            i += 1;
            let mut escaped = false;
            while i < len {
                let cur = chars[i];
                if escaped {
                    escaped = false;
                } else if cur == '\\' {
                    escaped = true;
                } else if cur == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();

            // JSON keys: string followed by optional whitespace and `:`.
            let mut look = i;
            while look < len && chars[look].is_whitespace() {
                look += 1;
            }
            let style = if lang == CodeLang::Json && look < len && chars[look] == ':' {
                type_style
            } else {
                string_style
            };
            spans.push(Span::styled(token, style));
            continue;
        }

        // Numbers (standalone numeric literal).
        if ch.is_ascii_digit()
            && (i == 0 || !(chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_'))
        {
            flush_plain(&mut spans, &mut plain_buf);
            let start = i;
            i += 1;
            while i < len
                && (chars[i].is_ascii_hexdigit()
                    || chars[i] == '.'
                    || chars[i] == '_'
                    || chars[i] == 'x'
                    || chars[i] == 'X')
            {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            spans.push(Span::styled(token, number_style));
            continue;
        }

        // Identifiers, keywords, types, TOML keys, Rust macros.
        if ch.is_ascii_alphabetic() || ch == '_' || (lang == CodeLang::Bash && ch == '$') {
            flush_plain(&mut spans, &mut plain_buf);
            let start = i;
            i += 1;
            while i < len
                && (chars[i].is_ascii_alphanumeric()
                    || chars[i] == '_'
                    || (lang == CodeLang::Toml && chars[i] == '-'))
            {
                i += 1;
            }
            if lang == CodeLang::Rust && i < len && chars[i] == '!' {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();

            let style = if lang == CodeLang::Toml {
                let mut look = i;
                while look < len && chars[look].is_whitespace() {
                    look += 1;
                }
                if look < len && chars[look] == '=' {
                    type_style
                } else if is_keyword(lang, &token) {
                    keyword_style
                } else {
                    base
                }
            } else if lang == CodeLang::Bash && token.starts_with('$') {
                type_style
            } else if is_keyword(lang, &token) {
                keyword_style
            } else if is_type_or_macro(lang, &token) {
                type_style
            } else {
                base
            };
            spans.push(Span::styled(token, style));
            continue;
        }

        plain_buf.push(ch);
        i += 1;
    }

    flush_plain(&mut spans, &mut plain_buf);
    spans
}

fn is_keyword(lang: CodeLang, token: &str) -> bool {
    match lang {
        CodeLang::Rust => matches!(
            token,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "if"
                | "else"
                | "match"
                | "while"
                | "loop"
                | "return"
                | "use"
                | "mod"
                | "const"
                | "static"
                | "async"
                | "await"
                | "where"
                | "type"
                | "ref"
                | "move"
                | "self"
                | "Self"
                | "true"
                | "false"
                | "as"
                | "break"
                | "continue"
                | "crate"
                | "super"
        ),
        CodeLang::JsTs => matches!(
            token,
            "const"
                | "let"
                | "var"
                | "function"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "async"
                | "await"
                | "import"
                | "export"
                | "from"
                | "default"
                | "type"
                | "interface"
                | "class"
                | "extends"
                | "new"
                | "try"
                | "catch"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        CodeLang::Python => matches!(
            token,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "yield"
                | "lambda"
                | "pass"
                | "break"
                | "continue"
                | "and"
                | "or"
                | "not"
                | "is"
                | "True"
                | "False"
                | "None"
        ),
        CodeLang::Bash => matches!(
            token,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "export"
                | "local"
                | "return"
                | "exit"
                | "echo"
                | "cd"
                | "set"
                | "cargo"
                | "git"
        ),
        CodeLang::Json => matches!(token, "true" | "false" | "null"),
        CodeLang::Toml => matches!(token, "true" | "false"),
        CodeLang::Plain => false,
    }
}

fn is_type_or_macro(lang: CodeLang, token: &str) -> bool {
    if lang == CodeLang::Rust && token.ends_with('!') {
        return true;
    }
    if matches!(lang, CodeLang::Rust | CodeLang::JsTs | CodeLang::Python)
        && token.chars().next().is_some_and(|c| c.is_ascii_uppercase())
    {
        return true;
    }
    false
}

/// Pre-wraps styled `Line`s to an exact visual column width using Unicode display
/// width so vertical scroll offsets and the scrollbar match rendered rows 1:1.
pub fn wrap_lines(lines: Vec<Line<'static>>, max_width: usize) -> Vec<Line<'static>> {
    wrap_lines_with_tag(lines.into_iter().map(|l| (l, ())).collect(), max_width)
        .into_iter()
        .map(|(l, ())| l)
        .collect()
}

/// Pre-wraps tagged lines into exact visual rows while preserving each row's hit-test tag,
/// full-line background style (`line.style`), vertical rail glyphs (`┃`, `▎`, `│`), and
/// typographic hanging indentation for paragraphs and lists.
pub fn wrap_lines_with_tag<T: Clone>(
    entries: Vec<(Line<'static>, T)>,
    max_width: usize,
) -> Vec<(Line<'static>, T)> {
    wrap_lines_with_meta(entries, max_width)
        .into_iter()
        .map(|(line, tag, _)| (line, tag))
        .collect()
}

/// How a wrapped row relates to the source line it came from; lets text selection turn
/// rows back into the original text (no newline inside a wrapped line, no repeated rail).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WrapMeta {
    /// The row continues the previous row's source line.
    pub continuation: bool,
    /// Display width of the repeated rail / hanging indent at the start of a continuation row.
    pub prefix_w: u16,
    /// Whitespace was dropped at the break before this row (rejoin with one space).
    pub joins_with_space: bool,
}

/// [`wrap_lines_with_tag`] that also reports each row's [`WrapMeta`].
pub fn wrap_lines_with_meta<T: Clone>(
    entries: Vec<(Line<'static>, T)>,
    max_width: usize,
) -> Vec<(Line<'static>, T, WrapMeta)> {
    let width = max_width.max(1);
    let mut out = Vec::with_capacity(entries.len());

    for (line, tag) in entries {
        let line_style = line.style;
        if line.spans.is_empty() || line.spans.iter().all(|s| s.content.is_empty()) {
            out.push((Line::from("").style(line_style), tag, WrapMeta::default()));
            continue;
        }

        // Flatten into (char, style) pairs so wrapping preserves exact styles cleanly.
        let mut styled_chars: Vec<(char, Style)> = Vec::new();
        for span in line.spans {
            let style = span.style;
            for ch in span.content.chars() {
                styled_chars.push((ch, style));
            }
        }

        if styled_chars.is_empty() {
            out.push((Line::from("").style(line_style), tag, WrapMeta::default()));
            continue;
        }

        let total_w: usize = styled_chars
            .iter()
            .map(|(ch, _)| UnicodeWidthChar::width(*ch).unwrap_or(0))
            .sum();
        if total_w <= width {
            out.push((
                spans_from_styled_chars(&styled_chars).style(line_style),
                tag,
                WrapMeta::default(),
            ));
            continue;
        }

        // Determine smart continuation prefix (rail / hanging bullet indent / prose indent).
        let cont_prefix = compute_continuation_prefix(&styled_chars, width);
        let cont_prefix_w: usize = cont_prefix
            .iter()
            .map(|(ch, _)| UnicodeWidthChar::width(*ch).unwrap_or(0))
            .sum();

        let mut cursor = 0usize;
        let len = styled_chars.len();
        let mut first_row = true;
        let mut dropped_space = false;

        while cursor < len {
            let avail_w = if first_row {
                width
            } else {
                width.saturating_sub(cont_prefix_w).max(1)
            };
            let mut cur_w = 0usize;
            let mut end = cursor;
            let mut last_space: Option<usize> = None;

            while end < len {
                let ch = styled_chars[end].0;
                let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                if cur_w + cw > avail_w {
                    break;
                }
                cur_w += cw;
                if ch.is_whitespace() && end > cursor {
                    last_space = Some(end);
                }
                end += 1;
            }

            if end == cursor {
                // Single character wider than avail_w.
                end = (cursor + 1).min(len);
            } else if end < len
                && let Some(space_idx) = last_space
                && space_idx > cursor
            {
                let has_non_ws = styled_chars[cursor..space_idx]
                    .iter()
                    .any(|(c, _)| !c.is_whitespace());
                if has_non_ws {
                    end = space_idx + 1;
                }
            }

            let slice = &styled_chars[cursor..end];
            let trimmed_end = if end < len {
                slice
                    .iter()
                    .rposition(|(c, _)| !c.is_whitespace())
                    .map_or(slice.len(), |idx| idx + 1)
            } else {
                slice.len()
            };

            let row_line = if first_row || cont_prefix.is_empty() {
                spans_from_styled_chars(&slice[..trimmed_end]).style(line_style)
            } else {
                let mut combined = Vec::with_capacity(cont_prefix.len() + trimmed_end);
                combined.extend_from_slice(&cont_prefix);
                combined.extend_from_slice(&slice[..trimmed_end]);
                spans_from_styled_chars(&combined).style(line_style)
            };
            let meta = WrapMeta {
                continuation: !first_row,
                prefix_w: if first_row {
                    0
                } else {
                    cont_prefix_w.min(usize::from(u16::MAX)) as u16
                },
                joins_with_space: !first_row && dropped_space,
            };
            out.push((row_line, tag.clone(), meta));
            dropped_space = trimmed_end < slice.len();
            cursor = end;
            first_row = false;
        }
    }

    out
}

/// Computes the hanging indent or vertical rail prefix repeated on wrapped continuation lines.
fn compute_continuation_prefix(
    styled_chars: &[(char, Style)],
    max_width: usize,
) -> Vec<(char, Style)> {
    let max_prefix = (max_width / 3).min(12);
    if max_prefix < 2 {
        return Vec::new();
    }

    // 1. Count leading spaces.
    let mut i = 0usize;
    while i < styled_chars.len() && styled_chars[i].0 == ' ' && i < max_prefix {
        i += 1;
    }

    // 2. Vertical rail prefix (`┃`, `▎`, `│`) + trailing spaces (user cards, blockquotes, code, activity).
    if i < styled_chars.len() && matches!(styled_chars[i].0, '┃' | '▎' | '│') {
        let mut end = i + 1;
        while end < styled_chars.len() && styled_chars[end].0 == ' ' && end < max_prefix {
            end += 1;
        }
        if end <= max_prefix {
            return styled_chars[..end].to_vec();
        }
    }

    // 3. Bullet list (`• `) or numbered list (`1. `, `12. `) -> hanging space indent matching text start.
    if i < styled_chars.len() && styled_chars[i].0 == '•' {
        let mut end = i + 1;
        while end < styled_chars.len() && styled_chars[end].0 == ' ' && end < max_prefix {
            end += 1;
        }
        if end <= max_prefix {
            return vec![(' ', Style::default()); end];
        }
    }
    if i < styled_chars.len() && styled_chars[i].0.is_ascii_digit() {
        let mut d = i;
        while d < styled_chars.len() && styled_chars[d].0.is_ascii_digit() && d < max_prefix {
            d += 1;
        }
        if d + 1 < styled_chars.len()
            && styled_chars[d].0 == '.'
            && styled_chars[d + 1].0 == ' '
            && d + 2 <= max_prefix
        {
            return vec![(' ', Style::default()); d + 2];
        }
    }

    // 4. Plain leading indentation (e.g. 4-space editorial prose margin).
    if i > 0 && i <= max_prefix {
        return vec![(' ', Style::default()); i];
    }
    Vec::new()
}

fn spans_from_styled_chars(chars: &[(char, Style)]) -> Line<'static> {
    if chars.is_empty() {
        return Line::from("");
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut current_style = chars[0].1;
    let mut buf = String::new();

    for &(ch, style) in chars {
        if style != current_style {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), current_style));
            }
            current_style = style;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, current_style));
    }
    Line::from(spans)
}

/// Extracts the last fenced code block from a Markdown string (for `/copy code`).
pub fn extract_last_code_block(input: &str) -> Option<String> {
    let parser = Parser::new_ext(
        input,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
    );
    let mut in_fenced = false;
    let mut current = String::new();
    let mut last: Option<String> = None;

    for event in parser {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                in_fenced = true;
                current.clear();
            }
            Event::End(TagEnd::CodeBlock) => {
                if in_fenced {
                    let cleaned = current.trim_end_matches('\n').to_owned();
                    if !cleaned.is_empty() {
                        last = Some(cleaned);
                    }
                    in_fenced = false;
                    current.clear();
                }
            }
            Event::Text(text) if in_fenced => {
                current.push_str(&text);
            }
            _ => {}
        }
    }

    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_code_and_renders_tables_and_blockquotes() {
        let theme = Theme::neutral();
        let md = "\
> Calm quote line

| Crate | Purpose |
| --- | --- |
| hespa-tui | Terminal UI |
| hespa-proto | Wire types |

```rust
// check count
let count = 42;
let label = \"ready\";
```";

        let lines = render_markdown(md, &theme);
        let full_text: String = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(full_text.contains("▎ Calm quote line"));
        assert!(full_text.contains("hespa-tui"));
        assert!(full_text.contains("─┼─"));
        assert!(full_text.contains("let count = 42;"));

        // Verify syntax highlighting produced distinct keyword/number/string spans.
        let let_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content == "let");
        assert!(let_span.is_some());
        assert_eq!(let_span.map(|s| s.style.fg), Some(Some(theme.accent)));

        let num_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content == "42");
        assert_eq!(num_span.map(|s| s.style.fg), Some(Some(theme.warning)));

        let str_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content == "\"ready\"");
        assert_eq!(str_span.map(|s| s.style.fg), Some(Some(theme.success)));
    }

    #[test]
    fn wrap_lines_preserves_width_and_styles() {
        let style = Style::default().fg(Theme::neutral().accent);
        let long = Line::from(Span::styled(
            "alpha beta gamma delta epsilon zeta eta theta",
            style,
        ));
        let wrapped = wrap_lines(vec![long], 16);
        assert!(wrapped.len() >= 3);
        for line in &wrapped {
            let line_text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(
                UnicodeWidthStr::width(line_text.as_str()) <= 16,
                "wrapped line exceeded width: `{line_text}`"
            );
            for span in &line.spans {
                assert_eq!(span.style, style);
            }
        }
    }

    #[test]
    fn wrap_lines_preserves_user_rail_card_bg_and_bullet_hanging_indent() {
        let t = Theme::neutral();
        let rail_style = Style::default()
            .fg(t.accent_secondary)
            .bg(t.surface_elevated);
        let text_style = Style::default().fg(t.text).bg(t.surface_elevated);
        let user_line = Line::from(vec![
            Span::styled("  ┃  ", rail_style),
            Span::styled(
                "Implement OAuth2 PKCE flow and verify every single integration test cleanly",
                text_style,
            ),
        ])
        .style(Style::default().bg(t.surface_elevated));

        let wrapped_user = wrap_lines(vec![user_line], 32);
        assert!(wrapped_user.len() >= 3);
        for row in &wrapped_user {
            assert_eq!(row.style.bg, Some(t.surface_elevated));
            let s: String = row.spans.iter().map(|sp| sp.content.as_ref()).collect();
            assert!(
                s.starts_with("  ┃  "),
                "wrapped user card line must preserve ┃ rail: `{s}`"
            );
        }

        let bullet_line = Line::from(vec![
            Span::raw("    "),
            Span::styled("• ", Style::default().fg(t.accent_secondary)),
            Span::styled(
                "Clean hanging indentation keeps multi-line bullet lists crisp",
                Style::default().fg(t.text),
            ),
        ]);
        let wrapped_bullet = wrap_lines(vec![bullet_line], 28);
        assert!(wrapped_bullet.len() >= 2);
        let cont: String = wrapped_bullet[1]
            .spans
            .iter()
            .map(|sp| sp.content.as_ref())
            .collect();
        assert!(
            cont.starts_with("      "),
            "continuation line of bullet must align with hanging indent: `{cont}`"
        );
    }

    #[test]
    fn extract_last_code_block_returns_last_fenced_block_only() {
        assert_eq!(extract_last_code_block("plain text `inline`"), None);

        let md = "\
First block:
```bash
echo first
```

Second block:
```rust
fn answer() -> u32 {
    42
}
```
";
        assert_eq!(
            extract_last_code_block(md).as_deref(),
            Some("fn answer() -> u32 {\n    42\n}")
        );
    }

    #[test]
    fn renders_links_with_url_tasklists_clamped_tables_and_clickable_code_blocks() {
        let theme = Theme::neutral();
        let md = "\
Visit [Hespa Docs](https://example.com/docs) for details.

- [x] Implement cache
- [ ] Verify narrow terminal

| Column One Header | Column Two Very Long Header Value | Column Three Another Long Description |
| --- | --- | --- |
| alpha-value-1234567890 | beta-super-long-cell-value-0987654321 | gamma-extra-wide-cell-content-abcdef |

```rust
pub fn ping() -> &'static str {
    \"pong\"
}
```
";
        let rich = render_markdown_rich(md, &theme, Some(52));
        let full_text: String = rich
            .lines
            .iter()
            .map(|(l, _)| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            full_text.contains("Hespa Docs (https://example.com/docs)"),
            "links must preserve destination URL:\n{full_text}"
        );
        assert!(
            full_text.contains("[✓] Implement cache"),
            "checked tasklist item missing:\n{full_text}"
        );
        assert!(
            full_text.contains("[ ] Verify narrow terminal"),
            "unchecked tasklist item missing:\n{full_text}"
        );
        assert!(
            full_text.contains("[copy]"),
            "fenced code block header must expose [copy] pill:\n{full_text}"
        );
        assert_eq!(rich.code_blocks.len(), 1);
        assert!(rich.code_blocks[0].contains("pub fn ping()"));
        assert!(
            rich.lines.iter().any(|(_, tag)| *tag == Some(0)),
            "code block header row must carry CodeBlock index 0"
        );

        // Verify clamped table rows fit within 52 display columns.
        for (line, _) in &rich.lines {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            if text.contains(" │ ") || text.contains("─┼─") {
                assert!(
                    UnicodeWidthStr::width(text.as_str()) <= 52,
                    "table row exceeded clamped viewport width 52: `{text}`"
                );
            }
        }

        // Verify fenced code body lines paint `code_bg` across the entire card width.
        let code_body = rich
            .lines
            .iter()
            .find(|(l, _)| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .contains("pub fn ping")
            })
            .expect("code body line");
        assert!(
            code_body
                .0
                .spans
                .iter()
                .skip(1)
                .all(|s| s.style.bg == Some(theme.code_bg))
        );
        assert_eq!(code_body.1, Some(0));
    }

    #[test]
    fn fenced_code_card_aligns_borders_with_long_lines_and_shows_copied_feedback() {
        let theme = Theme::neutral();
        let md = "```\nssh prod-host-01 'grep ^API_SERVER_KEY= /srv/app/service/.env'\n```";
        let rich = render_markdown_rich_with_copied(md, &theme, Some(90), None);
        let card_rows: Vec<(&Line<'static>, Option<usize>)> = rich
            .lines
            .iter()
            .filter(|(_, tag)| *tag == Some(0))
            .map(|(l, tag)| (l, *tag))
            .collect();
        // Header + at least 1 code row + footer are ALL clickable (`Some(0)`).
        assert!(card_rows.len() >= 3);
        let widths: Vec<usize> = card_rows
            .iter()
            .map(|(l, _)| {
                l.spans
                    .iter()
                    .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                    .sum()
            })
            .collect();
        // Every row of the code card has identical width and fits within viewport width 90.
        assert!(widths.iter().all(|&w| w == widths[0] && w <= 90));

        // When copied, header flips cleanly from `[copy]` to `[copied ✓]`.
        let copied = render_markdown_rich_with_copied(md, &theme, Some(90), Some(0));
        let hdr_text: String = copied
            .lines
            .iter()
            .find(|(_, tag)| *tag == Some(0))
            .expect("header row")
            .0
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(hdr_text.contains("[copied ✓]"));
        assert!(!hdr_text.contains("[copy]"));
    }
}
