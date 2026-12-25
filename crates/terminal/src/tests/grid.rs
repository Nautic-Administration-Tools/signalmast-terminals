use super::*;

/// Every glyph, line and mouse position fits the grid at each scale.
#[test]
fn wide_rows_do_not_drift_at_any_scale() {
    for scale in [1., 1.25, 1.5, 2., 3.] {
        for font in [8., 11., 13., 14., 15., 17., 20.] {
            let mut remote = Remote::sized(vec2(3000., 300.), scale);
            remote.ui.state_mut().font_size = font;
            remote.ui.run();
            let name = format!("font {font} at {scale}");
            let (rows, cols) = remote.ui.state().size;
            assert!(rows >= 4 && cols >= 200, "{name}: {rows} {cols}");
            let row: String = ('0'..='9').cycle().take(200).collect();
            let mixed: String = "aé²─│x".chars().cycle().take(200).collect();
            remote.say(&format!(
                "\x1b[H{row}\r\n{mixed}\r\n\x1b[4;44m{row}\x1b[0m\r\n界界{}\r\n",
                &row[..180]
            ));
            let (cell, area) = remote.grid();
            let near = |v: f32| (v * scale - (v * scale).round()).abs() < 0.02;
            assert!(near(cell.x) && near(cell.y) && near(area.x) && near(area.y));
            let (mut glyphs, mut lines) = (0, 0);
            let mut upright = None;
            for shape in &remote.ui.output().shapes {
                match &shape.shape {
                    egui::Shape::Text(text) => {
                        let row = ((text.pos.y - area.y) / cell.y).round();
                        for glyph in text.galley.rows.iter().flat_map(|r| &r.glyphs) {
                            let x = text.pos.x + glyph.pos.x - area.x;
                            let col = (x / cell.x).round();
                            // Characters of fallback fonts are centered.
                            let own = glyph.chr.is_ascii() && row != 1.;
                            let room = if own { 0.02 } else { cell.x * scale };
                            assert!(
                                (x - col * cell.x).abs() * scale <= room,
                                "{name}: {} at {x}, cell {}",
                                glyph.chr,
                                cell.x
                            );
                            if own {
                                let digit = (col as u32 + if row == 3. { 6 } else { 0 }) % 10;
                                assert_eq!(glyph.chr.to_digit(10), Some(digit), "{name} {row}");
                            }
                            glyphs += 1;
                        }
                    }
                    egui::Shape::Rect(shape) if shape.rect.height() <= cell.y * 1.01 => {
                        let r = shape.rect;
                        assert!(
                            [r.min.x, r.min.y, r.max.x, r.max.y].into_iter().all(near),
                            "{name}: {r:?} is not on whole pixels"
                        );
                        lines += 1;
                    }
                    // Line characters of a row share a mesh with four corners for each line.
                    egui::Shape::Mesh(mesh) => {
                        for line in mesh.vertices.chunks_exact(4) {
                            assert!(
                                line.iter().all(|v| near(v.pos.x) && near(v.pos.y)),
                                "{name}: {line:?} is not on whole pixels"
                            );
                            lines += 1;
                            // A vertical line is at the same place in every cell.
                            if line[2].pos.y - line[0].pos.y > cell.y * 0.9 {
                                let x = line[0].pos.x - area.x;
                                let x = x - ((x / cell.x + 0.01).floor() * cell.x);
                                let first = *upright.get_or_insert(x);
                                assert!((x - first).abs() * scale < 0.02, "{name}: {x} {first}");
                            }
                        }
                    }
                    _ => {}
                }
            }
            assert!(glyphs > 700 && lines > 60, "{name}: {glyphs} {lines}");

            // The first and the last pixel of a cell belong to it.
            remote.say("\x1b[?1003h\x1b[?1006h");
            let mut events = vec![];
            let mut expected = String::new();
            for col in 0..200_u16 {
                let corner = area + vec2(f32::from(col) * cell.x, cell.y);
                let last = corner + cell - vec2(0.6, 0.6) / scale;
                for pos in [corner, last] {
                    events.push(Event::PointerMoved(pos));
                }
                expected.push_str(&format!("\x1b[<35;{};2M", col + 1));
            }
            remote.events(Modifiers::NONE, vec![Event::PointerMoved(area + cell * 3.)]);
            remote.sent();
            remote.events(Modifiers::NONE, events);
            assert_eq!(remote.sent(), expected, "{name}");

            let cursor = remote.ui.output().platform_output.ime.unwrap().rect;
            let place = area + vec2(0., 4. * cell.y);
            assert!((cursor.min - place).length() < 0.05, "{name}: {cursor:?}");
        }
    }
}
#[test]
fn wide_text_is_selected_whole() {
    let mut remote = Remote::with_step(0.01);
    remote.say("你好 日本語 한국 end");
    remote.click(0, 6, Modifiers::NONE);
    remote.click(0, 6, Modifiers::NONE);
    assert_eq!(remote.selection(), "日本語");
    remote.drag((0, 1), (0, 6), Modifiers::NONE);
    assert_eq!(remote.selection(), "你好 日");
    let shared = remote.ui.state().shared.clone();
    let mut find = find::Find::default();
    find.query = "本語 한".into();
    while find.update(&mut shared.view(), 1) {}
    assert_eq!(find.matches, [((0, 7), (0, 12))]);
}
