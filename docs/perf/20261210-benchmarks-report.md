# Benchmarks report, 2026-12-10

The first run of `studio_bench` (`#[gpui::bench]` and Criterion, `docs/drawing.md`
"Benchmarks"), which replaces the four timed `#[ignore]` tests named below. Rerun any row with
`cargo bench -p studio_bench --profile release-fast --bench <name>`.

## Machine and build

- Linux 4.19 under gVisor, 32 cores, no GPU: the headless renderer is wgpu on lavapipe, so a frame's
  GPU work is done on the CPU. Hardware counters are not available here (`perf_event_open`:
  "No such device"), so wall time, allocations and `getrusage` figures only.
- `--profile release-fast`, Zed v1.27.0, Rust 1.98.1. One benchmark process at a time.
- Criterion: 10 samples, 1 s warm-up, 3 s measurement (5 s for `review_fold`). Times are
  Criterion's estimate and its interval per iteration.

## Results

| Benchmark | Input | Time per iteration | Allocations per iteration |
|---|---|---|---|
| `type_table_frame` | 5 columns | 16.4 ms [15.8, 17.1] | 8.3 K |
| `type_table_frame` | 20 columns | 23.3 ms [22.1, 25.1] | 12.4 K |
| `type_table_frame` | 60 columns | 22.6 ms [21.7, 24.3] | 12.6 K |
| `review_fold` | 50,000 changes, 15,000 entities | 93.8 ms [91.6, 95.6] | not counted (batched) |
| `canvas_layout` | 1,000 nodes | 0.73 ms [0.73, 0.73] | 4.6 K |
| `canvas_layout` | 2,000 nodes | 2.11 ms [2.10, 2.12] | 9.8 K |
| `canvas_layout` | 4,000 nodes | 7.05 ms [6.99, 7.11] | 20.6 K |
| `canvas_layout` | 10,000 nodes | 38.3 ms [37.7, 38.8] | 54.9 K |
| `query_analysis` | analysis, 500 lines | 2.01 ms [1.99, 2.03] | 12.6 K |
| `query_analysis` | completion, 500 lines | 0.10 ms [0.04, 0.28] | 162 |

`type_table_frame`'s GPUI report, window draw (dirty to drawn) p50: 3.5 ms at 5 columns, 5.9 ms at
20 and 60. 20 and 60 columns cost the same because both are wider than the 1920 × 1080 window and
the grid draws only the columns in view. An iteration is longer than its draw because it also
presents the frame, which lavapipe rasterizes on the CPU.

## What changed from the instruments

- `type_table`'s `instrument_a_frame_of_a_full_table` timed `cx.notify()` frames under the test
  scheduler, with GPUI's test text system and no renderer. The benchmark shapes text with the
  platform, loads Studio's themes and fonts as the app does, and draws and presents every frame.
  Its numbers are not comparable with the instrument's.
- `graph_store`'s `fold_instrument`, `graph_canvas`'s `explore_layout_time` and `query_editor`'s
  `analysis_time_on_a_500_line_source` measured the same work as the benchmarks, once each; the
  benchmarks add Criterion's samples, intervals and allocation counts.
- Not ported yet: `review`'s `big_outline_instrument` and `big_branch_instrument`. They reach the
  review view's private types and a session with a branch's changes, a larger seam.
