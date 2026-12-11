//! Spike S4's budget: diagnostics under 100 ms after typing stops in a 500-line source. The query
//! editor's analysis of 63 declarations against the development schema, and a completion at the
//! end of the source, as each key in an open menu asks for one.
//!
//!     cargo bench -p studio_bench --bench query_analysis
//!
//! Replaces `query_editor`'s `analysis_time_on_a_500_line_source`. Plain computation, so a plain
//! Criterion benchmark measured with `gpui::BenchMeasurement`.

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use gq_language::SchemaModel;
use query_editor::Analysis;

#[global_allocator]
static ALLOCATOR: gpui::CountingAllocator<std::alloc::System> =
    gpui::CountingAllocator::new(std::alloc::System);

const DEV_SCHEMA: &str = include_str!("../../../dev/cluster/knowledge.pg");

fn source() -> String {
    let one = "query q{n}($slug: String) {\n  match {\n    $p: Person { slug: $slug }\n    $p worksAt $c\n  }\n  return { $p.name, $c.name }\n  limit 10\n}\n";
    (0..63)
        .map(|n| one.replace("{n}", &n.to_string()))
        .collect()
}

fn analyse_a_500_line_source(c: &mut Criterion<gpui::BenchMeasurement>) {
    let schema = SchemaModel::parse(DEV_SCHEMA).expect("the development schema parses");
    let text = source();
    assert!(text.lines().count() >= 500);
    let analysis = Analysis::new(&schema, text.clone());
    assert!(analysis.problems.is_empty());
    assert_eq!(analysis.queries.len(), 63);
    let at = text.rfind("$c.name").expect("the last return") + 3;
    assert!(!gq_language::completions(&schema, &text, at).1.is_empty());

    let mut group = c.benchmark_group("query_analysis");
    let report = gpui::MetricReport::new();
    group.bench_function("analysis/500_lines", |b| {
        report.iter(b, || {
            Analysis::new(black_box(&schema), black_box(text.clone()))
        });
    });
    println!("query_analysis/analysis/500_lines:");
    report.print("  ");
    let report = gpui::MetricReport::new();
    group.bench_function("completion/500_lines", |b| {
        report.iter(b, || {
            gq_language::completions(black_box(&schema), black_box(&text), black_box(at))
        });
    });
    println!("query_analysis/completion/500_lines:");
    report.print("  ");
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
    targets = analyse_a_500_line_source
}
criterion_main!(benches);
