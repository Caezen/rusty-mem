//! Search by meaning without a neural network: each word piece has a fixed vector, and a
//! text's vector is the average of them. The model is `potion-base-8M` (MIT, MinishLab) in
//! 8-bit form, built by `tools/build_model.py` and compiled into the program.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

pub const DIMS: usize = 256;
/// Stored with each index so that a different model triggers re-indexing.
pub const MODEL_ID: &str = "potion-base-8M/bf8b0566/i8";

const MAX_WORD_CHARS: usize = 100;
const MAX_TOKENS: usize = 512;
const HEADER: usize = 20;

static MODEL: &[u8] = include_bytes!("../assets/potion-base-8M.bin");

/// A unit-length vector, rounded to 8 bits per value.
pub type Vector = [i8; DIMS];

fn u32_at(at: usize) -> usize {
    u32::from_le_bytes(MODEL[at..at + 4].try_into().unwrap()) as usize
}

fn rows() -> usize {
    u32_at(8)
}

fn token(row: usize) -> &'static [u8] {
    let start = if row == 0 {
        0
    } else {
        u32_at(HEADER + (row - 1) * 8)
    };
    let text = HEADER + rows() * 8;
    &MODEL[text + start..text + u32_at(HEADER + row * 8)]
}

fn find(piece: &str) -> Option<usize> {
    let (mut low, mut high) = (0, rows());
    while low < high {
        let mid = (low + high) / 2;
        match token(mid).cmp(piece.as_bytes()) {
            std::cmp::Ordering::Equal => return Some(mid),
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
        }
    }
    None
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F
        | 0x2B740..=0x2B81F | 0x2B920..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

fn is_invisible(c: char) -> bool {
    c == '\0'
        || c == '\u{FFFD}'
        || (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        || matches!(c as u32,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E | 0x200B..=0x200F
            | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
            | 0xE000..=0xF8FF | 0xE0001 | 0xE0020..=0xE007F)
}

fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c as u32,
            0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF | 0x2010..=0x2027 | 0x2030..=0x2043
            | 0x2045..=0x2051 | 0x2053..=0x205E | 0x3001..=0x3003 | 0x3008..=0x3011
            | 0x3014..=0x301F | 0x30FB | 0xFF01..=0xFF03 | 0xFF05..=0xFF0A | 0xFF0C..=0xFF0F
            | 0xFF1A | 0xFF1B | 0xFF1F | 0xFF20)
}

/// Splits text as BERT does: clean, strip accents, lower-case, then break on spaces and
/// punctuation.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let clean = text.chars().filter(|c| !is_invisible(*c));
    for c in clean
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
    {
        if c.is_whitespace() || is_punctuation(c) || is_cjk(c) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if !c.is_whitespace() {
                out.push(c.to_string());
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// Adds the rows for one word. A word that cannot be fully split into known pieces adds none.
fn pieces(word: &str, out: &mut Vec<usize>) {
    if word.chars().count() > MAX_WORD_CHARS {
        return;
    }
    let before = out.len();
    let mut start = 0;
    while start < word.len() {
        let mut end = word.len();
        let row = loop {
            let found = if start == 0 {
                find(&word[..end])
            } else {
                find(&format!("##{}", &word[start..end]))
            };
            if found.is_some() {
                break found;
            }
            match word[start..end].char_indices().next_back() {
                Some((at, _)) if at > 0 => end = start + at,
                _ => break None,
            }
        };
        let Some(row) = row else {
            out.truncate(before);
            return;
        };
        out.push(row);
        start = end;
    }
}

/// The vector for a text, or `None` when it has no known words.
pub fn embed(text: &str) -> Option<Vector> {
    let mut ids = Vec::new();
    // The rest of a long text cannot affect the result, so do not split it.
    let cut = text
        .char_indices()
        .nth(MAX_TOKENS * 16)
        .map_or(text.len(), |(at, _)| at);
    for word in words(&text[..cut]) {
        pieces(&word, &mut ids);
        if ids.len() >= MAX_TOKENS {
            ids.truncate(MAX_TOKENS);
            break;
        }
    }
    let weights = HEADER + rows() * 8 + u32_at(16);
    let mut sum = [0f32; DIMS];
    for row in &ids {
        let at = HEADER + row * 8 + 4;
        let scale = f32::from_le_bytes(MODEL[at..at + 4].try_into().unwrap());
        let line = &MODEL[weights + row * DIMS..weights + (row + 1) * DIMS];
        for (total, w) in sum.iter_mut().zip(line) {
            *total += f32::from(*w as i8) * scale;
        }
    }
    let length = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length == 0.0 {
        return None;
    }
    Some(sum.map(|x| (x / length * 127.0).round() as i8))
}

/// How alike two vectors are, from about -1 to 1. A stored vector of the wrong size scores 0.
pub fn similarity(a: &Vector, stored: &[u8]) -> f32 {
    if stored.len() != DIMS {
        return 0.0;
    }
    let dot: i32 = a
        .iter()
        .zip(stored)
        .map(|(x, y)| i32::from(*x) * i32::from(*y as i8))
        .sum();
    dot as f32 / (127.0 * 127.0)
}

pub fn to_bytes(v: &Vector) -> Vec<u8> {
    v.iter().map(|x| *x as u8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_original_model() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/embed_fixtures.json")).unwrap();
        for case in fixtures.as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let want: Vec<f32> = case["vector"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap() as f32)
                .collect();
            let size = want.iter().map(|x| x * x).sum::<f32>().sqrt();
            match embed(text) {
                None => assert!(size < 1e-6, "no vector for {text:?}"),
                Some(got) => {
                    let dot: f32 = got.iter().zip(&want).map(|(a, b)| f32::from(*a) * b).sum();
                    let len = got
                        .iter()
                        .map(|x| f32::from(*x).powi(2))
                        .sum::<f32>()
                        .sqrt();
                    let cos = dot / (len * size);
                    assert!(cos > 0.995, "{text:?} differs from the original: {cos}");
                }
            }
        }
    }

    #[test]
    fn similar_meaning_scores_higher() {
        let q = embed("sign-in stopped working").unwrap();
        let near = to_bytes(&embed("users could not log in").unwrap());
        let far = to_bytes(&embed("changed the chart colours to teal").unwrap());
        assert!(similarity(&q, &near) > similarity(&q, &far));
    }

    #[test]
    fn empty_text_has_no_vector() {
        assert!(embed("").is_none());
        assert!(embed(" \n\t").is_none());
    }

    #[test]
    fn wrong_sized_vector_scores_zero() {
        assert_eq!(similarity(&embed("hello").unwrap(), &[1, 2, 3]), 0.0);
    }
}
