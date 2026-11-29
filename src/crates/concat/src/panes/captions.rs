// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The captions sheet: the tray's Captions tool, as a form and then as a
//! progress report.
//!
//! One switch says what it captions: "Use Sample Voice", on, takes
//! the words from a clip with sound, chosen in the sheet from the clips on
//! the timeline that have any; off, from a script typed in it. It opens on
//! when a clip with sound is selected, or when a clip's menu opened it on
//! that clip, and off otherwise. Either lands as one batch of title clips,
//! one undo step.
//! The transcriber runs on a worker and reports as
//! [`CaptionsMsg::Progress`], ending as [`CaptionsMsg::Finished`].
//!
//! The sheet also reads a SubRip file in as captions, with the same look,
//! and writes the timeline's captions out as one.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use concat_core::Halt;
use concat_doc::commands::{Command, Cue};
use concat_doc::model::{LaneId, Title};
use concat_host::captions::{CAPTION_OFFSETS, CAPTION_SIZES, place_captions};

use crate::doc_view::{self, Kind};
use crate::srt;
use concat_speech::JobStage;
use concat_speech::transcribe::Segment;

use crate::host::{on_ui_in_project, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::pace::{Pace, Stage, Timings};
use crate::panes::settings::installed;
use crate::studio::Studio;
use crate::ui::CaptionsSheetData;

/// A rough speaking rate, for a script's timing and the speech sheet's
/// estimate.
pub const CHARS_PER_SECOND: f32 = 14.0;

/// Everything that can happen to the captions sheet.
#[derive(Clone, Debug)]
pub enum CaptionsMsg {
    /// The tray's Captions tool: the selected clip's voice when it has
    /// sound, the script otherwise.
    Open,
    /// Correct one existing subtitle without invoking the transcriber.
    Edit(String, String, String, String),
    /// Select one existing word.
    WordSelected(i32),
    /// Correct a word, with the phrase snapshot guarding stale events.
    WordEdit(String, i32, String, String, String, String),
    /// Align missing word times for a caption, selection, or caption lane.
    AlignWords(String, i32),
    /// Audio alignment finished with the observed words for each caption.
    AlignedWords(Vec<AlignedCaption>),
    /// Enable and configure the first karaoke effect.
    KaraokeStyle(String, bool, String, String, String, i32),
    /// Apply the chosen text preset and placement at the requested caption scope.
    ApplyStyle(String, i32),
    /// Save the current caption look for reuse in the local preset shelf.
    SaveStyle(String),
    /// A clip's menu: the sheet on that clip's voice.
    OpenOnClip(String),
    Close,
    /// The library's Captions page came into view, or left it: a desk's
    /// home for what the phone's sheet shows.
    Shown(bool),
    /// The "Use Sample Voice" switch.
    VoiceToggled(bool),
    /// Row in the list of clips with sound.
    SourceChanged(i32),
    TextEdited(String),
    ModelChanged(i32),
    /// Row in the language list: 0 is "Auto-detect", then
    /// [`concat_speech::transcribe::LANGUAGES`] in its order.
    LanguageChanged(i32),
    PlacementChanged(i32),
    SizeChanged(i32),
    /// Run the pass the sheet describes.
    Begin,
    Cancel,
    /// The transcriber's worker reporting the stage it is in.
    Progress(JobStage),
    /// The transcriber's worker is done: what was said, or why not.
    Finished(Result<Vec<Segment>, Halt>),
    /// Asks for a SubRip file to read in.
    ImportSrt,
    /// The SubRip file chosen: its cues as captions.
    ImportSrtFrom(PathBuf),
    /// Asks where to write the captions as SubRip.
    ExportSrt,
    /// Where they go.
    ExportSrtTo(PathBuf),
}

#[derive(Clone, Debug)]
struct AlignedCaption {
    item: concat_doc::model::ItemId,
    text: String,
    words: Vec<concat_doc::captions::HeardWord>,
}

/// The clip a transcription is running over, as the finished segments
/// need it: where it starts on the timeline and how fast it plays.
#[derive(Clone, Debug)]
struct Subject {
    start: f64,
    speed: f64,
    /// The look chosen when the run began.
    look: (f64, f64),
    /// The transcriber model, and the thirty-second windows whisper reads
    /// the sound in: what the run's timing is kept by.
    model: String,
    windows: f32,
}

/// Seconds whisper takes over one thirty-second window, per megabyte of
/// model, before a run on the model has been timed: about a second for
/// base and ten for medium on eight cores of a recent CPU.
const WINDOW_SECONDS_PER_MB: f32 = 1.0 / 160.0;

/// The captions sheet's state.
#[derive(Default)]
pub struct CaptionsPane {
    /// The sheet is up: a phone's, or a window too narrow for the library.
    pub open: bool,
    /// The library's Captions page is up, on a desk.
    pub shown: bool,
    /// "Use Sample Voice": the words come from [`Self::clip`]'s sound
    /// when on, from [`Self::text`] when off.
    pub from_voice: bool,
    /// The clip whose voice is transcribed: one with sound, chosen from the
    /// timeline's. Kept while the switch is off, so turning it back on
    /// returns to the same clip. The panel floats over a live editor, so
    /// a clip with sound selected since is the one shown and run instead;
    /// see [`Self::subject_clip`].
    pub clip: Option<String>,
    /// The sole selection when [`Self::clip`] was chosen - opened on, or
    /// picked from the list - so a later selection can be told from it.
    chosen_with: Option<String>,
    /// The script's words.
    pub text: String,
    /// Row in the installed transcriber list.
    pub model: usize,
    /// The language the voice speaks, by whisper's code; `None` is
    /// whisper's to hear. Remembered across runs as
    /// `Preferences::caption_language`, so a person who captions in
    /// Indonesian says so once. An English-only model ignores it.
    pub language: Option<String>,
    /// 0 bottom, 1 centre, 2 top.
    pub placement: usize,
    /// 0 small, 1 medium, 2 large.
    pub size: usize,
    pub running: bool,
    /// How far the running transcription looks.
    pub pace: Pace,
    /// Why the last run failed, when it did.
    pub message: String,
    /// The clip under the running transcription.
    subject: Option<Subject>,
    /// How long each model took this session, for the next run's bar.
    timings: Timings,
    /// What the style picker's search holds.
    pub style_query: String,
    /// Word selected in the caption editor.
    pub word_index: usize,
}

impl CaptionsPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: CaptionsMsg, studio: &mut Studio) {
        match msg {
            CaptionsMsg::WordSelected(index) => self.word_index = index.max(0) as usize,
            CaptionsMsg::AlignWords(id, scope) => self.align_words(studio, &id, scope),
            CaptionsMsg::AlignedWords(results) => {
                if !self.running {
                    return;
                }
                let mut commands = Vec::new();
                let mut aligned = 0;
                let mut failed = 0;
                for result in results {
                    let Some(item) = studio.doc().items.get(result.item) else {
                        failed += 1;
                        continue;
                    };
                    let concat_doc::model::Content::Title(current) = &item.content else {
                        failed += 1;
                        continue;
                    };
                    // Apply only if the transcript text still matches the snapshot.
                    // The merge reads the current title, preserving edits made while audio ran.
                    if current.content != result.text {
                        failed += 1;
                        continue;
                    }
                    let (words, count) =
                        concat_doc::captions::merge_heard_words(current, &result.words);
                    if count == 0 {
                        failed += 1;
                        continue;
                    }
                    let mut title = current.clone();
                    title.words = words;
                    commands.push(Command::UpdateClip {
                        item: result.item,
                        patch: concat_doc::commands::ItemPatch {
                            title: Some(title),
                            ..Default::default()
                        },
                    });
                    aligned += 1;
                }
                if !commands.is_empty() {
                    studio.apply(Command::Batch { commands });
                }
                let message = tf("captions.alignmentResult", &[&aligned, &failed]);
                self.message = message.clone();
                if failed > 0 || aligned == 0 {
                    studio.notify(&message, true);
                } else {
                    studio.notify(&message, false);
                }
                self.running = false;
            }
            CaptionsMsg::WordEdit(id, index, expected, text, start, end) => {
                let Some(clip) = studio.clip(&id) else {
                    return;
                };
                let Some((start, end)) = parse_caption_times(&start, &end) else {
                    studio.notify(&t("captions.invalidTimes"), true);
                    return;
                };
                let at = doc_view::tick(start);
                let end = doc_view::tick(end);
                if at < clip.start || end > clip.start + clip.len {
                    studio.notify(&t("captions.wordOutside"), true);
                    return;
                }
                let start = (at - clip.start) + (clip.offset - concat_doc::Tick::ZERO);
                let end = (end - clip.start) + (clip.offset - concat_doc::Tick::ZERO);
                let Some(item) = doc_view::parse(&id) else {
                    return;
                };
                studio.apply(Command::EditCaptionWord {
                    item,
                    index: index.max(0) as usize,
                    expected,
                    text,
                    start,
                    end,
                });
            }
            CaptionsMsg::KaraokeStyle(id, enabled, active, normal, visible, scope) => {
                let Some(clip) = studio.clip(&id) else {
                    return;
                };
                if enabled && !concat_doc::captions::supports_karaoke(clip) {
                    studio.notify(&t("captions.staticKaraoke"), true);
                    return;
                }
                let concat_doc::model::Content::Title(mut title) = clip.content.clone() else {
                    return;
                };
                let Some((active, normal, visible_words)) = doc_view::parse_hex(&active)
                    .zip(doc_view::parse_hex(&normal))
                    .zip(visible.trim().parse::<u32>().ok().filter(|n| *n <= 100))
                    .map(|((a, b), c)| (a, b, c))
                else {
                    studio.notify(&t("captions.invalidKaraoke"), true);
                    return;
                };
                if title.words.is_empty() {
                    title.words = concat_doc::captions::untimed(&title.content);
                }
                let karaoke = concat_doc::captions::Karaoke {
                    enabled,
                    active,
                    normal,
                    visible_words,
                };
                if scope == 2 {
                    let Some(item) = doc_view::parse(&id) else {
                        return;
                    };
                    let Some(lane) = studio.doc().items.get(item).map(|item| item.lane) else {
                        return;
                    };
                    let Some(mut look) = studio
                        .doc()
                        .lanes
                        .get(lane)
                        .and_then(|lane| lane.captions.clone())
                    else {
                        studio.notify(&t("captions.selectCaptionLane"), true);
                        return;
                    };
                    look.title.karaoke = Some(karaoke);
                    save_karaoke_prefs(studio, enabled, active, normal, visible_words);
                    studio.apply(Command::SetCaptionLook {
                        lane,
                        look: Some(look),
                    });
                    return;
                }
                if scope == 1 {
                    let commands = studio
                        .selection
                        .iter()
                        .filter_map(|selected| {
                            let selected_item = doc_view::parse(selected)?;
                            let clip = studio.clip(selected)?;
                            if studio
                                .doc()
                                .lanes
                                .get(clip.lane)
                                .is_none_or(|lane| lane.captions.is_none())
                                || (enabled && !concat_doc::captions::supports_karaoke(clip))
                            {
                                return None;
                            }
                            let concat_doc::model::Content::Title(mut selected_title) =
                                clip.content.clone()
                            else {
                                return None;
                            };
                            selected_title.karaoke = Some(karaoke.clone());
                            Some(Command::UpdateClip {
                                item: selected_item,
                                patch: concat_doc::commands::ItemPatch {
                                    title: Some(selected_title),
                                    ..Default::default()
                                },
                            })
                        })
                        .collect::<Vec<_>>();
                    if !commands.is_empty() {
                        save_karaoke_prefs(studio, enabled, active, normal, visible_words);
                        studio.apply(Command::Batch { commands });
                    }
                    return;
                }
                title.karaoke = Some(karaoke);
                save_karaoke_prefs(studio, enabled, active, normal, visible_words);
                let Some(item) = doc_view::parse(&id) else {
                    return;
                };
                studio.apply(Command::UpdateClip {
                    item,
                    patch: concat_doc::commands::ItemPatch {
                        title: Some(title),
                        ..Default::default()
                    },
                });
            }
            CaptionsMsg::ApplyStyle(id, scope) => {
                let Some(_clip) = studio.clip(&id) else {
                    return;
                };
                let Some(item) = doc_view::parse(&id) else {
                    return;
                };
                let Some(lane) = studio.doc().items.get(item).map(|item| item.lane) else {
                    return;
                };
                let (base, font) = caption_base(studio);
                let look = concat_host::captions::caption_look(self.look(), base.as_ref());
                if scope == 2 {
                    if studio
                        .doc()
                        .lanes
                        .get(lane)
                        .is_none_or(|lane| lane.captions.is_none())
                    {
                        studio.notify(&t("captions.selectCaptionLane"), true);
                        return;
                    }
                    let mut commands = font.into_iter().collect::<Vec<_>>();
                    commands.push(Command::SetCaptionLook {
                        lane,
                        look: Some(look),
                    });
                    studio.apply(Command::Batch { commands });
                    return;
                }

                let ids = if scope == 1 && !studio.selection.is_empty() {
                    studio.selection.clone()
                } else {
                    vec![id]
                };
                let updates = ids
                    .into_iter()
                    .filter_map(|id| {
                        let target = doc_view::parse(&id)?;
                        let clip = studio.clip(&id)?;
                        if scope == 1
                            && studio
                                .doc()
                                .lanes
                                .get(clip.lane)
                                .is_none_or(|lane| lane.captions.is_none())
                        {
                            return None;
                        }
                        let concat_doc::model::Content::Title(old) = &clip.content else {
                            return None;
                        };
                        let mut title = look.title_for(old.content.clone(), Vec::new());
                        title.words.clone_from(&old.words);
                        title.karaoke = look.title.karaoke.clone().or_else(|| old.karaoke.clone());
                        Some(Command::UpdateClip {
                            item: target,
                            patch: concat_doc::commands::ItemPatch {
                                title: Some(title),
                                ..Default::default()
                            },
                        })
                    })
                    .collect::<Vec<_>>();
                if !updates.is_empty() {
                    let mut commands = font.into_iter().collect::<Vec<_>>();
                    commands.extend(updates);
                    studio.apply(Command::Batch { commands });
                } else if scope == 1 {
                    studio.notify(&t("captions.selectCaptionLane"), true);
                }
            }
            CaptionsMsg::SaveStyle(name) => {
                let (title, _) = caption_base(studio);
                let mut title = title.unwrap_or_default();
                if title.karaoke.is_none() {
                    let prefs = &studio.prefs.caption_karaoke;
                    title.karaoke = Some(concat_doc::captions::Karaoke {
                        enabled: prefs.enabled,
                        active: doc_view::parse_hex(&prefs.active_color)
                            .unwrap_or(concat_doc::model::Color::rgb(255, 220, 0)),
                        normal: doc_view::parse_hex(&prefs.normal_color)
                            .unwrap_or(concat_doc::model::Color::WHITE),
                        visible_words: prefs.visible_words.min(100),
                    });
                }
                match crate::presets::save_caption(&studio.host.dirs, &name, &title, self.look().0)
                {
                    Ok(preset) => {
                        let id = preset.id.clone();
                        studio.text_presets = crate::presets::all(&studio.host.dirs);
                        studio.prefs.caption_style = Some(id);
                        studio.prefs.save(&studio.host.dirs);
                        self.style_query.clear();
                        self.message = t("captions.styleSaved");
                    }
                    Err(error) => {
                        self.message = tf("captions.styleSaveFailed", &[&error]);
                    }
                }
            }

            CaptionsMsg::Edit(id, text, start, end) => {
                let Some((start, end)) = parse_caption_times(&start, &end) else {
                    studio.notify(&t("captions.invalidTimes"), true);
                    return;
                };
                let Some(item) = doc_view::parse(&id) else {
                    return;
                };
                // Keep the target ID from the form: a delayed event must never edit
                // a different caption after the timeline selection changes.
                studio.apply(Command::EditCaption {
                    item,
                    text,
                    start: doc_view::tick(start),
                    end: doc_view::tick(end),
                });
            }

            // A run in progress is shown as it is, however the panel is
            // asked for again: closing it never stopped the run.
            CaptionsMsg::Open | CaptionsMsg::OpenOnClip(_) if self.running => {
                self.open = true;
                self.show_in_library(studio);
            }
            CaptionsMsg::Open => {
                let selected = studio.sole_selection();
                self.open_on(studio, selected, false);
                self.show_in_library(studio);
            }
            CaptionsMsg::OpenOnClip(id) => {
                self.open_on(studio, Some(id), true);
                self.show_in_library(studio);
            }
            CaptionsMsg::Close => self.open = false,
            CaptionsMsg::Shown(shown) => {
                // First shown with nothing asked for yet: the panel as the
                // tray's button would set it up, without the sheet.
                if shown
                    && !self.shown
                    && !self.open
                    && !self.running
                    && self.clip.is_none()
                    && self.text.is_empty()
                {
                    let selected = studio.sole_selection();
                    self.open_on(studio, selected, false);
                    self.open = false;
                }
                self.shown = shown;
            }
            CaptionsMsg::VoiceToggled(on) => {
                self.from_voice = on;
                self.message.clear();
                let sources = sources(studio);
                if on
                    && !self
                        .clip
                        .as_ref()
                        .is_some_and(|id| sources.iter().any(|s| &s.id == id))
                {
                    self.clip = sources.first().map(|source| source.id.clone());
                    self.chosen_with = studio.sole_selection();
                }
            }
            CaptionsMsg::SourceChanged(index) => {
                if let Some(source) = usize::try_from(index)
                    .ok()
                    .and_then(|index| sources(studio).into_iter().nth(index))
                {
                    self.clip = Some(source.id);
                    self.chosen_with = studio.sole_selection();
                    self.message.clear();
                }
            }
            CaptionsMsg::TextEdited(text) => self.text = text,
            CaptionsMsg::ModelChanged(index) => self.model = index.max(0) as usize,
            CaptionsMsg::LanguageChanged(index) => {
                self.language = language_at(index);
                studio.prefs.caption_language = self.language.clone();
                studio.prefs.save(&studio.host.dirs);
            }
            CaptionsMsg::PlacementChanged(index) => {
                self.placement = (index.max(0) as usize).min(2);
            }
            CaptionsMsg::SizeChanged(index) => self.size = (index.max(0) as usize).min(2),
            CaptionsMsg::Begin => {
                if self.from_voice {
                    self.run_sound(studio);
                } else {
                    self.run_script(studio);
                }
            }
            CaptionsMsg::Cancel => {
                studio.host.transcriber.cancel();
                concat_speech::apart::cancel();
                self.running = false;
                self.open = false;
            }
            CaptionsMsg::Progress(stage) => self.pace.report(stage),
            CaptionsMsg::Finished(result) => {
                self.running = false;
                let subject = self.subject.take();
                if let (Ok(_), Some(subject)) = (&result, &subject) {
                    self.timings
                        .keep(&subject.model, self.pace.learned(subject.windows));
                }
                match result {
                    Ok(segments) => {
                        let Some(subject) = subject else {
                            return;
                        };
                        let look = subject.look;
                        let (base, font) = caption_base(studio);
                        let cues: Vec<Cue> = segments
                            .into_iter()
                            .filter(|segment| !segment.text.trim().is_empty())
                            .map(|segment| Cue {
                                word_timings: segment_word_timings(&segment, subject.speed),
                                start: doc_view::tick(
                                    subject.start + segment.start / subject.speed,
                                ),
                                len: doc_view::len(
                                    ((segment.end - segment.start) / subject.speed).max(0.2),
                                ),
                                words: segment.text.trim().to_owned(),
                            })
                            .collect();
                        let count = cues.len();
                        let commands: Vec<Command> = place_captions(cues, look, base.as_ref())
                            .into_iter()
                            .collect();
                        self.open = false;
                        if count == 0 {
                            log::info!("captions: placed none · nothing was said in the clip");
                            studio.notify(&t("captions.nothingSaidClip"), true);
                        } else {
                            log::info!(
                                "captions: placed {count} captions from {:.2} s",
                                subject.start
                            );
                            let _told = crate::studio::Asked::told();
                            studio.apply(Command::Batch {
                                commands: font.into_iter().chain(commands).collect(),
                            });
                            studio.notify(&tf("captions.addedCaptions", &[&count]), false);
                        }
                    }
                    // Asked for: the sheet is already on its way down.
                    Err(Halt::Cancelled) => self.open = false,
                    // Closed while it ran: the panel is not there to say
                    // it, so the notice does, and the panel too next time.
                    Err(Halt::Failed(error)) => {
                        if !self.open {
                            studio.notify(&error, true);
                        }
                        self.message = error;
                    }
                }
            }
            // Asked with the studio unborrowed, on a turn of its own; see
            // `host::after_dialog`.
            CaptionsMsg::ImportSrt => crate::host::pick_files_then(
                t("captions.importSrt"),
                Some((t("captions.subRipSubtitles"), &["srt"])),
                |studio, _, _, paths| {
                    if let Some(path) = paths.into_iter().next() {
                        studio.handle(Msg::Captions(CaptionsMsg::ImportSrtFrom(path)));
                    }
                },
            ),
            CaptionsMsg::ImportSrtFrom(path) => self.import_srt(studio, &path),
            CaptionsMsg::ExportSrt => self.ask_export_srt(studio),
            CaptionsMsg::ExportSrtTo(path) => self.export_srt(studio, &path),
        }
    }

    /// A SubRip file's cues as captions where the file times them, with
    /// the sheet's look: one batch, one undo step. A file that is not
    /// UTF-8 is read as best it can be.
    fn import_srt(&mut self, studio: &mut Studio, path: &Path) {
        let cues = std::fs::read(path)
            .map_err(|error| error.to_string())
            .map(|bytes| srt::parse(&String::from_utf8_lossy(&bytes)));
        let cues = match cues {
            Ok(cues) => cues,
            Err(error) => {
                log::warn!(
                    "captions: reading the subtitles in {} failed: {error}; no captions were placed",
                    crate::studio::file_name_of(&path.to_string_lossy())
                );
                self.message = tf("captions.couldNotReadSubtitles", &[&error]);
                return;
            }
        };
        let look = self.look();
        let (base, font) = caption_base(studio);
        let count = cues
            .iter()
            .filter(|cue| !cue.text.trim().is_empty())
            .count();
        let commands = srt_commands(cues, look, base.as_ref());
        if commands.is_empty() {
            self.message = t("captions.noSubtitlesInFile");
            return;
        }
        self.open = false;
        log::info!(
            "captions: placed {count} captions from the subtitles in {}",
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch {
            commands: font.into_iter().chain(commands).collect(),
        });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// Asks where to write the captions, offering the project's folder
    /// and its name. A phone has no such dialog: the file is written
    /// beside the project under a name nothing there has, and handed to
    /// the phone to put where its file manager shows it.
    fn ask_export_srt(&mut self, studio: &mut Studio) {
        if export_lane(studio).is_none() {
            self.message = t("captions.noCaptionsToExport");
            return;
        }
        let name = format!("{}.srt", file_stem(studio));
        // No project, no project folder: Documents, as anywhere else a
        // file is written with nothing better to offer.
        let folder = studio
            .session
            .as_ref()
            .map(|session| PathBuf::from(session.path()))
            .unwrap_or_else(|| PathBuf::from(crate::studio::home_folder("Documents")));
        let title = t("captions.exportSrt");
        let family = t("captions.subRipSubtitles");
        crate::host::after_dialog(
            move || {
                let chosen = crate::platform::save_file(
                    &title,
                    &folder,
                    &name,
                    (family.as_str(), &["srt"]),
                )?;
                Some(
                    if chosen
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
                    {
                        chosen
                    } else {
                        chosen.with_extension("srt")
                    },
                )
            },
            |studio, _, _, path| studio.handle(Msg::Captions(CaptionsMsg::ExportSrtTo(path))),
        );
    }

    /// Writes the captions to `path` as SubRip, and says how many and
    /// where.
    fn export_srt(&mut self, studio: &mut Studio, path: &Path) {
        let Some(lane) = export_lane(studio) else {
            self.message = t("captions.noCaptionsToExport");
            return;
        };
        let cues = srt::title_cues(studio.doc(), Some(lane.lane));
        if let Err(error) = std::fs::write(path, srt::write(&cues)) {
            log::warn!(
                "captions: writing the subtitles to {} failed: {error}; nothing was exported",
                crate::studio::file_name_of(&path.to_string_lossy())
            );
            self.message = tf("captions.couldNotWriteSubtitles", &[&error]);
            return;
        }
        log::info!(
            "captions: exported {} captions to {}",
            cues.len(),
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        self.open = false;
        let count = cues.len();
        // Which lane was written goes without saying when it was the
        // selected title's, or the only lane with titles; otherwise the
        // notice says it was the busiest, and how to pick another.
        let busiest = lane.busiest && srt::title_lanes(studio.doc()) > 1;
        // Each key spelled out where it is used: scripts/locales.py finds
        // the strings the source asks for by reading it.
        let place = path.display().to_string();
        let said = if busiest {
            tf("captions.exportedBusiestLane", &[&count, &place])
        } else {
            tf("captions.exportedCaptions", &[&count, &place])
        };
        studio.notify(&said, false);
    }

    /// The sheet opened afresh. `clip` is the clip it was opened on, if
    /// any: the switch starts on when that clip has sound, or when a clip's
    /// menu asked for its voice (`voice`), in which case a clip without
    /// sound falls to the first clip that has some.
    /// On a desk the panel is the library's Captions page, not a sheet:
    /// the library is put in the dock if it was taken out, and turned to
    /// that page. A phone, or a window too narrow for the library beside
    /// the work, keeps the sheet.
    fn show_in_library(&mut self, studio: &mut Studio) {
        if studio.meters.phone || studio.compact {
            return;
        }
        self.open = false;
        if !studio.dock.contains(crate::ui::PaneKind::Media) {
            crate::add_pane(studio, crate::ui::PaneKind::Media);
            studio.remember_layout_soon();
        }
        studio.captions_jump += 1;
    }

    fn open_on(&mut self, studio: &Studio, clip: Option<String>, voice: bool) {
        let installed = installed(&studio.settings.transcribers);
        let model = installed.iter().position(|model| model.active).unwrap_or(0);
        let sources = sources(studio);
        let sounding = clip.filter(|id| sources.iter().any(|source| &source.id == id));
        let from_voice = voice || sounding.is_some();
        let clip = sounding.or_else(|| {
            from_voice
                .then(|| sources.first().map(|source| source.id.clone()))
                .flatten()
        });
        *self = CaptionsPane {
            open: true,
            from_voice,
            clip,
            chosen_with: studio.sole_selection(),
            model,
            // A code the list no longer has is heard instead.
            language: studio
                .prefs
                .caption_language
                .clone()
                .filter(|code| language_row(Some(code)) > 0),
            placement: 0,
            size: 1,
            timings: std::mem::take(&mut self.timings),
            shown: self.shown,
            ..CaptionsPane::default()
        };
    }

    /// The clip the panel transcribes, and the one its list shows - the
    /// same answer for both, so it never runs a clip it is not showing.
    /// The editor stays live under the panel: a clip with sound selected
    /// since the panel's clip was chosen is the one meant now, and is
    /// taken. Otherwise the chosen clip while it is still on the timeline
    /// with sound, and none - nothing to run - when it is not.
    fn subject_clip(&self, studio: &Studio, sources: &[Source]) -> Option<String> {
        follow_selection(
            studio.sole_selection(),
            self.chosen_with.as_deref(),
            self.clip.as_deref(),
            |id| sources.iter().any(|source| source.id == id),
        )
    }

    /// A caption's look, by the sheet's rows: where it sits and its size.
    fn look(&self) -> (f64, f64) {
        (
            CAPTION_OFFSETS[self.placement.min(2)],
            CAPTION_SIZES[self.size.min(2)],
        )
    }

    /// The script as titles, one after another from the playhead.
    fn run_script(&mut self, studio: &mut Studio) {
        let lines = script_captions(&self.text);
        if lines.is_empty() {
            self.message = t("captions.nothingToCaptionYet");
            return;
        }
        let look = self.look();
        let mut at = f64::from(studio.playhead);
        let (base, font) = caption_base(studio);
        let cues: Vec<Cue> = lines
            .into_iter()
            .map(|(text, seconds)| {
                let cue = Cue {
                    word_timings: Vec::new(),
                    start: doc_view::tick(at),
                    len: doc_view::len(seconds),
                    words: text,
                };
                at += seconds;
                cue
            })
            .collect();
        let count = cues.len();
        let commands: Vec<Command> = place_captions(cues, look, base.as_ref())
            .into_iter()
            .collect();
        self.open = false;
        log::info!(
            "captions: placed {count} captions from a script, from {:.2} s",
            studio.playhead
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch {
            commands: font.into_iter().chain(commands).collect(),
        });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// The sheet's clip through the transcriber on a worker, reporting into
    /// the sheet as it goes.
    fn run_sound(&mut self, studio: &mut Studio) {
        // The clip the panel shows, and no other: see `subject_clip`.
        let Some(clip) = self
            .subject_clip(studio, &sources(studio))
            .and_then(|id| studio.clip(&id))
            .cloned()
        else {
            self.message = t("captions.clipNoLongerTimeline");
            return;
        };
        let Some(media) = doc_view::media_of(studio.committed(), &clip).cloned() else {
            self.message = t("captions.clipHasNoFile");
            return;
        };
        let stream = match &clip.content {
            concat_doc::model::Content::Media(cut) => cut.stream,
            _ => None,
        };
        let speed = doc_view::speed(&clip);
        let window = doc_view::covered(&clip).map_or_else(
            || doc_view::len_s(&clip) * speed.abs(),
            |(_, span)| doc_view::dur_secs(span).abs(),
        );
        let Some((model, megabytes)) = installed(&studio.settings.transcribers)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            self.message = t("captions.downloadTranscriberModelFirst");
            return;
        };
        let request = concat_speech::transcribe::TranscribeRequest {
            path: media.path.clone(),
            audio_stream: stream,
            source_start: doc_view::in_point_s(&clip),
            window,
            model_id: model.clone(),
            language: (!concat_speech::transcribe::english_only(&model))
                .then(|| self.language.clone())
                .flatten(),
        };
        let dirs = studio.host.dirs.clone();
        let transcriber = Arc::clone(&studio.host.transcriber);
        // The run as the bar lays it out: the sound read in at a few
        // hundred times its length, the model loaded unless it still is,
        // and whisper a window at a time - at the pace the last run on
        // this model measured, or the estimate by its size.
        let windows = (request.window / 30.0).ceil().max(1.0) as f32;
        let learned = self.timings.get(&model);
        let loaded = studio.host.transcriber.loaded_model().as_deref() == Some(model.as_str());
        let load = if loaded {
            0.0
        } else {
            learned.load.unwrap_or(0.5 + megabytes / 400.0)
        };
        let per_window = learned
            .per_unit
            .unwrap_or(0.3 + megabytes * WINDOW_SECONDS_PER_MB);
        self.pace = Pace::new(vec![
            (Stage::Reading, 0.2 + request.window as f32 / 400.0),
            (Stage::Loading, load),
            (Stage::Working, windows * per_window),
        ]);
        self.subject = Some(Subject {
            start: doc_view::start_s(&clip),
            speed,
            look: self.look(),
            model,
            windows,
        });
        self.running = true;
        self.message.clear();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let report = move |stage: JobStage| {
                    on_ui_in_project(epoch, move |studio, _, _| {
                        studio.handle(Msg::Captions(CaptionsMsg::Progress(stage)));
                    });
                };
                // In a process of its own where the machine can start one:
                // whisper failing there costs the captions one run and never
                // the editor (#673, #736, #715). CONCAT_TRANSCRIBE_IN_PROCESS
                // keeps it here.
                if std::env::var_os("CONCAT_TRANSCRIBE_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                    && let Some(heard) =
                        concat_speech::apart::transcribe(&program, &dirs, &request, report)
                {
                    return heard;
                }
                transcriber.transcribe(&dirs, &request, report)
            },
            |studio, _, _, result| studio.handle(Msg::Captions(CaptionsMsg::Finished(result))),
        );
    }

    fn align_words(&mut self, studio: &mut Studio, id: &str, scope: i32) {
        let Some(selected_id) = doc_view::parse::<concat_doc::model::ItemId>(id) else {
            return;
        };
        let Some(selected) = studio.doc().items.get(selected_id).map(|item| item.lane) else {
            return;
        };
        let Some(lane) = studio
            .doc()
            .lanes
            .get(selected)
            .filter(|lane| lane.captions.is_some())
        else {
            studio.notify(&t("captions.selectCaptionLane"), true);
            return;
        };
        let mut targets: Vec<(concat_doc::model::ItemId, concat_doc::model::Item)> = match scope {
            2 => doc_view::on_lane(studio.doc(), selected)
                .map(|(item, item_data)| (item, item_data.clone()))
                .collect(),
            1 if !studio.selection.is_empty() => studio
                .selection
                .iter()
                .filter_map(|id| {
                    let item = doc_view::parse::<concat_doc::model::ItemId>(id)?;
                    let data = doc_view::item(studio.doc(), item)?;
                    studio
                        .doc()
                        .lanes
                        .get(data.lane)
                        .is_some_and(|lane| lane.captions.is_some())
                        .then(|| (item, data.clone()))
                })
                .collect(),
            _ => doc_view::item(studio.doc(), selected_id)
                .cloned()
                .map(|item| vec![(selected_id, item)])
                .unwrap_or_default(),
        };
        targets.retain(|(_, item)| matches!(&item.content, concat_doc::model::Content::Title(title) if !title.content.trim().is_empty() && !concat_doc::captions::complete(title)));
        if targets.is_empty() {
            studio.notify(&t("captions.alignmentNone"), false);
            return;
        }
        let Some((model, _megabytes)) = installed(&studio.settings.transcribers)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            studio.notify(&t("captions.downloadTranscriberModelFirst"), true);
            return;
        };
        let language = (!concat_speech::transcribe::english_only(&model))
            .then(|| self.language.clone())
            .flatten();
        let doc = studio.doc().clone();
        let mut jobs = Vec::new();
        for (caption, item) in &targets {
            let start = item.start;
            let end = item.start + item.len;
            let mut audio: Vec<_> = doc_view::items(&doc)
                .into_iter()
                .filter_map(|(audio_id, audio)| {
                    if audio.start >= end
                        || audio.start + audio.len <= start
                        || !doc_view::has_sound(&doc, audio)
                    {
                        return None;
                    }
                    let overlap_start = audio.start.max(start);
                    let overlap_end = (audio.start + audio.len).min(end);
                    let map = doc_view::time_map(audio)?;
                    let from =
                        doc_view::source_at(map, doc_view::content_at(audio, overlap_start))?;
                    let to = doc_view::source_at(map, doc_view::content_at(audio, overlap_end))?;
                    let media = doc_view::media_of(&doc, audio)?;
                    let stream = match &audio.content {
                        concat_doc::model::Content::Media(cut) => cut.stream,
                        _ => None,
                    };
                    Some((
                        audio_id,
                        audio.start,
                        audio.len,
                        from,
                        to,
                        media.path.clone(),
                        stream,
                        audio.clone(),
                    ))
                })
                .collect();
            audio.sort_by_key(|audio| audio.1);
            for (_, _, _, from, to, path, stream, audio_item) in audio {
                let low = from.min(to);
                let high = from.max(to);
                let duration = (high - low).display_seconds();
                if duration <= 0.0 {
                    continue;
                }
                let request = concat_speech::transcribe::TranscribeRequest {
                    path,
                    audio_stream: stream,
                    source_start: low.display_seconds(),
                    window: duration,
                    model_id: model.clone(),
                    language: language.clone(),
                };
                jobs.push((*caption, item.clone(), audio_item, request));
            }
        }
        if jobs.is_empty() {
            self.message = t("captions.alignmentNoAudio");
            studio.notify(&self.message, true);
            return;
        }
        let requests: Vec<concat_speech::transcribe::TranscribeRequest> = jobs
            .iter()
            .map(|(_, _, _, request)| request.clone())
            .collect();
        let snapshots: std::collections::BTreeMap<concat_doc::model::ItemId, String> = targets
            .into_iter()
            .filter_map(|(id, item)| {
                let concat_doc::model::Content::Title(title) = item.content else {
                    return None;
                };
                Some((id, title.content))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let mapping: Vec<(
            concat_doc::model::ItemId,
            concat_doc::model::Item,
            concat_doc::model::Item,
        )> = jobs
            .into_iter()
            .map(|(id, caption, audio, _)| (id, caption, audio))
            .collect();
        let dirs = studio.host.dirs.clone();
        let transcriber = Arc::clone(&studio.host.transcriber);
        self.running = true;
        self.message = t("captions.aligningWords");
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let mut output: std::collections::BTreeMap<
                    concat_doc::model::ItemId,
                    Vec<concat_doc::captions::HeardWord>,
                > = std::collections::BTreeMap::new();
                let batch = if std::env::var_os("CONCAT_TRANSCRIBE_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                {
                    concat_speech::apart::transcribe_batch(&program, &dirs, &requests, |_| {})
                } else {
                    None
                };
                let results = match batch {
                    Some(Ok(results)) => results,
                    Some(Err(Halt::Cancelled)) => Vec::new(),
                    Some(Err(Halt::Failed(error))) => vec![Err(error); requests.len()],
                    None => requests
                        .iter()
                        .map(|request| {
                            transcriber
                                .transcribe(&dirs, request, |_| {})
                                .map_err(|error| error.to_string())
                        })
                        .collect(),
                };
                for (index, result) in results.into_iter().enumerate() {
                    if let Ok(segments) = result {
                        let Some(request) = requests.get(index) else {
                            continue;
                        };
                        for segment in segments {
                            for word in segment.words {
                                if word.end <= word.start
                                    || word.start < 0.0
                                    || word.end > request.window
                                {
                                    continue;
                                }
                                // Whisper returns seconds relative to this decoded source window.
                                let low = doc_view::tick(request.source_start);
                                let source_start = low + doc_view::dur(word.start);
                                let source_end = low + doc_view::dur(word.end);
                                let Some((item_id, caption, audio)) = mapping.get(index) else {
                                    continue;
                                };
                                let Some(start_at) = timeline_for_source(audio, source_start)
                                else {
                                    continue;
                                };
                                let Some(end_at) = timeline_for_source(audio, source_end) else {
                                    continue;
                                };
                                let local = |at: concat_doc::Tick| -> concat_doc::TickDur {
                                    (at - caption.start) + (caption.offset - concat_doc::Tick::ZERO)
                                };
                                let (timeline_start, timeline_end) =
                                    (start_at.min(end_at), start_at.max(end_at));
                                let start = local(timeline_start);
                                let end = local(timeline_end);
                                if timeline_start < caption.start
                                    || timeline_end > caption.start + caption.len
                                    || end <= start
                                {
                                    continue;
                                }
                                output.entry(*item_id).or_default().push(
                                    concat_doc::captions::HeardWord {
                                        text: word.text,
                                        start,
                                        end,
                                    },
                                );
                            }
                        }
                    }
                }
                snapshots
                    .into_iter()
                    .map(|(item, text)| {
                        let mut words = output.remove(&item).unwrap_or_default();
                        words.sort_by_key(|word| word.start);
                        AlignedCaption { item, text, words }
                    })
                    .collect::<Vec<_>>()
            },
            |studio, _, _, result: Vec<AlignedCaption>| {
                studio.handle(Msg::Captions(CaptionsMsg::AlignedWords(result)))
            },
        );
    }

    /// Whether the model the sheet has chosen hears only English.
    fn english_only(&self, studio: &Studio) -> bool {
        installed(&studio.settings.transcribers)
            .get(self.model)
            .is_some_and(|model| concat_speech::transcribe::english_only(&model.id))
    }

    /// The sheet's language list: "Auto-detect", then every language
    /// whisper knows by its own name. An English-only model hears English
    /// and nothing else, so its list is English alone, and is not a choice.
    /// Empty while the sheet is closed, which is most of the time.
    pub fn language_rows(&self, studio: &Studio) -> Vec<slint::SharedString> {
        if !self.open && !self.shown {
            return Vec::new();
        }
        if self.english_only(studio) {
            return vec![ENGLISH.into()];
        }
        std::iter::once(t("captions.autoDetect").into())
            .chain(
                concat_speech::transcribe::LANGUAGES
                    .iter()
                    .map(|(_, name)| (*name).into()),
            )
            .collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> CaptionsSheetData {
        let sources = if self.open || self.shown {
            sources(studio)
        } else {
            Vec::new()
        };
        let source = self
            .subject_clip(studio, &sources)
            .and_then(|id| sources.iter().position(|source| source.id == id))
            .map_or(-1, |index| index as i32);
        let labels: Vec<slint::SharedString> = sources
            .into_iter()
            .map(|source| source.label.into())
            .collect();
        let english_only = self.english_only(studio);
        let selected = studio
            .sole_selection()
            .or_else(|| studio.selection.first().cloned());
        let editable = selected
            .as_deref()
            .and_then(|id| studio.clip(id))
            .and_then(|clip| {
                if let concat_doc::model::Content::Title(title) = &clip.content {
                    Some((clip, title))
                } else {
                    None
                }
            });
        let words = editable
            .map(|(_, title)| {
                if title.words.is_empty() {
                    concat_doc::captions::untimed(&title.content)
                } else {
                    title.words.clone()
                }
            })
            .unwrap_or_default();
        let word_index = self.word_index.min(words.len().saturating_sub(1));
        let word_text = |word: &concat_doc::captions::WordTiming| -> String {
            editable
                .map(|(_, title)| {
                    title
                        .content
                        .chars()
                        .skip(word.from as usize)
                        .take((word.to - word.from) as usize)
                        .collect()
                })
                .unwrap_or_default()
        };
        let selected_word = words.get(word_index);
        let timing = |at: Option<concat_doc::TickDur>| -> String {
            at.zip(editable)
                .map(|(at, (clip, _))| {
                    format!(
                        "{:.9}",
                        doc_view::secs(clip.start + at - (clip.offset - concat_doc::Tick::ZERO))
                    )
                })
                .unwrap_or_default()
        };
        let style = editable
            .and_then(|(_, title)| title.karaoke.clone())
            .unwrap_or_else(|| {
                let prefs = &studio.prefs.caption_karaoke;
                concat_doc::captions::Karaoke {
                    enabled: prefs.enabled,
                    active: doc_view::parse_hex(&prefs.active_color)
                        .unwrap_or(concat_doc::model::Color::rgb(255, 220, 0)),
                    normal: doc_view::parse_hex(&prefs.normal_color)
                        .unwrap_or(concat_doc::model::Color::WHITE),
                    visible_words: prefs.visible_words.min(100),
                }
            });
        let hex = |c: concat_doc::model::Color| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        CaptionsSheetData {
            word_options: std::rc::Rc::new(slint::VecModel::from(
                words
                    .iter()
                    .enumerate()
                    .map(|(i, w)| slint::SharedString::from(format!("{}. {}", i + 1, word_text(w))))
                    .collect::<Vec<_>>(),
            ))
            .into(),
            word_index: word_index as i32,
            word_text: selected_word.map(word_text).unwrap_or_default().into(),
            word_start: timing(selected_word.and_then(|w| w.start)).into(),
            word_end: timing(selected_word.and_then(|w| w.end)).into(),
            word_source: selected_word
                .map_or_else(
                    || t("captions.noWordTiming"),
                    |w| {
                        if w.acoustic {
                            t("captions.acousticWord")
                        } else if w.start.is_some() {
                            t("captions.manualWord")
                        } else {
                            t("captions.noWordTiming")
                        }
                    },
                )
                .into(),
            karaoke_enabled: style.enabled,
            karaoke_supported: editable
                .is_none_or(|(clip, _)| concat_doc::captions::supports_karaoke(clip)),
            alignment_count: editable.map_or_else(
                slint::SharedString::default,
                |(clip, _)| {
                    let lane = clip.lane;
                    let count = doc_view::on_lane(studio.doc(), lane)
                        .filter(|(_, item)| matches!(&item.content, concat_doc::model::Content::Title(title) if !concat_doc::captions::complete(title)))
                        .count();
                    tf("captions.alignmentCount", &[&count]).into()
                },
            ),
            active_color: hex(style.active).into(),
            normal_color: hex(style.normal).into(),
            visible_words: style.visible_words.to_string().into(),
            edit_id: editable
                .map_or("", |_| selected.as_deref().unwrap_or(""))
                .into(),
            edit_text: editable
                .map_or("", |(_, title)| title.content.as_str())
                .into(),
            edit_start: editable
                .map_or_else(String::new, |(clip, _)| {
                    format!("{:.9}", doc_view::secs(clip.start))
                })
                .into(),
            edit_end: editable
                .map_or_else(String::new, |(clip, _)| {
                    format!("{:.9}", doc_view::secs(clip.start + clip.len))
                })
                .into(),
            open: self.open,
            from_voice: self.from_voice,
            sources: std::rc::Rc::new(slint::VecModel::from(labels)).into(),
            source,
            text: self.text.as_str().into(),
            model: self.model as i32,
            language: if english_only {
                0
            } else {
                language_row(self.language.as_deref()) as i32
            },
            language_fixed: english_only,
            placement: self.placement as i32,
            size: self.size as i32,
            running: self.running,
            progress: self.pace.floor,
            ceiling: self.pace.ceiling,
            step: self.pace.step,
            left: self.pace.left,
            stage: match self.pace.stage() {
                Some(Stage::Loading) => t("captions.loadingTheModel"),
                Some(Stage::Working) => t("captions.transcribing"),
                _ => t("captions.readingTheSound"),
            }
            .into(),
            ready: !installed(&studio.settings.transcribers).is_empty(),
            message: self.message.as_str().into(),
        }
    }
}

fn save_karaoke_prefs(
    studio: &mut Studio,
    enabled: bool,
    active: concat_doc::model::Color,
    normal: concat_doc::model::Color,
    visible_words: u32,
) {
    studio.prefs.caption_karaoke = crate::prefs::CaptionKaraokePrefs {
        enabled,
        active_color: format!("#{:02x}{:02x}{:02x}", active.r, active.g, active.b),
        normal_color: format!("#{:02x}{:02x}{:02x}", normal.r, normal.g, normal.b),
        visible_words,
    };
    studio.prefs.save(&studio.host.dirs);
}

/// English, as the language list names it.
const ENGLISH: &str = "English";

/// The language list's row for `code`: 0, "Auto-detect", for none and
/// for a code the list does not have.
fn language_row(code: Option<&str>) -> usize {
    code.and_then(|code| {
        concat_speech::transcribe::LANGUAGES
            .iter()
            .position(|(known, _)| *known == code)
    })
    .map_or(0, |index| index + 1)
}

/// The language at row `index` of the list; `None` for "Auto-detect" and
/// for a row past its end.
fn language_at(index: i32) -> Option<String> {
    usize::try_from(index)
        .ok()
        .and_then(|row| row.checked_sub(1))
        .and_then(|row| concat_speech::transcribe::LANGUAGES.get(row))
        .map(|(code, _)| (*code).to_owned())
}

fn parse_caption_times(start: &str, end: &str) -> Option<(f64, f64)> {
    start
        .trim()
        .parse::<f64>()
        .ok()
        .zip(end.trim().parse::<f64>().ok())
        .filter(|(a, b)| {
            a.is_finite()
                && b.is_finite()
                && *a >= 0.0
                && *b > *a
                && *b < concat_doc::model::TICK_LIMIT as f64 / concat_doc::TICKS_PER_SECOND as f64
        })
}

/// Convert measured source timestamps once into local integer content ticks.
fn timeline_for_source(
    item: &concat_doc::model::Item,
    source: concat_doc::Tick,
) -> Option<concat_doc::Tick> {
    let map = doc_view::time_map(item)?;
    let first = doc_view::source_at(map, item.offset)?;
    let last = doc_view::source_at(map, item.offset + item.len)?;
    let (mut low, mut high) = (0i64, item.len.get());
    let increasing = last >= first;
    if (increasing && !(first..=last).contains(&source))
        || (!increasing && !(last..=first).contains(&source))
    {
        return None;
    }
    for _ in 0..48 {
        if low >= high {
            break;
        }
        let middle = low + (high - low) / 2;
        let content = item.offset + concat_doc::TickDur::new(middle);
        let at = doc_view::source_at(map, content)?;
        if (increasing && at < source) || (!increasing && at > source) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    Some(item.start + concat_doc::TickDur::new(low.min(item.len.get())))
}

fn segment_word_timings(segment: &Segment, speed: f64) -> Vec<concat_doc::captions::WordTiming> {
    let mut words = concat_doc::captions::untimed(&segment.text);
    if words.len() != segment.words.len() {
        return Vec::new();
    }
    for (word, measured) in words.iter_mut().zip(&segment.words) {
        if segment
            .text
            .chars()
            .skip(word.from as usize)
            .take((word.to - word.from) as usize)
            .collect::<String>()
            != measured.text
        {
            return Vec::new();
        }
        word.start =
            Some(doc_view::tick((measured.start - segment.start) / speed) - concat_doc::Tick::ZERO);
        word.end =
            Some(doc_view::tick((measured.end - segment.start) / speed) - concat_doc::Tick::ZERO);
        word.acoustic = true;
    }
    let test = Title {
        content: segment.text.clone(),
        words: words.clone(),
        ..Title::default()
    };
    if concat_doc::captions::valid(&test) {
        words
    } else {
        Vec::new()
    }
}

/// Imported cues keep the file's timing, including captions shorter than
/// generated speech segments. The title command applies the engine's minimum
/// clip duration where needed.
fn srt_commands(cues: Vec<srt::Cue>, look: (f64, f64), base: Option<&Title>) -> Vec<Command> {
    let cues = cues
        .into_iter()
        .filter(|cue| !cue.text.trim().is_empty())
        .map(|cue| Cue {
            word_timings: Vec::new(),
            start: cue.start,
            len: (cue.end - cue.start)
                .to_len()
                .unwrap_or(concat_doc::commands::MIN_LEN),
            words: cue.text.trim().to_owned(),
        })
        .collect();
    place_captions(cues, look, base).into_iter().collect()
}

/// The lane an SRT export writes out.
struct ExportLane {
    lane: LaneId,
    /// Chosen as the lane with the most titles, not by a selected title.
    busiest: bool,
}

/// The lane whose titles are written out as captions: the selected
/// title's; or with no title selected, the lane with the most titles -
/// captions come many to a lane, a title card one or two, and nothing
/// else in the document tells them apart (see `srt::busiest_title_lane`).
/// None when the timeline has no title.
fn export_lane(studio: &Studio) -> Option<ExportLane> {
    let selected = studio
        .sole_selection()
        .and_then(|id| studio.clip(&id))
        .filter(|clip| studio.kind(clip) == Kind::Text)
        .map(|clip| clip.lane);
    match selected {
        Some(lane) => Some(ExportLane {
            lane,
            busiest: false,
        }),
        None => srt::busiest_title_lane(studio.doc()).map(|lane| ExportLane {
            lane,
            busiest: true,
        }),
    }
}

/// The name an export is offered under: the project's, as one file name,
/// or "captions" with no project or no usable name.
fn file_stem(studio: &Studio) -> String {
    let name = studio
        .session
        .as_ref()
        .map(|session| session.name().to_owned())
        .unwrap_or_default();
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if stem.is_empty() {
        "captions".to_owned()
    } else {
        stem.to_owned()
    }
}

/// [`CaptionsPane::subject_clip`] with the studio taken out: `selected`
/// the sole selection, `chosen_with` the selection when `clip` was chosen,
/// and `sounds` whether a clip is on the timeline with sound.
fn follow_selection(
    selected: Option<String>,
    chosen_with: Option<&str>,
    clip: Option<&str>,
    sounds: impl Fn(&str) -> bool,
) -> Option<String> {
    if let Some(selected) = selected.filter(|id| sounds(id))
        && Some(selected.as_str()) != chosen_with
    {
        return Some(selected);
    }
    clip.filter(|id| sounds(id)).map(str::to_owned)
}

/// A clip on the timeline whose voice can be captioned, as the sheet's
/// list shows it.
struct Source {
    id: String,
    label: String,
}

/// The clips on the current timeline that have sound, in the order they
/// play: an audio clip, or a video whose file has an audio stream.
fn sources(studio: &Studio) -> Vec<Source> {
    let doc = studio.doc();
    let mut clips: Vec<_> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, clip)| studio.clip_has_sound(clip))
        .map(|(id, clip)| {
            let name = doc_view::media_of(doc, clip)
                .map_or(clip.name.as_str(), |media| media.name.as_str());
            (clip.start, id, name.to_owned())
        })
        .collect();
    clips.sort_by_key(|(start, id, _)| (*start, *id));
    clips
        .into_iter()
        .map(|(start, id, name)| Source {
            id: id.to_string(),
            label: source_label(&name, doc_view::secs(start)),
        })
        .collect()
}

/// A clip as the list names it: its file and where it starts on the
/// timeline, so two clips of one file are told apart.
fn source_label(name: &str, start: f64) -> String {
    let seconds = start.max(0.0).floor() as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{name} · {hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{name} · {minutes}:{seconds:02}")
    }
}

/// The look captions are set in, before their own size and place: the
/// text preset picked on the sheet (`Preferences::caption_style`), with
/// the font it brings registered on the project in the same undo step;
/// or, for the plain preset or none, the look a title was kept as.
fn caption_base(studio: &Studio) -> (Option<Title>, Option<Command>) {
    let picked = studio
        .prefs
        .caption_style
        .as_deref()
        .filter(|id| *id != "default")
        .and_then(|id| studio.text_presets.iter().find(|preset| preset.id == id));
    let (mut title, font) = match picked {
        Some(preset) => (
            Some(preset.style.clone()),
            crate::presets::install_font(&studio.host.dirs, preset)
                .map(|(family, path)| Command::AddFont { family, path }),
        ),
        None => (
            Some(studio.prefs.title_look.as_ref().map_or_else(
                || Title {
                    font_family: "Hanken Grotesk".to_owned(),
                    font_weight: 600.0,
                    ..Title::default()
                },
                crate::prefs::TitleLook::to_title,
            )),
            None,
        ),
    };
    if let Some(title) = &mut title {
        let prefs = &studio.prefs.caption_karaoke;
        title
            .karaoke
            .get_or_insert_with(|| concat_doc::captions::Karaoke {
                enabled: prefs.enabled,
                active: doc_view::parse_hex(&prefs.active_color)
                    .unwrap_or(concat_doc::model::Color::rgb(255, 220, 0)),
                normal: doc_view::parse_hex(&prefs.normal_color)
                    .unwrap_or(concat_doc::model::Color::WHITE),
                visible_words: prefs.visible_words.min(100),
            });
    }
    (title, font)
}

/// The preset the sheet shows as picked: the one remembered, while it is
/// still on the list, else the plain one.
pub fn caption_style_id(studio: &Studio) -> &str {
    studio
        .prefs
        .caption_style
        .as_deref()
        .filter(|id| studio.text_presets.iter().any(|preset| preset.id == *id))
        .unwrap_or("default")
}

/// Longest a caption line gets before it is wrapped: about what two lines
/// of broadcast subtitle hold, and what a reader takes in at a glance.
const CAPTION_CHARS: usize = 42;

/// A script as caption lines, each with how long it stays up: a line's
/// reading time at [`CHARS_PER_SECOND`], held to one second at least so
/// a short word is not a flicker, and seven at most so a long line does
/// not hang. A line break in the script is a break the author asked for;
/// within a paragraph a sentence is a caption, and a long sentence wraps
/// at its words.
fn script_captions(text: &str) -> Vec<(String, f64)> {
    text.lines()
        .flat_map(sentences)
        .flat_map(|sentence| wrap_caption(&sentence))
        .map(|line| {
            let seconds =
                (line.chars().count() as f64 / f64::from(CHARS_PER_SECOND)).clamp(1.0, 7.0);
            (line, seconds)
        })
        .collect()
}

/// A paragraph's sentences. A full stop, question or exclamation mark ends
/// one when it is followed by space or by the end - so "3.5" and "e.g." hold
/// together - and the CJK marks end one on their own.
fn sentences(paragraph: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = paragraph.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let ends = match ch {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if ends {
            let sentence = current.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            current.clear();
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// A sentence in lines of at most [`CAPTION_CHARS`], broken between words;
/// a word longer than a line, or a run of CJK with no spaces, is broken
/// where it must be.
fn wrap_caption(sentence: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_chars = 0;
    for word in sentence.split_whitespace() {
        let word_chars = word.chars().count();
        if line_chars > 0 && line_chars + 1 + word_chars > CAPTION_CHARS {
            lines.push(std::mem::take(&mut line));
            line_chars = 0;
        }
        if word_chars > CAPTION_CHARS {
            let mut piece = String::new();
            for ch in word.chars() {
                piece.push(ch);
                if piece.chars().count() == CAPTION_CHARS {
                    lines.push(std::mem::take(&mut piece));
                }
            }
            line = piece;
            line_chars = line.chars().count();
            continue;
        }
        if line_chars > 0 {
            line.push(' ');
            line_chars += 1;
        }
        line.push_str(word);
        line_chars += word_chars;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{script_captions, source_label};

    /// A file's cues land as one edit, a short one and a two-line one
    /// kept as they were, and the captions written out read back as the
    /// file's own cues.
    #[test]
    fn imported_srt_preserves_short_cues_and_multiline_text() {
        let cues = crate::srt::parse(
            "1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n00:00:02,000 --> 00:00:03,000\nFim\n",
        );
        let commands = super::srt_commands(cues.clone(), (0.35, 0.04), None);
        assert_eq!(commands.len(), 1, "one edit, so one undo takes them all");
        let mut bench = crate::doc_view::bench::Bench::new();
        bench.apply(&concat_doc::commands::Command::Batch { commands });
        let exported = crate::srt::write(&crate::srt::title_cues(bench.doc(), None));
        assert_eq!(crate::srt::parse(&exported), cues);
        assert_eq!(crate::srt::title_cues(bench.doc(), None).len(), 2);
    }

    #[test]
    fn corrected_caption_exports_without_regeneration() {
        let mut bench = crate::doc_view::bench::Bench::new();
        let cues = crate::srt::parse(
            "1\n00:00:01,000 --> 00:00:03,000\nOld\n\n2\n00:00:05,000 --> 00:00:07,000\nKeep\n",
        );
        for command in super::srt_commands(cues, (0.35, 0.04), None) {
            bench.apply(&command);
        }
        let item = crate::doc_view::items(bench.doc())
            .into_iter()
            .find(|(_, clip)| clip.start == crate::doc_view::tick(1.0))
            .unwrap()
            .0;
        bench.apply(&concat_doc::commands::Command::EditCaption {
            item,
            text: "Corregido\n世界".into(),
            start: crate::doc_view::tick(1.25),
            end: crate::doc_view::tick(4.5),
        });
        let exported = crate::srt::write(&crate::srt::title_cues(bench.doc(), None));
        assert_eq!(
            crate::srt::parse(&exported),
            crate::srt::parse(
                "1\n00:00:01,250 --> 00:00:04,500\nCorregido\n世界\n\n2\n00:00:05,000 --> 00:00:07,000\nKeep\n"
            )
        );
    }

    /// The panel floats over a live editor: a clip with sound selected
    /// since the panel's clip was chosen is the one it shows and runs; a
    /// pick from its list holds until the selection moves again; and a
    /// chosen clip gone from the timeline is not run unseen.
    #[test]
    fn the_captioned_clip_follows_a_new_selection_of_a_clip_with_sound() {
        let sounds = |id: &str| ["a", "b", "c"].contains(&id);
        let follow = |selected: Option<&str>, chosen_with: Option<&str>, clip: Option<&str>| {
            super::follow_selection(selected.map(str::to_owned), chosen_with, clip, sounds)
        };
        // Opened on A, A still selected: A.
        assert_eq!(
            follow(Some("a"), Some("a"), Some("a")).as_deref(),
            Some("a")
        );
        // B selected on the timeline since: B.
        assert_eq!(
            follow(Some("b"), Some("a"), Some("a")).as_deref(),
            Some("b")
        );
        // C picked from the list with B selected: C, until the selection moves.
        assert_eq!(
            follow(Some("b"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // A title selected - no sound - leaves the choice alone.
        assert_eq!(
            follow(Some("t"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // The chosen clip deleted: nothing to run, rather than a clip unseen.
        assert_eq!(follow(None, None, Some("gone")), None);
    }

    /// Row 0 is "Auto-detect", and a language's row reads back as the
    /// same language; a code the list lacks, or a row past it, is heard.
    #[test]
    fn a_language_row_reads_back_as_its_code() {
        assert_eq!(super::language_row(None), 0);
        assert_eq!(super::language_row(Some("klingon")), 0);
        assert_eq!(super::language_at(0), None);
        assert_eq!(super::language_at(-1), None);
        assert_eq!(super::language_at(100_000), None);
        let row = super::language_row(Some("id"));
        assert!(row > 0);
        assert_eq!(super::language_at(row as i32).as_deref(), Some("id"));
        assert_eq!(
            concat_speech::transcribe::LANGUAGES[row - 1].1,
            "Bahasa Indonesia"
        );
    }

    #[test]
    fn imported_srt_ignores_empty_captions() {
        let cues = vec![crate::srt::Cue {
            start: concat_doc::Tick::ZERO,
            end: crate::doc_view::tick(1.0),
            text: "  ".into(),
        }];
        assert!(super::srt_commands(cues, (0.35, 0.04), None).is_empty());
    }

    /// A clip in the voice list is its file and where it starts, in
    /// minutes and seconds, with hours once there are any.
    #[test]
    fn a_voice_is_named_by_its_file_and_where_it_starts() {
        assert_eq!(source_label("Interview.mp4", 0.0), "Interview.mp4 · 0:00");
        assert_eq!(source_label("Interview.mp4", 72.9), "Interview.mp4 · 1:12");
        assert_eq!(source_label("Talk.wav", 3_725.0), "Talk.wav · 1:02:05");
        assert_eq!(source_label("Talk.wav", -1.0), "Talk.wav · 0:00");
    }

    /// A script becomes one caption per sentence, a hand line break is
    /// kept, a long sentence wraps at its words, and each line is held for
    /// its reading time within one to seven seconds.
    #[test]
    fn a_script_is_cut_into_readable_lines() {
        let lines = script_captions(
            "Hello there. This is version 3.5, mind!\n\nA sentence that runs on for far \
             longer than a caption line has any business running on for. Ok?",
        );
        let text: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            text,
            [
                "Hello there.",
                "This is version 3.5, mind!",
                "A sentence that runs on for far longer",
                "than a caption line has any business",
                "running on for.",
                "Ok?",
            ]
        );
        assert!(
            lines
                .iter()
                .all(|(_, seconds)| (1.0..=7.0).contains(seconds))
        );
        assert_eq!(lines[0].1, 1.0);
        assert!(lines[2].1 > lines[0].1);
        assert!(script_captions("  \n ").is_empty());
        assert_eq!(script_captions("你好。再见！").len(), 2);
    }
}
