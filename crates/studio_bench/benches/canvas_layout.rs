//! Spec 006's scale check: how long a query result's layout on the canvas takes as it grows, at
//! 500 to 10,000 nodes, each linked to about two others, roots on a ring
//! (`graph_canvas::result_like`, the input a result's walk is laid out from, spec 061).
//!
//!     cargo bench -p studio_bench --bench canvas_layout
//!
//! Replaces `graph_canvas`'s `explore_layout_time`. The layout is plain computation, so this is
//! a plain Criterion benchmark measured with `gpui::BenchMeasurement`.

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use graph_canvas::{Spacing, result_like, walk_positions};

#[global_allocator]
static ALLOCATOR: gpui::CountingAllocator<std::alloc::System> =
    gpui::CountingAllocator::new(std::alloc::System);

fn layout_a_result(c: &mut Criterion<gpui::BenchMeasurement>) {
    let mut group = c.benchmark_group("canvas_layout");
    for count in [500, 1_000, 2_000, 4_000, 10_000] {
        let nodes = result_like(count);
        assert_eq!(walk_positions(&nodes, Spacing::EXPLORE).len(), count);
        let report = gpui::MetricReport::new();
        group.bench_with_input(BenchmarkId::new("nodes", count), &nodes, |b, nodes| {
            report.iter(b, || walk_positions(black_box(nodes), Spacing::EXPLORE));
        });
        println!("canvas_layout/nodes/{count}:");
        report.print("  ");
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .without_plots()
        .with_measurement(gpui::BenchMeasurement::from_env_or_exit());
    targets = layout_a_result
}
criterion_main!(benches);
