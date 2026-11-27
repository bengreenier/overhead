//! Performance smoke tests: UI-thread work that must not grow back into
//! stalls. Ignored by default (they want a release build); CI runs them with
//! `cargo test --release -p overhead_app -- --ignored perf_smoke`.
//!
//! The limits are generous (several times what they measure today), to catch
//! regressions, not machine noise. Today's numbers are in
//! docs/perf/plan-2026-11-26.md.

use std::time::{Duration, Instant};

use crate::mock::{StressSpec, stress_board};

/// A 1,024-session board (4,096 branches) with `turns` turns per branch.
fn big_board(turns: usize) -> crate::model::Board {
    stress_board(StressSpec {
        swarms: 32,
        worktrees: 4,
        sessions: 8,
        branches: 4,
        turns,
        live: 0.0,
    })
    .0
}

/// Average time of `f` over `n` runs.
fn time(n: u32, mut f: impl FnMut()) -> Duration {
    let start = Instant::now();
    for _ in 0..n {
        f();
    }
    start.elapsed() / n
}

fn report(what: &str, took: Duration, limit: Duration) {
    println!(
        "perf_smoke: {what}: {:.2} ms (limit {:.0} ms)",
        took.as_secs_f64() * 1e3,
        limit.as_secs_f64() * 1e3
    );
    assert!(
        took <= limit,
        "{what} took {took:?}, over its limit of {limit:?}"
    );
}

#[test]
#[ignore]
fn perf_smoke_save_on_the_ui_thread() {
    use crate::model::{AgentUpdate, EntryKind};
    let mut board = big_board(20);
    let repo = std::path::Path::new("/r");
    let mut saved = crate::persist::SavedRevisions::new();
    let _ = crate::persist::changes_since(&board, repo, &mut saved);
    // One branch streams; a save takes what changed (serializing happens off
    // the UI thread). Was 154 ms: every session serialized every save.
    let target = board.active_target(board.sessions[0].id).unwrap();
    let took = time(10, || {
        board.apply(AgentUpdate::Chunk {
            target: target.clone(),
            kind: EntryKind::Message,
            id: Some("m".into()),
            text: "more".into(),
        });
        let changes = crate::persist::changes_since(&board, repo, &mut saved);
        assert_eq!(changes.changed(), 1);
    });
    report(
        "save on the UI thread, 1,024 sessions x 20 turns, one changed",
        took,
        Duration::from_millis(10),
    );
}

#[test]
#[ignore]
fn perf_smoke_metadata_scan() {
    let board = big_board(20);
    let jobs = crate::meta::Jobs {
        names: true,
        labels: true,
        summary: true,
    };
    let took = time(3, || {
        let _ = crate::meta::meta_jobs(&board, &board.meta, jobs);
    });
    report(
        "metadata scan, 1,024 sessions x 20 turns",
        took,
        Duration::from_millis(200),
    );
}

#[test]
#[ignore]
fn perf_smoke_full_layout() {
    let board = big_board(3);
    let settings = crate::settings::Settings::default();
    let clusters = crate::grouping::build_clusters(&board, settings.grouping_levels());
    let config = crate::layout::LayoutConfig::default();
    let mut measure = crate::text::FixedTextMeasure { advance: 7.0 };
    let took = time(3, || {
        let _ = crate::layout::layout_with(&board, &clusters, &config, &mut measure, None);
    });
    report(
        "full layout, 1,024 sessions",
        took,
        Duration::from_millis(500),
    );
}
