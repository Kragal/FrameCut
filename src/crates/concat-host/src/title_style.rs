// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The single document-to-painter mapping, also exercised without native media dependencies.
use concat_doc::model::{Color, TextAlign, Title};
use concat_text::{Align, TitleRun, TitleStyle};

fn hex(c: Color) -> String {
    if c.a == 255 {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
    }
}

/// The document's title, field for field, in the painter's terms.
pub(crate) fn title_style(style: &Title) -> TitleStyle {
    // The words in their case, and the runs moved onto the characters
    // their own became in it.
    let (content, runs) = style.display();
    TitleStyle {
        content,
        font_family: style.font_family.clone(),
        font_size: style.font_size,
        font_weight: style.font_weight,
        italic: style.italic,
        underline: style.underline,
        strikethrough: style.strikethrough,
        color: hex(style.color),
        align: match style.align {
            TextAlign::Left => Align::Left,
            TextAlign::Center | TextAlign::Unknown(_) => Align::Center,
            TextAlign::Right => Align::Right,
        },
        stroke_width: style.stroke_width,
        stroke_color: hex(style.stroke_color),
        shadow: style.shadow,
        background: style.plate.map(hex).unwrap_or_default(),
        background_radius: style.plate_radius,
        background_padding_x: style.plate_padding_x,
        background_padding_y: style.plate_padding_y,
        line_height: style.line_height,
        max_width: style.max_width,
        max_height: style.max_height,
        tracking: style.tracking,
        runs: runs
            .into_iter()
            .map(|run| TitleRun {
                start: run.start as usize,
                end: run.end as usize,
                color: run.color.map(hex),
                font_weight: run.font_weight,
                italic: run.italic,
                underline: run.underline,
                strikethrough: run.strikethrough,
                font_scale: run.font_scale,
                stroke_color: run.stroke_color.map(hex),
            })
            .collect(),
    }
}
