//! In-file Find & Replace engine with byte-accurate Unicode matching and wraparound navigation.

/// Byte range of a single search match inside the active document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindMatch {
    pub start: usize,
    pub end: usize,
}

/// Persistent Find & Replace state stored inside `AppState`.
#[derive(Debug, Clone, Default)]
pub struct FindState {
    pub is_open: bool,
    pub query: String,
    pub replace_text: String,
    pub case_sensitive: bool,
    pub matches: Vec<FindMatch>,
    pub active_idx: usize,
}

impl FindState {
    /// Recomputes all matches in `code` and preserves or clamps `active_idx`.
    pub fn refresh(&mut self, code: &str, cursor_byte: usize) {
        self.matches = find_all_matches(code, &self.query, self.case_sensitive);
        if self.matches.is_empty() {
            self.active_idx = 0;
            return;
        }
        if let Some(idx) = self.matches.iter().position(|m| m.start >= cursor_byte) {
            self.active_idx = idx;
        } else {
            self.active_idx = 0;
        }
    }

    /// Returns the currently highlighted match, if any.
    pub fn current(&self) -> Option<FindMatch> {
        self.matches.get(self.active_idx).copied()
    }

    /// Moves to the next match (wrapping to 0 at the end) and returns it.
    pub fn next_match(&mut self) -> Option<FindMatch> {
        if self.matches.is_empty() {
            self.active_idx = 0;
            return None;
        }
        self.active_idx = (self.active_idx + 1) % self.matches.len();
        self.current()
    }

    /// Moves to the previous match (wrapping to the last match from 0) and returns it.
    pub fn prev_match(&mut self) -> Option<FindMatch> {
        if self.matches.is_empty() {
            self.active_idx = 0;
            return None;
        }
        self.active_idx = if self.active_idx == 0 {
            self.matches.len() - 1
        } else {
            self.active_idx - 1
        };
        self.current()
    }

    /// Formats a compact status counter like `"2/7"` or `"0/0"`.
    pub fn counter_label(&self) -> String {
        if self.matches.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.active_idx + 1, self.matches.len())
        }
    }

    /// Replaces the currently active match in `code`, returning `(new_code, new_cursor_byte)`.
    pub fn replace_current(&mut self, code: &str) -> Option<(String, usize)> {
        let m = self.current()?;
        if m.start > m.end || m.end > code.len() {
            return None;
        }
        if !code.is_char_boundary(m.start) || !code.is_char_boundary(m.end) {
            return None;
        }
        let mut out = String::with_capacity(
            code.len().saturating_sub(m.end - m.start) + self.replace_text.len(),
        );
        out.push_str(&code[..m.start]);
        out.push_str(&self.replace_text);
        out.push_str(&code[m.end..]);
        let next_cursor = m.start + self.replace_text.len();
        self.refresh(&out, next_cursor);
        Some((out, next_cursor))
    }

    /// Replaces every match in `code`, returning `(new_code, replaced_count)`.
    pub fn replace_all(&mut self, code: &str) -> (String, usize) {
        self.matches = find_all_matches(code, &self.query, self.case_sensitive);
        let count = self.matches.len();
        if count == 0 {
            return (code.to_string(), 0);
        }
        let mut out = String::with_capacity(code.len());
        let mut last = 0usize;
        for m in &self.matches {
            if m.start >= last && m.end <= code.len() {
                out.push_str(&code[last..m.start]);
                out.push_str(&self.replace_text);
                last = m.end;
            }
        }
        out.push_str(&code[last..]);
        self.refresh(&out, 0);
        (out, count)
    }
}

/// Finds all non-overlapping matches of `query` in `code`.
pub fn find_all_matches(code: &str, query: &str, case_sensitive: bool) -> Vec<FindMatch> {
    if query.is_empty() || code.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return code
            .match_indices(query)
            .map(|(start, slice)| FindMatch {
                start,
                end: start + slice.len(),
            })
            .collect();
    }

    // Unicode-safe case-insensitive matching preserving original byte offsets in `code`.
    let q_chars: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if q_chars.is_empty() {
        return Vec::new();
    }
    let mut lowered_chars: Vec<char> = Vec::with_capacity(code.len());
    let mut byte_starts: Vec<usize> = Vec::with_capacity(code.len());
    let mut byte_ends: Vec<usize> = Vec::with_capacity(code.len());

    for (idx, ch) in code.char_indices() {
        let end = idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            lowered_chars.push(lc);
            byte_starts.push(idx);
            byte_ends.push(end);
        }
    }

    let mut results = Vec::new();
    let q_len = q_chars.len();
    let mut i = 0usize;
    while i + q_len <= lowered_chars.len() {
        if lowered_chars[i..i + q_len] == q_chars[..] {
            let start = byte_starts[i];
            let end = byte_ends[i + q_len - 1];
            results.push(FindMatch { start, end });
            i += q_len;
        } else {
            i += 1;
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_case_insensitive_and_sensitive() {
        let code = "Foo bar foo FOO";
        assert_eq!(find_all_matches(code, "foo", false).len(), 3);
        assert_eq!(find_all_matches(code, "foo", true).len(), 1);
    }

    #[test]
    fn replaces_current_and_all() {
        let mut st = FindState {
            is_open: true,
            query: "foo".to_string(),
            replace_text: "baz".to_string(),
            case_sensitive: false,
            ..Default::default()
        };
        st.refresh("Foo + foo", 0);
        assert_eq!(st.counter_label(), "1/2");
        let (once, _) = st.replace_current("Foo + foo").unwrap();
        assert_eq!(once, "baz + foo");
        let (all, n) = st.replace_all("Foo + foo");
        assert_eq!(n, 2);
        assert_eq!(all, "baz + baz");
    }
}
