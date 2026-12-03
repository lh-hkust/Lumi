//! Naming template suite (T 1.6 / FR-LB-02).
//!
//! Drives the naming engine through its public API only, against the
//! FR-LB-02 acceptance scenarios plus the LIB-DIR-01/02/03 rules from
//! the domain model (库与账号模型 §1.4):
//!
//! * **A1** — same work + same configuration ⇒ the exact same path,
//!   byte for byte (LIB-DIR-03);
//! * **A2** — a title full of illegal characters and overlength cleans
//!   to `_` replacements and keeps the work id whole at the tail
//!   (LIB-DIR-02);
//! * **A3** — a template with variables outside the whitelist is
//!   rejected with every illegal variable listed (LIB-DIR-01).
//!
//! The table-driven blocks pin Windows reserved names (base + case +
//! dotted forms), Unicode (CJK / emoji / fullwidth), superlong titles,
//! date resolution (fixed UTC+8, explicit fallback, refusal), and
//! pathological work ids. The property block generates 500 random
//! metadata sets from a fixed seed and asserts determinism, component
//! cleanliness, and id preservation on every one — engine internals
//! stay covered by the inline unit tests in `storage::naming`.

use std::path::PathBuf;

use chrono::NaiveDate;
use lumicatch_lib::storage::naming::{
    validate_template, AuthorDirStyle, ListMode, NameInput, NamingConfig, NamingEngine,
    NamingError, TemplateError, WorkKind, DEFAULT_TEMPLATE, MAX_COMPONENT_BYTES,
    MAX_TOTAL_PATH_BYTES,
};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A realistic douyin-shaped input (the domain example's values).
fn sample_input() -> NameInput {
    NameInput {
        platform: "抖音".to_string(),
        work_id: "7331203341890049058".to_string(),
        title: Some("作品标题".to_string()),
        author_nickname: "创作者昵称".to_string(),
        author_id: "MS4wLjABAAAA".to_string(),
        // 2024-02-07 16:00 UTC+8 → the {date} variable is 2024-02-07.
        published_at: Some(1_707_292_800),
        fallback_date: None,
        work_kind: WorkKind::Video,
        mode: ListMode::Post,
    }
}

fn engine_with(config: NamingConfig) -> NamingEngine {
    NamingEngine::new(config).expect("the fixture configuration is valid")
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

#[test]
fn default_template_renders_the_domain_example_layout() {
    // The domain/data-model example: 抖音/创作者昵称_sec_uid/post/
    // 2024-02-07_作品标题_aweme_id — four layers, byte for byte.
    let engine = engine_with(NamingConfig {
        library_root: PathBuf::from("C:/Lumi"),
        ..NamingConfig::default()
    });
    let dir = engine
        .work_dir(&sample_input())
        .expect("sample places cleanly");

    assert_eq!(dir.platform, "抖音");
    assert_eq!(dir.author, "创作者昵称_MS4wLjABAAAA");
    assert_eq!(dir.mode.as_deref(), Some("post"));
    assert_eq!(dir.work, "2024-02-07_作品标题_7331203341890049058");

    let mut expected = PathBuf::from("抖音");
    expected.push("创作者昵称_MS4wLjABAAAA");
    expected.push("post");
    expected.push("2024-02-07_作品标题_7331203341890049058");
    assert_eq!(dir.relative_path, expected);
    assert_eq!(dir.full_path, PathBuf::from("C:/Lumi").join(&expected));
}

#[test]
fn all_ten_whitelist_variables_render() {
    // Every LIB-DIR-01 variable, in one template. The pipe literal is
    // deliberately illegal — template literals go through the same
    // component sanitization and turn into `_`.
    let engine = engine_with(NamingConfig {
        template: "{id}|{title}|{author}|{author_id}|{date}|{year}|{month}|{day}|{type}|{mode}"
            .to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    // 2024-02-08 02:00 UTC+8 == 2024-02-07 18:00 UTC: the +8 clock wins.
    input.published_at = Some(1_707_328_800);
    input.work_kind = WorkKind::ImageGallery;
    input.mode = ListMode::Collect;
    let dir = engine.work_dir(&input).expect("input places cleanly");

    assert_eq!(
        dir.work,
        "7331203341890049058_作品标题_创作者昵称_MS4wLjABAAAA_\
         2024-02-08_2024_02_08_image_gallery_collect"
    );
}

#[test]
fn author_layer_styles_table() {
    // LIB-DIR 作者层: nickname | sec_uid | nickname_sec_uid.
    let table = [
        (AuthorDirStyle::Nickname, "创作者昵称"),
        (AuthorDirStyle::SecUid, "MS4wLjABAAAA"),
        (AuthorDirStyle::NicknameSecUid, "创作者昵称_MS4wLjABAAAA"),
    ];
    for (style, expected) in table {
        let engine = engine_with(NamingConfig {
            author_style: style,
            ..NamingConfig::default()
        });
        let dir = engine
            .work_dir(&sample_input())
            .expect("input places cleanly");
        assert_eq!(dir.author, expected, "author layer for {style:?}");
    }
}

#[test]
fn nickname_sec_uid_degrades_when_a_part_is_empty() {
    let engine = engine_with(NamingConfig {
        author_style: AuthorDirStyle::NicknameSecUid,
        ..NamingConfig::default()
    });
    // Empty nickname → the sec_uid alone; both empty → `_`.
    let mut input = sample_input();
    input.author_nickname = String::new();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.author, "MS4wLjABAAAA");
    input.author_id = String::new();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.author, "_");
}

#[test]
fn group_by_mode_off_drops_the_layer_but_keeps_the_variable() {
    let engine = engine_with(NamingConfig {
        template: "{mode}_{id}".to_string(),
        group_by_mode: false,
        ..NamingConfig::default()
    });
    let dir = engine
        .work_dir(&sample_input())
        .expect("input places cleanly");
    assert_eq!(dir.mode, None);
    assert_eq!(dir.work, "post_7331203341890049058");
    // Three layers only: platform/author/work.
    assert_eq!(dir.relative_path.iter().count(), 3);
}

// ---------------------------------------------------------------------------
// FR-LB-02-A1 — path determinism (LIB-DIR-03)
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_02_a1_same_work_and_config_same_path_byte_for_byte() {
    // Two independently built engines from equal configurations, two
    // calls each: all four results identical — no clock, no randomness,
    // no environment dependency.
    let config = NamingConfig {
        library_root: PathBuf::from("C:/Lumi"),
        ..NamingConfig::default()
    };
    let engine_a = engine_with(config.clone());
    let engine_b = engine_with(config);
    let input = sample_input();

    let first = engine_a.work_dir(&input).expect("first call places");
    let second = engine_a.work_dir(&input).expect("second call places");
    let third = engine_b.work_dir(&input).expect("rebuilt engine places");

    assert_eq!(
        first, second,
        "same engine + input must repeat byte for byte"
    );
    assert_eq!(first, third, "rebuilt engine must agree byte for byte");
    // Byte for byte, separators included: the expected path is assembled
    // with the same joins the engine uses.
    let mut expected = PathBuf::from("C:/Lumi");
    expected.push("抖音");
    expected.push("创作者昵称_MS4wLjABAAAA");
    expected.push("post");
    expected.push("2024-02-07_作品标题_7331203341890049058");
    assert_eq!(first.full_path, expected);
}

// ---------------------------------------------------------------------------
// FR-LB-02-A2 — cleaning and truncation (LIB-DIR-02)
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_02_a2_illegal_chars_become_underscores_and_the_id_survives() {
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();
    // Every illegal character, control characters, trailing dots and
    // spaces — plus far overlength (300 CJK characters = 900 bytes).
    input.title = Some("标<题>:\"含/非|法?字*符\x01\x1f\n尾 . ".to_string() + &"长".repeat(300));
    let dir = engine.work_dir(&input).expect("input places cleanly");

    // No illegal character anywhere in any layer.
    let layers = [
        dir.platform.as_str(),
        dir.author.as_str(),
        dir.mode.as_deref().unwrap_or_default(),
        dir.work.as_str(),
    ];
    for layer in layers {
        assert!(
            !layer.chars().any(|c| c.is_ascii_control()
                || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')),
            "layer {layer:?} still carries an illegal character"
        );
        assert!(layer.len() <= MAX_COMPONENT_BYTES);
    }
    // Overlength was truncated, and the complete work id stayed at the
    // tail — a directory name that maps back to its work.
    assert!(dir.work.len() <= MAX_COMPONENT_BYTES);
    assert!(dir.work.ends_with(&input.work_id));
}

#[test]
fn truncated_heads_never_split_a_character() {
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();
    // 4-byte emoji run: any cut must land on a character boundary, so
    // the head is a whole number of emoji (plus the fixed date prefix).
    input.title = Some("😀".repeat(200));
    let dir = engine.work_dir(&input).expect("input places cleanly");
    let id_len = input.work_id.len();
    let head = &dir.work[..dir.work.len() - id_len];
    assert!(head.starts_with("2024-02-07_"));
    let emoji_run = &head["2024-02-07_".len()..];
    assert!(emoji_run.chars().all(|c| c == '😀'));
    assert_eq!(emoji_run.len() % 4, 0, "no emoji may be cut in half");
}

#[test]
fn unicode_titles_survive_verbatim_when_they_fit() {
    // CJK, emoji and fullwidth punctuation are legal on all three
    // targets and must be preserved, not "cleaned".
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();
    input.title = Some("中文ＡＢＣ：🎉＝＃标题".to_string());
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(
        dir.work,
        "2024-02-07_中文ＡＢＣ：🎉＝＃标题_7331203341890049058"
    );
}

#[test]
fn missing_title_renders_empty_and_keeps_the_component_legal() {
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();
    input.title = None;
    let dir = engine.work_dir(&input).expect("input places cleanly");
    // The id is what keeps the component non-empty and unique.
    assert_eq!(dir.work, "2024-02-07__7331203341890049058");
}

// ---------------------------------------------------------------------------
// FR-LB-02-A3 — template validation (LIB-DIR-01)
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_02_a3_unknown_variables_are_all_listed() {
    // Save-time validation refuses and names every illegal variable,
    // deduplicated, in first-appearance order (FR-LB-02-A3).
    match validate_template("{title}_{size}_{ext}_{size}") {
        Ok(()) => panic!("a template with unknown variables must be rejected"),
        Err(TemplateError::UnknownVariables { unknown }) => {
            assert_eq!(unknown, ["size", "ext"]);
        }
        Err(other) => panic!("expected UnknownVariables, got {other:?}"),
    }
    // Engine construction carries the same refusal (NamingError wraps
    // the template error).
    let config = NamingConfig {
        template: "{quality}_{id}".to_string(),
        ..NamingConfig::default()
    };
    assert!(matches!(
        NamingEngine::new(config),
        Err(NamingError::Template(TemplateError::UnknownVariables { unknown }))
            if unknown == ["quality"]
    ));
}

#[test]
fn template_validation_table() {
    // Accepted.
    for valid in [
        DEFAULT_TEMPLATE,
        "{id}",
        "{title}_{id}",
        "{date}_{title}_{author}_{author_id}_{year}{month}{day}_{type}_{mode}_{id}",
    ] {
        validate_template(valid).unwrap_or_else(|e| panic!("{valid:?} must be valid: {e}"));
    }
    // Rejected, each with its own reason.
    let table = [
        ("", TemplateError::EmptyTemplate),
        ("{title}_{date}", TemplateError::MissingIdVariable),
        (
            "ok_{title",
            TemplateError::UnclosedBrace {
                at: 3,
                text: "{title".to_string(),
            },
        ),
        (
            "{}_{id}",
            TemplateError::UnknownVariables {
                unknown: vec![String::new()],
            },
        ),
        (
            "{TITLE}_{id}",
            TemplateError::UnknownVariables {
                unknown: vec!["TITLE".to_string()],
            },
        ),
        (
            "{size}_{ext}_{id}",
            TemplateError::UnknownVariables {
                unknown: vec!["size".to_string(), "ext".to_string()],
            },
        ),
    ];
    for (template, expected) in table {
        assert_eq!(
            validate_template(template),
            Err(expected),
            "template {template:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Windows reserved names (FR-LB-02-H1's engine side)
// ---------------------------------------------------------------------------

#[test]
fn windows_reserved_names_table() {
    // Reserved: base form, every case variant, dotted forms — the fix
    // inserts `_` after the base, deterministically.
    let reserved = [
        ("con", "con_"),
        ("CON", "CON_"),
        ("Con", "Con_"),
        ("cOn.txt", "cOn_.txt"),
        ("aux.json", "aux_.json"),
        ("COM1.lpt1", "COM1_.lpt1"),
        ("com¹", "com¹_"),
        ("nul", "nul_"),
        ("prn", "prn_"),
        ("lpt9", "lpt9_"),
    ];
    for (nickname, expected) in reserved {
        let engine = engine_with(NamingConfig {
            author_style: AuthorDirStyle::Nickname,
            ..NamingConfig::default()
        });
        let mut input = sample_input();
        input.author_nickname = nickname.to_string();
        let dir = engine.work_dir(&input).expect("input places cleanly");
        assert_eq!(dir.author, expected, "nickname {nickname:?}");
    }
    // Look-alikes are not reserved and must stay verbatim.
    for nickname in ["cone", "com10", "com0", "nulz", "aux-iliary", "con_"] {
        let engine = engine_with(NamingConfig {
            author_style: AuthorDirStyle::Nickname,
            ..NamingConfig::default()
        });
        let mut input = sample_input();
        input.author_nickname = nickname.to_string();
        let dir = engine.work_dir(&input).expect("input places cleanly");
        assert_eq!(
            dir.author, nickname,
            "nickname {nickname:?} is not reserved"
        );
    }
    // The work layer can hit it too — via a template literal whose base
    // is exactly reserved.
    let engine = engine_with(NamingConfig {
        template: "con.{id}".to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    input.work_id = "7331203341890049058".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "con_.7331203341890049058");
    // The id itself, if pathological enough to *be* a reserved name,
    // is defused the same way and stays reachable.
    let engine = engine_with(NamingConfig {
        template: "{id}".to_string(),
        ..NamingConfig::default()
    });
    input.work_id = "aux".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "aux_");
}

// ---------------------------------------------------------------------------
// Cross-review round 1 — reserved bases spanning into the id
// ---------------------------------------------------------------------------

#[test]
fn reserved_bases_spanning_into_the_id_are_defused_without_splitting_it() {
    // Repro 1: template `co{id}` + id "n.txt". The assembled component
    // "con.txt" has a reserved base whose end (the first dot) sits
    // inside the id — defusing it after the base would split the id
    // ("con_.txt" neither contains nor ends with it). The id-span-aware
    // fix defuses at the head/id boundary instead: the id stays whole,
    // and the new base "co_n" contains `_`, which no reserved name does.
    let engine = engine_with(NamingConfig {
        template: "co{id}".to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    input.work_id = "n.txt".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "co_n.txt");
    assert!(dir.work.ends_with("n.txt"), "the id must stay whole");

    // Repro 2: the same template with a full-cap (255-byte) id — the
    // substring-search truncation panicked when the id was no longer
    // findable; the constructed anchor keeps the id whole and never
    // searches. The head gives way entirely.
    input.work_id = format!("n.txt{}", "a".repeat(250)); // 255 bytes
    let dir = engine
        .work_dir(&input)
        .expect("a full-cap id places cleanly");
    assert_eq!(dir.work.len(), MAX_COMPONENT_BYTES);
    assert_eq!(dir.work, input.work_id);

    // At the cap with the fix firing: the headroom byte absorbs the
    // redirected `_` — never an overflow, never a panic, id whole at
    // the tail.
    let engine = engine_with(NamingConfig {
        template: "c{id}".to_string(),
        ..NamingConfig::default()
    });
    input.work_id = format!("on.txt{}", "a".repeat(247)); // 253 bytes
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work.len(), MAX_COMPONENT_BYTES);
    assert_eq!(dir.work, format!("c_{}", input.work_id));

    // Cross-review round 2: no dot anywhere and the whole component is
    // exactly a reserved name with the id as its suffix (`c{id}` +
    // id "on" → "con"). Appending the `_` would keep the id contained
    // but break "ends with the id"; the redirect keeps the invariant —
    // same rule as the dot branch.
    input.work_id = "on".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "c_on");
    assert!(dir.work.ends_with("on"), "a suffixed id must stay the tail");
}

// ---------------------------------------------------------------------------
// Author-layer truncation policy (cross-review round 1, minor)
// ---------------------------------------------------------------------------

#[test]
fn nickname_sec_uid_truncation_shortens_the_nickname_and_keeps_the_sec_uid() {
    // Over the cap, the nickname part gives way and the sec_uid part —
    // the author-identity anchor — stays whole at the tail, mirroring
    // LIB-DIR-02's id policy for the work layer.
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();
    input.author_nickname = "昵".repeat(200); // 600 bytes
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert!(dir.author.len() <= MAX_COMPONENT_BYTES);
    assert!(
        dir.author.ends_with("_MS4wLjABAAAA"),
        "sec_uid must stay whole"
    );
    assert!(dir.author.starts_with('昵'));

    // A sec_uid that alone cannot fit with a joiner is tail-truncated
    // like any component — documented; no anchor survives that,
    // deterministically.
    input.author_nickname = "作者".to_string();
    input.author_id = "s".repeat(300);
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert!(dir.author.len() <= MAX_COMPONENT_BYTES);
    assert!(dir.author.chars().all(|c| c == 's'));
}

// ---------------------------------------------------------------------------
// The date variables
// ---------------------------------------------------------------------------

#[test]
fn date_variables_use_publish_time_at_fixed_utc_plus_8() {
    let engine = engine_with(NamingConfig {
        template: "{date}|{year}|{month}|{day}_{id}".to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    // 2024-02-08 02:00 UTC+8 == 2024-02-07 18:00 UTC: the platform's
    // home-market clock decides, never the machine's timezone, so the
    // result cannot drift across machines (LIB-DIR-03).
    input.published_at = Some(1_707_328_800);
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "2024-02-08_2024_02_08_7331203341890049058");
}

#[test]
fn missing_publish_time_falls_back_to_the_explicit_fallback_date() {
    let engine = engine_with(NamingConfig {
        template: "{date}_{id}".to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    input.published_at = None;
    input.fallback_date = NaiveDate::from_ymd_opt(2026, 12, 1);
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "2026-12-01_7331203341890049058");
    // The publish time outranks the fallback when both exist.
    input.published_at = Some(1_707_292_800);
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "2024-02-07_7331203341890049058");
}

#[test]
fn no_date_at_all_is_refused_only_when_the_template_needs_one() {
    let mut input = sample_input();
    input.published_at = None;
    input.fallback_date = None;

    // A template with date variables refuses rather than inventing a
    // date.
    let engine = engine_with(NamingConfig {
        template: "{date}_{id}".to_string(),
        ..NamingConfig::default()
    });
    assert_eq!(
        engine.work_dir(&input).unwrap_err(),
        NamingError::MissingDate
    );

    // A template without date variables never resolves a date at all.
    let engine = engine_with(NamingConfig {
        template: "{title}_{id}".to_string(),
        ..NamingConfig::default()
    });
    let dir = engine
        .work_dir(&input)
        .expect("date-free template places cleanly");
    assert_eq!(dir.work, "作品标题_7331203341890049058");
}

// ---------------------------------------------------------------------------
// Pathological work ids
// ---------------------------------------------------------------------------

#[test]
fn pathological_work_ids_are_rejected_not_mangled() {
    let engine = engine_with(NamingConfig::default());
    let mut input = sample_input();

    for broken in ["", ". . .", "..."] {
        input.work_id = broken.to_string();
        assert_eq!(
            engine.work_dir(&input).unwrap_err(),
            NamingError::EmptyWorkId,
            "work id {broken:?} cleans to nothing"
        );
    }
    input.work_id = "9".repeat(MAX_COMPONENT_BYTES + 1);
    assert_eq!(
        engine.work_dir(&input).unwrap_err(),
        NamingError::OversizedWorkId {
            len: MAX_COMPONENT_BYTES + 1,
            cap: MAX_COMPONENT_BYTES,
        },
        "an id that cannot fit whole cannot be truncated"
    );
}

#[test]
fn work_ids_with_illegal_chars_stay_reachable_through_the_cleaned_form() {
    // The look-up key is the sanitized id — the same function both
    // sides run — so the id in the directory name is always the key the
    // library searches by.
    let engine = engine_with(NamingConfig {
        template: "{id}".to_string(),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    input.work_id = "ab/cd?ef".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "ab_cd_ef");
    // A trailing dot is stripped by the same rule — the key is "123".
    input.work_id = "123.".to_string();
    let dir = engine.work_dir(&input).expect("input places cleanly");
    assert_eq!(dir.work, "123");
}

// ---------------------------------------------------------------------------
// Total path budget
// ---------------------------------------------------------------------------

#[test]
fn oversized_total_paths_are_rejected() {
    // A deep root plus maximal author and work layers overruns the
    // tightest target's total-path budget: refuse with a clear error.
    let engine = engine_with(NamingConfig {
        library_root: PathBuf::from("r".repeat(900)),
        ..NamingConfig::default()
    });
    let mut input = sample_input();
    input.author_nickname = "a".repeat(MAX_COMPONENT_BYTES);
    input.title = Some("t".repeat(100));
    let err = engine.work_dir(&input).unwrap_err();
    assert!(matches!(
        err,
        NamingError::PathTooLong {
            cap: MAX_TOTAL_PATH_BYTES,
            ..
        }
    ));

    // The same input under a reasonable root fits.
    let engine = engine_with(NamingConfig {
        library_root: PathBuf::from("C:/Lumi"),
        ..NamingConfig::default()
    });
    let dir = engine
        .work_dir(&input)
        .expect("fits under a reasonable root");
    assert!(dir.full_path.as_os_str().len() <= MAX_TOTAL_PATH_BYTES);
}

// ---------------------------------------------------------------------------
// Property test — random metadata, fixed seed (test strategy: 属性测试)
// ---------------------------------------------------------------------------

/// A tiny deterministic PRNG (xorshift64*), so the sequence is identical
/// on every machine and every rerun — the fixed seed is the reproducible
/// "random" in the evidence table.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `0..n` (n > 0). Modulo bias is irrelevant to a test.
    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }

    /// A random metadata string from a digit-free pool: letters, CJK,
    /// emoji, fullwidth punctuation, whitespace, dots, illegal and
    /// control characters. Digit-free matters — digits are the id
    /// alphabet, so the generated noise never blurs into the id text
    /// the properties below pin down.
    fn random_text(&mut self, max_len: u64) -> String {
        const POOL: &[char] = &[
            'a', 'Z', 'q', '_', '-', '.', ' ', '\t', '　', '文', '字', '标', '题', '：', '？',
            '！', '＃', '😀', '𝄞', 'é', 'ß', '<', '>', ':', '"', '/', '\\', '|', '?', '*', '\u{1}',
            '\n', '\u{7f}',
        ];
        let len = self.below(max_len + 1) as usize;
        let mut text: String = (0..len).map(|_| *self.pick(POOL)).collect();
        // Every third string also gets trailing dot/space junk, so the
        // tail-strip path is exercised systematically, not by luck.
        if self.chance(1, 3) {
            text.push_str(" . ");
        }
        text
    }

    fn random_work_id(&mut self) -> String {
        const DIGITS: &[char] = &['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
        let len = 1 + self.below(40) as usize;
        let mut id: String = (0..len).map(|_| *self.pick(DIGITS)).collect();
        // One id in four also carries an interior dot — the shape the
        // cross-review round-1 fix is about (a dot inside the id is
        // where a whole-component reserved fix could split it). The
        // dot stays interior: a trailing dot is stripped by the
        // sanitizer, and the look-up key would differ from the raw id.
        if len > 1 && self.chance(1, 4) {
            let at = 1 + self.below(len as u64 - 1) as usize;
            id.insert(at, '.');
        }
        id
    }

    fn random_date(&mut self) -> NaiveDate {
        let year = 1970 + self.below(130) as i32;
        let month = 1 + self.below(12) as u32;
        let day = 1 + self.below(28) as u32;
        NaiveDate::from_ymd_opt(year, month, day).expect("generated date is valid")
    }
}

/// The cleanliness contract, restated from the public side: no illegal
/// character, no trailing dot/whitespace, no reserved base, non-empty,
/// within the component cap. Performs exactly 5 assertions; returns the
/// count so the property test can tally every assertion it makes.
fn assert_clean_component(component: &str, what: &str) -> usize {
    assert!(!component.is_empty(), "{what} must not be empty");
    assert!(
        component.len() <= MAX_COMPONENT_BYTES,
        "{what} must stay within the component cap ({component:?})"
    );
    assert!(
        !component.chars().any(|c| c.is_ascii_control()
            || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')),
        "{what} must carry no illegal character ({component:?})"
    );
    assert_eq!(
        component,
        component.trim_end_matches(|c: char| c == '.' || c.is_whitespace()),
        "{what} must not end in dots or whitespace ({component:?})"
    );
    let base = component.split('.').next().unwrap_or(component);
    const RESERVED: [&str; 28] = [
        "CON", "PRN", "AUX", "NUL", //
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", //
        "COM¹", "COM²", "COM³", //
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", //
        "LPT¹", "LPT²", "LPT³",
    ];
    assert!(
        !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(base)),
        "{what} must not be a Windows reserved name ({component:?})"
    );
    5
}

#[test]
fn property_random_metadata_is_deterministic_clean_and_id_preserving() {
    // Fixed seed: big-endian ASCII of "LUMICATC" (the first eight bytes
    // of the product name). 500 metadata sets; 26 checks each (13,000
    // assertions), tallied and pinned at the end.
    const SEED: u64 = u64::from_be_bytes(*b"LUMICATC");
    const CASES: usize = 500;
    const CHECKS_PER_CASE: usize = 26;

    let mut rng = Rng(SEED);
    let mut checks = 0usize;

    for case in 0..CASES {
        let input = NameInput {
            platform: rng
                .pick(&["douyin", "抖音", "do/u", "con", "平台 ①"])
                .to_string(),
            work_id: rng.random_work_id(),
            title: (rng.chance(7, 10)).then(|| rng.random_text(600)),
            author_nickname: rng.random_text(300),
            author_id: rng.random_text(300),
            published_at: (rng.chance(7, 10)).then(|| (rng.below(2_000_000_000) as i64)),
            fallback_date: Some(rng.random_date()),
            work_kind: *rng.pick(&[WorkKind::Video, WorkKind::ImageGallery, WorkKind::Image]),
            mode: *rng.pick(&[ListMode::Post, ListMode::Like, ListMode::Collect]),
        };
        let config = NamingConfig {
            library_root: PathBuf::from(*rng.pick(&["C:/Lumi", "/home/u/lib", "", "库"])),
            template: rng
                .pick(&[
                    DEFAULT_TEMPLATE,
                    "{id}",
                    "{title}_{id}",
                    "{author}_{id}",
                    "{author_id}_{id}",
                    "{type}_{mode}_{id}",
                    "{year}{month}{day}_{id}",
                    "{date}_{title}_{author}_{author_id}_{type}_{mode}_{id}",
                    "<{title}>:{id}",
                ])
                .to_string(),
            author_style: *rng.pick(&[
                AuthorDirStyle::Nickname,
                AuthorDirStyle::SecUid,
                AuthorDirStyle::NicknameSecUid,
            ]),
            // The layer switch has its own table test; keeping the mode
            // layer on makes the per-case check count exact.
            group_by_mode: true,
        };

        // P1 — determinism (LIB-DIR-03): same engine twice, and a second
        // engine built from the same configuration.
        let engine = NamingEngine::new(config.clone()).expect("generated config is valid");
        let first = engine
            .work_dir(&input)
            .expect("generated input places cleanly");
        let again = engine.work_dir(&input).expect("second call places cleanly");
        let rebuilt = NamingEngine::new(config.clone()).expect("engine rebuilds");
        let rebuilt_dir = rebuilt
            .work_dir(&input)
            .expect("rebuilt engine places cleanly");
        checks += 1;
        assert_eq!(
            first, again,
            "case {case}: same engine + input must repeat exactly"
        );
        checks += 1;
        assert_eq!(
            first, rebuilt_dir,
            "case {case}: rebuilt engine must agree exactly"
        );

        // P2 — every layer is a clean component (LIB-DIR-02): 5
        // assertions per layer.
        checks += assert_clean_component(&first.platform, "case {case} platform layer");
        checks += assert_clean_component(&first.author, "case {case} author layer");
        checks += assert_clean_component(
            first.mode.as_deref().expect("mode layer on"),
            "case {case} mode layer",
        );
        checks += assert_clean_component(&first.work, "case {case} work layer");

        // The assembled paths are exactly the layers, joined — and the
        // full path is the root with the relative path below it.
        let mut expected_relative = PathBuf::from(&first.platform);
        expected_relative.push(&first.author);
        expected_relative.push(first.mode.as_deref().expect("mode layer on"));
        expected_relative.push(&first.work);
        checks += 1;
        assert_eq!(first.relative_path, expected_relative, "case {case}");
        checks += 1;
        assert_eq!(
            first.full_path,
            config.library_root.join(&first.relative_path),
            "case {case}"
        );

        // P3 — the id is recoverable from the work layer (LIB-DIR-02's
        // 可反查): the generated ids (digits, one in four with an
        // interior dot) are their own sanitized form, and the assembled
        // component always ends with the complete id — never a
        // substring search, the anchor is positional.
        checks += 1;
        assert!(
            first.work.ends_with(&input.work_id),
            "case {case}: the work id must be recoverable from the directory name"
        );

        // P4 — two different ids never share a path (FR-LB-02's
        // 永不冲突): same metadata, one extra digit in the id.
        let mut variant = input.clone();
        variant.work_id = format!(
            "{}{}",
            input.work_id,
            if input.work_id.ends_with('7') {
                '3'
            } else {
                '7'
            }
        );
        let variant_dir = engine.work_dir(&variant).expect("variant places cleanly");
        checks += 1;
        assert_ne!(
            first.full_path, variant_dir.full_path,
            "case {case}: different work ids must never share a path"
        );
    }

    assert_eq!(checks, CASES * CHECKS_PER_CASE);
}
