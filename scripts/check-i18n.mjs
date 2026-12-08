#!/usr/bin/env node
// check-i18n — LumiCatch i18n gate (T 0.7).
//
// Two checks; any failure exits non-zero (1):
//   1. Key parity: src/locales/zh-CN.json and src/locales/en-US.json must
//      contain the exact same recursive key set. A key missing from either
//      language renders the raw key to the user (FR-SH-08 "no broken copy").
//   2. Hardcoded text: src/**/*.{ts,tsx,js,jsx} must not contain
//      - CJK characters ([\u4e00-\u9fff]) anywhere. Comments are English
//        per docs/contributing, so the blanket scan has no false positives.
//      - user-visible English literals, detected by heuristics:
//        a) inline JSX text between > and <,
//        b) a line that is nothing but prose (formatter-wrapped JSX child),
//        c) string values of visible props (label/title/placeholder/alt/
//           aria-label).
//      Known heuristic limits (documented, accepted): object-literal props
//      like `{ title: "X" }`, lowercase single-word JSX text, and English
//      prose behind code keywords ("if you like") are not reported.
//      Multi-line import/export statements are span-tracked and skipped:
//      their continuation lines are identifiers/renames, never copy.
//
// Whitelist mechanism (keep entries rare and justified):
//   - WHITELIST below: path prefixes relative to the repo root, forward
//     slashes, exempt from check 2. Locale resources are JSON (outside the
//     scanned extensions) but listed to document intent.
//   - Per-line escape hatch: append `// i18n-check-disable-line` to exempt
//     a single line from check 2.
//
// Standalone gate for now; scripts/check.sh adopts it in T 0.8.
// Usage: node scripts/check-i18n.mjs  (or: bash scripts/check-i18n.sh)

import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative, sep } from "node:path";

const SCRIPT_DIR = fileURLToPath(new URL(".", import.meta.url));
const ROOT_DIR = join(SCRIPT_DIR, "..");
const SRC_DIR = join(ROOT_DIR, "src");
const LOCALE_DIR = join(SRC_DIR, "locales");
const LOCALES = ["zh-CN", "en-US"];

// --- whitelist -------------------------------------------------------------
const WHITELIST = [
  "src/locales/", // i18n resource files themselves (JSON, not scanned)
  "src/vite-env.d.ts", // Vite ambient types, no user-visible text
];
const DISABLE_MARKER = "i18n-check-disable-line";

// --- scanners --------------------------------------------------------------
const SCANNED_EXTENSIONS = new Set([".ts", ".tsx", ".js", ".jsx"]);
const CJK = /[\u4e00-\u9fff]/;
const ENGLISH_WORD = /[A-Za-z]{2,}/;

// a) Inline JSX text: content between > and < without braces, tags, or
//    parens (braces/parens mean code: interpolations, arrow bodies), and
//    starting with a letter/digit after trim (excludes TS-generic
//    separators like "> & VariantProps<").
const INLINE_JSX_TEXT = />([^<>{}()]+)</g;
// b) A whole line (after trimming indentation) of nothing but prose chars,
//    starting with a letter/digit — excludes //, *, ?, : code/comment lines.
const PROSE_LINE = /^[A-Za-z0-9][A-Za-z0-9\u2014\u2018\u2019\u201c\u201d\u2026 ,.!?&'/-]*$/;
// c) Visible props whose string-literal values face the user.
//    Group 1: prop name, group 3: the value.
const VISIBLE_PROPS = /\b(label|title|placeholder|alt|aria-label)\s*=\s*(["'])(.*?)\2/g;

// First words that make a prose-looking line be code instead. `=;(){}<>:"'`
// already exclude most code; this list covers the residue (export/return...).
const CODE_FIRST_WORDS = new Set([
  "import",
  "export",
  "const",
  "let",
  "var",
  "function",
  "return",
  "class",
  "extends",
  "interface",
  "enum",
  "namespace",
  "declare",
  "type",
  "new",
  "await",
  "async",
  "yield",
  "throw",
  "from",
  "as",
  "default",
  "of",
  "in",
  "if",
  "else",
  "for",
  "while",
  "switch",
  "case",
  "do",
  "try",
  "catch",
  "void",
  "readonly",
  "public",
  "private",
  "protected",
  "static",
  "this",
  "super",
  "true",
  "false",
  "null",
  "undefined",
]);

function toPosix(path) {
  return path.split(sep).join("/");
}

function isWhitelisted(relPath) {
  return WHITELIST.some((prefix) => relPath === prefix || relPath.startsWith(prefix));
}

function* walkFiles(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) yield* walkFiles(full);
    else if (entry.isFile()) yield full;
  }
}

/** Flattens a JSON tree into dot-separated leaf key paths. */
function flattenKeys(value, prefix = "") {
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    return Object.entries(value).flatMap(([key, child]) =>
      flattenKeys(child, prefix ? `${prefix}.${key}` : key),
    );
  }
  return [prefix];
}

function checkKeyParity(issues) {
  const keySets = LOCALES.map((locale) => {
    const path = join(LOCALE_DIR, `${locale}.json`);
    try {
      return new Set(flattenKeys(JSON.parse(readFileSync(path, "utf8"))));
    } catch (error) {
      issues.push(`[key-parity] cannot read ${locale} locale file: ${error.message}`);
      return new Set();
    }
  });
  const [zhKeys, enKeys] = keySets;
  for (const key of zhKeys) {
    if (!enKeys.has(key)) {
      issues.push(`[key-parity] en-US is missing key "${key}" (present in zh-CN)`);
    }
  }
  for (const key of enKeys) {
    if (!zhKeys.has(key)) {
      issues.push(`[key-parity] zh-CN is missing key "${key}" (present in en-US)`);
    }
  }
  return { zhCount: zhKeys.size, enCount: enKeys.size };
}

function looksLikeProse(line) {
  const text = line.trim();
  if (!PROSE_LINE.test(text) || !ENGLISH_WORD.test(text)) return false;
  // Formatter-wrapped operator continuations ("showCloseButton &&"): no
  // English prose line ends with a logical operator.
  if (/(&&|\|\||=>)$/.test(text)) return false;
  const words = text.split(/\s+/);
  const firstWord = words[0].replace(/[^A-Za-z]/g, "").toLowerCase();
  if (CODE_FIRST_WORDS.has(firstWord)) return false;
  if (words.length === 1) {
    // A lone word is prose only when capitalized ("Settings"); bare
    // lowercase identifiers alone are code-ish and left alone. A
    // capitalized word WITH a trailing comma is a formatter-wrapped
    // call argument or generic-args continuation ("NOW," in a test
    // helper call, "SessionStatus," in a Record<> type) — code, not
    // wrapped JSX copy; prettier produces these whenever it breaks a
    // long argument list onto its own lines.
    if (/,$/.test(text)) return false;
    return /^[A-Z]/.test(text);
  }
  return true;
}

function checkHardcodedText(issues) {
  let scanned = 0;
  for (const filePath of walkFiles(SRC_DIR)) {
    const relPath = toPosix(relative(ROOT_DIR, filePath));
    if (isWhitelisted(relPath)) continue;
    if (!SCANNED_EXTENSIONS.has(relPath.slice(relPath.lastIndexOf(".")))) continue;
    scanned += 1;

    const lines = readFileSync(filePath, "utf8").split(/\r?\n/);
    // Multi-line import/export statements: continuation lines hold
    // identifiers and `name as alias` renames, which the prose heuristic (b)
    // would misread as formatter-wrapped copy ("AppDialogTrigger," looks like
    // a capitalized lone word). Track the statement spans and skip them —
    // import/export statements cannot contain user-visible text.
    let insideImport = false;
    let insideExport = false;
    lines.forEach((line, index) => {
      const location = `${relPath}:${index + 1}`;
      if (line.includes(DISABLE_MARKER)) return;
      const trimmed = line.trim();
      if (insideImport) {
        if (/from\s*["']/.test(trimmed)) insideImport = false;
        return;
      }
      if (insideExport) {
        if (/^\};?$/.test(trimmed)) insideExport = false;
        return;
      }
      if (/^import\b/.test(trimmed) && !/from\s*["']/.test(trimmed)) {
        // A multi-line import opener ("import {" / "import type {"); the
        // single-line forms (with `from "..."` or a bare module specifier)
        // fall through to the normal checks.
        if (!/^import\s*["']/.test(trimmed)) insideImport = true;
      } else if (/^export\s*\{/.test(trimmed) && !/\}\s*;?\s*$/.test(trimmed)) {
        // A multi-line export list opener ("export {"); single-line export
        // lists fall through to the normal checks.
        insideExport = true;
      }
      if (insideImport || insideExport) return;
      if (CJK.test(line)) {
        issues.push(`${location}: hardcoded CJK text`);
        return;
      }
      for (const match of line.matchAll(INLINE_JSX_TEXT)) {
        const text = match[1].trim();
        if (
          /^[A-Za-z0-9]/.test(text) &&
          ENGLISH_WORD.test(text) &&
          (/^[A-Z]/.test(text) || /\s/.test(text))
        ) {
          issues.push(`${location}: hardcoded English JSX text "${text}"`);
        }
      }
      if (looksLikeProse(line)) {
        issues.push(`${location}: hardcoded English prose line "${line.trim()}"`);
      }
      for (const match of line.matchAll(VISIBLE_PROPS)) {
        if (ENGLISH_WORD.test(match[3])) {
          issues.push(`${location}: hardcoded English prop ${match[1]}="${match[3]}"`);
        }
      }
    });
  }
  return { scanned };
}

function main() {
  const issues = [];
  const parity = checkKeyParity(issues);

  console.log("==> [i18n 1/2] locale key parity (zh-CN vs en-US)");
  console.log(`    zh-CN keys: ${parity.zhCount}, en-US keys: ${parity.enCount}`);

  const scan = checkHardcodedText(issues);
  console.log("==> [i18n 2/2] hardcoded-text scan (src/)");
  console.log(`    files scanned: ${scan.scanned}`);

  if (issues.length > 0) {
    console.error(`\n[check-i18n] FAILED with ${issues.length} issue(s):`);
    for (const issue of issues) console.error(`  - ${issue}`);
    process.exitCode = 1;
  } else {
    console.log("[check-i18n] all checks passed");
  }
}

main();
