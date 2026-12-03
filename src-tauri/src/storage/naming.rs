//! Naming template engine (T 1.6, FR-LB-02): the pure function that turns
//! one work's metadata plus the naming configuration into its on-disk
//! directory path.
//!
//! # Rules implemented (domain: 库与账号模型 §1.4)
//!
//! * **LIB-DIR-01 — variable whitelist.** A template may reference exactly
//!   these ten variables: `{id} {title} {author} {author_id} {date} {year}
//!   {month} {day} {type} {mode}`. The default template is
//!   [`DEFAULT_TEMPLATE`] = `{date}_{title}_{id}`. Any other name inside
//!   braces is rejected by [`validate_template`], with every offending
//!   name listed (FR-LB-02-A3). The template must also contain `{id}`: the
//!   id is what keeps two same-titled works from sharing a directory
//!   ("文件名可读且永不冲突") and what lets the library find a work again
//!   from its directory name (LIB-DIR-02's 可反查 guarantee).
//! * **LIB-DIR-02 — cleaning and truncation.** Every path component is
//!   sanitized (see [Cleaning](#cleaning-lib-dir-02) below) and capped at
//!   [`MAX_COMPONENT_BYTES`]. When the work name must be truncated, the
//!   complete id stays at the tail: the text before the id's last
//!   occurrence is shortened instead, so a directory name always maps back
//!   to its work.
//! * **LIB-DIR-03 — path determinism.** The engine is a pure function of
//!   `(config, input)`: no clock, no IO, no randomness. The same work
//!   metadata under the same configuration always yields the exact same
//!   path, byte for byte — the property that makes "判重 + 补下"
//!   naturally idempotent.
//!
//! # Directory hierarchy
//!
//! ```text
//! {library_root}/{platform}/{author}/[{mode}/]{work}/
//! ```
//!
//! * **platform layer** — the input's platform spelling, not configurable
//!   here (the caller decides the directory form of the platform name).
//! * **author layer** — one of nickname | sec_uid | nickname_sec_uid
//!   ([`AuthorDirStyle`]; default `nickname_sec_uid`, matching the
//!   data-model example `抖音/作者昵称_sec_uid/`).
//! * **mode layer** — post | like | collect ([`ListMode`]); present iff
//!   `group_by_mode` (default on, matching the domain layout). The
//!   `{mode}` template variable renders independently of this layer
//!   switch.
//! * **work layer** — the naming template's rendering, sanitized and
//!   truncated with the id kept whole.
//!
//! # Cleaning (LIB-DIR-02)
//!
//! A character is replaced with `_` when any supported filesystem rejects
//! it in a path component — the union of the three targets' rules: the
//! C0 controls and DEL (U+0000–U+001F, U+007F — Windows; NUL additionally
//! everywhere), and `<>:"/\|?*` (Windows; `/` also on macOS/Linux).
//! Everything else — CJK, emoji, fullwidth punctuation — survives
//! verbatim.
//!
//! After the character pass, each component additionally:
//!
//! 1. loses trailing dots and whitespace: Windows cannot create a
//!    component ending in them (it silently drops them, which would make
//!    the computed path differ from the created one);
//! 2. has a Windows reserved device name defused by inserting `_` after
//!    the base (the text before the first dot, compared
//!    case-insensitively): `con` → `con_`, `CON` → `CON_`, `aux.json` →
//!    `aux_.json`, `CoM1.lpt1` → `CoM1_.lpt1`;
//! 3. falls back to `_` if it comes out empty (a title of only dots) —
//!    which also makes `.` and `..` traversal impossible by construction.
//!
//! # Length caps
//!
//! * [`MAX_COMPONENT_BYTES`] = 255 UTF-8 bytes per component. NTFS caps a
//!   component at 255 UTF-16 units and APFS/ext4 at 255 bytes, and a
//!   UTF-8 byte count is never smaller than the UTF-16 unit count, so a
//!   255-byte component is legal on all three.
//! * [`MAX_TOTAL_PATH_BYTES`] = 1023 bytes for the full path — macOS's
//!   PATH_MAX (1024, including the NUL terminator) is the tightest total
//!   limit among the targets. (Linux allows 4096; Windows needs the
//!   long-path manifest beyond 260 — a deployment concern the
//!   file-placement layer, T 1.7, owns.) The check is conservative on
//!   Windows because the byte length is never smaller than the UTF-16
//!   unit count there either.
//!
//! # The date variables
//!
//! `{date}` renders `YYYY-MM-DD`; `{year}`/`{month}`/`{day}` render its
//! zero-padded parts. The date comes from the work's publish time,
//! converted at a fixed UTC+8 offset — the home-market clock the platform
//! itself displays, and a constant so the result never depends on the
//! machine's timezone. A work without a publish time (or with one no
//! calendar can represent) falls back to the input's explicit
//! `fallback_date` — the caller pins it (the T 1.8 pipeline passes the
//! download date), which keeps the engine clock-free. If a date variable
//! is needed and neither is present, the engine refuses with
//! [`NamingError::MissingDate`] instead of inventing a date.
//!
//! # The work layer keeps the id whole (LIB-DIR-02)
//!
//! The template renders *around* its last `{id}` slot: everything before
//! it renders into a head piece, everything after into a tail piece, and
//! earlier `{id}` occurrences render into the head as ordinary cleaned
//! text — only the last slot is the anchor. The work component is then
//! **assembled, never searched**: the pre-sanitized id (see
//! [`clean_work_id`]) is placed verbatim between the two pieces, so the
//! id's position inside the component is known by construction at
//! every later step, and no substring search can ever pick a wrong or
//! missing match.
//!
//! * **Fitting.** While `head + id + tail` fits under
//!   [`MAX_COMPONENT_BYTES`] with one byte to spare, the template's
//!   layout is kept. Otherwise the tail is dropped first (the id moves
//!   to the tail, per LIB-DIR-02) and the head is shortened at a UTF-8
//!   character boundary, still with the byte of headroom.
//! * **The reserved-name fix.** The assembled component's base (text
//!   before its first dot) is defused by inserting `_` after it —
//!   except when that insertion point would land *inside* the id span
//!   (the component's first dot sits inside the id), where the `_`
//!   moves to the head/id boundary instead: the id stays whole, and the
//!   new base contains `_`, which no reserved name does. The headroom
//!   byte is exactly what bounds this insertion, so the result can
//!   never exceed the cap.
//!
//! The result therefore always *contains* the complete id (the
//! library's look-up key), and ends with it whenever the id slot is
//! the template's last variable or truncation dropped the tail.
//!
//! # T 1.8 boundary
//!
//! [`NameInput`] is naming-local on purpose: the T 1.8 pipeline owns the
//! `WorkMeta` → `NameInput` mapping (including the fallback-date choice).
//! [`WorkKind`] and [`ListMode`] mirror the platform contract's stable
//! codes without importing them, so storage keeps no dependency on the
//! platform layer (platform semantics stay on the platform side of the
//! boundary; only the mapping task knows both).

use std::path::PathBuf;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};

/// The default naming template (LIB-DIR-01): `{date}_{title}_{id}`.
pub const DEFAULT_TEMPLATE: &str = "{date}_{title}_{id}";

/// Per-component cap, in UTF-8 bytes. 255 is NTFS's component limit in
/// UTF-16 units and APFS/ext4's in bytes; a UTF-8 byte count is never
/// smaller than the UTF-16 unit count, so one constant covers all three
/// filesystems.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Full-path cap, in bytes: macOS's PATH_MAX (1024) minus the NUL
/// terminator — the tightest total limit among the shipping targets.
pub const MAX_TOTAL_PATH_BYTES: usize = 1023;

/// The fixed UTC+8 offset every publish timestamp converts through (see
/// module docs: the platform's home-market clock, constant on purpose —
/// LIB-DIR-03 forbids results that drift with the machine's timezone).
/// `east` is not a const fn in the locked chrono; `east_opt` is.
const PLATFORM_HOME_OFFSET: FixedOffset = match FixedOffset::east_opt(8 * 3600) {
    Some(offset) => offset,
    None => panic!("UTC+8 is a valid fixed offset"),
};

/// The Windows reserved device names (case-insensitive, and reserved in
/// any extension form — hence the base-name comparison in
/// [`fix_windows_reserved`]). The classic DOS set plus the superscript
/// forms current Microsoft naming guidance adds (COM¹–³, LPT¹–³):
/// defusing a name that merely resembles one costs nothing; missing one
/// that is reserved breaks the path on Windows.
const WINDOWS_RESERVED_BASES: [&str; 28] = [
    "CON", "PRN", "AUX", "NUL", //
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", //
    "COM¹", "COM²", "COM³", //
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", //
    "LPT¹", "LPT²", "LPT³",
];

/// The publish date of a work in the platform's home-market clock (the
/// fixed UTC+8 the date variables convert through, see the module docs).
///
/// Public so the Manifest projection (T 1.7, `storage::manifest`) derives
/// a work's manifest `date` through the *same* conversion the `{date}`
/// directory variable uses — one concept, one function, so the line's
/// date can never drift from the directory name's date. `None` when no
/// calendar can represent the timestamp; the caller falls back exactly
/// like the engine does.
pub fn publish_date(published_at: i64) -> Option<NaiveDate> {
    DateTime::from_timestamp(published_at, 0)
        .map(|moment| moment.with_timezone(&PLATFORM_HOME_OFFSET).date_naive())
}

// ---------------------------------------------------------------------------
// Layer enums
// ---------------------------------------------------------------------------

/// The list a work was collected from (登记来源 ListMode): the mode layer
/// directory (`post` | `like` | `collect`) and the `{mode}` template
/// variable. Mirrors the platform contract's list semantics without
/// importing them; the T 1.8 pipeline does the mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    /// An author's own posted work.
    Post,
    /// A work from a likes list.
    Like,
    /// A work from a favorites/collection list.
    Collect,
}

impl ListMode {
    /// The stable directory/IPC code.
    pub fn code(self) -> &'static str {
        match self {
            ListMode::Post => "post",
            ListMode::Like => "like",
            ListMode::Collect => "collect",
        }
    }

    /// The mode for a stable code — the decode side of [`Self::code`],
    /// used by the storage layer to decode library-entry rows. `None`
    /// for any other spelling (including SQL `NULL` handled by the
    /// caller).
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "post" => Some(ListMode::Post),
            "like" => Some(ListMode::Like),
            "collect" => Some(ListMode::Collect),
            _ => None,
        }
    }
}

/// The content shape of a work, for the `{type}` variable. Mirrors the
/// platform contract's `WorkType` codes (`video` | `image_gallery` |
/// `image`) without importing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// A single video.
    Video,
    /// An ordered set of two or more images (图集).
    ImageGallery,
    /// Exactly one image.
    Image,
}

impl WorkKind {
    /// The stable directory/IPC code — identical to the platform
    /// contract's `WorkType::code`.
    pub fn code(self) -> &'static str {
        match self {
            WorkKind::Video => "video",
            WorkKind::ImageGallery => "image_gallery",
            WorkKind::Image => "image",
        }
    }

    /// The kind for a stable code — the decode side of [`Self::code`],
    /// used by the storage layer to decode library-entry rows. `None`
    /// for any other spelling.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "video" => Some(WorkKind::Video),
            "image_gallery" => Some(WorkKind::ImageGallery),
            "image" => Some(WorkKind::Image),
            _ => None,
        }
    }
}

/// How the author layer directory is spelled (LIB-DIR 作者层:
/// nickname | sec_uid | nickname_sec_uid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthorDirStyle {
    /// The author's display name only.
    Nickname,
    /// The author's platform-side id only (douyin: sec_uid).
    SecUid,
    /// `{nickname}_{sec_uid}` — the data-model example's form; the
    /// default. An empty nickname degrades to the sec_uid alone.
    #[default]
    NicknameSecUid,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a naming template is rejected (FR-LB-02-A3: validation refuses and
/// names every illegal variable).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    /// The template is the empty string.
    #[error("the naming template is empty")]
    EmptyTemplate,

    /// A `{` that no `}` ever closes. `at` is its byte offset; `text` is
    /// the unclosed remainder starting at the brace.
    #[error("the naming template has a '{{' at byte {at} that is never closed: {text:?}")]
    UnclosedBrace {
        /// Byte offset of the unclosed `{`.
        at: usize,
        /// The template from the unclosed `{` to the end.
        text: String,
    },

    /// Every variable outside the LIB-DIR-01 whitelist, deduplicated in
    /// first-appearance order.
    #[error(
        "the naming template uses unknown variables {unknown:?}; allowed: \
         id, title, author, author_id, date, year, month, day, type, mode"
    )]
    UnknownVariables {
        /// The offending variable names, without braces.
        unknown: Vec<String>,
    },

    /// The template references no `{id}`. The id is what keeps directory
    /// names unique between same-titled works and what makes a directory
    /// name mappable back to its work.
    #[error(
        "the naming template must contain the {{id}} variable — it is what \\
         keeps names unique and lets the library look a work up from its \\
         directory name (LIB-DIR-02)"
    )]
    MissingIdVariable,
}

/// Errors from building a work's directory path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NamingError {
    /// The configured template is invalid (FR-LB-02-A3).
    #[error(transparent)]
    Template(#[from] TemplateError),

    /// The work id sanitizes to nothing (empty, or only dots/whitespace).
    #[error(
        "the work id is empty after cleaning — a work without a usable id \\
         cannot be placed on disk"
    )]
    EmptyWorkId,

    /// The work id alone exceeds the component cap. It cannot be
    /// truncated without breaking the look-up guarantee, so it is
    /// rejected instead (pathological adapter output).
    #[error(
        "the work id alone is {len} bytes, over the {cap}-byte component \\
         limit — it cannot be truncated without breaking look-up, so this \\
         work cannot be placed"
    )]
    OversizedWorkId {
        /// The sanitized id's length in bytes.
        len: usize,
        /// The component cap it exceeded.
        cap: usize,
    },

    /// The template needs a date variable but the work carries no publish
    /// time and the caller supplied no fallback date.
    #[error(
        "the work has no publish time and no fallback date was supplied — \\
         the naming template needs a date; pass a fallback date (e.g. the \\
         download date) with the input"
    )]
    MissingDate,

    /// The computed path exceeds the total-path cap — move the library
    /// root closer to the drive root or shorten the author/title.
    #[error(
        "the computed library path is {total} bytes, over the {cap}-byte \\
         total-path limit"
    )]
    PathTooLong {
        /// The computed full-path length in bytes.
        total: usize,
        /// The total-path cap.
        cap: usize,
    },
}

// ---------------------------------------------------------------------------
// Template model
// ---------------------------------------------------------------------------

/// One whitelisted template variable (LIB-DIR-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variable {
    Id,
    Title,
    Author,
    AuthorId,
    Date,
    Year,
    Month,
    Day,
    Type,
    Mode,
}

impl Variable {
    /// Resolves a brace content against the whitelist. Exact,
    /// case-sensitive match — `{TITLE}` is an unknown variable, by
    /// design: the whitelist is the whitelist.
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "id" => Some(Self::Id),
            "title" => Some(Self::Title),
            "author" => Some(Self::Author),
            "author_id" => Some(Self::AuthorId),
            "date" => Some(Self::Date),
            "year" => Some(Self::Year),
            "month" => Some(Self::Month),
            "day" => Some(Self::Day),
            "type" => Some(Self::Type),
            "mode" => Some(Self::Mode),
            _ => None,
        }
    }

    /// Whether any of the four variables needs the resolved date.
    const fn needs_date(self) -> bool {
        matches!(self, Self::Date | Self::Year | Self::Month | Self::Day)
    }
}

/// One parsed template segment: literal text or a variable slot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// Verbatim template text (still sanitized at the component level —
    /// templates may legally contain characters a component may not).
    Literal(String),
    /// A whitelisted variable slot.
    Variable(Variable),
}

/// A validated template, parsed once at engine construction and rendered
/// per work.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTemplate {
    segments: Vec<Segment>,
    /// Whether any segment renders a date variable — only then does the
    /// engine resolve (and possibly reject for) a date.
    uses_date: bool,
}

/// Parses a non-empty template. Grammar: literal text runs, with `{name}`
/// substituting a whitelisted variable; a `}` outside a substitution is
/// literal; a `{` whose run has no closing `}` is an
/// [`TemplateError::UnclosedBrace`]. Unknown names are collected (the
/// whole list, deduplicated) rather than failing at the first —
/// FR-LB-02-A3 lists every illegal variable.
fn parse_template(template: &str) -> Result<ParsedTemplate, TemplateError> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut uses_date = false;
    let mut has_id = false;
    let mut cursor = 0usize; // byte offset of the first unscanned byte

    while let Some(open_rel) = template[cursor..].find('{') {
        let open = cursor + open_rel;
        let Some(close_rel) = template[open + 1..].find('}') else {
            return Err(TemplateError::UnclosedBrace {
                at: open,
                text: template[open..].to_string(),
            });
        };
        let name = &template[open + 1..open + 1 + close_rel];
        if cursor < open {
            segments.push(Segment::Literal(template[cursor..open].to_string()));
        }
        match Variable::from_name(name) {
            Some(variable) => {
                has_id |= matches!(variable, Variable::Id);
                uses_date |= variable.needs_date();
                segments.push(Segment::Variable(variable));
            }
            None => {
                if !unknown.iter().any(|known| known == name) {
                    unknown.push(name.to_string());
                }
                // Keep the walk structurally uniform on the error path.
                segments.push(Segment::Literal(
                    template[open..open + 1 + close_rel + 1].to_string(),
                ));
            }
        }
        cursor = open + 1 + close_rel + 1;
    }
    if cursor < template.len() {
        segments.push(Segment::Literal(template[cursor..].to_string()));
    }

    if !unknown.is_empty() {
        return Err(TemplateError::UnknownVariables { unknown });
    }
    if !has_id {
        return Err(TemplateError::MissingIdVariable);
    }
    Ok(ParsedTemplate {
        segments,
        uses_date,
    })
}

/// Parses a template with the empty-string check the engine needs.
fn parse_validated(template: &str) -> Result<ParsedTemplate, TemplateError> {
    if template.is_empty() {
        return Err(TemplateError::EmptyTemplate);
    }
    parse_template(template)
}

impl ParsedTemplate {
    /// Renders the template *around* its last `{id}` slot — the anchor:
    /// everything before it renders into the head piece, everything
    /// after into the tail piece. The anchor itself is not rendered —
    /// the caller places the pre-sanitized id between the two pieces,
    /// so its position is known by construction (see the module docs).
    /// Earlier `{id}` occurrences render into the head as ordinary
    /// cleaned text; only the last slot is the anchor.
    ///
    /// Variable values are character-cleaned here; template literals
    /// join them raw and are character-cleaned with the piece (see
    /// `clean_interior`), because a template may legally contain
    /// characters a path component may not.
    fn render_around_id(
        &self,
        input: &NameInput,
        id: &str,
        date: Option<&NaiveDate>,
    ) -> (String, String) {
        let anchor = self
            .segments
            .iter()
            .rposition(|segment| matches!(segment, Segment::Variable(Variable::Id)))
            // `parse_template` rejects templates without `{id}`
            // (MissingIdVariable), so a parsed template always has one.
            .expect("a validated template contains an {id} slot");
        let mut head = String::new();
        let mut tail = String::new();
        for (index, segment) in self.segments.iter().enumerate() {
            if index == anchor {
                continue;
            }
            let out = if index < anchor { &mut head } else { &mut tail };
            match segment {
                Segment::Literal(text) => out.push_str(text),
                Segment::Variable(variable) => match variable {
                    // An earlier `{id}` occurrence: ordinary head text.
                    Variable::Id => push_cleaned(out, id),
                    Variable::Title => push_cleaned(out, input.title.as_deref().unwrap_or("")),
                    Variable::Author => push_cleaned(out, &input.author_nickname),
                    Variable::AuthorId => push_cleaned(out, &input.author_id),
                    Variable::Type => out.push_str(input.work_kind.code()),
                    Variable::Mode => out.push_str(input.mode.code()),
                    Variable::Date | Variable::Year | Variable::Month | Variable::Day => {
                        // `uses_date` templates resolve the date before
                        // rendering, so the slot always has one here.
                        let date = date.expect("date variables render only after resolution");
                        let part = match variable {
                            Variable::Date => {
                                format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
                            }
                            Variable::Year => format!("{:04}", date.year()),
                            Variable::Month => format!("{:02}", date.month()),
                            _ => format!("{:02}", date.day()),
                        };
                        out.push_str(&part);
                    }
                },
            }
        }
        (head, tail)
    }
}

// ---------------------------------------------------------------------------
// Component sanitization (LIB-DIR-02)
// ---------------------------------------------------------------------------

/// Whether any target filesystem rejects this character inside a path
/// component (see module docs: Windows's control + punctuation set is the
/// union of the three targets').
const fn is_illegal_component_char(c: char) -> bool {
    c.is_ascii_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Appends `value` with every illegal character replaced by `_`.
fn push_cleaned(out: &mut String, value: &str) {
    for c in value.chars() {
        out.push(if is_illegal_component_char(c) { '_' } else { c });
    }
}

/// Whether the component's base (text before the first dot,
/// case-insensitive) is a Windows reserved device name.
fn is_windows_reserved_base(base: &str) -> bool {
    WINDOWS_RESERVED_BASES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(base))
}

/// Defuses a reserved base by inserting `_` after it: `con` → `con_`,
/// `aux.json` → `aux_.json`. Insertion only — never deletes — so any
/// substring (the work id in particular) survives.
fn fix_windows_reserved(component: &str) -> String {
    let base_len = component.find('.').unwrap_or(component.len());
    if !is_windows_reserved_base(&component[..base_len]) {
        return component.to_string();
    }
    let mut fixed = String::with_capacity(component.len() + 1);
    fixed.push_str(&component[..base_len]);
    fixed.push('_');
    fixed.push_str(&component[base_len..]);
    fixed
}

/// Character-cleans one piece of component text (a standalone
/// component, or an interior piece assembled into one): every illegal
/// character becomes `_`.
fn clean_interior(raw: &str) -> String {
    raw.chars()
        .map(|c| if is_illegal_component_char(c) { '_' } else { c })
        .collect()
}

/// Strips the trailing dots and whitespace Windows cannot create (see
/// module docs).
fn strip_component_tail(s: &str) -> &str {
    s.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

/// The full sanitization pipeline for one standalone component's text.
/// May return an empty string (callers decide the empty fallback).
///
/// Order: character replacement → trailing dot/whitespace strip →
/// reserved-base fix. The strip runs before the reserved check so that
/// `con.` becomes `con` and is then seen as reserved.
fn sanitize_component_raw(raw: &str) -> String {
    fix_windows_reserved(strip_component_tail(&clean_interior(raw)))
}

/// Cuts to at most `max_bytes` without splitting a character (UTF-8
/// boundary). `max_bytes` must leave a char intact — `floor_char_boundary`
/// is still unstable, hence the hand-rolled walk.
fn truncate_at_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Sanitizes, then fits an already-sanitized component under `cap`:
/// truncate one byte of headroom below the cap and re-sanitize — the cut
/// can leave a trailing dot or bare a reserved base (`con.` cut to
/// `con`). Each round strictly shrinks the string, so this terminates
/// after one re-sanitize; the loop is the safety net.
fn fit_cleaned(mut component: String, cap: usize) -> String {
    while component.len() > cap {
        component = sanitize_component_raw(truncate_at_char_boundary(&component, cap - 1));
    }
    if component.is_empty() {
        "_".to_string()
    } else {
        component
    }
}

/// Sanitizes and caps one non-work layer component.
fn fit_component(raw: &str, cap: usize) -> String {
    fit_cleaned(sanitize_component_raw(raw), cap)
}

/// Sanitizes the work id and enforces its two hard requirements
/// (LIB-DIR-02): non-empty, and no longer than a component — an id that
/// cannot fit whole cannot be truncated without breaking look-up, so it
/// is rejected instead.
fn clean_work_id(raw: &str) -> Result<String, NamingError> {
    let id = sanitize_component_raw(raw);
    if id.is_empty() {
        return Err(NamingError::EmptyWorkId);
    }
    if id.len() > MAX_COMPONENT_BYTES {
        return Err(NamingError::OversizedWorkId {
            len: id.len(),
            cap: MAX_COMPONENT_BYTES,
        });
    }
    Ok(id)
}

// ---------------------------------------------------------------------------
// Inputs and configuration
// ---------------------------------------------------------------------------

/// Everything a work's directory name is built from (LIB-DIR-01's ten
/// variables plus the layer inputs). The T 1.8 pipeline owns the
/// `WorkMeta` → `NameInput` mapping; the engine only consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameInput {
    /// The platform layer's directory spelling (e.g. `douyin` or `抖音`).
    /// The caller picks the form; the engine sanitizes it like any other
    /// component.
    pub platform: String,
    /// The work's platform-side id — the `{id}` variable.
    pub work_id: String,
    /// The work's title — the `{title}` variable; missing renders empty.
    pub title: Option<String>,
    /// The author's display name — the `{author}` variable and the
    /// author layer's nickname part.
    pub author_nickname: String,
    /// The author's platform-side id (douyin: sec_uid) — the
    /// `{author_id}` variable and the author layer's id part.
    pub author_id: String,
    /// Unix-epoch seconds of publication — the source of the date
    /// variables (converted at fixed UTC+8; see module docs).
    pub published_at: Option<i64>,
    /// The explicit fallback date for works without a usable publish
    /// time (the T 1.8 pipeline pins it, e.g. the download date). Needed
    /// only when the template uses a date variable.
    pub fallback_date: Option<NaiveDate>,
    /// The content shape — the `{type}` variable.
    pub work_kind: WorkKind,
    /// The list the work was collected from — the `{mode}` variable and
    /// the mode layer.
    pub mode: ListMode,
}

/// The naming configuration one engine instance is pinned to: the
/// template plus the layer-style switches plus the library root.
/// Defaults follow the domain model: `{date}_{title}_{id}`,
/// nickname_sec_uid authors, mode directories on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingConfig {
    /// The library root every computed path hangs below.
    pub library_root: PathBuf,
    /// The work-layer naming template (LIB-DIR-01).
    pub template: String,
    /// The author layer's spelling.
    pub author_style: AuthorDirStyle,
    /// Whether the mode layer directory is inserted (default on).
    pub group_by_mode: bool,
}

impl Default for NamingConfig {
    fn default() -> Self {
        Self {
            library_root: PathBuf::new(),
            template: DEFAULT_TEMPLATE.to_string(),
            author_style: AuthorDirStyle::default(),
            group_by_mode: true,
        }
    }
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

/// A work's computed placement: the four layer names plus the assembled
/// paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDir {
    /// The platform layer directory name.
    pub platform: String,
    /// The author layer directory name.
    pub author: String,
    /// The mode layer directory name — present iff `group_by_mode`.
    pub mode: Option<String>,
    /// The work layer directory name. Always contains the complete id
    /// (the library's look-up key); ends with it whenever the id slot
    /// is the template's last variable or truncation dropped the tail
    /// — see the module docs' assembly rules.
    pub work: String,
    /// The path below the library root: `platform/author/[mode/]work`.
    pub relative_path: PathBuf,
    /// The library root joined with [`relative_path`](WorkDir::relative_path).
    pub full_path: PathBuf,
}

/// The naming engine: one parsed, validated configuration; any number of
/// pure path computations (LIB-DIR-03: same config + same input → the
/// same path, byte for byte).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingEngine {
    template: ParsedTemplate,
    author_style: AuthorDirStyle,
    group_by_mode: bool,
    library_root: PathBuf,
}

impl NamingEngine {
    /// Builds an engine from a configuration, validating the template
    /// once (FR-LB-02-A3: invalid templates are rejected with every
    /// illegal variable listed).
    pub fn new(config: NamingConfig) -> Result<Self, NamingError> {
        let template = parse_validated(&config.template)?;
        Ok(Self {
            template,
            author_style: config.author_style,
            group_by_mode: config.group_by_mode,
            library_root: config.library_root,
        })
    }

    /// Computes one work's placement. Pure: a function of the
    /// configuration and the input only.
    pub fn work_dir(&self, input: &NameInput) -> Result<WorkDir, NamingError> {
        let id = clean_work_id(&input.work_id)?;
        let date = if self.template.uses_date {
            Some(self.resolve_date(input)?)
        } else {
            None
        };

        let platform = fit_component(&input.platform, MAX_COMPONENT_BYTES);
        let author = self.author_component(input);
        let mode = self.group_by_mode.then(|| input.mode.code().to_string());
        let work = self.work_component(input, &id, date.as_ref());

        let mut relative_path = PathBuf::from(&platform);
        relative_path.push(&author);
        if let Some(mode) = &mode {
            relative_path.push(mode);
        }
        relative_path.push(&work);

        let full_path = self.library_root.join(&relative_path);
        let total = full_path.as_os_str().len();
        if total > MAX_TOTAL_PATH_BYTES {
            return Err(NamingError::PathTooLong {
                total,
                cap: MAX_TOTAL_PATH_BYTES,
            });
        }

        Ok(WorkDir {
            platform,
            author,
            mode,
            work,
            relative_path,
            full_path,
        })
    }

    /// Resolves the date variables' value: publish time at fixed UTC+8,
    /// else the explicit fallback, else an error (see module docs).
    fn resolve_date(&self, input: &NameInput) -> Result<NaiveDate, NamingError> {
        if let Some(date) = input.published_at.and_then(publish_date) {
            return Ok(date);
        }
        input.fallback_date.ok_or(NamingError::MissingDate)
    }

    /// The author layer directory (LIB-DIR 作者层): style-selected, then
    /// sanitized and capped like any component. `nickname_sec_uid` joins
    /// the two standalone-sanitized parts with `_`, skipping whichever
    /// is empty; when the pair exceeds the cap, the *nickname* part is
    /// shortened and the sec_uid part stays whole — the author-identity
    /// anchor, mirroring LIB-DIR-02's id policy for the work layer (a
    /// sec_uid that alone exceeds the cap is tail-truncated like any
    /// component; no anchor survives that, deterministically).
    ///
    /// Because both parts are standalone-sanitized (reserved bases
    /// defused within each) and the joiner is `_`, the joined base can
    /// never be a reserved name: any base within a part was already
    /// defused there, and any base spanning the join contains `_`,
    /// which no reserved name does — so no cross-span reserved fix that
    /// could split a part is ever needed here.
    fn author_component(&self, input: &NameInput) -> String {
        match self.author_style {
            AuthorDirStyle::Nickname => fit_component(&input.author_nickname, MAX_COMPONENT_BYTES),
            AuthorDirStyle::SecUid => fit_component(&input.author_id, MAX_COMPONENT_BYTES),
            AuthorDirStyle::NicknameSecUid => {
                let nickname = sanitize_component_raw(&input.author_nickname);
                let sec_uid = sanitize_component_raw(&input.author_id);
                if nickname.is_empty() || sec_uid.len() + 1 >= MAX_COMPONENT_BYTES {
                    return fit_cleaned(sec_uid, MAX_COMPONENT_BYTES);
                }
                if sec_uid.is_empty() {
                    return fit_cleaned(nickname, MAX_COMPONENT_BYTES);
                }
                // The nickname part gives way first; the joiner and the
                // sec_uid part always fit (budget = cap − 1 − sec_len).
                let budget = MAX_COMPONENT_BYTES - 1 - sec_uid.len();
                let cut = truncate_at_char_boundary(&nickname, budget);
                if cut.is_empty() {
                    fit_cleaned(sec_uid, MAX_COMPONENT_BYTES)
                } else {
                    format!("{cut}_{sec_uid}")
                }
            }
        }
    }

    /// The work layer directory, assembled around the anchor id (see
    /// the module docs' "The work layer keeps the id whole" section):
    /// render head and tail pieces, place the pre-sanitized id verbatim
    /// between them, fit under the cap with a byte of headroom, and
    /// defuse a reserved base id-span-aware. No substring search
    /// anywhere — the id's position is known by construction.
    fn work_component(&self, input: &NameInput, id: &str, date: Option<&NaiveDate>) -> String {
        let (head_raw, tail_raw) = self.template.render_around_id(input, id, date);
        // Interior pieces: character-cleaned (template literals join
        // already-cleaned variable values here); the tail additionally
        // loses its trailing dots/whitespace, because it ends the
        // component whenever it is kept.
        let head = clean_interior(&head_raw);
        let tail_cleaned = clean_interior(&tail_raw);
        let tail = strip_component_tail(&tail_cleaned);

        // Fit under the cap, id whole (LIB-DIR-02). Keep the template's
        // full layout while head + id + tail fits strictly under the
        // cap — at least one byte to spare, and the spare byte bounds
        // the reserved-base fix below. Otherwise the tail goes first
        // (the id moves to the tail), then head bytes go at a character
        // boundary, still with the byte of headroom.
        let (head, tail) = if head.len() + id.len() + tail.len() < MAX_COMPONENT_BYTES {
            (head.as_str(), tail)
        } else {
            let budget = MAX_COMPONENT_BYTES
                .saturating_sub(id.len())
                .saturating_sub(1);
            (truncate_at_char_boundary(&head, budget), "")
        };

        let mut component = String::with_capacity(head.len() + id.len() + tail.len());
        component.push_str(head);
        component.push_str(id);
        component.push_str(tail);
        let component = fix_reserved_around_id(component, head.len(), id.len());
        assert!(
            component.len() <= MAX_COMPONENT_BYTES,
            "the assembled work name must stay within the component cap"
        );
        component
    }
}

/// Defuses a Windows reserved base in an assembled work component
/// without ever splitting the id span, and without ever displacing the
/// id from the component's tail when it is the component's suffix. The
/// `_` goes right after the base — unless that would land inside the id
/// span (the component's first dot sits inside it) or after a suffixed
/// id (no dot, the whole component reserved), in which cases it moves
/// to the head/id boundary: the id stays whole and keeps its tail
/// position, and the new base contains `_`, which no reserved name
/// does. Insertion only — never deletes — so the id survives every
/// case by construction.
///
/// Callers keep one byte of headroom for exactly this insertion.
fn fix_reserved_around_id(component: String, id_start: usize, id_len: usize) -> String {
    let Some(base_len) = component.find('.') else {
        // No dot: the base is the whole component. When the id is the
        // component's suffix, redirect to the head/id boundary — same
        // rule as the dot branch below — so the component still ends
        // with the id; otherwise append, which can never split the id
        // inside.
        if !is_windows_reserved_base(&component) {
            return component;
        }
        return if id_start + id_len == component.len() {
            insert_underscore(&component, id_start)
        } else {
            let mut fixed = component;
            fixed.push('_');
            fixed
        };
    };
    if !is_windows_reserved_base(&component[..base_len]) {
        return component;
    }
    // Reserved base. Inserting after it would split the id when the
    // first dot sits inside the id span — then the `_` goes in at the
    // head/id boundary instead (see the doc above).
    let insert_at = if base_len > id_start && base_len < id_start + id_len {
        id_start
    } else {
        base_len
    };
    insert_underscore(&component, insert_at)
}

/// Inserts one `_` at a byte offset (always a character boundary — the
/// callers derive it from a dot position, a component edge, or the
/// id_start boundary between two UTF-8 strings).
fn insert_underscore(component: &str, at: usize) -> String {
    let mut fixed = String::with_capacity(component.len() + 1);
    fixed.push_str(&component[..at]);
    fixed.push('_');
    fixed.push_str(&component[at..]);
    fixed
}

/// Validates a naming template without building an engine — the
/// save-time check (FR-LB-02-A3): refuses templates with unknown
/// variables (all of them listed, in first-appearance order), unclosed
/// braces, an empty template, or a missing `{id}`.
pub fn validate_template(template: &str) -> Result<(), TemplateError> {
    parse_validated(template).map(|_| ())
}

// ---------------------------------------------------------------------------
// Unit tests — internals (the FR-level acceptance suite lives in
// tests/naming_template.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- home-market date (shared with the Manifest projection) ----------

    #[test]
    fn publish_date_converts_at_fixed_utc8() {
        // The domain sample: 1707292800 = 2024-02-07 08:00 UTC = 16:00 at
        // the home-market clock — the same date the {date} variable and
        // the Manifest line's `date` field render.
        assert_eq!(
            publish_date(1_707_292_800),
            NaiveDate::from_ymd_opt(2024, 2, 7)
        );
        // A moment no calendar can represent is as good as absent: the
        // caller falls back (the engine to its explicit date, the
        // Manifest to a null date).
        assert_eq!(publish_date(i64::MAX), None);
    }

    #[test]
    fn stable_codes_roundtrip_through_from_code() {
        // The decode side T 1.7's row mapping uses — every code decodes,
        // and nothing else does.
        for mode in [ListMode::Post, ListMode::Like, ListMode::Collect] {
            assert_eq!(ListMode::from_code(mode.code()), Some(mode));
        }
        for kind in [WorkKind::Video, WorkKind::ImageGallery, WorkKind::Image] {
            assert_eq!(WorkKind::from_code(kind.code()), Some(kind));
        }
        assert_eq!(ListMode::from_code("posts"), None);
        assert_eq!(WorkKind::from_code("gif"), None);
    }

    // -- character cleaning ------------------------------------------------

    #[test]
    fn illegal_chars_are_exactly_the_cross_platform_union() {
        // Windows rejects the punctuation set; C0/DEL and NUL are
        // rejected everywhere.
        for c in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
            assert!(is_illegal_component_char(c), "{c:?} must be illegal");
        }
        assert!(is_illegal_component_char('\u{0}'));
        assert!(is_illegal_component_char('\u{1f}'));
        assert!(is_illegal_component_char('\u{7f}'));
        // Legal — and therefore preserved — on all three targets.
        for c in ['文', '：', '？', '　', '😀', '𝄞', '-', ' ', '.'] {
            assert!(!is_illegal_component_char(c), "{c:?} must stay legal");
        }
    }

    #[test]
    fn sanitize_replaces_strips_and_defuses_in_order() {
        // Character replacement first, so the control character does not
        // hide behind the strip.
        assert_eq!(sanitize_component_raw("a\x01b"), "a_b");
        // Trailing dots and whitespace (incl. ideographic space) go.
        assert_eq!(sanitize_component_raw("name . \u{3000}"), "name");
        assert_eq!(sanitize_component_raw("..."), "");
        assert_eq!(sanitize_component_raw("   "), "");
        // The strip runs before the reserved check: "con." → "con" →
        // reserved.
        assert_eq!(sanitize_component_raw("con."), "con_");
        assert_eq!(sanitize_component_raw("CON"), "CON_");
        assert_eq!(sanitize_component_raw("cOn.txt"), "cOn_.txt");
        assert_eq!(sanitize_component_raw("aux.json"), "aux_.json");
        assert_eq!(sanitize_component_raw("CoM1.lpt1"), "CoM1_.lpt1");
        // The superscript forms current Microsoft guidance adds.
        assert_eq!(sanitize_component_raw("com¹"), "com¹_");
        assert_eq!(sanitize_component_raw("LPT³.log"), "LPT³_.log");
        // Look-alikes are not reserved.
        assert_eq!(sanitize_component_raw("cone"), "cone");
        assert_eq!(sanitize_component_raw("com10"), "com10");
        assert_eq!(sanitize_component_raw("com0"), "com0");
        assert_eq!(sanitize_component_raw("con_"), "con_");
        // The empty fallback (`_`) is part of the fitting step: a
        // component that sanitizes to nothing still needs a name, and
        // `.`/`..` traversal is impossible by construction.
        assert_eq!(fit_cleaned(sanitize_component_raw(""), 255), "_");
        assert_eq!(fit_component("...", 255), "_");
        assert_eq!(fit_component(".", 255), "_");
        assert_eq!(fit_component("..", 255), "_");
        assert_eq!(fit_component("   ", 255), "_");
    }

    // -- truncation ---------------------------------------------------------

    #[test]
    fn truncation_cuts_on_character_boundaries() {
        // 4-byte emoji: any byte-limited cut must still spell whole
        // characters.
        let s = "😀".repeat(100); // 400 bytes
        let cut = truncate_at_char_boundary(&s, 255);
        assert!(cut.len() <= 255);
        assert_eq!(cut.chars().count(), 63); // 252 bytes of 4-byte chars
        assert!(cut.chars().all(|c| c == '😀'));
        assert_eq!(truncate_at_char_boundary("abc", 255), "abc");
        assert_eq!(truncate_at_char_boundary("abc", 0), "");
    }

    #[test]
    fn fit_re_sanitizes_after_the_cut() {
        // "con." followed by filler: the cut lands right after "con.",
        // baring the reserved base — the re-sanitize must defuse it.
        let long = format!("con.{}", "x".repeat(300));
        let fitted = fit_component(&long, MAX_COMPONENT_BYTES);
        assert!(fitted.len() <= MAX_COMPONENT_BYTES);
        assert!(fitted.starts_with("con_."));
        // A cut can also leave a trailing dot ("ab." cut to "ab."): the
        // re-sanitize strips it.
        let dotted = format!("ab.{}", "y".repeat(300));
        let fitted = fit_component(&dotted, MAX_COMPONENT_BYTES);
        assert!(fitted.len() <= MAX_COMPONENT_BYTES);
        assert!(!fitted.ends_with('.'));
        assert!(!fitted.ends_with(' '));
    }

    // -- work ids -----------------------------------------------------------

    #[test]
    fn work_ids_are_kept_whole_or_rejected() {
        assert_eq!(
            clean_work_id("7331203341890049058").unwrap(),
            "7331203341890049058"
        );
        // Illegal characters are cleaned — the look-up key is the
        // sanitized id, the same function both sides run.
        assert_eq!(clean_work_id("ab/cd?ef").unwrap(), "ab_cd_ef");
        // Empty after cleaning is a hard error, not a `_`.
        assert_eq!(clean_work_id("").unwrap_err(), NamingError::EmptyWorkId);
        assert_eq!(
            clean_work_id(". . .").unwrap_err(),
            NamingError::EmptyWorkId
        );
        // An id that cannot fit whole cannot be truncated.
        let oversized = "9".repeat(MAX_COMPONENT_BYTES + 1);
        assert_eq!(
            clean_work_id(&oversized).unwrap_err(),
            NamingError::OversizedWorkId {
                len: MAX_COMPONENT_BYTES + 1,
                cap: MAX_COMPONENT_BYTES,
            }
        );
    }

    // -- template parsing ---------------------------------------------------

    #[test]
    fn template_parsing_accepts_the_whitelist_and_rejects_the_rest() {
        // The full whitelist parses; date usage is detected.
        let parsed = parse_template(
            "{id} {title} {author} {author_id} {date} {year} {month} {day} {type} {mode}",
        )
        .unwrap();
        assert!(parsed.uses_date);
        // No date variable, no date resolution needed.
        let parsed = parse_template("{title}_{id}").unwrap();
        assert!(!parsed.uses_date);
        // `}` alone is literal; `{{` is not an escape — the first `{`
        // opens a substitution whose name is `{id`, hence unknown.
        let parsed = parse_template("a}b~{id}").unwrap();
        let (head, tail) = parsed.render_around_id(
            &NameInput {
                platform: "douyin".into(),
                work_id: "7".into(),
                title: Some("T".into()),
                author_nickname: "N".into(),
                author_id: "S".into(),
                published_at: None,
                fallback_date: None,
                work_kind: WorkKind::Video,
                mode: ListMode::Post,
            },
            "7",
            None,
        );
        // The anchor is the last `{id}` slot; the id is not rendered —
        // the caller places it between the head and the tail.
        assert_eq!(head, "a}b~");
        assert_eq!(tail, "");
        // An earlier `{id}` renders into the head as ordinary text.
        let parsed = parse_template("{id}b~{id}").unwrap();
        let (head, tail) = parsed.render_around_id(
            &NameInput {
                platform: "douyin".into(),
                work_id: "7".into(),
                title: Some("T".into()),
                author_nickname: "N".into(),
                author_id: "S".into(),
                published_at: None,
                fallback_date: None,
                work_kind: WorkKind::Video,
                mode: ListMode::Post,
            },
            "7",
            None,
        );
        assert_eq!(head, "7b~");
        assert_eq!(tail, "");
        match parse_template("{{id}").unwrap_err() {
            TemplateError::UnknownVariables { unknown } => assert_eq!(unknown, ["{id"]),
            other => panic!("expected UnknownVariables, got {other:?}"),
        }

        // Unknown variables: every one listed, deduplicated, in order.
        match parse_template("{title}_{size}_{ext}_{size}").unwrap_err() {
            TemplateError::UnknownVariables { unknown } => {
                assert_eq!(unknown, ["size", "ext"]);
            }
            other => panic!("expected UnknownVariables, got {other:?}"),
        }
        // An empty variable name is simply unknown.
        match parse_template("{}_{id}").unwrap_err() {
            TemplateError::UnknownVariables { unknown } => assert_eq!(unknown, [""]),
            other => panic!("expected UnknownVariables, got {other:?}"),
        }
        // Variables are case-sensitive lowercase.
        assert!(matches!(
            parse_template("{TITLE}_{id}").unwrap_err(),
            TemplateError::UnknownVariables { .. }
        ));
        // Unclosed brace: position and text.
        assert_eq!(
            parse_template("ok_{title").unwrap_err(),
            TemplateError::UnclosedBrace {
                at: 3,
                text: "{title".to_string(),
            }
        );
        // Missing {id}.
        assert_eq!(
            parse_template("{title}_{date}").unwrap_err(),
            TemplateError::MissingIdVariable
        );
        // Empty template (the empty check lives in parse_validated).
        assert_eq!(
            parse_validated("").unwrap_err(),
            TemplateError::EmptyTemplate
        );
    }

    #[test]
    fn work_component_truncation_keeps_the_id_whole_at_the_tail() {
        let engine = NamingEngine::new(NamingConfig::default()).unwrap();
        let mut input = NameInput {
            platform: "douyin".into(),
            work_id: "7331203341890049058".into(),
            title: Some("标题".repeat(200)), // 400 bytes of CJK — over the cap
            author_nickname: "作者".into(),
            author_id: "MS4wLjAB".into(),
            published_at: Some(1_707_292_800), // 2024-02-07 (UTC+8)
            fallback_date: None,
            work_kind: WorkKind::Video,
            mode: ListMode::Post,
        };
        let id = clean_work_id(&input.work_id).unwrap();
        // The engine resolves the date before rendering; the unit test
        // mirrors that with the same resolved value.
        let date = NaiveDate::from_ymd_opt(2024, 2, 7).unwrap();
        let component = engine.work_component(&input, &id, Some(&date));
        assert!(component.len() <= MAX_COMPONENT_BYTES);
        assert!(component.ends_with(&id), "the id must survive whole");
        assert!(component.starts_with("2024-02-07_"));

        // Truncation never splits a character: force the cut into an
        // emoji run. The head is the date prefix + the emoji part; the
        // emoji part must be a whole number of 4-byte emoji.
        input.title = Some("😀".repeat(200));
        let component = engine.work_component(&input, &id, Some(&date));
        assert!(component.len() <= MAX_COMPONENT_BYTES);
        assert!(component.ends_with(&id));
        let head = &component[..component.len() - id.len()];
        assert!(head.starts_with("2024-02-07_"));
        let emoji_part = &head["2024-02-07_".len()..];
        assert!(emoji_part.chars().all(|c| c == '😀'));
        assert_eq!(emoji_part.len() % 4, 0, "no emoji may be cut in half");

        // A crafted cut that bares a reserved base just before the id:
        // the template's literal is "con." + filler + id.
        let crafted = NamingEngine::new(NamingConfig {
            template: "con.{title}{id}".to_string(),
            ..NamingConfig::default()
        })
        .unwrap();
        input.title = Some("x".repeat(300));
        let component = crafted.work_component(&input, &id, None);
        assert!(component.len() <= MAX_COMPONENT_BYTES);
        assert!(component.ends_with(&id));
        assert!(component.starts_with("con_."));
    }

    // -- date resolution ----------------------------------------------------

    #[test]
    fn publish_times_convert_at_fixed_utc_plus_8() {
        let engine = NamingEngine::new(NamingConfig::default()).unwrap();
        let mut input = NameInput {
            platform: "douyin".into(),
            work_id: "1".into(),
            title: None,
            author_nickname: "n".into(),
            author_id: "s".into(),
            published_at: None,
            fallback_date: NaiveDate::from_ymd_opt(2000, 1, 1),
            work_kind: WorkKind::Video,
            mode: ListMode::Post,
        };
        // 2024-02-08 02:00 UTC+8 == 2024-02-07 18:00 UTC: the +8 clock
        // wins, matching what the platform shows its users.
        input.published_at = Some(1_707_328_800);
        assert_eq!(
            engine.resolve_date(&input).unwrap(),
            NaiveDate::from_ymd_opt(2024, 2, 8).unwrap()
        );
        // Negative timestamps are dates too (pre-1970).
        input.published_at = Some(-1);
        assert_eq!(
            engine.resolve_date(&input).unwrap(),
            NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()
        );
        // Out-of-range timestamps fall back to the explicit date.
        input.published_at = Some(i64::MAX);
        assert_eq!(
            engine.resolve_date(&input).unwrap(),
            NaiveDate::from_ymd_opt(2000, 1, 1).unwrap()
        );
        // No publish time, no fallback, and a date variable → error.
        input.published_at = None;
        input.fallback_date = None;
        assert_eq!(
            engine.resolve_date(&input).unwrap_err(),
            NamingError::MissingDate
        );
    }
}
