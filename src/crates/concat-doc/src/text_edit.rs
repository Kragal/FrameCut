// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Shared text correction for the inspector and caption editor. Character ranges
//! use Unicode scalar offsets, never byte offsets or estimated word timestamps.

use crate::model::{TextRun, Title};

/// Runs as a title keeps them: in order, each inside the words and after
/// the one before it, none empty. A run that starts inside the one before
/// starts where that one ends.
pub fn tidy_runs(mut runs: Vec<TextRun>, words: &str) -> Vec<TextRun> {
    let length = u32::try_from(words.chars().count()).unwrap_or(u32::MAX);
    runs.sort_by_key(|run| (run.start, run.end));
    let mut tidy: Vec<TextRun> = Vec::with_capacity(runs.len());
    for mut run in runs {
        let floor = tidy.last().map_or(0, |before| before.end);
        run.start = run.start.max(floor).min(length);
        run.end = run.end.min(length);
        if run.end > run.start {
            tidy.push(run);
        }
    }
    tidy
}

/// New words for a title, its styled stretches riding along with the words
/// they are on. The words that changed are what lies between the longest
/// start and the longest end the old and new words share: a stretch before
/// them stays, one after them moves by as much as the words grew, one they
/// cut into keeps what is left of it. Letters typed at the end of a
/// stretch are its own - the way typing on from styled words goes on in
/// their style - unless the caret, a character into the new words, says
/// they were put down in front of it instead.
pub fn set_words(text: &mut Title, words: String, caret: Option<usize>) {
    // A whole-phrase correction has no acoustic correspondence. The dedicated
    // word command below retains neighbouring timings instead.
    if text.content != words {
        text.words.clear();
    }
    let old: Vec<char> = text.content.chars().collect();
    let new: Vec<char> = words.chars().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - head;
    let tail = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    let (cut_end, typed_end) = (old.len() - tail, new.len() - tail);
    let typed = typed_end - head;
    // Typing in front of a stretch's start: the caret stops before it.
    let in_front = caret.is_some_and(|caret| caret == head);
    // Letters put down between two others, nothing taken away.
    let inserted = cut_end == head && typed > 0;
    let moved = |at: usize, end: bool| -> usize {
        if at < head {
            at
        } else if at == head && inserted {
            // An end there takes the letters, a start goes on past them.
            if end && in_front { at } else { typed_end }
        } else if at >= cut_end {
            at - cut_end + typed_end
        } else if end {
            typed_end
        } else {
            head
        }
    };
    let runs = std::mem::take(&mut text.runs)
        .into_iter()
        .map(|mut run| {
            let (start, end) = (run.start as usize, run.end as usize);
            run.start = u32::try_from(moved(start, false)).unwrap_or(u32::MAX);
            run.end = u32::try_from(moved(end, true)).unwrap_or(u32::MAX);
            run
        })
        .collect();
    text.runs = tidy_runs(runs, &words);
    text.content = words;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;
    fn titled(words: &str, runs: &[(u32, u32)]) -> Title {
        Title {
            content: words.to_owned(),
            runs: runs
                .iter()
                .map(|&(start, end)| model::TextRun {
                    start,
                    end,
                    italic: Some(true),
                    ..model::TextRun::default()
                })
                .collect(),
            ..Title::default()
        }
    }

    fn spans(text: &Title) -> Vec<(u32, u32)> {
        text.runs.iter().map(|run| (run.start, run.end)).collect()
    }

    #[test]
    fn styled_words_ride_along_with_what_is_typed_around_them() {
        // "big" styled in "a big cat".
        let mut text = titled("a big cat", &[(2, 5)]);
        set_words(&mut text, "oh a big cat".to_owned(), Some(3));
        assert_eq!(spans(&text), vec![(5, 8)], "typed before it moves it");
        set_words(&mut text, "oh a bigger cat".to_owned(), Some(11));
        assert_eq!(
            spans(&text),
            vec![(5, 11)],
            "typed on from its end is its own"
        );
        set_words(&mut text, "oh a bigger cat!".to_owned(), Some(16));
        assert_eq!(spans(&text), vec![(5, 11)], "typed after it leaves it");
        set_words(&mut text, "oh a bier cat!".to_owned(), Some(7));
        assert_eq!(spans(&text), vec![(5, 9)], "a cut inside keeps the rest");
        set_words(&mut text, "oh cat!".to_owned(), Some(3));
        assert!(text.runs.is_empty(), "words cut away take their style");
        // Typed at the very start of a stretch: in front of it.
        let mut text = titled("a big", &[(2, 5)]);
        set_words(&mut text, "a xbig".to_owned(), Some(3));
        assert_eq!(spans(&text), vec![(3, 6)]);
    }

    #[test]
    fn corrections_preserve_unicode_word_styles() {
        let mut title = Title {
            content: "a 猫 cat".into(),
            runs: vec![TextRun {
                start: 2,
                end: 3,
                italic: Some(true),
                ..TextRun::default()
            }],
            ..Title::default()
        };
        set_words(&mut title, "Hola a 猫 cat".into(), None);
        assert_eq!((title.runs[0].start, title.runs[0].end), (7, 8));
        assert_eq!(title.runs[0].italic, Some(true));
        set_words(&mut title, "Hola a cat".into(), None);
        assert!(title.runs.is_empty());
    }
}
