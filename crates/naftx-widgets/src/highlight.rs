//! Syntax highlighting shared by fenced code blocks and diff lines.
//!
//! `syntect` with its bundled default syntaxes and the `base16-ocean.dark`
//! theme is the highlighter. One crate covers the languages a chat transcript
//! and a diff actually contain (Rust, JSON, shells, markdown, and the rest of
//! the Sublime defaults) without a tree-sitter grammar crate per language.
//! `tree-sitter-highlight` is a smaller library, but it does nothing until
//! those grammars are vendored, which costs more than syntect's syntax dump
//! for this crate. The regex engine is `fancy-regex`, so the build does not
//! need Oniguruma.
//!
//! Fenced blocks are highlighted with state carried across lines, so a
//! multiline comment stays commented. Diff lines are highlighted one at a
//! time: a hunk does not include enough neighbouring context to resume a
//! highlighter state, and a single line is the unit the row list renders.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Mutex, OnceLock};

use gpui::Hsla;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

/// One highlighted source line, without its trailing newline.
#[derive(Clone, Debug, PartialEq)]
pub struct HighlightedLine {
    pub text: String,
    pub spans: Vec<ColorSpan>,
}

/// A byte range of [`HighlightedLine::text`] painted in `color`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorSpan {
    pub range: Range<usize>,
    pub color: Hsla,
}

/// Bundled syntaxes and a small cache of recent highlight results.
pub struct Highlighter {
    syntaxes: SyntaxSet,
    theme: Theme,
    cache: Mutex<HashMap<u64, Vec<HighlightedLine>>>,
}

impl Highlighter {
    /// Process-wide highlighter. Loading the default syntax dump is expensive,
    /// so every widget shares one.
    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<Highlighter> = OnceLock::new();
        SHARED.get_or_init(Self::load)
    }

    fn load() -> Self {
        let syntaxes = SyntaxSet::load_defaults_newlines();
        let themes = ThemeSet::load_defaults();
        let theme = themes
            .themes
            .get("base16-ocean.dark")
            .cloned()
            .or_else(|| themes.themes.values().next().cloned())
            .unwrap_or_else(Theme::default);
        Self {
            syntaxes,
            theme,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Highlights `text`, keeping highlighter state across lines.
    pub fn highlight_block(&self, language: Option<&str>, text: &str) -> Vec<HighlightedLine> {
        if text.is_empty() {
            return Vec::new();
        }
        let key = cache_key(language, text);
        if let Ok(cache) = self.cache.lock()
            && let Some(hit) = cache.get(&key)
        {
            return hit.clone();
        }
        let lines = self.highlight_uncached(language, text);
        if let Ok(mut cache) = self.cache.lock() {
            if cache.len() > 128 {
                cache.clear();
            }
            cache.insert(key, lines.clone());
        }
        lines
    }

    /// Highlights a single diff line. State from neighbouring lines is not
    /// available; see the module docs.
    pub fn highlight_line(&self, language: Option<&str>, line: &str) -> Vec<ColorSpan> {
        self.highlight_block(language, line)
            .into_iter()
            .next()
            .map(|highlighted| highlighted.spans)
            .unwrap_or_default()
    }

    fn highlight_uncached(&self, language: Option<&str>, text: &str) -> Vec<HighlightedLine> {
        let syntax = self.syntax(language);
        let mut highlighter = HighlightLines::new(syntax, &self.theme);
        let mut lines = Vec::new();
        for line in split_lines(text) {
            let spans = match highlighter.highlight_line(&line, &self.syntaxes) {
                Ok(ranges) => ranges
                    .into_iter()
                    .filter_map(|(style, fragment)| {
                        if fragment.is_empty() {
                            return None;
                        }
                        Some(ColorSpan {
                            range: 0..fragment.len(),
                            color: syntect_color(style.foreground),
                        })
                    })
                    .collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            };
            // Ranges above are relative to each fragment. Renumber them.
            lines.push(HighlightedLine {
                text: line,
                spans: renumber(spans),
            });
        }
        lines
    }

    fn syntax(&self, language: Option<&str>) -> &SyntaxReference {
        language
            .and_then(|token| {
                self.syntaxes
                    .find_syntax_by_token(token)
                    .or_else(|| self.syntaxes.find_syntax_by_extension(token))
            })
            .unwrap_or_else(|| self.syntaxes.find_syntax_plain_text())
    }
}

fn renumber(spans: Vec<ColorSpan>) -> Vec<ColorSpan> {
    let mut cursor = 0;
    spans
        .into_iter()
        .map(|span| {
            let length = span.range.end - span.range.start;
            let range = cursor..cursor + length;
            cursor += length;
            ColorSpan {
                range,
                color: span.color,
            }
        })
        .filter(|span| !span.range.is_empty())
        .collect()
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn cache_key(language: Option<&str>, text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    language.hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

fn syntect_color(color: syntect::highlighting::Color) -> Hsla {
    gpui::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
    .into()
}

/// File extension used as a syntax token (`rs`, `md`, `json`).
pub fn language_from_path(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
}

/// Monospace family shipped with the host. gpui falls back when it is missing.
pub fn monospace_family() -> &'static str {
    if cfg!(windows) {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "DejaVu Sans Mono"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_each_line_and_colours_a_rust_keyword() {
        let lines = Highlighter::shared().highlight_block(Some("rust"), "fn main() {\n}\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "fn main() {");
        assert!(
            lines[0].spans.iter().any(|span| {
                lines[0]
                    .text
                    .get(span.range.clone())
                    .is_some_and(|text| text.contains("fn"))
            }),
            "expected a span covering fn, got {:?}",
            lines[0].spans
        );
        let again = Highlighter::shared().highlight_block(Some("rust"), "fn main() {\n}\n");
        assert_eq!(again, lines);
    }

    #[test]
    fn language_from_a_path_is_the_extension() {
        assert_eq!(language_from_path("src/lib.rs"), Some("rs"));
        assert_eq!(language_from_path("README"), None);
    }
}
