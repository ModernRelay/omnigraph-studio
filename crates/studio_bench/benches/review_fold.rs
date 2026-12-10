//! Spec 008's budget: folding a capped review's changes stays under a second off the main
//! thread. 20 commits of `REVIEW_CHANGE_CAP / 20` node updates each, half the entities changed
//! twice, so the fold merges as well as inserts.
//!
//!     cargo bench -p studio_bench --bench review_fold
//!
//! Replaces `graph_store`'s `fold_instrument`. The fold is plain computation, so this is a plain
//! Criterion benchmark measured with `gpui::BenchMeasurement` (`BENCH_MEASUREMENT` picks what
//! Criterion analyzes; allocations come from `gpui::CountingAllocator`).

use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use graph_client::api::{
    ChangeBlockOutput, ChangeCauseOutput, ChangeImageOutput, ChangeOp, ChangeTypeOutput,
    EntityChangeOutput, EntityKind,
};
use graph_store::{ChangeFold, REVIEW_CHANGE_CAP};
use serde_json::{Value, json};

#[global_allocator]
static ALLOCATOR: gpui::CountingAllocator<std::alloc::System> =
    gpui::CountingAllocator::new(std::alloc::System);

fn capped_review() -> Vec<ChangeBlockOutput> {
    let image = |properties: Value| {
        Some(ChangeImageOutput {
            properties: properties.as_object().cloned().unwrap_or_default(),
            endpoints: None,
        })
    };
    (0..20)
        .map(|commit| ChangeBlockOutput {
            cause: ChangeCauseOutput {
                graph_commit_id: format!("c{commit}"),
                authored_branch: "feature".into(),
                authored_at: 0,
                parent_commit_id: None,
                merged_parent_commit_id: None,
                actor_id: Some("act-dev".into()),
            },
            changes: (0..REVIEW_CHANGE_CAP / 20)
                .map(|i| {
                    let id = format!("p{}", (commit * 1_000 + i) % 15_000);
                    EntityChangeOutput {
                        kind: EntityKind::Node,
                        entity_type: ChangeTypeOutput {
                            id: "t-Person".into(),
                            name: "Person".into(),
                        },
                        id: id.clone(),
                        op: ChangeOp::Update,
                        before: image(json!({"slug": id, "title": "A", "name": "N", "tags": ["x"]})),
                        after: image(
                            json!({"slug": id, "title": format!("T{commit}"), "name": "N", "tags": ["y"]}),
                        ),
                    }
                })
                .collect(),
        })
        .collect()
}

fn fold_a_capped_review(c: &mut Criterion<gpui::BenchMeasurement>) {
    let blocks = capped_review();
    let mut group = c.benchmark_group("review_fold");
    group.bench_function("capped_review", |b| {
        b.iter_batched(
            || blocks.clone(),
            |blocks| {
                let mut fold = ChangeFold::new();
                for block in blocks {
                    fold.add_block_capped(block, REVIEW_CHANGE_CAP);
                }
                fold.finish()
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();

    // What the fold made, checked outside the measurement.
    let mut fold = ChangeFold::new();
    for block in blocks {
        fold.add_block_capped(block, REVIEW_CHANGE_CAP);
    }
    let folded = fold.finish();
    assert_eq!(folded.raw_changes, REVIEW_CHANGE_CAP);
    assert_eq!(folded.changes.len(), 15_000);
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(5))
        .without_plots()
        .with_measurement(gpui::BenchMeasurement::from_env_or_exit());
    targets = fold_a_capped_review
}
criterion_main!(benches);
