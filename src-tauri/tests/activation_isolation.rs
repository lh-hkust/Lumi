//! T 4.6 / FR-SH-09 — the Shell-isolation dependency assertion.
//!
//! The phase package's hard constraint: "激活码与业务隔离——禁止反向依赖
//! core/storage/account", and the spec's "激活检查独立于业务上下文
//! （Shell 层）". Rust cannot express "this module may not import that
//! module" inside one crate, so the boundary is pinned here as a
//! source-level assertion in both directions:
//!
//! 1. `src/app/activation/` names no path into `core`, `storage`,
//!    `account`, `platform` or `ui` — not `crate::…`, not a bare path,
//!    not a `use` item, and never through `app` (`super::super::…`).
//! 2. The business contexts (`core`, `storage`, `account`, `platform`)
//!    never reference activation — the check lives in the Shell and the
//!    business code does not know it exists.
//!
//! Comments and string literals are stripped before scanning, so prose
//! that *mentions* a context never fails the assertion — only code can.

use std::path::{Path, PathBuf};

use regex::Regex;

/// The module roots the activation module must stay independent of.
const FORBIDDEN_CONTEXTS: [&str; 5] = ["core", "storage", "account", "platform", "ui"];

/// The business contexts that must not know about activation.
const BUSINESS_ROOTS: [&str; 4] = ["core", "storage", "account", "platform"];

fn sources_under(dir: &Path) -> Vec<PathBuf> {
    let mut sources = Vec::new();
    let mut queue = vec![dir.to_path_buf()];
    while let Some(current) = queue.pop() {
        for entry in std::fs::read_dir(&current)
            .unwrap_or_else(|error| panic!("{} is not readable: {error}", current.display()))
        {
            let path = entry.expect("the directory entry is readable").path();
            if path.is_dir() {
                queue.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                sources.push(path);
            }
        }
    }
    sources.sort();
    sources
}

/// Removes comments (line, doc, and nested block) and the contents of
/// string and char literals, keeping the code and the line structure.
fn code_only(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '/' if chars.peek() == Some(&'/') => {
                for comment in chars.by_ref() {
                    if comment == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1usize;
                while depth > 0 {
                    let Some(comment) = chars.next() else {
                        break;
                    };
                    match (comment, chars.peek()) {
                        ('/', Some('*')) => {
                            chars.next();
                            depth += 1;
                        }
                        ('*', Some('/')) => {
                            chars.next();
                            depth -= 1;
                        }
                        ('\n', _) => out.push('\n'),
                        _ => {}
                    }
                }
            }
            '"' => {
                out.push('"');
                while let Some(literal) = chars.next() {
                    match literal {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
                out.push('"');
            }
            '\'' if chars.peek().is_some_and(|next| *next == '\\') => {
                while let Some(literal) = chars.next() {
                    if literal == '\\' {
                        chars.next();
                    } else if literal == '\'' {
                        break;
                    }
                }
            }
            '\'' => {
                let escaped: Vec<char> = chars.clone().take(2).collect();
                if escaped.len() == 2 && escaped[1] == '\'' {
                    chars.next();
                    chars.next();
                } else {
                    out.push('\'');
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[test]
fn the_activation_module_imports_nothing_from_the_business_contexts() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let module_dir = manifest_dir.join("src/app/activation");
    let sources = sources_under(&module_dir);
    assert!(
        sources.len() >= 4,
        "the activation module is its own directory of sources: {:?}",
        sources
    );

    let identifier =
        Regex::new(r"\b(core|storage|account|platform|ui)\b").expect("a valid pattern");
    let use_item = Regex::new(r"(?s)\buse\b[^;]*;").expect("a valid pattern");
    let through_parent = Regex::new(r"\bsuper\s*::\s*super\b").expect("a valid pattern");
    let context_names: Vec<(&str, Regex)> = FORBIDDEN_CONTEXTS
        .iter()
        .map(|context| {
            (
                *context,
                Regex::new(&format!(r"\b{context}\b")).expect("a valid pattern"),
            )
        })
        .collect();
    let mut violations = Vec::new();

    for path in &sources {
        let code = code_only(&std::fs::read_to_string(path).expect("the source is readable"));
        let name = path.display().to_string();

        // (a) Any path segment into a forbidden context: the identifier
        //     followed (across whitespace) by `::` — `crate::core::x`,
        //     `use storage::y`, and `super::super::account::z` alike.
        for matched in identifier.captures_iter(&code) {
            let context = &matched[1];
            if code[matched.get(0).expect("the whole match").end()..]
                .trim_start()
                .starts_with("::")
            {
                violations.push(format!("{name}: names a path through `{context}::`"));
            }
        }
        // (b) No `use` item mentions a forbidden context at all — grouped
        //     imports (`use crate::{account, …}`) hide the `::` from (a).
        for used in use_item.captures_iter(&code) {
            for (context, named) in &context_names {
                if named.is_match(&used[0]) {
                    violations.push(format!("{name}: a `use` item names `{context}`"));
                }
            }
        }
        // (c) Never through the module's parent: `super::super::` is the
        //     road from `app::activation` to `app` and beyond.
        if through_parent.is_match(&code) {
            violations.push(format!("{name}: reaches past `app` through `super::super`"));
        }
    }

    assert!(
        violations.is_empty(),
        "the activation module must not depend on the business contexts:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_business_contexts_never_reference_activation() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let activation = Regex::new(r"\bactivation\b").expect("a valid pattern");
    let mut violations = Vec::new();

    for root in BUSINESS_ROOTS {
        for path in sources_under(&manifest_dir.join("src").join(root)) {
            let code = code_only(&std::fs::read_to_string(&path).expect("the source is readable"));
            if activation.is_match(&code) {
                violations.push(path.display().to_string());
            }
        }
    }

    assert!(
        violations.is_empty(),
        "activation is a Shell concern; the business contexts must not reference it:\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_comment_stripper_keeps_code_and_drops_prose_and_literals() {
    // The scanner's own fixture: every forbidden spelling below is code
    // and must be seen; every mention in prose or a literal must not.
    let path_segment =
        Regex::new(r"\b(core|storage|account|platform)\b\s*::").expect("a valid pattern");
    let grouped_use =
        Regex::new(r"\buse\b[^;]*\b(storage|account)\b[^;]*;").expect("a valid pattern");
    let visible = [
        "use crate::core::x;",
        "use crate::storage::{a, b};",
        "use account::y;",
        "crate :: platform :: z",
        "super::super::storage::w",
    ];
    for source in visible {
        let code = code_only(source);
        assert!(
            path_segment.is_match(&code)
                || grouped_use.is_match(&code)
                || code.contains("super::super"),
            "code stays visible: {source:?} → {code:?}"
        );
    }
    let hidden = [
        "// use crate::core::x;\nlet a = 1;",
        "/* use crate::storage::a; */\nlet a = 1;",
        "/// Mentioning `storage::a` in a doc comment.\nlet a = 1;",
        "let note = \"crate::core::x\";\nlet a = 1;",
        "/* outer /* crate::account::b */ still comment */\nlet a = 1;",
        "let lifetime: &'a str = \"x\"; let c = 'q'; let a = 1;",
    ];
    for source in hidden {
        let code = code_only(source);
        assert!(
            !path_segment.is_match(&code),
            "prose and literals are dropped: {source:?} → {code:?}"
        );
        assert!(
            code.contains("let a = 1;"),
            "the code after the prose survives: {code:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Key handling (FR-SH-09 ACT-05 / A13)
// ---------------------------------------------------------------------------

/// Counts the 32-byte array literals in one source: bracket groups that
/// hold at least 32 `0x..` byte literals. The unit-test modules carry
/// test-only seeds by design and are outside this count.
fn key_literal_count(path: &Path) -> usize {
    let source = std::fs::read_to_string(path).expect("the source is readable");
    let production = source.split("#[cfg(test)]").next().unwrap_or("");
    let code = code_only(production);
    let byte_literal = Regex::new(r"0x[0-9a-fA-F]{2}\b").expect("a valid pattern");
    let characters: Vec<char> = code.chars().collect();
    let mut opens: Vec<usize> = Vec::new();
    let mut count = 0;
    for (index, character) in characters.iter().enumerate() {
        match character {
            '[' => opens.push(index),
            ']' => {
                if let Some(start) = opens.pop() {
                    let group: String = characters[start..=index].iter().collect();
                    if byte_literal.find_iter(&group).count() >= 32 {
                        count += 1;
                    }
                }
            }
            _ => {}
        }
    }
    count
}

/// The activation module's only key constant is the development public
/// key: a second 32-byte literal there would be a key nobody decided on
/// (and could be a private seed).
#[test]
fn the_only_key_literal_in_the_activation_module_is_the_development_public_key() {
    let module_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app/activation");
    let sources = sources_under(&module_dir);
    assert!(
        sources.len() >= 5,
        "the activation module's sources: {sources:?}"
    );
    for path in sources {
        let is_code_rs = path.file_name().is_some_and(|name| name == "code.rs");
        let count = key_literal_count(&path);
        if is_code_rs {
            assert_eq!(
                count,
                1,
                "{} holds exactly the development public key",
                path.display()
            );
        } else {
            assert_eq!(count, 0, "{} carries no key literal", path.display());
        }
    }
    // The one literal is the public key the module exports.
    let code = std::fs::read_to_string(module_dir.join("code.rs")).expect("code.rs is readable");
    assert!(code.contains("pub const ACTIVATION_DEV_PUBLIC_KEY: PublicKey"));
}

/// The issuer tool takes its key from a file, never from its source.
#[test]
fn the_issuer_tool_carries_no_key_material() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let sources = sources_under(&examples);
    assert!(!sources.is_empty(), "the issuer tool exists");
    for path in sources {
        assert_eq!(
            key_literal_count(&path),
            0,
            "{} carries no key literal",
            path.display()
        );
        let code = code_only(&std::fs::read_to_string(&path).expect("the source is readable"));
        assert!(
            !code.contains("from_seed(&["),
            "{} constructs an issuer from a literal seed",
            path.display()
        );
    }
}

/// Runs one git command in the repository root and returns its lines.
fn git_lines(root: &Path, arguments: &[&str]) -> Vec<String> {
    let output = std::process::Command::new("git")
        .args(arguments)
        .current_dir(root)
        .output()
        .expect("git is available where the test suite runs");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .filter(|line| !line.is_empty())
        .collect()
}

/// FR-SH-09-A13: the index and the not-ignored working tree name no
/// seed file, and the seed directory is ignored.
#[test]
fn the_private_seed_directory_is_ignored_and_no_seed_is_tracked() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the repository root")
        .to_path_buf();

    let gitignore =
        std::fs::read_to_string(root.join(".gitignore")).expect(".gitignore is readable");
    assert!(
        gitignore
            .lines()
            .any(|line| line.trim() == "src-tauri/.secrets/"),
        ".gitignore ignores src-tauri/.secrets/"
    );

    let mut named = git_lines(&root, &["ls-files"]);
    named.extend(git_lines(
        &root,
        &["ls-files", "--others", "--exclude-standard"],
    ));
    assert!(!named.is_empty(), "git listed the tree");
    for path in &named {
        assert!(
            !path.ends_with(".seed"),
            "a seed file is part of the repository: {path}"
        );
        assert!(
            !path.replace('\\', "/").contains(".secrets/"),
            "a file under the private key directory is part of the repository: {path}"
        );
    }
}
