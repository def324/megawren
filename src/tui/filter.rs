//! Name filters for the file browser and the local pickers. The rules match the
//! MEGA SDK's name search, which filters cloud folders: case doesn't matter,
//! the text may appear anywhere in the name, `*` matches any run of characters
//! and `?` matches one.

/// The longest filter a person can type.
pub const LIMIT: usize = 255;

/// A filter being typed or kept for the current folder.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Filter {
    pub text: String,
    /// The text field has the keyboard.
    pub editing: bool,
}
impl Filter {
    pub fn active(&self) -> bool {
        !self.text.is_empty()
    }
    pub fn push(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.text.len() + c.len_utf8() > LIMIT {
                break;
            }
            self.text.push(c);
        }
    }
    /// What the list's border shows: the text with a caret while typing.
    pub fn label(&self) -> String {
        format!(
            "/{}{}",
            crate::state::display(&self.text),
            if self.editing { "▏" } else { "" }
        )
    }
}

/// Whether `name` passes `pattern`. An empty pattern passes everything.
pub fn matches(pattern: &str, name: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    let pattern: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let name: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    if !pattern.iter().any(|c| matches!(c, '*' | '?')) {
        return name.windows(pattern.len()).any(|w| w == pattern.as_slice());
    }
    // Like the SDK, a pattern may match anywhere in the name.
    let mut wrapped = Vec::with_capacity(pattern.len() + 2);
    wrapped.push('*');
    wrapped.extend(pattern);
    wrapped.push('*');
    wildcard(&wrapped, &name)
}

/// Linear-time wildcard matching with single backtracking.
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_matches_anywhere_and_ignores_case() {
        assert!(matches("", "anything"));
        assert!(matches("inv", "2024 Invoice.pdf"));
        assert!(matches("PDF", "report.pdf"));
        assert!(matches("ÄRZT", "Arztbrief ärztin.txt"));
        assert!(!matches("invoices", "invoice.pdf"));
    }
    #[test]
    fn wildcards_follow_the_sdk_rules() {
        assert!(matches("*.jpg", "Beach 01.JPG"));
        assert!(matches("2024*.jpg", "trip 2024-05 beach.jpg"));
        assert!(!matches("2024*.jpg", "trip 2024.png"));
        assert!(matches("img_00?", "IMG_0042.heic"));
        assert!(matches("img_00?2", "IMG_0042.heic"));
        assert!(!matches("img_0?2", "IMG_0042.heic"));
        assert!(matches("a*b*c", "xxaYYbZZc"));
        assert!(!matches("a*b*c", "xxaYYcZZb"));
        assert!(matches("*", "x"));
    }
    #[test]
    fn typing_is_bounded_and_drops_control_characters() {
        let mut filter = Filter::default();
        filter.push("a\nb\x1b");
        assert_eq!(filter.text, "ab");
        filter.push(&"é".repeat(400));
        assert!(filter.text.len() <= LIMIT);
        filter.editing = true;
        assert!(filter.label().ends_with('▏'));
    }
}
