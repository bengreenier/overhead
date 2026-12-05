//! Performance smoke tests: UI-thread work that must not grow back into
//! stalls. Ignored by default (they want a release build); CI runs them with
//! `cargo test --release -p overhead_app -- --ignored perf_smoke`.
//!
//! The limits are generous (several times what they measure today), to catch
//! regressions, not machine noise. Run them on a quiet Mac to judge
//! performance. CI's shared runners swing 2x from run to run, so CI runs
//! them with `OVERHEAD_PERF_SLACK=10` (every limit ×10) and doesn't fail the
//! build on them: there they only catch something catastrophic and print
//! the numbers. Today's numbers are in docs/perf/plan-2026-11-26.md.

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

/// How much looser every limit is here: `OVERHEAD_PERF_SLACK` (CI sets 10),
/// else 1.
fn slack() -> f64 {
    std::env::var("OVERHEAD_PERF_SLACK")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|s| *s >= 1.0)
        .unwrap_or(1.0)
}

fn report(what: &str, took: Duration, limit: Duration) {
    let limit = limit.mul_f64(slack());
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

const ALL_JOBS: crate::meta::Jobs = crate::meta::Jobs {
    names: true,
    labels: true,
    summary: true,
    refresh: None,
};

#[test]
#[ignore]
fn perf_smoke_metadata_next_jobs() {
    // Every session has work: take the two the app has room for. Was 63 ms
    // (every job's transcript built, then all but two thrown away).
    let board = big_board(20);
    let took = time(10, || {
        let jobs = crate::meta::next_jobs(&board, &board.meta, ALL_JOBS, 2, &|_| false);
        assert_eq!(jobs.len(), 2);
    });
    report(
        "metadata: next 2 jobs, 1,024 sessions x 20 turns",
        took,
        Duration::from_millis(5),
    );
}

#[test]
#[ignore]
fn perf_smoke_metadata_nothing_to_do() {
    // Everything's named, labeled and summarized: the scan finds nothing,
    // every 2 s, forever.
    use crate::meta::Job;
    let mut board = big_board(20);
    let mut state = board.meta.clone();
    for job in crate::meta::meta_jobs(&board, &state.clone(), ALL_JOBS) {
        match job {
            Job::Title { session, turns, .. } => state.titled.push((session, turns)),
            Job::BranchName { branch, .. } => state.named_branches.push(branch),
            Job::SwarmName { swarm, .. } => state.named_swarms.push(swarm),
            Job::Labels { session, print, .. } => state.labeled_at.push((session, print)),
            Job::Summary { session, print, .. } => {
                state.summarized.push(session);
                state.summarized_at.push((session, print));
            }
        }
    }
    board.meta = state;
    let took = time(10, || {
        let jobs = crate::meta::next_jobs(&board, &board.meta, ALL_JOBS, 2, &|_| false);
        assert!(jobs.is_empty());
    });
    report(
        "metadata: nothing to do, 1,024 sessions x 20 turns",
        took,
        Duration::from_millis(5),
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
        // 91 ms before each branch was measured once; 55 ms since (96 ms
        // on CI).
        Duration::from_millis(400),
    );
}

#[test]
#[ignore]
fn perf_smoke_relayout_while_streaming() {
    // 10% of branches stream (410 of them, in ~350 sessions); about 100
    // sessions are on screen. Laying out every changed session took 33 ms
    // a frame; now off-screen ones share a 2 ms budget and catch up over
    // the next frames.
    use crate::model::{AgentUpdate, EntryKind};
    let (mut board, streaming) = stress_board(StressSpec {
        swarms: 32,
        worktrees: 4,
        sessions: 8,
        branches: 4,
        turns: 3,
        live: 0.1,
    });
    let settings = crate::settings::Settings::default();
    let config = crate::layout::LayoutConfig::default();
    let mut measure = crate::text::FixedTextMeasure { advance: 7.0 };
    let mut cache = crate::layout::SessionCache::default();
    let clusters = crate::grouping::build_clusters(&board, settings.grouping_levels());
    let _ = crate::layout::layout_with(&board, &clusters, &config, &mut measure, Some(&mut cache));
    let on_screen: std::collections::HashSet<_> =
        board.sessions.iter().take(100).map(|s| s.id).collect();
    let (mut worst, mut total, mut frames) = (Duration::ZERO, Duration::ZERO, 0u32);
    for _ in 0..80 {
        for t in &streaming {
            board.apply(AgentUpdate::Chunk {
                target: t.clone(),
                kind: EntryKind::Message,
                id: Some("s".into()),
                text: " more words".into(),
            });
        }
        let start = Instant::now();
        let budget = crate::layout::Budget {
            until: start + Duration::from_millis(2),
            urgent: on_screen.clone(),
        };
        let _ = crate::layout::layout_budgeted(
            &board,
            &clusters,
            &config,
            &mut measure,
            &mut cache,
            &budget,
        );
        let took = start.elapsed();
        worst = worst.max(took);
        total += took;
        frames += 1;
    }
    // Fair while it streams: every streaming session was laid out recently
    // (stalest first), not just the ones that come first on the board.
    let stalest = streaming
        .iter()
        .filter_map(|t| cache.staleness(t.session))
        .max()
        .unwrap();
    println!("perf_smoke: stalest streaming session: {stalest} frames behind");
    // Once streaming stops, the deferred sessions catch up in a few frames.
    let mut catch_up = 0;
    loop {
        let budget = crate::layout::Budget {
            until: Instant::now() + Duration::from_millis(2),
            urgent: on_screen.clone(),
        };
        let (_, more) = crate::layout::layout_budgeted(
            &board,
            &clusters,
            &config,
            &mut measure,
            &mut cache,
            &budget,
        );
        catch_up += 1;
        if !more {
            break;
        }
        assert!((catch_up as f64) < 100.0 * slack(), "never caught up");
    }
    println!("perf_smoke: relayout caught up in {catch_up} frames after streaming stopped");
    // Fair, measured against this machine: the budget is wall-clock time,
    // so a slower runner needs more frames both to go round every streaming
    // session and to catch up afterwards (10 and 10 on a Mac; 22 and 21,
    // then 34, on CI). A starved session would sit at all 80 streaming
    // frames while catch-up stayed short. A fixed "≤ 30" failed on a slow runner.
    assert!(
        stalest as f64 <= (catch_up + 8) as f64 * slack(),
        "a streaming session starved: {stalest} frames behind; one pass over every changed \
         session takes {catch_up}"
    );
    report(
        "relayout while 10% streams (avg), 1,024 sessions",
        total / frames,
        // ~5 ms on a Mac, ~10 ms on CI.
        Duration::from_millis(30),
    );
    report(
        "relayout while 10% streams (worst), 1,024 sessions",
        worst,
        // ~9 ms on a Mac, ~18 ms on CI.
        Duration::from_millis(60),
    );
}

#[test]
#[ignore]
fn perf_smoke_startup_load() {
    // Reading a saved 1,024-session board (one TOML file per session) back
    // in: the part of startup before the first layout (see full layout).
    // Was 480 ms parsing on one thread.
    let board = big_board(20);
    let dir = std::env::temp_dir().join(format!("overhead-perf-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = std::path::Path::new("/r");
    let path = crate::persist::board_path(&dir, repo);
    let snapshot = crate::persist::snapshot_board(&board, repo).unwrap();
    crate::persist::save_board(&path, &snapshot, &mut Default::default()).unwrap();
    let took = time(3, || {
        let loaded = crate::persist::load_board(&path, Vec::new())
            .unwrap()
            .unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len());
    });
    let _ = std::fs::remove_dir_all(&dir);
    report(
        "startup: load 1,024 sessions x 20 turns",
        took,
        // ~100 ms on a Mac, ~500 ms on CI.
        Duration::from_millis(1500),
    );
}
