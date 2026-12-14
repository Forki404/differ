use std::path::Path;

/// A small, dependency-free glob matcher used by `--ignore`.
///
/// Supported syntax:
/// - `*` matches within one path segment
/// - `?` matches one character within a segment
/// - `[abc]`, `[a-z]`, `[!abc]` match character classes
/// - `**` as a full segment matches zero or more path segments
/// - a trailing `/` restricts a pattern to directories
/// - patterns without `/` match any path component
///
/// Patterns are always relative to the scanned root and are case-sensitive.
#[derive(Debug, Clone, Default)]
pub struct IgnoreMatcher {
    patterns: Vec<Pattern>,
}

#[derive(Debug, Clone)]
struct Pattern {
    segments: Vec<String>,
    dir_only: bool,
    any_component: bool,
}

impl IgnoreMatcher {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Self {
        let patterns = patterns
            .iter()
            .filter_map(|raw| Pattern::parse(raw.as_ref()))
            .collect();
        Self { patterns }
    }

    pub fn is_ignored(&self, rel: &Path, is_dir: bool) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let normalized = path_to_slash(rel);
        if normalized.is_empty() || normalized == "." {
            return false;
        }
        let components: Vec<&str> = normalized
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        if components.is_empty() {
            return false;
        }
        self.patterns
            .iter()
            .any(|pattern| pattern.matches(&components, is_dir))
    }
}

impl Pattern {
    fn parse(raw: &str) -> Option<Self> {
        let mut text = raw.trim().to_string();
        if text.is_empty() {
            return None;
        }
        let dir_only = text.ends_with('/');
        while text.ends_with('/') {
            text.pop();
        }
        while let Some(stripped) = text.strip_prefix("./") {
            text = stripped.to_string();
        }
        while text.starts_with('/') {
            text.remove(0);
        }
        if text.is_empty() {
            return None;
        }
        let any_component = !text.contains('/');
        let segments: Vec<String> = text
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(ToOwned::to_owned)
            .collect();
        if segments.is_empty() {
            return None;
        }
        Some(Self {
            segments,
            dir_only,
            any_component,
        })
    }

    fn matches(&self, components: &[&str], is_dir: bool) -> bool {
        if self.matches_exact(components, is_dir) {
            return true;
        }
        // If a parent directory matches, everything below it is ignored too.
        for end in 1..components.len() {
            if self.matches_exact(&components[..end], true) {
                return true;
            }
        }
        false
    }

    fn matches_exact(&self, components: &[&str], is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        if self.any_component {
            let pattern = &self.segments[0];
            components
                .iter()
                .any(|component| segment_matches(pattern, component))
        } else {
            match_segments(&self.segments, components)
        }
    }
}

fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn match_segments(pattern: &[String], path: &[&str]) -> bool {
    if pattern.is_empty() {
        return path.is_empty();
    }
    if pattern[0] == "**" {
        if match_segments(&pattern[1..], path) {
            return true;
        }
        if !path.is_empty() && match_segments(pattern, &path[1..]) {
            return true;
        }
        return false;
    }
    if path.is_empty() {
        return false;
    }
    segment_matches(&pattern[0], path[0]) && match_segments(&pattern[1..], &path[1..])
}

fn segment_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    segment_match(&pattern, &text)
}

fn segment_match(pattern: &[char], text: &[char]) -> bool {
    if pattern.is_empty() {
        return text.is_empty();
    }
    match pattern[0] {
        '*' => {
            if pattern.len() == 1 {
                return true;
            }
            for skip in 0..=text.len() {
                if segment_match(&pattern[1..], &text[skip..]) {
                    return true;
                }
            }
            false
        }
        '?' => !text.is_empty() && segment_match(&pattern[1..], &text[1..]),
        '[' => {
            if let Some((matched, next)) = match_class(pattern, text.first().copied()) {
                if matched && !text.is_empty() {
                    segment_match(&pattern[next..], &text[1..])
                } else {
                    false
                }
            } else {
                // Unterminated class: treat `[` literally.
                !text.is_empty() && text[0] == '[' && segment_match(&pattern[1..], &text[1..])
            }
        }
        '\\' if pattern.len() > 1 => {
            !text.is_empty() && text[0] == pattern[1] && segment_match(&pattern[2..], &text[1..])
        }
        literal => {
            !text.is_empty() && text[0] == literal && segment_match(&pattern[1..], &text[1..])
        }
    }
}

/// Returns `(matched, index after the closing bracket)` or `None` if the
/// character class is unterminated.
fn match_class(pattern: &[char], candidate: Option<char>) -> Option<(bool, usize)> {
    let mut index = 1;
    let negate = matches!(pattern.get(index), Some('!') | Some('^'));
    if negate {
        index += 1;
    }
    let mut matched = false;
    let mut first = true;
    while index < pattern.len() {
        if pattern[index] == ']' && !first {
            candidate?;
            return Some((matched != negate, index + 1));
        }
        first = false;
        if index + 2 < pattern.len() && pattern[index + 1] == '-' && pattern[index + 2] != ']' {
            let low = pattern[index];
            let high = pattern[index + 2];
            if let Some(candidate) = candidate
                && low <= candidate
                && candidate <= high
            {
                matched = true;
            }
            index += 3;
        } else {
            if let Some(candidate) = candidate
                && pattern[index] == candidate
            {
                matched = true;
            }
            index += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ignored(patterns: &[&str], path: &str, is_dir: bool) -> bool {
        IgnoreMatcher::new(patterns).is_ignored(&PathBuf::from(path), is_dir)
    }

    #[test]
    fn matches_extension_anywhere() {
        assert!(ignored(&["*.log"], "logs/app.log", false));
        assert!(ignored(&["*.log"], "app.log", false));
        assert!(!ignored(&["*.log"], "logs/app.txt", false));
    }

    #[test]
    fn matches_directory_patterns() {
        assert!(ignored(&["build/"], "build", true));
        assert!(!ignored(&["build/"], "build", false));
        assert!(ignored(&["build/"], "build/output.bin", false));
    }

    #[test]
    fn matches_double_star() {
        assert!(ignored(&["**/*.bak"], "a/b/c.bak", false));
        assert!(ignored(&["**/*.bak"], "c.bak", false));
        assert!(ignored(&["src/**/tmp?.txt"], "src/a/b/tmp1.txt", false));
        assert!(!ignored(&["src/**/tmp?.txt"], "other/tmp1.txt", false));
    }

    #[test]
    fn matches_character_classes() {
        assert!(ignored(&["file[0-9].txt"], "file7.txt", false));
        assert!(!ignored(&["file[0-9].txt"], "filex.txt", false));
        assert!(ignored(&["file[!0-9].txt"], "filex.txt", false));
        assert!(ignored(&["file[abc].txt"], "fileb.txt", false));
    }

    #[test]
    fn anchors_patterns_with_slashes() {
        assert!(ignored(&["src/*.rs"], "src/main.rs", false));
        assert!(!ignored(&["src/*.rs"], "nested/src/main.rs", false));
    }

    #[test]
    fn ignores_descendants_of_matched_dirs() {
        assert!(ignored(&["generated"], "generated/a.txt", false));
        assert!(ignored(&["a/b"], "a/b/c/d.txt", false));
    }

    #[test]
    fn ignores_nothing_for_empty_set() {
        assert!(!ignored(&[], "anything", false));
        assert!(!ignored(&[""], ".", true));
    }

    #[test]
    fn normalizes_windows_separators() {
        let matcher = IgnoreMatcher::new(&["logs/*"]);
        assert!(matcher.is_ignored(Path::new(r"logs\app.log"), false));
    }
}
