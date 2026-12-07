//! Turning a flat list of sessions into nested clusters.
//!
//! Grouping is driven by an ordered list of [`GroupKey`]s, one per nesting
//! level. `[Swarm, Worktree]` gives "swarms containing worktrees containing
//! sessions"; `[Worktree]` gives a flat list of worktrees; `[]` puts every
//! session directly on the canvas. Adding a new way to slice sessions means
//! adding a variant to `GroupKey` and a match arm in `ClusterKey::of`.

/// Sessions outside any swarm, where a list names them ("No swarm" read
/// like an error, "Unsorted" like a chore). On the canvas their group says
/// what's in it: see [`standalone_title`].
pub const OUTSIDE_SWARMS: &str = "standalone";

/// The heading over sessions outside any swarm: "Standalone agents",
/// "Standalone terminals", or "Standalone sessions" when there are both.
pub fn standalone_title(board: &Board, cluster: &Cluster) -> String {
    let mut ids = Vec::new();
    cluster.collect_sessions(&mut ids);
    let kinds: std::collections::HashSet<SessionKind> = ids
        .iter()
        .filter_map(|id| board.session(*id).map(Session::kind))
        .collect();
    match (
        kinds.contains(&SessionKind::Agent),
        kinds.contains(&SessionKind::Terminal),
    ) {
        (true, false) => "Standalone agents",
        (false, true) => "Standalone terminals",
        _ => "Standalone sessions",
    }
    .into()
}

use crate::model::{Board, Session, SessionId, SessionKind, Status, SwarmId, WorktreeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Swarm,
    Worktree,
    Kind,
    Status,
}

/// The concrete value a session has for a given [`GroupKey`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ClusterKey {
    Swarm(Option<SwarmId>),
    Worktree(Option<WorktreeId>),
    Kind(SessionKind),
    Status(Status),
}

impl ClusterKey {
    pub fn of(key: GroupKey, session: &Session) -> Self {
        match key {
            GroupKey::Swarm => ClusterKey::Swarm(session.swarm),
            GroupKey::Worktree => ClusterKey::Worktree(session.worktree),
            GroupKey::Kind => ClusterKey::Kind(session.kind()),
            GroupKey::Status => ClusterKey::Status(session.status),
        }
    }

    pub fn title(self, board: &Board) -> String {
        match self {
            ClusterKey::Swarm(Some(id)) => board
                .swarm(id)
                .map_or_else(|| id.to_string(), |s| s.name.clone()),
            // What's in it decides ("Standalone agents"): layout uses
            // `standalone_title`, which can see the sessions.
            ClusterKey::Swarm(None) => "Standalone sessions".into(),
            ClusterKey::Worktree(Some(id)) => board.worktree(id).map_or_else(
                || id.to_string(),
                |w| {
                    if board.worktree_missing(id) {
                        format!("{} (gone)", w.branch)
                    } else {
                        w.branch.clone()
                    }
                },
            ),
            ClusterKey::Worktree(None) => "No worktree".into(),
            ClusterKey::Kind(kind) => kind.label().into(),
            ClusterKey::Status(status) => status.label().into(),
        }
    }

    pub fn subtitle(self, board: &Board) -> Option<String> {
        match self {
            ClusterKey::Swarm(Some(id)) => board.swarm(id).map(|s| s.goal.clone()),
            ClusterKey::Worktree(Some(id)) => board
                .worktree(id)
                .map(|w| crate::repo::display_path(&w.path)),
            _ => None,
        }
    }
}

/// A node in the cluster tree. The root has `key == None`.
#[derive(Clone, Debug, Default)]
pub struct Cluster {
    pub key: Option<ClusterKey>,
    pub children: Vec<Cluster>,
    pub sessions: Vec<SessionId>,
}

impl Cluster {
    /// Every session under this cluster, depth-first.
    pub fn collect_sessions(&self, out: &mut Vec<SessionId>) {
        out.extend(&self.sessions);
        for child in &self.children {
            child.collect_sessions(out);
        }
    }

    /// Depth-first count of sessions under this cluster.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
            + self
                .children
                .iter()
                .map(Cluster::session_count)
                .sum::<usize>()
    }
}

/// Build the cluster tree for `board` using `levels` as the nesting order.
/// Cluster order follows first appearance in `board.sessions`, so the mock (or
/// a future persisted order) controls layout stability.
///
/// Swarms with no sessions yet still get a (root-level) cluster, whatever the
/// grouping: a swarm is where its loop lives, so it must be visible and
/// startable before its first iteration exists.
pub fn build_clusters(board: &Board, levels: &[GroupKey]) -> Cluster {
    let sessions: Vec<&Session> = board.sessions.iter().collect();
    let mut root = Cluster::default();
    fill(&mut root, &sessions, levels);
    for swarm in &board.swarms {
        if !board.sessions.iter().any(|s| s.swarm == Some(swarm.id)) {
            root.children.push(Cluster {
                key: Some(ClusterKey::Swarm(Some(swarm.id))),
                ..Default::default()
            });
        }
    }
    root
}

fn fill(cluster: &mut Cluster, sessions: &[&Session], levels: &[GroupKey]) {
    let Some((&level, rest)) = levels.split_first() else {
        // Pinned sessions first, each side keeping the board's order. Only
        // here, at the innermost group: pinning one doesn't pull its whole
        // swarm to the top of the canvas.
        let pinned = sessions.iter().filter(|s| s.pinned);
        let rest = sessions.iter().filter(|s| !s.pinned);
        cluster.sessions = pinned.chain(rest).map(|s| s.id).collect();
        return;
    };

    let mut buckets: Vec<(ClusterKey, Vec<&Session>)> = Vec::new();
    for session in sessions {
        let key = ClusterKey::of(level, session);
        match buckets.iter_mut().find(|(k, _)| *k == key) {
            Some((_, bucket)) => bucket.push(session),
            None => buckets.push((key, vec![session])),
        }
    }

    for (key, bucket) in buckets {
        let mut child = Cluster {
            key: Some(key),
            ..Default::default()
        };
        fill(&mut child, &bucket, rest);
        cluster.children.push(child);
    }
}

#[cfg(test)]
mod empty_swarm_tests {
    use super::*;

    #[test]
    fn sessions_outside_swarms_are_named_by_what_they_are() {
        use crate::model::Placement;
        let title = |board: &Board| {
            let root = build_clusters(board, &[GroupKey::Swarm]);
            let lone = root
                .children
                .iter()
                .find(|c| c.key == Some(ClusterKey::Swarm(None)))
                .expect("a group for sessions outside swarms");
            standalone_title(board, lone)
        };
        let mut board = Board::default();
        board.create_agent_session(Placement::default(), "hi", "m");
        assert_eq!(title(&board), "Standalone agents");
        board.create_terminal_session(Placement::default(), "zsh".into());
        assert_eq!(title(&board), "Standalone sessions");
        let mut terminals = Board::default();
        terminals.create_terminal_session(Placement::default(), "zsh".into());
        assert_eq!(title(&terminals), "Standalone terminals");
    }

    #[test]
    fn swarms_without_sessions_still_get_a_cluster() {
        let mut board = Board::default();
        let empty = board.create_swarm("new");
        for levels in [
            vec![GroupKey::Swarm, GroupKey::Worktree],
            vec![GroupKey::Worktree],
            vec![],
        ] {
            let root = build_clusters(&board, &levels);
            assert!(
                root.children.iter().any(
                    |c| c.key == Some(ClusterKey::Swarm(Some(empty))) && c.session_count() == 0
                ),
                "{levels:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock;

    #[test]
    fn pinned_sessions_lead_their_group_without_moving_groups() {
        let mut board = crate::mock::board();
        let levels = [GroupKey::Swarm, GroupKey::Worktree];
        fn leaves(c: &Cluster, out: &mut Vec<Vec<crate::model::SessionId>>) {
            if c.children.is_empty() {
                out.push(c.sessions.clone());
            }
            for child in &c.children {
                leaves(child, out);
            }
        }
        let keys = |b: &Board| {
            build_clusters(b, &levels)
                .children
                .iter()
                .map(|c| c.key)
                .collect::<Vec<_>>()
        };
        let before_keys = keys(&board);
        let mut groups = Vec::new();
        leaves(&build_clusters(&board, &levels), &mut groups);
        let group = groups
            .iter()
            .find(|g| g.len() >= 2)
            .expect("a group of two")
            .clone();
        let last = *group.last().unwrap();
        assert_eq!(board.toggle_pin(last), Some(true));
        let mut after = Vec::new();
        leaves(&build_clusters(&board, &levels), &mut after);
        let moved = after.iter().find(|g| g.contains(&last)).unwrap();
        assert_eq!(moved[0], last, "pinned first");
        assert_eq!(moved.len(), group.len());
        assert_eq!(keys(&board), before_keys, "groups keep their order");
        assert_eq!(board.toggle_pin(last), Some(false));
    }

    #[test]
    fn swarm_then_worktree_nests_two_levels() {
        let board = mock::board();
        let root = build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]);
        assert!(root.sessions.is_empty());
        assert_eq!(root.session_count(), board.sessions.len());
        for swarm in &root.children {
            assert!(matches!(swarm.key, Some(ClusterKey::Swarm(_))));
            assert!(swarm.sessions.is_empty());
            for wt in &swarm.children {
                assert!(matches!(wt.key, Some(ClusterKey::Worktree(_))));
                assert!(wt.children.is_empty());
                assert!(!wt.sessions.is_empty());
            }
        }
    }

    #[test]
    fn no_levels_is_flat() {
        let board = mock::board();
        let root = build_clusters(&board, &[]);
        assert!(root.children.is_empty());
        assert_eq!(root.sessions.len(), board.sessions.len());
    }
}
