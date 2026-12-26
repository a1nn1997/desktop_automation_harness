//! Web fetch and web search tools.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{object_schema, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::CallToolResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    /// "brave", "tavily", "duckduckgo", or None for auto-detection from available API keys.
    pub provider: Option<String>,
    pub timeout_secs: u64,
    pub max_fetch_chars: usize,
    pub user_agent: String,
    /// Override for the DuckDuckGo HTML endpoint (tests / self-hosted proxies).
    pub ddg_endpoint: String,
    /// Opt-in: allow web_fetch to reach loopback, private, link-local and
    /// cloud-metadata addresses (disabled by default to prevent SSRF).
    #[serde(default)]
    pub allow_private_addresses: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            provider: None,
            timeout_secs: 30,
            max_fetch_chars: 40_000,
            user_agent: "mcp-ide/0.1 (+https://github.com/mcp-ide)".into(),
            ddg_endpoint: "https://html.duckduckgo.com/html/".into(),
            allow_private_addresses: false,
        }
    }
}

fn blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || octets[0] == 0
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return blocked_ip(std::net::IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

async fn validate_fetch_url(url: &reqwest::Url, allow_private: bool) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        other => bail!("unsupported URL scheme `{other}` (only http and https are allowed)"),
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("URL has no host: {url}"))?;
    if allow_private {
        return Ok(());
    }
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        bail!("web_fetch refuses loopback address `{host}` (set web.allow_private_addresses=true to allow)");
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("resolving `{host}`"))?
        .collect();
    if addrs.is_empty() {
        bail!("host `{host}` did not resolve to any address");
    }
    for addr in addrs {
        if blocked_ip(addr.ip()) {
            bail!(
                "web_fetch refuses private or loopback address {} for `{host}` (set web.allow_private_addresses=true to allow)",
                addr.ip()
            );
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

pub struct WebTools {
    client: reqwest::Client,
    cfg: WebConfig,
}

impl WebTools {
    pub fn new(cfg: WebConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(1)))
            .user_agent(cfg.user_agent.clone())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building web HTTP client")?;
        Ok(Self { client, cfg })
    }

    pub async fn fetch(&self, url: &str, raw: bool, max_chars: usize) -> Result<String> {
        let parsed = reqwest::Url::parse(url).with_context(|| format!("invalid URL `{url}`"))?;
        let mut current = parsed;
        let mut redirects = 0usize;
        let resp = loop {
            validate_fetch_url(&current, self.cfg.allow_private_addresses).await?;
            let resp = self
                .client
                .get(current.clone())
                .send()
                .await
                .with_context(|| format!("GET {url}"))?;
            if resp.status().is_redirection() {
                let Some(location) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    break resp;
                };
                redirects += 1;
                if redirects > 10 {
                    bail!("too many redirects while fetching {url}");
                }
                let next = current
                    .join(location)
                    .with_context(|| format!("invalid redirect location `{location}`"))?;
                current = next;
                continue;
            }
            break resp;
        };
        let status = resp.status();
        let final_url = resp.url().to_string();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        // Cap the body we read (8 MiB) so a huge download cannot exhaust memory.
        let mut body = Vec::new();
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > 8 * 1024 * 1024 {
                break;
            }
        }
        if !status.is_success() {
            bail!(
                "HTTP {status} for {final_url}: {}",
                truncate_chars(&String::from_utf8_lossy(&body), 300)
            );
        }
        let encoding = charset_from_headers_or_meta(&content_type, &body);
        let text = encoding.decode(&body).0.into_owned();
        let is_html =
            content_type.contains("text/html") || content_type.contains("application/xhtml");
        let mut out = if raw || !is_html {
            text
        } else {
            let (title, text) = html_to_text(&text);
            match title {
                Some(t) if !t.is_empty() => format!("# {t}\n\n{text}"),
                _ => text,
            }
        };
        if out.trim().is_empty() {
            out = "(empty response body)".into();
        }
        let header = format!("URL: {final_url}\nContent-Type: {content_type}\n\n");
        Ok(truncate_chars(&format!("{header}{out}"), max_chars))
    }

    pub async fn search(&self, query: &str, count: usize) -> Result<Vec<SearchResult>> {
        let provider = self.resolve_provider()?;
        let count = count.clamp(1, 20);
        match provider.as_str() {
            "brave" => self.search_brave(query, count).await,
            "tavily" => self.search_tavily(query, count).await,
            "duckduckgo" => self.search_duckduckgo(query, count).await,
            other => {
                bail!("unknown web search provider `{other}` (use brave, tavily or duckduckgo)")
            }
        }
    }

    fn resolve_provider(&self) -> Result<String> {
        if let Some(p) = self
            .cfg
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            return Ok(p.to_ascii_lowercase());
        }
        if env_nonempty("BRAVE_API_KEY").is_some() {
            return Ok("brave".into());
        }
        if env_nonempty("TAVILY_API_KEY").is_some() {
            return Ok("tavily".into());
        }
        Ok("duckduckgo".into())
    }

    async fn search_brave(&self, query: &str, count: usize) -> Result<Vec<SearchResult>> {
        let key =
            env_nonempty("BRAVE_API_KEY").ok_or_else(|| anyhow!("BRAVE_API_KEY is not set"))?;
        let resp = self
            .client
            .get("https://api.search.brave.com/res/v1/web/search")
            .header("X-Subscription-Token", key)
            .header("Accept", "application/json")
            .query(&[("q", query), ("count", &count.to_string())])
            .send()
            .await
            .context("Brave search request")?;
        let status = resp.status();
        let body: Value = resp.json().await.context("parsing Brave search response")?;
        if !status.is_success() {
            bail!(
                "Brave search returned {status}: {}",
                truncate_chars(&body.to_string(), 300)
            );
        }
        let results = body
            .pointer("/web/results")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|r| {
                        Some(SearchResult {
                            title: strip_html(r.get("title")?.as_str()?),
                            url: r.get("url")?.as_str()?.to_string(),
                            snippet: strip_html(
                                r.get("description").and_then(Value::as_str).unwrap_or(""),
                            ),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(results)
    }

    async fn search_tavily(&self, query: &str, count: usize) -> Result<Vec<SearchResult>> {
        let key =
            env_nonempty("TAVILY_API_KEY").ok_or_else(|| anyhow!("TAVILY_API_KEY is not set"))?;
        let resp = self
            .client
            .post("https://api.tavily.com/search")
            .json(&json!({ "api_key": key, "query": query, "max_results": count }))
            .send()
            .await
            .context("Tavily search request")?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .context("parsing Tavily search response")?;
        if !status.is_success() {
            bail!(
                "Tavily search returned {status}: {}",
                truncate_chars(&body.to_string(), 300)
            );
        }
        let results = body
            .get("results")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|r| {
                        Some(SearchResult {
                            title: r.get("title")?.as_str()?.to_string(),
                            url: r.get("url")?.as_str()?.to_string(),
                            snippet: r
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(results)
    }

    async fn search_duckduckgo(&self, query: &str, count: usize) -> Result<Vec<SearchResult>> {
        let resp = self
            .client
            .post(&self.cfg.ddg_endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(format!(
                "q={}",
                percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC)
            ))
            .send()
            .await
            .context("DuckDuckGo search request")?;
        let status = resp.status();
        let html = resp.text().await?;
        if !status.is_success() {
            bail!("DuckDuckGo search returned {status}");
        }
        let results = parse_ddg_html(&html);
        if results.is_empty() && (html.contains("captcha") || html.contains("anomaly")) {
            bail!("DuckDuckGo blocked the request; set BRAVE_API_KEY or TAVILY_API_KEY for reliable search");
        }
        Ok(results.into_iter().take(count).collect())
    }
}

fn charset_from_headers_or_meta(content_type: &str, body: &[u8]) -> &'static encoding_rs::Encoding {
    if let Some(pos) = content_type.to_ascii_lowercase().find("charset=") {
        let raw = &content_type[pos + 8..];
        let label = raw
            .split([';', ' ', '"', '\'', ','])
            .next()
            .unwrap_or("")
            .trim();
        if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            return enc;
        }
    }
    let head_len = body.len().min(2048);
    let head = String::from_utf8_lossy(&body[..head_len]);
    let lower = head.to_ascii_lowercase();
    for marker in ["<meta charset=", "charset="] {
        if let Some(pos) = lower.find(marker) {
            let rest = &head[pos + marker.len()..];
            let rest = rest.trim_start_matches(['"', '\'', ' ']);
            let label: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .collect();
            if !label.is_empty() {
                if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
                    return enc;
                }
            }
        }
        if marker == "<meta charset=" {
            continue;
        }
    }
    if let Some((enc, _)) = encoding_rs::Encoding::for_bom(body) {
        return enc;
    }
    encoding_rs::UTF_8
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn format_results(query: &str, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("No results for `{query}`.");
    }
    let mut out = format!("Search results for `{query}`:\n");
    for (i, r) in results.iter().enumerate() {
        out.push_str(&format!(
            "\n{}. {}\n   {}\n   {}\n",
            i + 1,
            r.title,
            r.url,
            r.snippet
        ));
    }
    out
}

/// Register `web_fetch` and `web_search`.
pub fn register(registry: &ToolRegistry, cfg: WebConfig) -> Result<()> {
    let tools = std::sync::Arc::new(WebTools::new(cfg.clone())?);

    {
        let tools = tools.clone();
        let max_default = cfg.max_fetch_chars;
        registry.register_fn(
            "web_fetch",
            "Fetch an http(s) URL and return its contents. HTML is converted to readable text (set `raw` to get the original markup).",
            object_schema(
                json!({
                    "url": {"type": "string", "description": "http(s) URL to fetch"},
                    "raw": {"type": "boolean", "description": "Return raw body instead of extracted text (default false)"},
                    "max_chars": {"type": "integer", "minimum": 10, "description": "Maximum characters returned"}
                }),
                &["url"],
            ),
            move |args| {
                let tools = tools.clone();
                async move {
                    let url = req_str(&args, "url")?;
                    let raw = super::opt_bool(&args, "raw")?.unwrap_or(false);
                    let max_chars = opt_u64(&args, "max_chars")?.map(|v| v as usize).unwrap_or(max_default);
                    let text = tools.fetch(url, raw, max_chars).await?;
                    Ok(CallToolResult::text(text))
                }
            },
        );
    }

    registry.register_fn(
        "web_search",
        "Search the web. Uses Brave or Tavily when BRAVE_API_KEY/TAVILY_API_KEY is set, otherwise DuckDuckGo HTML. Returns titles, URLs and snippets.",
        object_schema(
            json!({
                "query": {"type": "string", "description": "Search query"},
                "count": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Number of results (default 5)"}
            }),
            &["query"],
        ),
        move |args| {
            let tools = tools.clone();
            async move {
                let query = req_str(&args, "query")?;
                let count = opt_u64(&args, "count")?.unwrap_or(5) as usize;
                let results = tools.search(query, count).await?;
                Ok(CallToolResult::text(format_results(query, &results)))
            }
        },
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// HTML helpers
// ---------------------------------------------------------------------------

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex must compile"))
}

pub fn strip_html(fragment: &str) -> String {
    let tag = re(&TAG_RE, r"(?s)<[^>]+>");
    decode_entities(&tag.replace_all(fragment, ""))
        .trim()
        .to_string()
}

static TAG_RE: OnceLock<Regex> = OnceLock::new();
static COMMENT_RE: OnceLock<Regex> = OnceLock::new();
static NOISE_RE: OnceLock<Regex> = OnceLock::new();
static TITLE_RE: OnceLock<Regex> = OnceLock::new();
static LI_RE: OnceLock<Regex> = OnceLock::new();
static BLOCK_RE: OnceLock<Regex> = OnceLock::new();
static ENTITY_RE: OnceLock<Regex> = OnceLock::new();
static SPACES_RE: OnceLock<Regex> = OnceLock::new();
static BLANKS_RE: OnceLock<Regex> = OnceLock::new();
static DDG_ANCHOR_RE: OnceLock<Regex> = OnceLock::new();
static DDG_SNIPPET_RE: OnceLock<Regex> = OnceLock::new();
static HREF_RE: OnceLock<Regex> = OnceLock::new();

pub fn decode_entities(input: &str) -> String {
    let re = re(&ENTITY_RE, r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);");
    re.replace_all(input, |caps: &regex::Captures| {
        let ent = &caps[1];
        if let Some(num) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
            return u32::from_str_radix(num, 16)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or(' ')
                .to_string();
        }
        if let Some(num) = ent.strip_prefix('#') {
            return num
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .unwrap_or(' ')
                .to_string();
        }
        match ent {
            "amp" => "&".into(),
            "lt" => "<".into(),
            "gt" => ">".into(),
            "quot" => "\"".into(),
            "apos" | "#39" => "'".into(),
            "nbsp" => " ".into(),
            "mdash" => "—".into(),
            "ndash" => "–".into(),
            "hellip" => "…".into(),
            "copy" => "©".into(),
            "rsquo" => "'".into(),
            "lsquo" => "'".into(),
            "ldquo" => "\"".into(),
            "rdquo" => "\"".into(),
            _ => caps[0].to_string(),
        }
    })
    .into_owned()
}

/// Convert an HTML document into readable plain text; also returns the `<title>`.
pub fn html_to_text(html: &str) -> (Option<String>, String) {
    let title = re(&TITLE_RE, r"(?is)<title[^>]*>(.*?)</title>")
        .captures(html)
        .map(|c| {
            decode_entities(&c[1])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|t| !t.is_empty());

    let mut s = re(&COMMENT_RE, r"(?s)<!--.*?-->")
        .replace_all(html, " ")
        .into_owned();
    let noise = r"(?is)<head\b[^>]*>.*?</head\s*>|<script\b[^>]*>.*?</script\s*>|<style\b[^>]*>.*?</style\s*>|<noscript\b[^>]*>.*?</noscript\s*>|<svg\b[^>]*>.*?</svg\s*>|<template\b[^>]*>.*?</template\s*>|<iframe\b[^>]*>.*?</iframe\s*>|<canvas\b[^>]*>.*?</canvas\s*>";
    s = re(&NOISE_RE, noise).replace_all(&s, " ").into_owned();
    s = re(&LI_RE, r"(?i)<li\b[^>]*>")
        .replace_all(&s, "\n- ")
        .into_owned();
    s = re(
        &BLOCK_RE,
        r"(?i)</?(p|div|br|tr|table|h[1-6]|section|article|header|footer|nav|main|aside|ul|ol|pre|blockquote|hr|form|figure|figcaption)\b[^>]*>",
    )
    .replace_all(&s, "\n")
    .into_owned();
    s = re(&TAG_RE, r"(?s)<[^>]+>")
        .replace_all(&s, " ")
        .into_owned();
    s = decode_entities(&s);

    let spaces = re(&SPACES_RE, r"[ \t\r\f\v]+");
    let mut lines: Vec<String> = s
        .lines()
        .map(|line| spaces.replace_all(line.trim(), " ").trim().to_string())
        .collect();
    // Trim leading/trailing blank lines and collapse runs of 2+ blank lines.
    while lines.first().map(|l| l.is_empty()).unwrap_or(false) {
        lines.remove(0);
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    let text = re(&BLANKS_RE, r"\n{3,}")
        .replace_all(&lines.join("\n"), "\n\n")
        .into_owned();
    (title, text)
}

fn unescape_url(u: &str) -> String {
    let u = u.trim().replace("&amp;", "&");
    // DuckDuckGo wraps outbound links in /l/?uddg=<encoded>&rut=...
    if let Some(pos) = u.find("uddg=") {
        let rest = &u[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8_lossy()
            .to_string();
        if decoded.starts_with("http://") || decoded.starts_with("https://") {
            return decoded;
        }
    }
    if u.starts_with("//") {
        return format!("https:{u}");
    }
    u
}

/// Parse DuckDuckGo's HTML results page.
pub fn parse_ddg_html(html: &str) -> Vec<SearchResult> {
    let anchor_re = re(
        &DDG_ANCHOR_RE,
        r#"(?s)<a\b[^>]*class="[^"]*result__a[^"]*"[^>]*>.*?</a>"#,
    );
    let href_re = re(&HREF_RE, r#"(?s)href="([^"]+)""#);
    let snippet_re = re(
        &DDG_SNIPPET_RE,
        r#"(?s)<a\b[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#,
    );

    let anchors: Vec<_> = anchor_re.find_iter(html).collect();
    let mut out = Vec::new();
    for (i, m) in anchors.iter().enumerate() {
        let anchor = m.as_str();
        let inner_start = anchor.find('>').map(|p| p + 1).unwrap_or(0);
        let inner_end = anchor.rfind("</a>").unwrap_or(anchor.len());
        let title = strip_html(&anchor[inner_start..inner_end]);
        let Some(href) = href_re.captures(anchor).map(|c| c[1].to_string()) else {
            continue;
        };
        let url = unescape_url(&href);
        if title.is_empty() || url.is_empty() {
            continue;
        }
        // Only look for the snippet belonging to this result (before the next
        // result anchor) so a missing snippet cannot shift later ones.
        let end = anchors.get(i + 1).map(|n| n.start()).unwrap_or(html.len());
        let search_end = end.min(m.end().saturating_add(16_000));
        let slice = html.get(m.end()..search_end).unwrap_or("");
        let snippet = snippet_re
            .captures(slice)
            .map(|c| strip_html(&c[1]))
            .unwrap_or_default();
        out.push(SearchResult {
            title,
            url,
            snippet,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<html><head><title> Hello &amp; World </title>
        <style>body { color: red }</style><script>alert("x")</script></head>
        <body><!-- comment --><h1>Heading</h1><p>First &lt;paragraph&gt; &#39;quoted&#39;.</p>
        <ul><li>One</li><li>Two</li></ul><a href="/x">link</a></body></html>"#;

    #[test]
    fn html_to_text_extracts_title_and_readable_body() {
        let (title, text) = html_to_text(SAMPLE);
        assert_eq!(title.as_deref(), Some("Hello & World"));
        assert!(!text.contains("color: red"));
        assert!(!text.contains("alert"));
        assert!(!text.contains("comment"));
        assert!(text.contains("Heading"));
        assert!(text.contains("First <paragraph> 'quoted'."), "{text}");
        assert!(text.contains("- One"), "{text}");
        assert!(text.contains("- Two"), "{text}");
        assert!(text.contains("link"));
    }

    #[test]
    fn parses_ddg_html_with_redirect_links() {
        let html = r#"
        <div class="result">
          <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1&amp;rut=abc">Example <b>A</b></a>
          <a class="result__snippet" href="x">First <b>snippet</b> &amp; more</a>
        </div>
        <div class="result">
          <a class="result__a" href="https://rust-lang.org/">Rust</a>
          <a class="result__snippet">Second snippet</a>
        </div>"#;
        let results = parse_ddg_html(html);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Example A");
        assert_eq!(results[0].url, "https://example.com/a?b=1");
        assert_eq!(results[0].snippet, "First snippet & more");
        assert_eq!(results[1].url, "https://rust-lang.org/");
        assert_eq!(results[1].snippet, "Second snippet");
    }

    #[test]
    fn rejects_non_http_urls() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tools = WebTools::new(WebConfig::default()).unwrap();
        let err = rt
            .block_on(tools.fetch("file:///etc/passwd", false, 1000))
            .unwrap_err();
        assert!(err.to_string().contains("unsupported URL scheme"));
    }
}
