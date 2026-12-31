//! Makes what was printed fit to keep: as it would be read, with what is private or secret
//! taken out of the whole, and only then cut.

use std::sync::LazyLock;

use regex::Regex;

use crate::private;
use crate::scrub::scrub;
use crate::transcript::SCRUB_LIMIT;

/// The most characters kept from the start of long output, and from its end.
const START: usize = 1200;
const END: usize = 800;
const LEFT_OUT: &str = "\n[… middle left out …]\n";
/// Said where all there is to read is the start of longer output.
const ONLY_START: &str = "\n[… only the start of longer output …]";

/// How Claude Code's own notes start where a call has printed nothing of its own.
const PLACEHOLDERS: [&str; 5] = [
    "Command running in background with ID:",
    "The user doesn't want to proceed with this tool use",
    "[Request interrupted by user",
    "Permission to use ",
    "Permission for this action",
];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern")
}

/// Terminal codes: colour and cursor (`ESC [`), titles and links (`ESC ]`), and the short
/// ones such as `ESC ( B` and `ESC =`. In that order, so that a short one is not taken from
/// the start of a longer.
static ANSI: LazyLock<Regex> =
    LazyLock::new(|| re(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?|[ -/]*[0-~])"));

/// What Claude Code puts in the transcript in place of long output: a note of the file it
/// saved the whole to, and the start of it. Anything not just so is ordinary text.
static SAVED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?s)\A\s*(?:Exit code \d+\n)?<persisted-output>\s*",
        r"Output too large \([^)\n]*\)\. Full output saved to: [^\n]*\n\s*",
        r"Preview \(first [^)\n]*\):\n(?P<preview>.*?)(?:\n\.\.\.)?\n</persisted-output>",
        // Claude Code may add a note of its own after it, which goes too.
        r"(?:[ \t]*\n.*)?\s*\z",
    ))
});

/// Parameters of a web address that carry a credential.
static PARAMETER: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(?P<pre>(?:&amp;|\\u0026|[?&#])(?:[a-z0-9_.-]*(?:signature|token|secret|password|key)",
        r"|x-(?:amz|goog)-credential|sig|code|auth|pwd|jwt|sas)=)",
        r#"[^&#\s"'<>\\\[]+"#,
    ))
});

/// Addresses that are themselves the credential: Slack, Teams and Discord webhooks.
static WEBHOOK: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(?P<pre>(?:hooks\.slack(?:-gov)?\.com\\?/(?:services|workflows|triggers)",
        r"|webhook\.office\.com\\?/webhookb2|outlook\.office(?:365)?\.com\\?/webhook",
        r"|discord(?:app)?\.com\\?/api(?:\\?/v\d+)?\\?/webhooks)\\?/)",
        r#"[^\s"'<>?#)\[]+"#,
    ))
});

/// `text` with the credentials in its web addresses removed.
pub(super) fn addresses(text: &str) -> String {
    let text = WEBHOOK.replace_all(text, "${pre}[removed: secret]");
    PARAMETER
        .replace_all(&text, "${pre}[removed: secret]")
        .into_owned()
}

/// The text as it would be read: no terminal codes, and nothing unseen that could part a
/// secret from the name that gives it away.
fn plain(text: &str) -> String {
    let text = ANSI.replace_all(text, "").replace("\r\n", "\n");
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => plain.push(c),
            // A backspace takes the character before it.
            '\u{8}' => {
                if !plain.ends_with('\n') {
                    plain.pop();
                }
            }
            // A space rather than a new line: a value is looked for on its name's line.
            '\r' | '\u{b}' | '\u{c}' => plain.push(' '),
            // Of no width.
            '\u{ad}'
            | '\u{34f}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}' => {}
            c if c.is_control() => {}
            c if c.is_whitespace() => plain.push(' '),
            c => plain.push(c),
        }
    }
    plain
}

/// Without the last word, which may be part of a secret that would then not be recognised.
fn whole_words(text: &str) -> &str {
    &text[..text.rfind(char::is_whitespace).unwrap_or(0)]
}

/// What is kept of the text.
pub(super) fn extract(raw: &str) -> Option<String> {
    // Room for the codes that are about to be taken out.
    let mut end = raw.len().min(2 * SCRUB_LIMIT);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    let plain = plain(&raw[..end]);
    let mut kept = plain.as_str();
    let mut longer = false;
    if let Some(saved) = SAVED.captures(kept) {
        let preview = saved.name("preview").map_or("", |m| m.as_str());
        kept = whole_words(preview);
        longer = true;
    } else if end < raw.len() || kept.len() > SCRUB_LIMIT {
        let mut at = kept.len().min(SCRUB_LIMIT);
        while !kept.is_char_boundary(at) {
            at -= 1;
        }
        kept = whole_words(&kept[..at]);
    }
    let trimmed = kept.trim();
    let nothing = trimmed.starts_with('(') && trimmed.ends_with("completed with no output)");
    if nothing || PLACEHOLDERS.iter().any(|p| trimmed.starts_with(p)) {
        return None;
    }
    let clean = scrub(&addresses(&private::hide(&private::strip(kept))));
    let clean = clean.trim();
    if private::nothing_left(clean) {
        return None;
    }
    let count = clean.chars().count();
    let at = |n| clean.char_indices().nth(n).map_or(clean.len(), |(i, _)| i);
    Some(if longer {
        format!("{}{ONLY_START}", &clean[..at(START + END)])
    } else if count <= START + END {
        clean.to_string()
    } else {
        format!(
            "{}{LEFT_OUT}{}",
            &clean[..at(START)],
            &clean[at(count - END)..]
        )
    })
}
