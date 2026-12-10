//! A frame of a full type table while its grid replays from its cache, as in every frame an
//! animation, a hover or a keystroke elsewhere in the window draws: GPUI builds the whole scene
//! each frame, and a cached view's quads and lines go back into its draw order. 200 rows read
//! from a recorded server into a 1920 × 1080 window, at 5, 20 and 60 columns: 20 and 60 are wider
//! than the window, so the grid draws only the columns in view (`docs/drawing.md`).
//!
//!     cargo bench -p studio_bench --bench type_table_frame
//!
//! Replaces `type_table`'s `instrument_a_frame_of_a_full_table`, which timed the same loop under
//! the test scheduler with test doubles for text and drawing. Here text is shaped by the platform
//! and each frame is drawn by the headless renderer (Metal on macOS, wgpu on Linux).

use std::time::Duration;

use gpui::{BenchAppContext, WeakEntity};
use serde_json::{Value, json};
use type_table::TypeTable;

const ROWS: usize = 200;

#[gpui::bench(
    inputs = [5, 20, 60],
    input_name = "columns",
    group = "type_table_full_frame",
    fps = 120
)]
fn full_table_frame(columns: &usize, cx: &mut BenchAppContext) {
    let columns = *columns;
    let properties: String = (0..columns)
        .map(|c| format!("  p{c:02}: String\n"))
        .collect();
    let schema = format!("node Wide {{\n  slug: String @key\n{properties}}}\n");
    let rows: Vec<Value> = (0..ROWS)
        .map(|i| {
            let mut node = serde_json::Map::new();
            node.insert("@id".into(), format!("w{i}").into());
            node.insert("slug".into(), format!("wide-{i:06}").into());
            for c in 0..columns {
                node.insert(format!("p{c:02}"), format!("value {i}·{c}").into());
            }
            json!({ "n": node })
        })
        .collect();

    cx.update(studio_bench::init);
    let session = cx.update(|cx| studio_bench::session(&schema, Value::Array(rows), cx));
    let mut window = cx.add_empty_window();
    let table = window.update(|window, cx| {
        window.replace_root(cx, |window, cx| {
            TypeTable::new(
                WeakEntity::new_invalid(),
                session,
                "Wide".into(),
                None,
                window,
                cx,
            )
        })
    });
    // The schema, the page and the counts arrive before anything is measured.
    let loaded = |cx: &BenchAppContext| cx.read(|cx| table.read(cx).rows_loaded());
    for _ in 0..1_000 {
        if loaded(cx) == ROWS {
            break;
        }
        cx.run_until_idle();
        std::thread::yield_now();
    }
    assert_eq!(
        loaded(cx),
        ROWS,
        "the table read every row before the frames"
    );

    cx.bench_renderer(table.clone(), |_, _, cx| cx.notify());

    assert_eq!(loaded(cx), ROWS, "the frames kept every row");
}

gpui::bench_group! {
    name = benches;
    config = criterion::Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .without_plots();
    targets = full_table_frame
}
gpui::bench_main!(benches);
