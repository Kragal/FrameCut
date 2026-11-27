// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Native-independent regression tests for word subtitles.

// Exercise the production alignment algorithm without FFmpeg/Whisper/ONNX.
#[path = "../../concat-speech/src/alignment.rs"]
mod alignment;
