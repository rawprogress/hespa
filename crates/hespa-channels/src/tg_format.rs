//! Renders agent Markdown as Telegram HTML (`parse_mode = "HTML"`).
//!
//! HTML is used instead of MarkdownV2 because only `&`, `<` and `>` need escaping, so
//! arbitrary agent text cannot break the parser. Supported: fenced code blocks (with
//! language), inline code, bold, italic, strikethrough, links, headings (bold), block
//! quotes, bullet lists and pipe tables (monospaced). Every tag is emitted as a balanced
//! pair; anything unrecognized stays literal (escaped). If Telegram still rejects a
//! message, the caller resends it as plain text.

/// Escapes text for Telegram HTML.
pub(crate) fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn fence_marker(line: &str) -> Option<(&'static str, &str)> {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("```") {
        return Some(("```", rest.trim()));
    }
    if let Some(rest) = t.strip_prefix("~~~") {
        return Some(("~~~", rest.trim()));
    }
    None
}

/// Converts Markdown to Telegram HTML.
pub(crate) fn markdown_to_telegram_html(md: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let lines: Vec<&str> = md.split('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];

        // Fenced code block.
        if let Some((fence, info)) = fence_marker(line) {
            let lang: String = info
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '#' | '.'))
                .collect();
            let mut code: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                code.push(lines[i]);
                i += 1;
            }
            i += 1; // closing fence (or end of input)
            let body = escape_html(&code.join("\n"));
            out.push(if lang.is_empty() {
                format!("<pre>{body}</pre>")
            } else {
                format!("<pre><code class=\"language-{lang}\">{body}</code></pre>")
            });
            continue;
        }

        let trimmed = line.trim_start();

        // Pipe table: keep it monospaced so columns line up.
        if trimmed.starts_with('|') {
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                rows.push(lines[i]);
                i += 1;
            }
            out.push(format!("<pre>{}</pre>", escape_html(&rows.join("\n"))));
            continue;
        }

        // Block quote (consecutive `>` lines).
        if trimmed.starts_with('>') {
            let mut quoted = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let l = lines[i].trim_start().trim_start_matches('>');
                quoted.push(render_inline(l.strip_prefix(' ').unwrap_or(l)));
                i += 1;
            }
            out.push(format!("<blockquote>{}</blockquote>", quoted.join("\n")));
            continue;
        }

        // Heading.
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            out.push(format!(
                "<b>{}</b>",
                render_inline(trimmed[hashes..].trim())
            ));
            i += 1;
            continue;
        }

        // Bullet list item.
        let indent = &line[..line.len() - trimmed.len()];
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            out.push(format!("{indent}• {}", render_inline(rest)));
            i += 1;
            continue;
        }

        out.push(render_inline(line));
        i += 1;
    }
    out.join("\n")
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// Finds `delim` in `chars[from..]` such that the content is non-empty and does not start
/// or end with whitespace. Returns the index of the closing delimiter.
fn find_closing(chars: &[char], from: usize, delim: &[char], word_bound: bool) -> Option<usize> {
    if from >= chars.len() || chars[from].is_whitespace() {
        return None;
    }
    let n = delim.len();
    let mut j = from + 1;
    while j + n <= chars.len() {
        if chars[j..j + n] == *delim
            && !chars[j - 1].is_whitespace()
            && (!word_bound || !is_word(chars.get(j + n).copied()))
        {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// Renders one line of inline Markdown.
fn render_inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = if i == 0 { None } else { Some(chars[i - 1]) };

        // Inline code: a run of N backticks closed by the same run.
        if c == '`' {
            let run = chars[i..].iter().take_while(|c| **c == '`').count();
            let delim = vec!['`'; run];
            let mut j = i + run;
            let mut close = None;
            while j + run <= chars.len() {
                if chars[j..j + run] == *delim && chars.get(j + run) != Some(&'`') {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = close
                && end > i + run
            {
                let code: String = chars[i + run..end].iter().collect();
                out.push_str("<code>");
                out.push_str(&escape_html(code.trim()));
                out.push_str("</code>");
                i = end + run;
                continue;
            }
            out.push_str(&"`".repeat(run));
            i += run;
            continue;
        }

        // Link: [text](url)
        if c == '['
            && let Some(close_br) = chars[i + 1..].iter().position(|c| *c == ']')
        {
            let label_end = i + 1 + close_br;
            if chars.get(label_end + 1) == Some(&'(')
                && let Some(close_par) = chars[label_end + 2..].iter().position(|c| *c == ')')
            {
                let url: String = chars[label_end + 2..label_end + 2 + close_par]
                    .iter()
                    .collect();
                let url = url.trim();
                let label: String = chars[i + 1..label_end].iter().collect();
                let allowed = ["http://", "https://", "mailto:", "tg://"]
                    .iter()
                    .any(|p| url.starts_with(p));
                if allowed && !label.is_empty() && !url.contains(char::is_whitespace) {
                    out.push_str(&format!(
                        "<a href=\"{}\">{}</a>",
                        escape_html(url),
                        render_inline(&label)
                    ));
                    i = label_end + 2 + close_par + 1;
                    continue;
                }
            }
        }

        // Bold (** / __), strikethrough (~~), italic (* / _).
        let pairs: [(&[char], &str, bool); 5] = [
            (&['*', '*'], "b", false),
            (&['_', '_'], "b", true),
            (&['~', '~'], "s", false),
            (&['*'], "i", false),
            (&['_'], "i", true),
        ];
        let mut matched = false;
        for (delim, tag, word_bound) in pairs {
            let n = delim.len();
            if i + n <= chars.len()
                && chars[i..i + n] == *delim
                && !(word_bound && is_word(prev))
                && chars.get(i + n) != Some(&delim[0])
                && let Some(end) = find_closing(&chars, i + n, delim, word_bound)
            {
                let inner: String = chars[i + n..end].iter().collect();
                out.push_str(&format!("<{tag}>{}</{tag}>", render_inline(&inner)));
                i = end + n;
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }

        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// True when a Telegram API error means the HTML could not be parsed.
pub(crate) fn is_entity_parse_error(description: &str) -> bool {
    let d = description.to_ascii_lowercase();
    d.contains("can't parse entities")
        || d.contains("can't find end of")
        || d.contains("unsupported start tag")
        || d.contains("unexpected end tag")
        || d.contains("entity")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_code_blocks_with_language_and_escapes() {
        let md = "Run this:\n```rust\nfn main() { if a < b && c > d {} }\n```\ndone";
        assert_eq!(
            markdown_to_telegram_html(md),
            "Run this:\n<pre><code class=\"language-rust\">fn main() { if a &lt; b &amp;&amp; c &gt; d {} }</code></pre>\ndone"
        );
        assert_eq!(
            markdown_to_telegram_html("~~~\nplain\n~~~"),
            "<pre>plain</pre>"
        );
        // Unclosed fence still renders as code.
        assert_eq!(
            markdown_to_telegram_html("```sh\nls"),
            "<pre><code class=\"language-sh\">ls</code></pre>"
        );
    }

    #[test]
    fn renders_inline_markup() {
        assert_eq!(
            markdown_to_telegram_html("**Bold** and *it* and `x<y` and ~~old~~"),
            "<b>Bold</b> and <i>it</i> and <code>x&lt;y</code> and <s>old</s>"
        );
        assert_eq!(
            markdown_to_telegram_html("see [docs](https://example.com/a?b=1&c=2)"),
            "see <a href=\"https://example.com/a?b=1&amp;c=2\">docs</a>"
        );
        assert_eq!(
            markdown_to_telegram_html("**nested `code` here**"),
            "<b>nested <code>code</code> here</b>"
        );
    }

    #[test]
    fn leaves_ambiguous_markers_literal() {
        assert_eq!(
            markdown_to_telegram_html("snake_case_name and 2 * 3 * 4"),
            "snake_case_name and 2 * 3 * 4"
        );
        assert_eq!(markdown_to_telegram_html("a ** b"), "a ** b");
        assert_eq!(markdown_to_telegram_html("`unclosed"), "`unclosed");
        assert_eq!(
            markdown_to_telegram_html("[x](javascript:alert(1))"),
            "[x](javascript:alert(1))"
        );
        assert_eq!(markdown_to_telegram_html("<script>"), "&lt;script&gt;");
    }

    #[test]
    fn renders_block_structure() {
        let md =
            "## Plan\n- step *one*\n  * nested\n> quoted **text**\n> more\n| a | b |\n|---|---|";
        assert_eq!(
            markdown_to_telegram_html(md),
            "<b>Plan</b>\n• step <i>one</i>\n  • nested\n<blockquote>quoted <b>text</b>\nmore</blockquote>\n<pre>| a | b |\n|---|---|</pre>"
        );
    }

    #[test]
    fn detects_parse_errors() {
        assert!(is_entity_parse_error(
            "Bad Request: can't parse entities: Unsupported start tag \"x\" at byte offset 3"
        ));
        assert!(!is_entity_parse_error(
            "Forbidden: bot was blocked by the user"
        ));
    }
}
