//! Manual before/after probe. Same renderer and TestBackend as the regression suite.
use super::*;

#[test]
#[ignore = "manual release timing; not a CI latency threshold"]
fn long_history_frame_cost() {
    const ENTRIES: usize = 2_000;
    const FRAMES: u32 = 100;
    let mut app = App::new();
    for i in 0..ENTRIES {
        app.seed_history_entry(history_message(if i % 2 == 0 {
            Message::user(format!("Inspect fixture {i}: 中文 e\u{301} 🧪"))
        } else {
            Message::Assistant(zevria_foundation::message::AssistantMessage::new(vec![
                AssistantContent::text(format!(
                    "**Fixture {i}** has a wrapped explanation with `trim()` and a path.\n\n```rust\nfn inspect(s: &str) -> bool {{ s.trim().is_empty() }}\n```"
                )),
            ]))
        }));
    }
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    let mut draw = |app: &mut App| {
        terminal.draw(|frame| app.render(frame)).unwrap();
    };
    let initial = Instant::now();
    draw(&mut app);
    let initial = initial.elapsed();
    assert_eq!(app.view_cache().rebuilds, ENTRIES);
    let steady = Instant::now();
    for _ in 0..FRAMES {
        draw(&mut app);
    }
    let steady = steady.elapsed() / FRAMES;
    let scrolling = Instant::now();
    for _ in 0..FRAMES {
        app.handle_event(key(KeyCode::Up));
        draw(&mut app);
    }
    let scrolling = scrolling.elapsed() / FRAMES;
    assert_eq!(app.view_cache().rebuilds, ENTRIES);
    let mut narrow = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let resized = Instant::now();
    narrow.draw(|frame| app.render(frame)).unwrap();
    let resized = resized.elapsed();
    assert_eq!(app.view_cache().rebuilds, ENTRIES * 2);
    eprintln!(
        "{ENTRIES} entries: initial {initial:?}, steady {steady:?}/frame, scroll {scrolling:?}/frame, resize {resized:?}; rebuilds {ENTRIES}/0/0/{ENTRIES}"
    );
}
