// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! CPU-friendly, deterministic word timing. All intervals are half-open and
//! relative to the title's content, in integer ticks. No fabricated alignment.
use crate::model::{Color, TextRun, Title};
use crate::{TickDur, TickLen};

/// A word's Unicode scalar range and optional measured or manual timing.
#[derive(Clone, Debug, PartialEq)]
pub struct WordTiming {
    /// First Unicode scalar in the title.
    pub from: u32,
    /// Exclusive last scalar.
    pub to: u32,
    /// Local start; None means timing needs manual alignment.
    pub start: Option<TickDur>,
    /// Local exclusive end.
    pub end: Option<TickDur>,
    /// True only for unmodified speech-recognizer timestamps.
    pub acoustic: bool,
}

/// The first karaoke effect, requiring no GPU-specific renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct Karaoke {
    /// Whether the effect is on.
    pub enabled: bool,
    /// Active word fill.
    pub active: Color,
    /// Inactive word fill.
    pub normal: Color,
    /// Words per visible group; zero shows the complete phrase.
    pub visible_words: u32,
}

impl Default for Karaoke {
    fn default() -> Self {
        Self {
            enabled: true,
            active: Color::rgb(255, 220, 0),
            normal: Color::WHITE,
            // A useful default for new karaoke captions. Existing saved
            // values of zero still mean the full phrase.
            visible_words: 3,
        }
    }
}

/// Split into editable whitespace-delimited words, with no estimated times.
/// Scripts without spaces remain a single unit that can be manually corrected.
pub fn untimed(text: &str) -> Vec<WordTiming> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at].is_whitespace() {
            at += 1;
            continue;
        }
        let from = at;
        while at < chars.len() && !chars[at].is_whitespace() {
            at += 1;
        }
        out.push(WordTiming {
            from: from as u32,
            to: at as u32,
            start: None,
            end: None,
            acoustic: false,
        });
    }
    out
}

/// Validate persisted metadata, independently of a clip's trim window.
pub fn valid(title: &Title) -> bool {
    let chars = title.content.chars().count() as u32;
    let mut after = 0;
    let mut time = TickDur::ZERO;
    for word in &title.words {
        if word.from < after || word.from >= word.to || word.to > chars {
            return false;
        }
        after = word.to;
        match (word.start, word.end) {
            (Some(start), Some(end))
                if start >= time && end > start && end.get() <= crate::model::TICK_LIMIT =>
            {
                time = end;
            }
            (None, None) if !word.acoustic => {}
            _ => return false,
        }
    }
    title
        .karaoke
        .as_ref()
        .is_none_or(|k| k.visible_words <= 100)
}

/// Whether every text token has a complete, valid time interval.
pub fn complete(title: &Title) -> bool {
    let expected = untimed(&title.content);
    !expected.is_empty()
        && title.words.len() == expected.len()
        && title.words.iter().zip(expected).all(|(actual, expected)| {
            actual.from == expected.from
                && actual.to == expected.to
                && actual.start.is_some()
                && actual.end.is_some()
        })
        && valid(title)
}

/// Index of the word actually active at this content time. Gaps are inactive.
pub fn active_word(title: &Title, at: TickDur) -> Option<usize> {
    title
        .words
        .iter()
        .position(|w| w.start.zip(w.end).is_some_and(|(a, b)| a <= at && at < b))
}

/// A word heard from audio with its measured interval in the title's
/// content time. Text is kept separately from [`WordTiming`] so a
/// transcript can be matched to a corrected title without replacing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardWord {
    /// Recognized transcript token; matching never replaces the saved title text.
    pub text: String,
    /// Measured start in the title's content time.
    pub start: TickDur,
    /// Measured exclusive end in the title's content time.
    pub end: TickDur,
}

/// Add measured word times where the transcript agrees with the title.
/// Existing manual or acoustic times are never replaced, and unmatched
/// words remain untimed. Returns the number of newly timed words.
pub fn merge_heard_words(title: &Title, heard: &[HeardWord]) -> (Vec<WordTiming>, usize) {
    let mut words = if title.words.is_empty() {
        untimed(&title.content)
    } else {
        title.words.clone()
    };
    if words.is_empty() || heard.is_empty() {
        return (title.words.clone(), 0);
    }

    let chars: Vec<char> = title.content.chars().collect();
    let plain = |text: &str| -> String {
        text.chars()
            .filter(|character| character.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let expected: Vec<String> = words
        .iter()
        .map(|word| {
            chars[word.from as usize..word.to as usize]
                .iter()
                .collect::<String>()
        })
        .map(|text| plain(&text))
        .collect();
    let heard_plain: Vec<String> = heard.iter().map(|word| plain(&word.text)).collect();

    // Word sequences are short here (one subtitle and its nearby audio),
    // so an LCS gives a deterministic, order-preserving match while leaving
    // recognition insertions, omissions and manual corrections untouched.
    let mut lengths = vec![vec![0usize; heard.len() + 1]; words.len() + 1];
    for i in (0..words.len()).rev() {
        for j in (0..heard.len()).rev() {
            lengths[i][j] = if !expected[i].is_empty() && expected[i] == heard_plain[j] {
                lengths[i + 1][j + 1] + 1
            } else {
                lengths[i + 1][j].max(lengths[i][j + 1])
            };
        }
    }
    let mut matches = Vec::with_capacity(lengths[0][0]);
    let (mut i, mut j) = (0, 0);
    while i < words.len() && j < heard.len() {
        if !expected[i].is_empty() && expected[i] == heard_plain[j] {
            matches.push((i, j));
            i += 1;
            j += 1;
        } else if lengths[i + 1][j] >= lengths[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }

    let mut added = 0;
    for (index, heard_index) in matches {
        if words[index].start.is_some() || words[index].end.is_some() {
            continue;
        }
        let mut candidate = words.clone();
        candidate[index].start = Some(heard[heard_index].start);
        candidate[index].end = Some(heard[heard_index].end);
        candidate[index].acoustic = true;
        if valid(&Title {
            words: candidate.clone(),
            ..title.clone()
        }) {
            words = candidate;
            added += 1;
        }
    }
    if added == 0 {
        (title.words.clone(), 0)
    } else {
        (words, added)
    }
}

/// Correct a word without destroying the rest of the phrase's alignment.
pub fn edit_word(
    title: &mut Title,
    index: usize,
    text: &str,
    start: TickDur,
    end: TickDur,
) -> Result<(), &'static str> {
    if text.trim().is_empty() || text.chars().any(char::is_whitespace) {
        return Err("Enter one non-empty word (no spaces).");
    }
    let words = if title.words.is_empty() {
        untimed(&title.content)
    } else {
        title.words.clone()
    };
    let Some(word) = words.get(index).cloned() else {
        return Err("The selected word no longer exists.");
    };
    let old: Vec<char> = title.content.chars().collect();
    let replacement: String = old[..word.from as usize]
        .iter()
        .chain(text.chars().collect::<Vec<_>>().iter())
        .chain(old[word.to as usize..].iter())
        .collect();
    let mut next = title.clone();
    crate::text_edit::set_words(&mut next, replacement, None);
    next.words = words;
    let delta = text.chars().count() as i64 - (word.to - word.from) as i64;
    next.words[index].to = (i64::from(word.to) + delta) as u32;
    next.words[index].start = Some(start);
    next.words[index].end = Some(end);
    next.words[index].acoustic = false;
    for later in &mut next.words[index + 1..] {
        later.from = (i64::from(later.from) + delta) as u32;
        later.to = (i64::from(later.to) + delta) as u32;
    }
    if !valid(&next) {
        return Err("Word times must be ordered, non-negative and must not overlap.");
    }
    *title = next;
    Ok(())
}

/// Paint state at a content timestamp. Both preview and export use this plan.
pub fn appearance(title: &Title, at: TickDur) -> Title {
    let Some(style) = title.karaoke.as_ref().filter(|s| s.enabled) else {
        return title.clone();
    };
    let active = active_word(title, at);
    // Keep the current group through a short measured pause, but do not turn
    // a gap (or missing alignment) into a full-phrase fallback. A pause may
    // hold the previous group for at most the duration of its last measured
    // word; longer pauses are blank until another measured word starts.
    let focus = active.or_else(|| silence_focus(title, at));
    let Some(focus) = focus else {
        let mut out = title.clone();
        out.content.clear();
        out.runs.clear();
        out.words.clear();
        out.karaoke = None;
        return out;
    };
    let count = style.visible_words as usize;
    let (first, last) = if count == 0 {
        (0, title.words.len())
    } else {
        let first = focus / count * count;
        (first, (first + count).min(title.words.len()))
    };
    let from = if count == 0 {
        0
    } else {
        title.words[first].from
    };
    let to = if count == 0 {
        title.content.chars().count() as u32
    } else {
        title.words[last - 1].to
    };
    let mut out = title.clone();
    out.content = title
        .content
        .chars()
        .skip(from as usize)
        .take((to - from) as usize)
        .collect();
    out.color = style.normal;
    out.runs = (from..to)
        .map(|at| {
            let mut run = title
                .runs
                .iter()
                .find(|r| r.start <= at && at < r.end)
                .cloned()
                .unwrap_or_default();
            run.start = at - from;
            run.end = run.start + 1;
            run.color = Some(
                if active.is_some_and(|i| title.words[i].from <= at && at < title.words[i].to) {
                    style.active
                } else {
                    style.normal
                },
            );
            run
        })
        .collect::<Vec<TextRun>>();
    // Merge equivalent neighbouring ranges so shaping retains ligatures and
    // kerning within each word; never send one span per scalar to the shaper.
    let mut merged: Vec<TextRun> = Vec::new();
    for run in out.runs.drain(..) {
        if let Some(last) = merged.last_mut() {
            let comparable = TextRun {
                start: run.start,
                end: run.end,
                ..last.clone()
            };
            if last.end == run.start && comparable == run {
                last.end = run.end;
                continue;
            }
        }
        merged.push(run);
    }
    out.runs = merged;
    out.words.clear();
    out.karaoke = None;
    out
}

/// The word whose group may be shown without a highlight during a pause.
/// Before the first measured word, its group can appear within the caption's
/// own clip interval. After a word ends, its group is held for at most that
/// word's measured duration; this uses observed timing and invents no times.
fn silence_focus(title: &Title, at: TickDur) -> Option<usize> {
    let previous = title
        .words
        .iter()
        .enumerate()
        .filter_map(|(index, word)| {
            let (start, end) = word.start.zip(word.end)?;
            (end <= at).then_some((index, start, end))
        })
        .max_by_key(|(_, _, end)| *end);
    if let Some((index, start, end)) = previous {
        let word_duration = end - start;
        return (at - end < word_duration).then_some(index);
    }
    title
        .words
        .iter()
        .enumerate()
        .find_map(|(index, word)| word.start.filter(|start| at < *start).map(|_| index))
}

/// Piecewise constant title states. Uses real event boundaries, never a frame
/// counter or evenly distributed word duration. Adjacent equal states merge.
pub fn states(title: &Title, offset: TickDur, len: TickLen) -> Vec<(TickDur, TickDur, Title)> {
    let clip_end = offset + len.dur();
    let mut boundaries = vec![offset, clip_end];
    for w in &title.words {
        boundaries.extend(
            [w.start, w.end]
                .into_iter()
                .flatten()
                .filter(|t| *t > offset && *t < clip_end),
        );
        if let (Some(start), Some(word_end)) = (w.start, w.end)
            && let Some(silence_end) = word_end.checked_add(word_end - start)
            && silence_end > offset
            && silence_end < clip_end
        {
            boundaries.push(silence_end);
        }
    }
    boundaries.sort();
    boundaries.dedup();
    let mut out: Vec<(TickDur, TickDur, Title)> = Vec::new();
    for pair in boundaries.windows(2) {
        let painted = appearance(title, pair[0]);
        if let Some(last) = out.last_mut()
            && last.2 == painted
        {
            last.1 = pair[1];
        } else {
            out.push((pair[0], pair[1], painted));
        }
    }
    out
}

/// This first effect supports static captions. Existing
/// time-dependent effects keep their original renderer until combined timing is supported.
pub fn supports_karaoke(item: &crate::model::Item) -> bool {
    let p = &item.picture;
    let keyed = [
        &p.offset_x,
        &p.offset_y,
        &p.scale,
        &p.rotation,
        &p.stretch_x,
        &p.stretch_y,
        &p.opacity,
    ]
    .iter()
    .any(|n| n.is_keyed());
    !keyed
        && item.masks.is_empty()
        && item.picture.motion == crate::model::Motion::default()
        && item.effects.is_empty()
        && item.sound.fade_in == TickDur::ZERO
        && item.sound.fade_out == TickDur::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(n: i64) -> TickDur {
        TickDur::from_millis(n).unwrap()
    }
    fn phrase() -> Title {
        let mut title = Title {
            content: "Hola 猫 mundo".into(),
            words: untimed("Hola 猫 mundo"),
            karaoke: Some(Karaoke::default()),
            ..Title::default()
        };
        for (w, (a, b)) in title
            .words
            .iter_mut()
            .zip([(100, 300), (500, 800), (800, 1100)])
        {
            w.start = Some(ms(a));
            w.end = Some(ms(b));
            w.acoustic = true;
        }
        title
    }
    #[test]
    fn intervals_are_half_open_and_silence_has_no_active_word() {
        let title = phrase();
        for (t, expected) in [
            (99, None),
            (100, Some(0)),
            (299, Some(0)),
            (300, None),
            (499, None),
            (500, Some(1)),
            (800, Some(2)),
            (1100, None),
        ] {
            assert_eq!(active_word(&title, ms(t)), expected);
        }
    }
    #[test]
    fn unicode_word_edit_keeps_neighbour_timings_and_rejects_overlap_atomically() {
        let mut title = phrase();
        let saved = title.clone();
        assert!(edit_word(&mut title, 1, "gato", ms(200), ms(600)).is_err());
        assert_eq!(title, saved);
        edit_word(&mut title, 1, "gató", ms(450), ms(700)).unwrap();
        assert_eq!(title.content, "Hola gató mundo");
        assert_eq!(title.words[2].from, 10);
        assert_eq!(title.words[2].start, saved.words[2].start);
        assert!(title.words[2].acoustic);
        assert!(!title.words[1].acoustic);
        assert!(valid(&title));
        for text in ["", "two words", "\n"] {
            assert!(edit_word(&mut title, 0, text, ms(0), ms(200)).is_err());
        }
    }
    #[test]
    fn manual_srt_words_are_unaligned_until_entered() {
        let mut title = Title {
            content: "Uno dos".into(),
            ..Default::default()
        };
        assert!(
            untimed(&title.content)
                .iter()
                .all(|w| w.start.is_none() && !w.acoustic)
        );
        edit_word(&mut title, 1, "dos", ms(700), ms(900)).unwrap();
        assert_eq!(title.words[0].start, None);
        assert_eq!(active_word(&title, ms(750)), Some(1));
    }
    #[test]
    fn audio_alignment_fills_an_unaligned_caption_without_changing_its_text() {
        let title = Title {
            content: "Hola gato".into(),
            karaoke: Some(Karaoke::default()),
            ..Title::default()
        };
        let (words, added) = merge_heard_words(
            &title,
            &[
                HeardWord {
                    text: "hola,".into(),
                    start: ms(120),
                    end: ms(280),
                },
                HeardWord {
                    text: "gato.".into(),
                    start: ms(410),
                    end: ms(620),
                },
            ],
        );
        assert_eq!(added, 2);
        assert_eq!(title.content, "Hola gato");
        assert_eq!(words.len(), 2);
        assert_eq!(
            (words[0].start, words[0].end),
            (Some(ms(120)), Some(ms(280)))
        );
        assert_eq!(
            (words[1].start, words[1].end),
            (Some(ms(410)), Some(ms(620)))
        );
        assert!(words.iter().all(|word| word.acoustic));
    }
    #[test]
    fn audio_alignment_failure_does_not_guess_or_replace_words() {
        let title = Title {
            content: "Corrected words stay here".into(),
            karaoke: Some(Karaoke::default()),
            ..Title::default()
        };
        let (words, added) = merge_heard_words(
            &title,
            &[HeardWord {
                text: "unrelated recognition".into(),
                start: ms(100),
                end: ms(900),
            }],
        );
        assert_eq!(added, 0);
        assert!(words.is_empty());
        assert_eq!(title.content, "Corrected words stay here");
    }
    #[test]
    fn audio_alignment_fills_only_missing_words_and_preserves_manual_times() {
        let mut title = Title {
            content: "Hola gato".into(),
            words: untimed("Hola gato"),
            ..Title::default()
        };
        title.words[0].start = Some(ms(100));
        title.words[0].end = Some(ms(260));
        title.words[0].acoustic = false;
        let saved = title.words[0].clone();
        let (words, added) = merge_heard_words(
            &title,
            &[
                HeardWord {
                    text: "hola".into(),
                    start: ms(80),
                    end: ms(240),
                },
                HeardWord {
                    text: "gato".into(),
                    start: ms(400),
                    end: ms(650),
                },
            ],
        );
        assert_eq!(added, 1);
        assert_eq!(words[0], saved);
        assert_eq!(
            (words[1].start, words[1].end),
            (Some(ms(400)), Some(ms(650)))
        );
        assert!(words[1].acoustic);
    }
    #[test]
    fn audio_alignment_does_not_replace_a_complete_alignment() {
        let title = phrase();
        assert!(complete(&title));
        let saved = title.words.clone();
        let (words, added) = merge_heard_words(
            &title,
            &[HeardWord {
                text: "Hola".into(),
                start: ms(150),
                end: ms(250),
            }],
        );
        assert_eq!(added, 0);
        assert_eq!(words, saved);
    }

    #[test]
    fn incomplete_alignment_is_detected_without_rejecting_preserved_manual_times() {
        let mut title = Title {
            content: "uno dos tres".into(),
            words: untimed("uno dos tres"),
            ..Title::default()
        };
        assert!(!complete(&title));
        title.words[0].start = Some(ms(100));
        title.words[0].end = Some(ms(200));
        title.words[0].acoustic = false;
        assert!(!complete(&title));
        let (words, added) = merge_heard_words(
            &title,
            &[
                HeardWord {
                    text: "uno".into(),
                    start: ms(110),
                    end: ms(180),
                },
                HeardWord {
                    text: "dos".into(),
                    start: ms(300),
                    end: ms(410),
                },
                HeardWord {
                    text: "tres".into(),
                    start: ms(500),
                    end: ms(620),
                },
            ],
        );
        let finished = Title { words, ..title };
        assert_eq!(added, 2);
        assert_eq!(
            (finished.words[0].start, finished.words[0].end),
            (Some(ms(100)), Some(ms(200)))
        );
        assert!(complete(&finished));
    }
    #[test]
    fn new_karaoke_groups_recommend_three_words() {
        assert_eq!(Karaoke::default().visible_words, 3);
    }
    #[test]
    fn render_states_match_direct_sampling_and_trim_window() {
        let title = phrase();
        let states = states(&title, ms(250), ms(800).to_len().unwrap());
        assert_eq!(states.first().unwrap().0, ms(250));
        assert_eq!(states.last().unwrap().1, ms(1050));
        for t in 250..1050 {
            let state = states
                .iter()
                .find(|(a, b, _)| *a <= ms(t) && ms(t) < *b)
                .unwrap();
            assert_eq!(state.2, appearance(&title, ms(t)));
        }
        for pair in states.windows(2) {
            assert_eq!(pair[0].1, pair[1].0);
        }
    }

    #[test]
    fn aligned_three_word_groups_advance_for_preview_and_export_states() {
        let mut title = Title {
            content: "uno dos tres cuatro cinco seis".into(),
            karaoke: Some(Karaoke {
                visible_words: 3,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        let heard = untimed(&title.content)
            .into_iter()
            .enumerate()
            .map(|(index, word)| HeardWord {
                text: title
                    .content
                    .chars()
                    .skip(word.from as usize)
                    .take((word.to - word.from) as usize)
                    .collect(),
                start: ms(100 + index as i64 * 200),
                end: ms(250 + index as i64 * 200),
            })
            .collect::<Vec<_>>();
        let (words, count) = merge_heard_words(&title, &heard);
        title.words = words;
        assert_eq!(count, 6);
        assert_eq!(appearance(&title, ms(150)).content, "uno dos tres");
        assert_eq!(appearance(&title, ms(750)).content, "cuatro cinco seis");
        let render_states = states(&title, ms(0), ms(1400).to_len().unwrap());
        assert!(
            render_states
                .iter()
                .any(|(_, _, frame)| frame.content == "uno dos tres")
        );
        assert!(
            render_states
                .iter()
                .any(|(_, _, frame)| frame.content == "cuatro cinco seis")
        );
    }

    #[test]
    fn two_word_groups_never_expand_to_the_full_phrase_in_word_gaps() {
        let text = "Te amo te amo mucho quiero lo mejor para ti";
        let mut title = Title {
            content: text.into(),
            words: untimed(text),
            karaoke: Some(Karaoke {
                visible_words: 2,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        for (index, word) in title.words.iter_mut().enumerate() {
            let start = 100 + index as i64 * 100;
            word.start = Some(ms(start));
            word.end = Some(ms(start + 70));
            word.acoustic = true;
        }

        let expected_groups = ["Te amo", "te amo", "mucho quiero", "lo mejor", "para ti"];
        for at in [
            100, 180, 200, 280, 299, 300, 380, 399, 400, 480, 499, 500, 580, 999, 1_000, 1_070,
        ] {
            let painted = appearance(&title, ms(at));
            assert_ne!(painted.content, title.content, "full phrase at {at} ms");
            assert!(
                expected_groups.contains(&painted.content.as_str()),
                "unexpected group {:?} at {at} ms",
                painted.content
            );
            assert!(painted.content.split_whitespace().count() <= 2);
        }
        let gap = appearance(&title, ms(180));
        assert_eq!(gap.content, "Te amo");
        assert!(
            gap.runs
                .iter()
                .all(|run| run.color == Some(title.karaoke.as_ref().unwrap().normal))
        );
    }

    #[test]
    fn incomplete_alignment_never_falls_back_to_the_complete_caption() {
        let text = "Hay espíritus que se encargan de preñar";
        let mut title = Title {
            content: text.into(),
            words: untimed(text),
            karaoke: Some(Karaoke {
                visible_words: 2,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        title.words[0].start = Some(ms(100));
        title.words[0].end = Some(ms(300));
        title.words[0].acoustic = true;
        assert!(!complete(&title));
        assert_eq!(appearance(&title, ms(150)).content, "Hay espíritus");
        assert_eq!(appearance(&title, ms(350)).content, "Hay espíritus");
        assert!(appearance(&title, ms(501)).content.is_empty());
        assert_ne!(appearance(&title, ms(150)).content, title.content);
    }

    #[test]
    fn prolonged_silence_does_not_keep_a_previous_group_frozen() {
        let mut title = Title {
            content: "uno dos tres cuatro".into(),
            words: untimed("uno dos tres cuatro"),
            karaoke: Some(Karaoke {
                visible_words: 2,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        for (index, (start, end)) in [(100, 200), (2_000, 2_100), (2_200, 2_300), (2_400, 2_500)]
            .into_iter()
            .enumerate()
        {
            title.words[index].start = Some(ms(start));
            title.words[index].end = Some(ms(end));
        }
        assert_eq!(appearance(&title, ms(250)).content, "uno dos");
        assert!(appearance(&title, ms(500)).content.is_empty());
        assert_eq!(appearance(&title, ms(2_000)).content, "uno dos");
        assert_eq!(appearance(&title, ms(2_200)).content, "tres cuatro");
    }

    #[test]
    fn long_complete_caption_never_exceeds_two_words_in_any_render_state() {
        let text = "uno dos tres cuatro cinco seis siete ocho nueve diez";
        let mut title = Title {
            content: text.into(),
            words: untimed(text),
            karaoke: Some(Karaoke {
                visible_words: 2,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        let heard = title
            .words
            .iter()
            .enumerate()
            .map(|(index, word)| HeardWord {
                text: title
                    .content
                    .chars()
                    .skip(word.from as usize)
                    .take((word.to - word.from) as usize)
                    .collect(),
                start: ms(100 + index as i64 * 200),
                end: ms(250 + index as i64 * 200),
            })
            .collect::<Vec<_>>();
        let (words, aligned) = merge_heard_words(&title, &heard);
        title.words = words;
        assert_eq!(aligned, 10);
        let render_states = states(&title, ms(0), ms(2_500).to_len().unwrap());
        for (from, to, frame) in &render_states {
            assert!(
                frame.content.split_whitespace().count() <= 2,
                "more than two words in state {from:?}..{to:?}: {:?}",
                frame.content
            );
        }
        let rendered_groups: Vec<_> = render_states
            .iter()
            .map(|(_, _, frame)| frame.content.as_str())
            .filter(|content| !content.is_empty())
            .collect();
        assert!(rendered_groups.contains(&"uno dos"));
        assert!(rendered_groups.contains(&"nueve diez"));
    }
    #[test]
    fn visible_groups_keep_unicode_ranges_and_styling_valid() {
        let mut title = phrase();
        title.karaoke.as_mut().unwrap().visible_words = 2;
        let first = appearance(&title, ms(500));
        assert_eq!(first.content, "Hola 猫");
        assert_eq!(
            first.runs.last().unwrap().color,
            Some(Color::rgb(255, 220, 0))
        );
        assert!(valid(&first));
        assert_eq!(appearance(&title, ms(800)).content, "mundo");
        title.karaoke.as_mut().unwrap().enabled = false;
        assert_eq!(appearance(&title, ms(800)), title);
    }
    #[test]
    fn missing_alignment_never_displays_the_whole_caption_as_karaoke() {
        let unaligned = Title {
            content: "Uno dos tres cuatro".into(),
            words: untimed("Uno dos tres cuatro"),
            karaoke: Some(Karaoke {
                visible_words: 2,
                ..Karaoke::default()
            }),
            ..Title::default()
        };
        let painted = appearance(&unaligned, ms(5_000));
        assert!(painted.content.is_empty());
        assert!(painted.karaoke.is_none());

        let partial = Title {
            words: vec![
                WordTiming {
                    start: Some(ms(100)),
                    end: Some(ms(300)),
                    acoustic: true,
                    ..untimed("Uno dos")[0].clone()
                },
                untimed("Uno dos")[1].clone(),
            ],
            content: "Uno dos".into(),
            karaoke: Some(Karaoke::default()),
            ..Title::default()
        };
        let gap = appearance(&partial, ms(501));
        assert!(gap.content.is_empty());
        assert!(gap.karaoke.is_none());
    }
    #[test]
    fn whole_phrase_correction_invalidates_alignment_without_inventing_times() {
        let mut title = phrase();
        crate::text_edit::set_words(&mut title, "Changed phrase".into(), None);
        assert!(title.words.is_empty());
        assert_eq!(active_word(&title, ms(200)), None);
    }
}
