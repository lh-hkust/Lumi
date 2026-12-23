//! The msToken generation conf — bundled snapshot + remote F2 loader.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `auth/ms_token_conf.py` (`BUNDLED_MS_TOKEN_CONF`) and the conf-loading
//! half of `auth/ms_token_manager.py` (`_fetch_remote_conf`).
//!
//! # Why a bundled snapshot
//!
//! The live conf lives on `raw.githubusercontent.com`, which many networks
//! cannot reach inside the probe budget — and without a fallback every client
//! on such a network degraded to a random msToken, after which douyin answers
//! HTTP 403 to `/aweme/v1/web/aweme/post/` after a few pages. The reference
//! therefore ships a snapshot of the six fields and reads it only when GitHub
//! is unreachable inside its short probe budget; this port keeps the same
//! ladder: remote (1 h cache, 300 s failure backoff — see the manager) → last
//! fetched copy → bundled snapshot.
//!
//! # The purpose-built YAML-subset parser (and not a YAML crate)
//!
//! The remote document only ever needs the six known fields under
//! `f2.douyin.msToken`. Per the crate's dependency red line (zero new
//! external crates), this module hand-rolls a ~100-line parser for exactly
//! that known shape instead of pulling a YAML implementation:
//!
//! * two-space-indent block nesting (child lines indent deeper than their
//!   parent key's line),
//! * scalars — plain, `"…"`/`'…'`-quoted, and integers,
//! * block scalars — `|` (clip: one trailing newline) and `|-` (strip: none),
//! * comments — full-line `#` and trailing ` #`.
//!
//! Anything else (flow sequences, anchors, tags, `>` blocks, tabs) is out of
//! scope by design: the only documents this parser ever sees are the F2 conf
//! and the synthetic test fixture in `tests/fixtures/`. A document that does
//! not resolve to the six fields fails the same completeness check the
//! reference applies (`_REQUIRED_CONF_KEYS`), and the manager falls back —
//! a parser divergence can never produce a half-valid conf.
//!
//! The synthetic fixture (`tests/fixtures/f2_conf_synthetic.yaml`) mirrors
//! the real document's shape with a placeholder `strData` — no real token
//! appears anywhere in this crate.

use std::time::Duration;

use crate::error::safe_error_text;

/// How long a successfully loaded conf stays fresh (the reference's
/// `_cache_ttl_seconds`).
pub const CONF_CACHE_TTL: Duration = Duration::from_secs(3600);

/// The msToken generation conf — the six fields under `f2.douyin.msToken`
/// (the reference's required-key set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsTokenConf {
    /// The mssdk endpoint the generation POST targets.
    pub url: String,
    /// The `magic` payload field.
    pub magic: u64,
    /// The `version` payload field.
    pub version: u64,
    /// The `dataType` payload field.
    pub data_type: u64,
    /// The `ulr` payload field.
    pub ulr: u64,
    /// The opaque `strData` payload field.
    pub str_data: String,
}

/// The bundled snapshot of F2's douyin msToken generation config — the six
/// fields verbatim from the reference's `auth/ms_token_conf.py`
/// (`f2.douyin.msToken` of the F2 `conf.yaml`, captured 2026-09-06). Only
/// read when the live remote conf is unreachable inside the probe budget.
pub fn bundled_conf() -> MsTokenConf {
    MsTokenConf {
        url: concat!(
            "https://mssdk.bytedance.com/web/r/token?ms_appid=6383&msToken=T4bNG9W2rKF7hBNwaYssDE",
            "rnJEobDAk641DFaOn4hcsfAM8slpbZeKPM4Ml4rhDQq18iY8nQ0JR3J87SLZtDiDqtZdZawfBjCWAgtolQso",
            "EtG6MLETvo4fwr7F28zGJUFDdJgKEZHibNR0QshVBv28ygsQsJDzerKAtsgj9Pn5WsxyS1vfkiX3I%3D"
        )
        .to_owned(),
        magic: 538_969_122,
        version: 1,
        data_type: 8,
        ulr: 0,
        str_data: concat!(
            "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",
            "p0uF9MwDpyu="
        )
        .to_owned(),
    }
}

/// Fetches and parses the remote conf — the reference's `_fetch_remote_conf`
/// (GET the conf URL inside the probe budget, extract the
/// `f2.douyin.msToken` mapping, validate the six required keys).
///
/// Returns `None` on any failure (transport, shape, missing keys) — the
/// caller's backoff ladder decides what to use instead.
pub async fn fetch_remote_conf(http: &reqwest::Client, conf_url: &str) -> Option<MsTokenConf> {
    let raw = match http.get(conf_url).send().await {
        Ok(response) => response.text().await.ok()?,
        Err(err) => {
            // The raw error text can echo the conf URL — redact.
            tracing::warn!(
                error = %safe_error_text(&err.to_string()),
                "failed to load F2 msToken config"
            );
            return None;
        }
    };
    conf_from_yaml(&raw)
}

/// Extracts the `f2.douyin.msToken` conf out of a YAML document body —
/// the parse + navigate + validate half of the reference's
/// `_fetch_remote_conf`, split out so the fixture tests drive it directly
/// without a server.
pub fn conf_from_yaml(raw: &str) -> Option<MsTokenConf> {
    let root = parse_yaml_block(raw)?;
    let ms_token = root
        .map_get("f2")?
        .map_get("douyin")?
        .map_get("msToken")?
        .as_map()?;
    let field = |name: &str| -> Option<String> {
        ms_token
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.scalar_text().to_owned())
    };
    let int_field =
        |name: &str, parsed: &dyn Fn(&str) -> Option<u64>| -> Option<u64> { parsed(&field(name)?) };
    let parse_int = |text: &str| -> Option<u64> { text.trim().parse::<u64>().ok() };
    // Six required fields — the reference's `_REQUIRED_CONF_KEYS` gate:
    // a missing or non-integer field rejects the whole document.
    Some(MsTokenConf {
        url: field("url")?,
        magic: int_field("magic", &parse_int)?,
        version: int_field("version", &parse_int)?,
        data_type: int_field("dataType", &parse_int)?,
        ulr: int_field("ulr", &parse_int)?,
        str_data: field("strData")?,
    })
}

// ---------------------------------------------------------------------------
// The YAML-subset parser (see the module docs for the deliberate scope)
// ---------------------------------------------------------------------------

/// One parsed node: a mapping, or a scalar (plain, quoted, or block).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    /// A `key:` block with nested entries.
    Map(Vec<(String, Node)>),
    /// A scalar value (quotes stripped, block scalars joined).
    Scalar(String),
}

impl Node {
    /// The node as a mapping's entries, or `None` for a scalar.
    fn as_map(&self) -> Option<&Vec<(String, Node)>> {
        match self {
            Node::Map(entries) => Some(entries),
            Node::Scalar(_) => None,
        }
    }

    /// A child by key, or `None`.
    fn map_get(&self, key: &str) -> Option<&Node> {
        self.as_map()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The scalar's text; a mapping folds to the empty string (the required
    /// fields are all scalars, so a mapping where a scalar belongs fails
    /// validation downstream).
    fn scalar_text(&self) -> &str {
        match self {
            Node::Scalar(text) => text,
            Node::Map(_) => "",
        }
    }
}

/// Parses one indentation level's `key: value` lines, recursing into deeper
/// indents. Returns `None` only when the level has no entries at all (a
/// document that isn't a mapping). The root starts at the first line's own
/// indent; nested levels take their indent from their first child line.
fn parse_yaml_block(raw: &str) -> Option<Node> {
    // Working line view: (indent, content) with blanks/comments dropped.
    let mut lines: Vec<(usize, String)> = Vec::new();
    for line in raw.lines() {
        let content = strip_comment(line).trim_end();
        if content.trim().is_empty() {
            continue;
        }
        let line_indent = content.len() - content.trim_start().len();
        lines.push((line_indent, content.trim_start().to_owned()));
    }
    let root_indent = lines.first().map(|(indent, _)| *indent)?;
    parse_level(&lines, &mut 0, root_indent)
}

/// Parses the entries at exactly `indent`, consuming lines until the
/// indentation drops back below it.
fn parse_level(lines: &[(usize, String)], cursor: &mut usize, indent: usize) -> Option<Node> {
    let mut entries: Vec<(String, Node)> = Vec::new();
    while *cursor < lines.len() {
        let (line_indent, content) = &lines[*cursor];
        if *line_indent < indent {
            break;
        }
        if *line_indent > indent {
            // A deeper line where a same-level entry belongs — the document
            // shape is off; skip it (the field validation rejects the
            // result, never a half-valid conf).
            *cursor += 1;
            continue;
        }
        let Some((key, value)) = split_entry(content) else {
            *cursor += 1;
            continue;
        };
        *cursor += 1;
        let node = if value.is_empty() {
            // `key:` — a nested block at the next line's own (deeper)
            // indent, or an empty value when nothing is indented under it.
            match lines.get(*cursor) {
                Some((child_indent, _)) if *child_indent > indent => {
                    parse_level(lines, cursor, *child_indent).unwrap_or(Node::Scalar(String::new()))
                }
                _ => Node::Scalar(String::new()),
            }
        } else if value == "|" || value == "|-" {
            Node::Scalar(block_scalar(lines, cursor, indent, value == "|"))
        } else {
            Node::Scalar(unquote(&value))
        };
        entries.push((key, node));
    }
    if entries.is_empty() {
        return None;
    }
    Some(Node::Map(entries))
}

/// Collects a `|` / `|-` block scalar: every following line indented deeper
/// than the key's level, dedented by the block's own indent, joined with
/// newlines. `|` keeps one trailing newline (YAML clip), `|-` keeps none.
fn block_scalar(
    lines: &[(usize, String)],
    cursor: &mut usize,
    key_indent: usize,
    clip: bool,
) -> String {
    let mut collected: Vec<String> = Vec::new();
    let mut block_indent: Option<usize> = None;
    while *cursor < lines.len() {
        let (line_indent, content) = &lines[*cursor];
        if *line_indent <= key_indent {
            break;
        }
        let base = *block_indent.get_or_insert(*line_indent);
        // Dedent by the block's own indent; shallower inner lines keep
        // their extra spaces (YAML block semantics, simplified for the
        // single-line payload this parser actually serves).
        let dedent = line_indent.saturating_sub(base);
        collected.push(format!("{}{}", " ".repeat(dedent), content));
        *cursor += 1;
    }
    if collected.is_empty() {
        return String::new();
    }
    let mut text = collected.join("\n");
    if clip {
        text.push('\n');
    }
    text
}

/// Splits `key: value` (the value side may be empty — a nested block).
fn split_entry(content: &str) -> Option<(String, String)> {
    let (key, value) = content.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || key.starts_with('-') || key.starts_with('#') {
        return None;
    }
    Some((key.to_owned(), value.trim().to_owned()))
}

/// Strips a `#` comment: full-line or trailing (preceded by whitespace).
/// Quoted values never reach here with a `#` inside (the known documents
/// don't carry one); a `#` glued to a value stays part of it.
fn strip_comment(line: &str) -> &str {
    let trimmed_start = line.trim_start();
    if trimmed_start.starts_with('#') {
        return "";
    }
    if let Some(position) = line.find(" #") {
        return &line[..position];
    }
    line
}

/// Unwraps matching surrounding quotes from a scalar.
fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        return value[1..value.len() - 1].to_owned();
    }
    value.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The synthetic fixture mirrors the real F2 conf.yaml's shape with a
    /// placeholder `strData` (no real token anywhere — see the module docs).
    const SYNTHETIC_CONF: &str = include_str!("../../../tests/fixtures/f2_conf_synthetic.yaml");

    #[test]
    fn parses_the_synthetic_fixture_shape() {
        let conf = conf_from_yaml(SYNTHETIC_CONF).expect("synthetic conf parses");
        assert!(conf
            .url
            .starts_with("https://mssdk.example.invalid/web/r/token"));
        assert_eq!(conf.magic, 538_969_122);
        assert_eq!(conf.version, 1);
        assert_eq!(conf.data_type, 8);
        assert_eq!(conf.ulr, 0);
        assert_eq!(conf.str_data, "placeholder-not-a-real-payload");
    }

    #[test]
    fn quoted_scalars_and_comments_parse() {
        let conf = conf_from_yaml(
            "# leading comment\nf2:\n  douyin:\n    msToken:\n      url: \"https://x.example/a\"  # trailing comment\n      magic: 538969122\n      version: 1\n      dataType: 8\n      ulr: 0\n      strData: 'quoted-str'\n",
        )
        .expect("quoted/commented conf parses");
        assert_eq!(conf.url, "https://x.example/a");
        assert_eq!(conf.str_data, "quoted-str");
    }

    #[test]
    fn block_scalar_variants_parse() {
        let conf = conf_from_yaml(
            "f2:\n  douyin:\n    msToken:\n      url: https://x.example/a\n      magic: 1\n      version: 1\n      dataType: 8\n      ulr: 0\n      strData: |\n        line-one\n        line-two\n",
        )
        .expect("clip block parses");
        assert_eq!(conf.str_data, "line-one\nline-two\n");
        let conf = conf_from_yaml(
            "f2:\n  douyin:\n    msToken:\n      url: https://x.example/a\n      magic: 1\n      version: 1\n      dataType: 8\n      ulr: 0\n      strData: |-\n        line-one\n        line-two\n",
        )
        .expect("strip block parses");
        assert_eq!(conf.str_data, "line-one\nline-two");
    }

    #[test]
    fn missing_fields_reject_the_document() {
        let missing_str_data = "f2:\n  douyin:\n    msToken:\n      url: https://x.example/a\n      magic: 1\n      version: 1\n      dataType: 8\n      ulr: 0\n";
        assert!(conf_from_yaml(missing_str_data).is_none());
        let non_integer_magic = "f2:\n  douyin:\n    msToken:\n      url: https://x.example/a\n      magic: not-a-number\n      version: 1\n      dataType: 8\n      ulr: 0\n      strData: x\n";
        assert!(conf_from_yaml(non_integer_magic).is_none());
    }

    #[test]
    fn wrong_shapes_reject_instead_of_half_parsing() {
        assert!(conf_from_yaml("").is_none());
        assert!(conf_from_yaml("not: a: flat document").is_none());
        // No f2 root.
        assert!(conf_from_yaml("douyin:\n  msToken:\n    url: x\n").is_none());
        // msToken is a scalar, not a mapping.
        assert!(conf_from_yaml("f2:\n  douyin:\n    msToken: scalar\n").is_none());
    }

    /// The bundled snapshot is exactly the six fields the reference ships
    /// (`BUNDLED_MS_TOKEN_CONF`) — pinned structurally so a bad edit to the
    /// snapshot fails here instead of at runtime.
    #[test]
    fn bundled_conf_carries_the_reference_six_fields() {
        let conf = bundled_conf();
        assert!(conf
            .url
            .starts_with("https://mssdk.bytedance.com/web/r/token"));
        assert!(conf.url.contains("ms_appid=6383"));
        assert_eq!(conf.magic, 538_969_122);
        assert_eq!(conf.version, 1);
        assert_eq!(conf.data_type, 8);
        assert_eq!(conf.ulr, 0);
        assert!(conf.str_data.len() > 1000, "the reference strData is long");
    }

    /// Re-parsing a YAML document carrying the bundled values round-trips —
    /// the parser accepts the exact document shape it would fetch.
    #[test]
    fn bundled_conf_round_trips_through_the_parser() {
        let bundled = bundled_conf();
        let document = format!(
            "f2:\n  douyin:\n    msToken:\n      url: {}\n      magic: {}\n      version: {}\n      dataType: {}\n      ulr: {}\n      strData: {}\n",
            bundled.url, bundled.magic, bundled.version, bundled.data_type, bundled.ulr,
            bundled.str_data
        );
        assert_eq!(conf_from_yaml(&document), Some(bundled));
    }
}
