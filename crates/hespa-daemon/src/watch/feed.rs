//! RSS 2.0, RSS 1.0 (RDF) and Atom parsing for `feed_watch` jobs.
//!
//! Elements are matched by local name so namespaced variants (`content:encoded`,
//! `dc:date`, `atom:link`) work without namespace bookkeeping.

use roxmltree::{Document, Node, ParsingOptions};

/// Longest item summary kept (characters, after HTML stripping).
const SUMMARY_MAX_CHARS: usize = 600;
/// Most items read from one feed document.
const MAX_ITEMS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    pub title: String,
    pub items: Vec<FeedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedItem {
    /// Stable identity: `guid` / `id`, else link, else title + date.
    pub id: String,
    pub title: String,
    pub link: Option<String>,
    pub published: Option<String>,
    pub summary: String,
}

/// Parses an RSS or Atom document. Items keep document order (usually newest first).
pub fn parse_feed(bytes: &[u8]) -> Result<Feed, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "feed is not valid UTF-8".to_owned())?
        .trim_start_matches('\u{feff}');
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 500_000,
    };
    let doc = Document::parse_with_options(text, opts)
        .map_err(|e| format!("feed is not well-formed XML: {e}"))?;
    let root = doc.root_element();
    match root.tag_name().name() {
        "rss" => {
            let channel = child(root, "channel").ok_or("RSS feed has no <channel>")?;
            Ok(Feed {
                title: child_text(channel, "title").unwrap_or_default(),
                items: children(channel, "item")
                    .take(MAX_ITEMS)
                    .map(rss_item)
                    .collect(),
            })
        }
        "RDF" => Ok(Feed {
            title: child(root, "channel")
                .and_then(|c| child_text(c, "title"))
                .unwrap_or_default(),
            items: children(root, "item")
                .take(MAX_ITEMS)
                .map(rss_item)
                .collect(),
        }),
        "feed" => Ok(Feed {
            title: child_text(root, "title").unwrap_or_default(),
            items: children(root, "entry")
                .take(MAX_ITEMS)
                .map(atom_entry)
                .collect(),
        }),
        other => Err(format!(
            "unsupported feed format (root element <{other}>; expected RSS or Atom)"
        )),
    }
}

fn rss_item(item: Node<'_, '_>) -> FeedItem {
    let title = child_text(item, "title").unwrap_or_default();
    let link = child_text(item, "link").filter(|l| !l.is_empty());
    let published = child_text(item, "pubDate")
        .or_else(|| child_text(item, "date"))
        .filter(|d| !d.is_empty());
    let body = child_text(item, "description")
        .or_else(|| child_text(item, "encoded"))
        .unwrap_or_default();
    let id = child_text(item, "guid")
        .filter(|g| !g.is_empty())
        .or_else(|| {
            item.attribute(("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "about"))
                .map(str::to_owned)
        })
        .or_else(|| link.clone())
        .unwrap_or_else(|| format!("{title}|{}", published.as_deref().unwrap_or("")));
    FeedItem {
        id,
        title: clean_inline(&title),
        link,
        published,
        summary: summarize(&body),
    }
}

fn atom_entry(entry: Node<'_, '_>) -> FeedItem {
    let title = child_text(entry, "title").unwrap_or_default();
    let link = children(entry, "link")
        .find(|l| matches!(l.attribute("rel"), None | Some("alternate")))
        .or_else(|| child(entry, "link"))
        .and_then(|l| l.attribute("href"))
        .map(str::to_owned);
    let published = child_text(entry, "published")
        .or_else(|| child_text(entry, "updated"))
        .filter(|d| !d.is_empty());
    let body = child_text(entry, "summary")
        .or_else(|| child_text(entry, "content"))
        .unwrap_or_default();
    let id = child_text(entry, "id")
        .filter(|i| !i.is_empty())
        .or_else(|| link.clone())
        .unwrap_or_else(|| format!("{title}|{}", published.as_deref().unwrap_or("")));
    FeedItem {
        id,
        title: clean_inline(&title),
        link,
        published,
        summary: summarize(&body),
    }
}

fn children<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> Option<Node<'a, 'i>> {
    children(node, name).next()
}

/// All descendant text of the first `name` child (CDATA included), trimmed.
fn child_text(node: Node<'_, '_>, name: &'static str) -> Option<String> {
    child(node, name).map(|c| {
        c.descendants()
            .filter(Node::is_text)
            .filter_map(|t| t.text())
            .collect::<String>()
            .trim()
            .to_owned()
    })
}

fn clean_inline(raw: &str) -> String {
    collapse_ws(&decode_entities(&strip_tags(raw)))
}

fn summarize(raw: &str) -> String {
    let clean = clean_inline(raw);
    if clean.chars().count() <= SUMMARY_MAX_CHARS {
        return clean;
    }
    let mut out: String = clean.chars().take(SUMMARY_MAX_CHARS).collect();
    out.push('…');
    out
}

/// Removes HTML tags (feeds often carry escaped HTML in descriptions).
pub(crate) fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_entities(raw: &str) -> String {
    raw.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss_with_guid_cdata_and_html() {
        let xml = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/">
  <channel>
    <title>Release Notes</title>
    <item>
      <title>v2.0 &amp; more</title>
      <link>https://example.com/v2</link>
      <guid isPermaLink="false">rel-2</guid>
      <pubDate>Tue, 08 Dec 2026 10:00:00 GMT</pubDate>
      <description><![CDATA[<p>Big <b>release</b>&nbsp;today.</p>]]></description>
    </item>
    <item>
      <title>v1.9</title>
      <link>https://example.com/v1-9</link>
    </item>
  </channel>
</rss>"#;
        let feed = parse_feed(xml.as_bytes()).unwrap();
        assert_eq!(feed.title, "Release Notes");
        assert_eq!(feed.items.len(), 2);
        assert_eq!(feed.items[0].id, "rel-2");
        assert_eq!(feed.items[0].title, "v2.0 & more");
        assert_eq!(feed.items[0].summary, "Big release today.");
        assert_eq!(feed.items[1].id, "https://example.com/v1-9");
    }

    #[test]
    fn parses_atom_and_rdf() {
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Blog</title>
  <entry>
    <id>urn:uuid:1</id>
    <title type="html">Hello</title>
    <link rel="self" href="https://example.com/self"/>
    <link rel="alternate" href="https://example.com/hello"/>
    <updated>2026-12-08T10:00:00Z</updated>
    <summary>First post</summary>
  </entry>
</feed>"#;
        let feed = parse_feed(atom.as_bytes()).unwrap();
        assert_eq!(feed.title, "Blog");
        assert_eq!(feed.items[0].id, "urn:uuid:1");
        assert_eq!(
            feed.items[0].link.as_deref(),
            Some("https://example.com/hello")
        );
        assert_eq!(
            feed.items[0].published.as_deref(),
            Some("2026-12-08T10:00:00Z")
        );

        let rdf = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/">
  <channel rdf:about="https://example.com/"><title>Old</title></channel>
  <item rdf:about="https://example.com/a"><title>A</title><link>https://example.com/a</link></item>
</rdf:RDF>"#;
        let feed = parse_feed(rdf.as_bytes()).unwrap();
        assert_eq!(feed.title, "Old");
        assert_eq!(feed.items[0].id, "https://example.com/a");
    }

    #[test]
    fn rejects_dtds_and_non_feeds() {
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE rss [<!ENTITY a "aaaa">]><rss><channel><title>&a;</title></channel></rss>"#;
        assert!(parse_feed(bomb.as_bytes()).is_err());
        assert!(parse_feed(b"<html><body/></html>").is_err());
        assert!(parse_feed(b"not xml").is_err());
    }
}
