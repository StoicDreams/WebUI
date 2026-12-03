//! Builds a site's search index, `root_files/search-index.json`, which `webui-site-search` searches in the visitor's
//! browser. Each page is split into passages, one per heading, and long sections into several. Content only signed-in
//! visitors see is left out, since anyone can read the index.

use crate::prerender::{
    data_tokens, decode_entities, markdown_files, parse_page, read_json, route_for, site_origin,
    source_version,
};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

/// The index format `webui-site-search` reads. Change both together.
pub const INDEX_VERSION: u64 = 1;
/// Where the index is written, in `webapp`, and so where the site serves it: `/search-index.json`.
pub const INDEX_FILE: &str = "root_files/search-index.json";
/// Sections longer than this are split into several passages, so a result shows the part that matched.
const PASSAGE_LENGTH: usize = 700;
/// How deep embedded content (`webui-content src="/d/..."`) is followed.
const EMBED_DEPTH: usize = 3;

static RX_RESTRICTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<webui-restrict-to-role\b([^>]*)>(.*?)</webui-restrict-to-role>").unwrap()
});
static RX_ROLE_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\brole\s*=\s*["']?(-?\d+)"#).unwrap());
static RX_EMBED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<webui-content\b[^>]*\bsrc\s*=\s*["'](/d/[^"']+\.md)["'][^>]*>(?:\s*</webui-content>)?"#).unwrap()
});
static RX_HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<h([1-6])\b[^>]*>(.*?)</h[1-6]>").unwrap());
static RX_BLOCK_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)</(?:p|li|tr|td|th|pre|blockquote|div|table|ul|ol)>|<br\s*/?>").unwrap()
});
static RX_ANY_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]+>").unwrap());
static RX_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// A part of a page under one heading.
#[derive(Debug, PartialEq)]
pub struct Passage {
    pub url: String,
    pub page: String,
    pub heading: String,
    pub text: String,
}

/// Writes the site's search index from `webapp`. Returns how many passages it holds.
pub fn generate(webapp: &Path) -> Result<usize, String> {
    let index = fs::read_to_string(webapp.join("index.html")).map_err(|err| {
        format!(
            "could not read {}: {err}",
            webapp.join("index.html").display()
        )
    })?;
    let root_files = webapp.join("root_files");
    let config = read_json(&root_files.join("appConfig.json"));
    let nav = read_json(&root_files.join("nav.json"));
    let origin =
        site_origin(&index).ok_or("index.html has no og:url to build page addresses from")?;
    let pages_dir = webapp.join("d");
    let passages = site_passages(&pages_dir, &config, &nav, &origin);
    let refs: Vec<Vec<u8>> = source_files(webapp)
        .iter()
        .map(|file| fs::read(file).unwrap_or_default())
        .collect();
    let refs: Vec<&[u8]> = refs.iter().map(Vec::as_slice).collect();
    let json = index_json(&passages, &source_version(&refs));
    let target = webapp.join(INDEX_FILE);
    fs::write(&target, json)
        .map_err(|err| format!("could not write {}: {err}", target.display()))?;
    Ok(passages.len())
}

/// What the index is built from, in a fixed order: `appConfig.json`, `nav.json`, then every markdown file under `d/`
/// sorted by its path with `/` between folders. A change to any of them makes the index stale, which the site's tests
/// check by hashing the same files.
pub fn source_files(webapp: &Path) -> Vec<std::path::PathBuf> {
    let pages_dir = webapp.join("d");
    let mut pages: Vec<(String, std::path::PathBuf)> = markdown_files(&pages_dir)
        .into_iter()
        .map(|file| (relative(&pages_dir, &file), file))
        .collect();
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    let root_files = webapp.join("root_files");
    let mut files = vec![
        root_files.join("appConfig.json"),
        root_files.join("nav.json"),
    ];
    files.extend(pages.into_iter().map(|(_, file)| file));
    files
}

/// The index file's text: the format version, a hash of what it was built from, and the passages.
pub fn index_json(passages: &[Passage], source: &str) -> String {
    let passages: Vec<Value> = passages
        .iter()
        .map(|p| json!({ "url": p.url, "page": p.page, "heading": p.heading, "text": p.text }))
        .collect();
    let mut text = serde_json::to_string(&json!({
        "version": INDEX_VERSION,
        "source": source,
        "passages": passages,
    }))
    .unwrap_or_default();
    text.push('\n');
    text
}

/// Every public page's passages, in a fixed order.
pub fn site_passages(pages_dir: &Path, config: &Value, nav: &Value, origin: &str) -> Vec<Passage> {
    let tokens = data_tokens(config, origin);
    let dynamic: Vec<String> = config
        .get("dynNavRoutes")
        .and_then(Value::as_array)
        .map(|routes| {
            routes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    let restricted = restricted_routes(nav);
    let mut passages = Vec::new();
    for file in markdown_files(pages_dir) {
        let route = route_for(pages_dir, &file);
        if dynamic
            .iter()
            .any(|prefix| route.starts_with(prefix.as_str()))
            || restricted.contains(&route)
        {
            continue;
        }
        let Ok(markdown) = fs::read_to_string(&file) else {
            continue;
        };
        let mut read = vec![relative(pages_dir, &file)];
        let markdown = public_markdown(&markdown, pages_dir, EMBED_DEPTH, &mut read);
        let page = parse_page(&route, &markdown, &tokens);
        passages.extend(page_passages(&route, &page.title, &page.content));
    }
    passages
}

fn relative(pages_dir: &Path, file: &Path) -> String {
    file.strip_prefix(pages_dir)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Routes whose `nav.json` item needs a role other than 0 (0 is for guests), so only signed-in visitors see them.
pub fn restricted_routes(nav: &Value) -> HashSet<String> {
    let mut routes = HashSet::new();
    fn walk(items: &Value, routes: &mut HashSet<String>) {
        let Some(items) = items.as_array() else {
            return;
        };
        for item in items {
            let role = item.get("role").and_then(Value::as_i64).unwrap_or(0);
            if role != 0 {
                if let Some(url) = item.get("url").and_then(Value::as_str) {
                    routes.insert(url.trim_end_matches('/').to_lowercase().replace("//", "/"));
                    if url == "/" {
                        routes.insert("/".to_string());
                    }
                }
            }
            if let Some(children) = item.get("children") {
                walk(children, routes);
            }
        }
    }
    walk(nav, &mut routes);
    routes
}

/// The page's markdown as a guest sees it: sections for signed-in roles removed, and the site's own embedded content
/// (`webui-content src="/d/..."`) put in place, so its words are found on the page that shows them.
pub fn public_markdown(
    markdown: &str,
    pages_dir: &Path,
    depth: usize,
    read: &mut Vec<String>,
) -> String {
    let markdown = RX_RESTRICTED.replace_all(markdown, |caps: &regex::Captures| {
        let role = RX_ROLE_ATTR
            .captures(&caps[1])
            .and_then(|role| role[1].parse::<i64>().ok())
            .unwrap_or(1);
        if role == 0 {
            caps[2].to_string()
        } else {
            String::new()
        }
    });
    RX_EMBED
        .replace_all(&markdown, |caps: &regex::Captures| {
            let path = caps[1].trim_start_matches("/d/");
            if depth == 0 || path.contains("..") {
                return String::new();
            }
            let file = pages_dir.join(path);
            match fs::read_to_string(&file) {
                Ok(inner) => {
                    read.push(relative(pages_dir, &file));
                    format!(
                        "\n\n{}\n\n",
                        public_markdown(&inner, pages_dir, depth - 1, read)
                    )
                }
                Err(_) => String::new(),
            }
        })
        .into_owned()
}

/// Splits a page's plain HTML into passages, one per heading, with long sections split again.
pub fn page_passages(route: &str, title: &str, content: &str) -> Vec<Passage> {
    let mut passages = Vec::new();
    let mut add = |heading: &str, html: &str| {
        for text in split_long(&plain_text(html)) {
            passages.push(Passage {
                url: route.to_string(),
                page: title.to_string(),
                heading: heading.to_string(),
                text,
            });
        }
    };
    let mut heading = String::new();
    let mut last = 0;
    for caps in RX_HEADING.captures_iter(content) {
        let whole = caps.get(0).unwrap();
        add(&heading, &content[last..whole.start()]);
        heading = plain_text(&caps[2]);
        last = whole.end();
    }
    add(&heading, &content[last..]);
    passages
}

/// HTML as plain words, with the gaps between blocks kept as spaces.
pub fn plain_text(html: &str) -> String {
    let spaced = RX_BLOCK_END.replace_all(html, " ");
    // Inline tags such as <b> join their words as written; blocks already ended with a space above.
    let text = RX_ANY_TAG.replace_all(&spaced, "");
    let text = decode_entities(&text);
    RX_SPACE.replace_all(text.trim(), " ").into_owned()
}

/// Text in pieces of about [`PASSAGE_LENGTH`] characters, cut between sentences where it can.
pub fn split_long(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut pieces = Vec::new();
    let mut rest = text;
    while rest.chars().count() > PASSAGE_LENGTH {
        let limit = rest
            .char_indices()
            .nth(PASSAGE_LENGTH)
            .map_or(rest.len(), |(i, _)| i);
        let window = &rest[..limit];
        let cut = window
            .rfind(". ")
            .map(|i| i + 1)
            .filter(|&i| i > limit / 2)
            .or_else(|| window.rfind(' ').filter(|&i| i > limit / 2))
            .unwrap_or(limit);
        pieces.push(rest[..cut].trim().to_string());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        pieces.push(rest.to_string());
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn site(files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "search-index-test-{}-{}",
            std::process::id(),
            next_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn next_id() -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        NEXT.fetch_add(1, Ordering::SeqCst)
    }

    #[test]
    fn a_page_is_split_at_its_headings() {
        let passages = page_passages(
            "/help",
            "Help",
            "<p>Intro words.</p><h3>Refunds</h3><p>Within <b>30</b> days.</p><h3>Contact</h3><ul><li>Email</li><li>Chat</li></ul>",
        );
        let found: Vec<(&str, &str)> = passages
            .iter()
            .map(|p| (p.heading.as_str(), p.text.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("", "Intro words."),
                ("Refunds", "Within 30 days."),
                ("Contact", "Email Chat")
            ]
        );
        assert!(
            passages
                .iter()
                .all(|p| p.url == "/help" && p.page == "Help")
        );
    }

    #[test]
    fn long_sections_are_split_between_sentences() {
        let sentence = "This sentence is here to make a long section. ";
        let pieces = split_long(&sentence.repeat(40));
        assert!(pieces.len() > 1);
        assert!(
            pieces
                .iter()
                .all(|piece| piece.chars().count() <= PASSAGE_LENGTH)
        );
        assert!(pieces.iter().all(|piece| piece.ends_with('.')));
        assert_eq!(pieces.join(" "), sentence.repeat(40).trim());
    }

    #[test]
    fn sections_for_signed_in_roles_are_left_out_and_guest_sections_kept() {
        let dir = site(&[]);
        let mut read = Vec::new();
        let markdown = public_markdown(
            "Open words.\n<webui-restrict-to-role role=\"1\">\nSecret plans.\n</webui-restrict-to-role>\n<webui-restrict-to-role role=\"0\">\nSign in to see more.\n</webui-restrict-to-role>",
            &dir,
            EMBED_DEPTH,
            &mut read,
        );
        assert!(markdown.contains("Open words."));
        assert!(!markdown.contains("Secret plans."));
        assert!(markdown.contains("Sign in to see more."));
    }

    #[test]
    fn embedded_site_content_is_indexed_on_the_page_that_shows_it() {
        let dir = site(&[(
            "content/shared.md",
            "Shared answer.\n<webui-restrict-to-role role=\"2\">Hidden.</webui-restrict-to-role>",
        )]);
        let mut read = Vec::new();
        let markdown = public_markdown(
            "Page words.\n<webui-content src=\"/d/content/shared.md\"></webui-content>\n<webui-content src=\"https://cdn.myfi.ws/d/privacy.md\"></webui-content>",
            &dir,
            EMBED_DEPTH,
            &mut read,
        );
        assert!(markdown.contains("Shared answer."));
        assert!(!markdown.contains("Hidden."));
        assert_eq!(read, vec!["content/shared.md".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn nav_roles_other_than_guest_are_restricted() {
        let nav: Value = serde_json::from_str(
            r#"[{"url":"/"},{"url":"/api","role":0},{"url":"/companies","role":1},
            {"name":"Group","children":[{"url":"/Admin/","role":-1},{"url":"/docs"}]}]"#,
        )
        .unwrap();
        let routes = restricted_routes(&nav);
        let mut found: Vec<&str> = routes.iter().map(String::as_str).collect();
        found.sort();
        assert_eq!(found, vec!["/admin", "/companies"]);
    }

    #[test]
    fn the_site_index_holds_public_pages_only_and_changes_with_its_sources() {
        let dir = site(&[
            (
                "index.html",
                r#"<html><head><meta property="og:url" content="https://www.example.com/"></head></html>"#,
            ),
            (
                "root_files/appConfig.json",
                r#"{"appName":"Example","dynNavRoutes":["/content"]}"#,
            ),
            (
                "root_files/nav.json",
                r#"[{"url":"/"},{"url":"/account","role":1}]"#,
            ),
            (
                "d/root.md",
                "<webui-data data-page-title=\"Welcome to {APP_NAME}\"></webui-data>\n\nHello there.\n\n### Tools\n\nCompress images.",
            ),
            ("d/account.md", "Private account words."),
            ("d/content/part.md", "Only embedded."),
        ]);
        let webapp = dir.as_path();
        assert_eq!(generate(webapp), Ok(2));
        let first: Value =
            serde_json::from_str(&fs::read_to_string(webapp.join(INDEX_FILE)).unwrap()).unwrap();
        assert_eq!(first["version"], INDEX_VERSION);
        let passages = first["passages"].as_array().unwrap();
        assert_eq!(
            passages[0],
            json!({"url":"/","page":"Welcome to Example","heading":"","text":"Hello there."})
        );
        assert_eq!(passages[1]["heading"], "Tools");
        let text = fs::read_to_string(webapp.join(INDEX_FILE)).unwrap();
        assert!(!text.contains("Private account words."));
        assert!(!text.contains("Only embedded."));
        fs::write(webapp.join("d/root.md"), "Changed words.").unwrap();
        generate(webapp).unwrap();
        let second: Value =
            serde_json::from_str(&fs::read_to_string(webapp.join(INDEX_FILE)).unwrap()).unwrap();
        assert_ne!(first["source"], second["source"]);
        let _ = fs::remove_dir_all(dir);
    }
}
