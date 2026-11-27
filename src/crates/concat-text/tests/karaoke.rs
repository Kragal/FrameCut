// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Native-independent regression tests for word subtitles.

#[path = "../../concat-host/src/title_style.rs"]
mod title_style;
use concat_doc::TickDur;
use concat_doc::captions::{Karaoke, appearance, states, untimed};
use concat_doc::model::{Color, Title};

#[test]
fn cpu_preview_and_export_png_share_word_colors_and_boundaries() {
    let ms = |t| TickDur::from_millis(t).unwrap();
    let mut title = Title {
        content: "Hola café".into(),
        words: untimed("Hola café"),
        karaoke: Some(Karaoke {
            active: Color::rgb(255, 0, 0),
            normal: Color::WHITE,
            ..Default::default()
        }),
        shadow: false,
        ..Default::default()
    };
    for (w, (a, b)) in title.words.iter_mut().zip([(100, 300), (500, 900)]) {
        w.start = Some(ms(a));
        w.end = Some(ms(b));
    }
    let fonts = concat_text::Fonts::bundled();
    let plan = states(&title, ms(0), ms(1000).to_len().unwrap());
    let mut previous = None;
    for t in [0, 100, 299, 300, 500, 899, 900] {
        let state = plan
            .iter()
            .find(|(a, b, _)| *a <= ms(t) && ms(t) < *b)
            .unwrap();
        let preview_style = title_style::title_style(&appearance(&title, ms(t)));
        let export_style = title_style::title_style(&state.2);
        let preview = concat_text::render_frame(&fonts, &preview_style, 320, 180).unwrap();
        let exported = concat_text::render(&fonts, &export_style, 320, 180).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&exported.png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(
            preview.rgba,
            &pixels[..info.buffer_size()],
            "PNG versus live pixels at {t} ms"
        );
        let red = preview
            .rgba
            .chunks_exact(4)
            .any(|p| p[0] > 150 && p[1] < 30 && p[2] < 30 && p[3] > 200);
        assert_eq!(red, matches!(t, 100 | 299 | 500 | 899));
        if t == 100 {
            previous = Some(preview.rgba.clone());
        }
        if t == 500 {
            assert_ne!(previous.as_ref().unwrap(), &preview.rgba);
        }
    }
}
