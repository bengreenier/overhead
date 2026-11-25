//! Turning a flat list of sessions into nested clusters.
//!
//! Grouping is driven by an ordered list of [`GroupKey`]s, one per nesting
//! level. `[Swarm, Worktree]` gives "swarms containing worktrees containing
//! sessions"; `[Worktree]` gives a flat list of worktrees; `[]` puts every
//! session directly on the canvas. Adding a new way to slice sessions means
//! adding a variant to `GroupKey` and a match arm in `ClusterKey::of`.

use crate::model::{Board, Session, SessionId, SessionKind, Status, SwarmId, WorktreeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Swarm,
    Worktree,
    Kind,
    Status,
}

impl GroupKey {
    pub fn label(self) -> &'static str {
        match self {
            GroupKey::Swarm => "Swarm",
            GroupKey::Worktree => "Worktree",
            GroupKey::Kind => "Kind",
            GroupKey::Status => "Status",
        }
    }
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

    pub fn group(self) -> GroupKey {
        match self {
            ClusterKey::Swarm(_) => GroupKey::Swarm,
            ClusterKey::Worktree(_) => GroupKey::Worktree,
            ClusterKey::Kind(_) => GroupKey::Kind,
            ClusterKey::Status(_) => GroupKey::Status,
        }
    }

    pub fn title(self, board: &Board) -> String {
        match self {
            ClusterKey::Swarm(Some(id)) => board
                .swarm(id)
                .map_or_else(|| id.to_string(), |s| s.name.clone()),
            ClusterKey::Swarm(None) => "No swarm".into(),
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
        cluster.sessions = sessions.iter().map(|s| s.id).collect();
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
    fn swarm_then_worktree_nests_two_levels() {
        let board = mock::board();
        let root = build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]);
        assert!(root.sessions.is_empty());
        assert_eq!(root.session_count(), board.sessions.len());
        for swarm in &root.children {
            assert_eq!(swarm.key.unwrap().group(), GroupKey::Swarm);
            assert!(swarm.sessions.is_empty());
            for wt in &swarm.children {
                assert_eq!(wt.key.unwrap().group(), GroupKey::Worktree);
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
