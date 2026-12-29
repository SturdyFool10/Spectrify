//! Syntax highlighting for Slang effect source: which stretch of text is a comment, a keyword, a type, a number, a string, something the effect
//! prelude provides, one of the effect's own settings, or a `//!` header line. Plain code (names, operators) gets no span and keeps the text colour.
//!
//! Positions count characters, not bytes, as the text widget's spans do.

use crate::style::{c, CodePalette};
use std::collections::HashSet;
use std::sync::OnceLock;
use sturdy::widgets::RichSpan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    Keyword,
    Type,
    Number,
    String,
    /// A function or constant from the effect prelude or the language's library.
    Builtin,
    /// `p_name`: a setting declared in the header.
    Setting,
    /// The `//!` of a header line and its keyword (`param`, `name`, ...).
    Directive,
    Preprocessor,
}

const KEYWORDS: &[&str] = &[
    "if", "else", "for", "while", "do", "break", "continue", "return", "discard", "switch", "case", "default", "struct", "const", "static", "in", "out", "inout", "uniform", "typedef", "true", "false", "precise", "namespace", "using", "enum", "interface", "extension", "public", "private",
    "inline", "groupshared", "shared", "this", "let", "var",
];

const TYPE_WORDS: &[&str] = &["float", "int", "uint", "bool", "half", "double", "void", "Sample", "Audio", "StructuredBuffer", "RWStructuredBuffer", "SamplerState", "vec2", "color", "string"];

/// The standard library an effect can call, besides what the prelude defines.
const INTRINSICS: &[&str] = &[
    "abs", "acos", "all", "any", "asin", "atan", "atan2", "ceil", "clamp", "cos", "cosh", "cross", "degrees", "distance", "dot", "exp", "exp2", "floor", "fmod", "frac", "isfinite", "isinf", "isnan", "length", "lerp", "log", "log2", "log10", "mad", "max", "min", "modf", "normalize", "pow", "radians",
    "reflect", "refract", "round", "rsqrt", "saturate", "sign", "sin", "sinh", "smoothstep", "sqrt", "step", "tan", "tanh", "trunc", "asfloat", "asint", "asuint", "countbits", "firstbithigh", "reversebits", "fwidth", "effect", "fx_main",
];

/// Names the prelude defines, read from its text: its functions and its constants, so the highlighter knows the effect API without a second list to keep in step.
fn prelude_names() -> &'static HashSet<String> {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut set = HashSet::new();
        for line in effects::contract::PRELUDE.lines() {
            // `float4 hsv(...)`, `uint hashU(...)`, `static const float PI = ...`, `#define mix lerp`
            let words: Vec<&str> = line.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
            if let Some(rest) = line.strip_prefix("static const ") {
                if let Some(name) = rest.split_whitespace().nth(1) {
                    set.insert(name.to_string());
                }
            } else if let Some(rest) = line.strip_prefix("#define ") {
                if let Some(name) = rest.split_whitespace().next() {
                    set.insert(name.to_string());
                }
            } else if line.starts_with(|c: char| c.is_alphabetic()) && line.contains('(') && !line.trim_end().ends_with(';') && !line.starts_with("struct") && !line.starts_with('[') {
                if let (Some(open), true) = (line.find('('), words.len() >= 2) {
                    let head: Vec<&str> = line[..open].split_whitespace().collect();
                    if head.len() >= 2 {
                        set.insert(head[head.len() - 1].to_string());
                    }
                }
            }
        }
        set
    })
}

fn is_type(word: &str) -> bool {
    if TYPE_WORDS.contains(&word) {
        return true;
    }
    // float3, int2, uint4, float3x3, bool2 ...
    let base = ["float", "int", "uint", "bool", "half", "double"].iter().find_map(|b| word.strip_prefix(b));
    match base {
        Some(rest) => {
            let b = rest.as_bytes();
            matches!(b, [d] if (b'1'..=b'4').contains(d)) || matches!(b, [d, b'x', e] if (b'1'..=b'4').contains(d) && (b'1'..=b'4').contains(e))
        }
        None => false,
    }
}

fn classify(word: &str) -> Option<Kind> {
    if KEYWORDS.contains(&word) {
        Some(Kind::Keyword)
    } else if is_type(word) {
        Some(Kind::Type)
    } else if word.starts_with("p_") && word.len() > 2 {
        Some(Kind::Setting)
    } else if INTRINSICS.contains(&word) || prelude_names().contains(word) {
        Some(Kind::Builtin)
    } else {
        None
    }
}

/// Every highlighted stretch of `source` as `(first char, chars, kind)`, in order, never overlapping.
pub fn tokens(source: &str) -> Vec<(usize, usize, Kind)> {
    let s: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    let ident_start = |c: char| c.is_alphabetic() || c == '_';
    let ident_char = |c: char| c.is_alphanumeric() || c == '_';
    while i < s.len() {
        let ch = s[i];
        if ch == '\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let was_line_start = std::mem::replace(&mut line_start, false);
        // `//!` header line: the marker and its keyword, then the rest read as code (types, numbers) or text
        if ch == '/' && s.get(i + 1) == Some(&'/') && s.get(i + 2) == Some(&'!') {
            let mut j = i + 3;
            while s.get(j).is_some_and(|c| *c == ' ' || *c == '\t') {
                j += 1;
            }
            let word_start = j;
            while s.get(j).is_some_and(|c| ident_char(*c)) {
                j += 1;
            }
            out.push((i, j - i, Kind::Directive));
            let keyword: String = s[word_start..j].iter().collect();
            let end = s[j..].iter().position(|c| *c == '\n').map_or(s.len(), |p| j + p);
            let _ = word_start;
            if matches!(keyword.as_str(), "name" | "description") {
                if end > j {
                    out.push((j, end - j, Kind::String));
                }
            } else {
                // `param speed float 0.5 0 4 "description"`: the type, the numbers and the quoted text
                let mut k = j;
                while k < end {
                    let c = s[k];
                    if c == '"' {
                        let close = s[k + 1..end].iter().position(|x| *x == '"').map_or(end, |p| k + 2 + p);
                        out.push((k, close - k, Kind::String));
                        k = close;
                    } else if c.is_ascii_digit() || (c == '-' && s.get(k + 1).is_some_and(|d| d.is_ascii_digit())) || (c == '.' && s.get(k + 1).is_some_and(|d| d.is_ascii_digit())) {
                        let st = k;
                        k += 1;
                        while k < end && (s[k].is_ascii_digit() || s[k] == '.') {
                            k += 1;
                        }
                        out.push((st, k - st, Kind::Number));
                    } else if ident_start(c) {
                        let st = k;
                        while k < end && ident_char(s[k]) {
                            k += 1;
                        }
                        let w: String = s[st..k].iter().collect();
                        if matches!(w.as_str(), "float" | "int" | "bool" | "color" | "vec2" | "true" | "false") {
                            out.push((st, k - st, if w == "true" || w == "false" { Kind::Keyword } else { Kind::Type }));
                        }
                    } else {
                        k += 1;
                    }
                }
            }
            i = end;
            continue;
        }
        if ch == '/' && s.get(i + 1) == Some(&'/') {
            let end = s[i..].iter().position(|c| *c == '\n').map_or(s.len(), |p| i + p);
            out.push((i, end - i, Kind::Comment));
            i = end;
            continue;
        }
        if ch == '/' && s.get(i + 1) == Some(&'*') {
            let end = (i + 2..s.len().saturating_sub(1)).find(|&k| s[k] == '*' && s[k + 1] == '/').map_or(s.len(), |k| k + 2);
            out.push((i, end - i, Kind::Comment));
            i = end;
            continue;
        }
        if ch == '#' && was_line_start {
            let end = s[i..].iter().position(|c| *c == '\n').map_or(s.len(), |p| i + p);
            out.push((i, end - i, Kind::Preprocessor));
            i = end;
            continue;
        }
        if ch == '"' {
            let mut j = i + 1;
            while j < s.len() && s[j] != '"' && s[j] != '\n' {
                j += if s[j] == '\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(s.len());
            out.push((i, end - i, Kind::String));
            i = end;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && s.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let mut j = i + 1;
            let hex = ch == '0' && s.get(i + 1).is_some_and(|x| *x == 'x' || *x == 'X');
            while j < s.len() {
                let d = s[j];
                let exp_sign = (d == '+' || d == '-') && !hex && matches!(s[j - 1], 'e' | 'E');
                if d.is_ascii_alphanumeric() || d == '.' || d == '_' || exp_sign {
                    j += 1;
                } else {
                    break;
                }
            }
            out.push((i, j - i, Kind::Number));
            i = j;
            continue;
        }
        if ident_start(ch) {
            let mut j = i + 1;
            while j < s.len() && ident_char(s[j]) {
                j += 1;
            }
            let word: String = s[i..j].iter().collect();
            if let Some(kind) = classify(&word) {
                out.push((i, j - i, kind));
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// The spans that colour `source`, for a text widget. Plain text takes the widget's own colour.
pub fn spans(source: &str, p: &CodePalette) -> Vec<RichSpan> {
    tokens(source)
        .into_iter()
        .map(|(start, len, kind)| {
            let col = match kind {
                Kind::Comment => p.comment,
                Kind::Keyword => p.keyword,
                Kind::Type => p.type_name,
                Kind::Number => p.number,
                Kind::String => p.string,
                Kind::Builtin => p.builtin,
                Kind::Setting => p.setting,
                Kind::Directive => p.directive,
                Kind::Preprocessor => p.preprocessor,
            };
            RichSpan { start, len, color: Some(c(col)), ..RichSpan::default() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The highlighted words of `src` as `(text, kind)`.
    fn words(src: &str) -> Vec<(String, Kind)> {
        let chars: Vec<char> = src.chars().collect();
        tokens(src).into_iter().map(|(a, n, k)| (chars[a..a + n].iter().collect(), k)).collect()
    }

    fn has(w: &[(String, Kind)], text: &str, kind: Kind) -> bool {
        w.iter().any(|(t, k)| t == text && *k == kind)
    }

    #[test]
    fn code_is_told_apart_by_kind() {
        let w = words("float4 effect(Sample s)\n{\n    float h = along(s, p_angle()) * 2.5 - time();\n    if (h > 1.0f) return float4(hsv(h, 1, 1), 1);\n    return float4(0, 0, 0, 1);\n}\n");
        assert!(has(&w, "float4", Kind::Type) && has(&w, "Sample", Kind::Type) && has(&w, "float", Kind::Type));
        assert!(has(&w, "effect", Kind::Builtin), "the entry point");
        assert!(has(&w, "along", Kind::Builtin) && has(&w, "time", Kind::Builtin) && has(&w, "hsv", Kind::Builtin), "from the prelude");
        assert!(has(&w, "p_angle", Kind::Setting));
        assert!(has(&w, "if", Kind::Keyword) && has(&w, "return", Kind::Keyword));
        assert!(has(&w, "2.5", Kind::Number) && has(&w, "1.0f", Kind::Number) && has(&w, "1", Kind::Number));
        assert!(!w.iter().any(|(t, _)| t == "h" || t == "s"), "plain names are left alone");
    }

    #[test]
    fn comments_and_strings_swallow_what_is_inside_them() {
        let w = words("float x = 1; // float if 3 time\n/* float\n   if */ float y; \"text with float\"");
        assert!(has(&w, "// float if 3 time", Kind::Comment));
        assert!(has(&w, "/* float\n   if */", Kind::Comment));
        assert!(has(&w, "\"text with float\"", Kind::String));
        assert_eq!(w.iter().filter(|(_, k)| *k == Kind::Type).count(), 2, "only the two real `float`s: {w:?}");
    }

    #[test]
    fn header_lines_are_directives_with_their_types_numbers_and_text() {
        let w = words("//! name Fire\n//! param speed float 0.9 0.1 4 \"How fast\"\n//! param on bool true\n//! state\nfloat4 effect(Sample s) { return 0; }");
        assert!(has(&w, "//! name", Kind::Directive) && has(&w, " Fire", Kind::String));
        assert!(has(&w, "//! param", Kind::Directive) && has(&w, "//! state", Kind::Directive));
        assert!(has(&w, "float", Kind::Type) && has(&w, "bool", Kind::Type));
        assert!(has(&w, "0.9", Kind::Number) && has(&w, "0.1", Kind::Number) && has(&w, "4", Kind::Number));
        assert!(has(&w, "\"How fast\"", Kind::String));
        assert!(has(&w, "true", Kind::Keyword));
    }

    #[test]
    fn preprocessor_lines_and_number_forms() {
        let w = words("#define X 1\n  #ifdef Y\nfloat a = 1e-3 + 0x1F + .5;\n");
        assert!(has(&w, "#define X 1", Kind::Preprocessor) && has(&w, "#ifdef Y", Kind::Preprocessor));
        assert!(has(&w, "1e-3", Kind::Number) && has(&w, "0x1F", Kind::Number) && has(&w, ".5", Kind::Number));
    }

    #[test]
    fn types_include_vectors_and_matrices_but_not_lookalikes() {
        for t in ["float", "float2", "float3", "float4", "int2", "uint3", "bool4", "float3x3", "half4", "double2"] {
            assert!(is_type(t), "{t}");
        }
        for t in ["float5", "floats", "float0", "float3x", "myfloat", "int"] {
            assert_eq!(is_type(t), t == "int", "{t}");
        }
    }

    #[test]
    fn positions_count_characters_not_bytes() {
        // the é in the comment is two bytes but one character: the token after it must still line up
        let src = "// café\nfloat x;";
        let t = tokens(src);
        assert_eq!(t[0], (0, 7, Kind::Comment));
        assert_eq!(t[1], (8, 5, Kind::Type), "`float` starts at character 8");
    }

    #[test]
    fn the_prelude_names_are_known_without_a_second_list() {
        let names = prelude_names();
        for n in ["hsv", "along", "time", "fbm", "palette", "pointer", "sdCircle", "PI", "TAU", "mix", "centered", "hashCell"] {
            assert!(names.contains(n), "{n} missing from the prelude names");
        }
        assert!(!names.contains("effect") && !names.contains("Sample"), "a struct or the entry point is not a function of the prelude");
    }

    #[test]
    fn every_built_in_effect_highlights_without_overlaps() {
        for p in effects::stdlib::all() {
            let t = tokens(&p.source);
            assert!(!t.is_empty(), "{}", p.id);
            let n = p.source.chars().count();
            let mut end = 0;
            for (a, len, _) in t {
                assert!(a >= end && len > 0 && a + len <= n, "{}: token at {a} len {len} overlaps or leaves the text (end {end}, text {n})", p.id);
                end = a + len;
            }
        }
    }
}
