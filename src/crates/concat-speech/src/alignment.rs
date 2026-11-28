// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Pure token-to-word alignment validation, without the native inference runtime.
use serde::{Deserialize, Serialize};

/// A speech recognizer word with audio-derived timestamps, not equal spacing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Word {
    /// Recognized word, including punctuation.
    pub text: String,
    /// Start in the original transcribed source window, seconds.
    pub start: f64,
    /// Exclusive end in the same time base.
    pub end: f64,
}

/// Remove Whisper's long repeated loops and return the source word indices
/// used in the cleaned caption. Keeping these indices lets token timestamps
/// survive text cleanup without pretending that the cleaned words were
/// spoken at new or evenly spaced times.
pub(crate) fn unlooped_words(text: &str) -> (String, Vec<usize>) {
    const LOOP_UNIT: usize = 8;
    const LOOP_WORDS: usize = 6;
    let words: Vec<&str> = text.split_whitespace().collect();
    let plain: Vec<String> = words
        .iter()
        .map(|word| {
            word.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        })
        .collect();
    let mut kept = Vec::with_capacity(words.len());
    let mut at = 0;
    while at < words.len() {
        let mut best: Option<(usize, usize)> = None;
        for unit in 1..=LOOP_UNIT.min(words.len() - at) {
            let mut times = 1;
            while at + (times + 1) * unit <= words.len()
                && (0..unit).all(|k| plain[at + k] == plain[at + times * unit + k])
            {
                times += 1;
            }
            let covers = times * unit;
            if times >= 3
                && covers >= LOOP_WORDS
                && best.is_none_or(|(old_unit, old_times)| covers > old_unit * old_times)
            {
                best = Some((unit, times));
            }
        }
        match best {
            Some((unit, times)) => {
                let first = at + (times - 1) * unit;
                kept.extend(first..first + unit);
                at += times * unit;
            }
            None => {
                kept.push(at);
                at += 1;
            }
        }
    }
    let cleaned = if kept.len() == words.len() {
        text.to_owned()
    } else {
        kept.iter()
            .map(|index| words[*index])
            .collect::<Vec<_>>()
            .join(" ")
    };
    (cleaned, kept)
}

pub(crate) fn aligned_words(text: &str, tokens: &[(Vec<u8>, f64, f64)]) -> Vec<Word> {
    let bytes: Vec<u8> = tokens.iter().flat_map(|t| t.0.iter().copied()).collect();
    let Ok(raw) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    if raw.trim() != text {
        return Vec::new();
    }
    let mut cursor = 0;
    let mut previous_end = 0.0;
    let mut words = Vec::new();
    for text in text.split_whitespace() {
        let Some(found) = raw[cursor..].find(text) else {
            return Vec::new();
        };
        let from = cursor + found;
        let to = from + text.len();
        let mut byte = 0;
        let mut start: Option<f64> = None;
        let mut end: Option<f64> = None;
        for (piece, a, b) in tokens {
            let next = byte + piece.len();
            if byte < to && next > from {
                if !a.is_finite() || !b.is_finite() || *a < 0.0 || *b <= *a {
                    return Vec::new();
                }
                start = Some(start.map_or(*a, |s| s.min(*a)));
                end = Some(end.map_or(*b, |e| e.max(*b)));
            }
            byte = next;
        }
        let Some((start, end)) = start.zip(end) else {
            return Vec::new();
        };
        if start < previous_end {
            return Vec::new();
        }
        words.push(Word {
            text: text.to_owned(),
            start,
            end,
        });
        previous_end = end;
        cursor = to;
    }
    words
}

#[cfg(test)]
mod word_alignment_tests {
    use super::*;
    #[test]
    fn token_bytes_become_words_without_uniform_estimates() {
        let bytes = " 猫".as_bytes();
        let tokens = vec![
            (b" Hola".to_vec(), 0.1, 0.4),
            (bytes[..2].to_vec(), 0.7, 0.8),
            (bytes[2..].to_vec(), 0.8, 1.0),
        ];
        let words = aligned_words("Hola 猫", &tokens);
        assert_eq!(words.len(), 2);
        assert_eq!((words[1].start, words[1].end), (0.7, 1.0));
        assert!(aligned_words("Hola gato", &tokens).is_empty());
        assert!(aligned_words("Hola", &[(b"Hola".to_vec(), 0.0, 0.0)]).is_empty());
        assert!(aligned_words("Hola", &[(b"Hola".to_vec(), f64::NAN, 1.0)]).is_empty());
    }

    #[test]
    fn pruning_a_whisper_loop_keeps_the_source_word_indices() {
        let source = "Terima kasih, terima kasih, terima kasih.";
        let (cleaned, indices) = unlooped_words(source);
        assert_eq!(cleaned, "terima kasih.");
        assert_eq!(indices, [4, 5]);

        let pieces: Vec<_> = source
            .split_whitespace()
            .enumerate()
            .map(|(index, word)| {
                (
                    format!(" {word}").into_bytes(),
                    index as f64,
                    index as f64 + 0.4,
                )
            })
            .collect();
        let aligned = aligned_words(source, &pieces);
        assert_eq!(aligned.len(), 6);
        let kept: Vec<_> = indices.iter().map(|index| &aligned[*index]).collect();
        assert_eq!(kept[0].text, "terima");
        assert_eq!((kept[0].start, kept[0].end), (4.0, 4.4));
        assert_eq!(kept[1].text, "kasih.");
        assert_eq!((kept[1].start, kept[1].end), (5.0, 5.4));
    }
}
