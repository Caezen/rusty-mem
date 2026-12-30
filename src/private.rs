//! Replaces what is between `<private>` and `</private>` with `[private]`. It runs before
//! secrets are removed or anything is cut to size, so that no cut can leave part of the
//! inside behind. A tag that is only mentioned, in prose or code, hides too: too much is
//! hidden rather than too little.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// What stands where private text was.
const MARK: &str = "[private]";

/// An opening tag may have attributes, and need not be finished. A closing one must be, so
/// that a doubtful one closes nothing.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<(?:(?P<close>/private\s*>)|private(?:[\s/][^>]*)?(?:>|\z)|\s+private\s*>)")
        .expect("built-in pattern")
});

/// Hides what is private in the pieces of one message, in order: a tag left open in one
/// piece is still open in the next.
#[derive(Default)]
pub struct Hider {
    open: usize,
}

impl Hider {
    /// Whether a tag is still open: what was last hidden was never closed.
    pub fn is_open(&self) -> bool {
        self.open > 0
    }

    pub fn hide(&mut self, text: &str) -> String {
        let mut out = String::new();
        // Where the text being kept starts; only looked at while no tag is open.
        let mut from = 0;
        if self.open > 0 {
            out += MARK;
        }
        for found in TAG.captures_iter(text) {
            let tag = found.get_match();
            if found.name("close").is_none() {
                if self.open == 0 {
                    out += &text[from..tag.start()];
                    out += MARK;
                }
                self.open += 1;
            } else if self.open > 0 {
                self.open -= 1;
                from = tag.end();
            }
        }
        if self.open == 0 {
            out += &text[from..];
        }
        out
    }
}

/// `text` with what is private in it hidden.
pub fn hide(text: &str) -> String {
    Hider::default().hide(text)
}

/// Takes out the blocks that match, which others than the person write, before anything is
/// hidden: one that only mentions the tags must hide nothing. If such a block held an
/// opening tag and its closing one is left behind, everything up to that is hidden too.
pub fn strip(text: &str, blocks: &Regex) -> String {
    let mut opened = false;
    let out = blocks.replace_all(text, |block: &Captures| {
        opened |= TAG
            .captures_iter(&block[0])
            .any(|tag| tag.name("close").is_none());
        ""
    });
    match opened && closes_nothing(&out) {
        true => format!("<private>{out}"),
        false => out.into_owned(),
    }
}

/// Whether there is a closing tag with no opening one before it.
fn closes_nothing(text: &str) -> bool {
    let mut open = 0;
    for tag in TAG.captures_iter(text) {
        match tag.name("close") {
            None => open += 1,
            Some(_) if open == 0 => return true,
            Some(_) => open -= 1,
        }
    }
    false
}

/// Whether nothing is left to keep of text that has been through `hide`.
pub fn nothing_left(hidden: &str) -> bool {
    hidden.replace(MARK, "").trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_hide_what_is_between_them() {
        for (text, left) in [
            ("a <private>b</private> c", "a [private] c"),
            ("a <Private x='>'>b</PRIVATE\n> c", "a [private] c"),
            (
                "a <private>b <private>c</private> d</private> e",
                "a [private] e",
            ),
            (
                "<private>a</private><private>b</private>",
                "[private][private]",
            ),
            ("a <private>b\nc", "a [private]"),
            ("a <private b", "a [private]"),
            ("a <private/> b", "a [private]"),
            ("a < private >b</private> c", "a [private] c"),
            ("a <private>b</private c> d", "a [private]"),
            ("say `<private>` to hide", "say `[private]"),
            ("a </private> b", "a </private> b"),
            ("<privately> x < private_y", "<privately> x < private_y"),
        ] {
            assert_eq!(hide(text), left, "{text}");
        }
    }

    #[test]
    fn only_private_leaves_nothing() {
        assert!(nothing_left(&hide(" <private>a</private>\n<private>b")));
        assert!(nothing_left(""));
        assert!(!nothing_left(&hide("a <private>b</private>")));
    }
}
