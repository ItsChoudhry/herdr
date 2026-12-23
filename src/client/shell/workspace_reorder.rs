use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkspaceReorderState {
    pub(super) source_workspace_id: String,
    held_group_key: Option<String>,
    pub(super) original_slot: usize,
    pub(super) preview_slot: usize,
    pub(super) reveal: bool,
}

pub(super) fn grouped_worktree_keys(snapshot: &ClientShellSnapshot) -> HashSet<&str> {
    let mut members = HashMap::<&str, (bool, bool)>::new();
    for workspace in &snapshot.workspaces {
        if let Some(worktree) = &workspace.worktree {
            let entry = members
                .entry(worktree.key.as_str())
                .or_insert((false, false));
            if worktree.is_linked_worktree {
                entry.0 = true;
            } else {
                entry.1 = true;
            }
        }
    }
    members
        .into_iter()
        .filter_map(|(key, (has_linked, has_parent))| (has_linked && has_parent).then_some(key))
        .collect()
}

fn first_group_parent<'a>(snapshot: &'a ClientShellSnapshot, key: &str) -> Option<&'a str> {
    snapshot
        .workspaces
        .iter()
        .find(|candidate| {
            candidate
                .worktree
                .as_ref()
                .is_some_and(|wt| !wt.is_linked_worktree && wt.key == key)
        })
        .map(|ws| ws.workspace_id.as_str())
}

fn slot_roots_with<'a>(snapshot: &'a ClientShellSnapshot, grouped: &HashSet<&str>) -> Vec<&'a str> {
    let mut emitted = HashSet::<&str>::new();
    let mut roots = Vec::new();
    for workspace in &snapshot.workspaces {
        let Some(worktree) = workspace
            .worktree
            .as_ref()
            .filter(|worktree| grouped.contains(worktree.key.as_str()))
        else {
            roots.push(workspace.workspace_id.as_str());
            continue;
        };
        if emitted.insert(worktree.key.as_str()) {
            if let Some(parent_id) = first_group_parent(snapshot, &worktree.key) {
                roots.push(parent_id);
            }
        }
    }
    roots
}

fn slot_roots(snapshot: &ClientShellSnapshot) -> Vec<&str> {
    slot_roots_with(snapshot, &grouped_worktree_keys(snapshot))
}

impl WorkspaceReorderState {
    pub(super) fn start(snapshot: &ClientShellSnapshot, workspace_id: &str) -> Option<Self> {
        let workspace = snapshot
            .workspaces
            .iter()
            .find(|ws| ws.workspace_id == workspace_id)?;
        let grouped = grouped_worktree_keys(snapshot);
        let (root_id, held_group_key) = match workspace.worktree.as_ref() {
            Some(worktree) if grouped.contains(worktree.key.as_str()) => (
                first_group_parent(snapshot, &worktree.key)?,
                Some(worktree.key.clone()),
            ),
            Some(worktree) if worktree.is_linked_worktree => return None,
            _ => (workspace.workspace_id.as_str(), None),
        };
        let slots = slot_roots_with(snapshot, &grouped);
        if slots.len() < 2 {
            return None;
        }
        let original_slot = slots.iter().position(|id| *id == root_id)?;
        Some(Self {
            source_workspace_id: root_id.to_owned(),
            held_group_key,
            original_slot,
            preview_slot: original_slot,
            reveal: true,
        })
    }

    pub(super) fn step(&mut self, snapshot: &ClientShellSnapshot, delta: isize) -> bool {
        self.jump_to_slot(snapshot, self.preview_slot.saturating_add_signed(delta))
    }

    pub(super) fn jump_to_slot(
        &mut self,
        snapshot: &ClientShellSnapshot,
        target_slot: usize,
    ) -> bool {
        let slots = slot_roots(snapshot);
        if slots.len() < 2 {
            return false;
        }
        let next = target_slot.min(slots.len() - 1);
        if next == self.preview_slot {
            return false;
        }
        self.preview_slot = next;
        self.reveal = true;
        true
    }

    pub(super) fn reconcile(&mut self, snapshot: &ClientShellSnapshot) -> bool {
        let grouped = grouped_worktree_keys(snapshot);
        let slots = slot_roots_with(snapshot, &grouped);
        if slots.len() < 2 {
            return false;
        }
        let Some(original_slot) = slots.iter().position(|id| *id == self.source_workspace_id)
        else {
            return false;
        };
        self.held_group_key = snapshot
            .workspaces
            .iter()
            .find(|ws| ws.workspace_id == self.source_workspace_id)
            .and_then(|ws| ws.worktree.as_ref())
            .filter(|wt| grouped.contains(wt.key.as_str()))
            .map(|wt| wt.key.clone());
        self.original_slot = original_slot;
        self.preview_slot = self.preview_slot.min(slots.len() - 1);
        true
    }

    pub(super) fn apply_preview_entries(
        &self,
        snapshot: &ClientShellSnapshot,
        entries: &mut [WorkspaceEntry],
    ) {
        if self.preview_slot == self.original_slot || entries.is_empty() {
            return;
        }
        let grouped = grouped_worktree_keys(snapshot);
        let mut spans: Vec<std::ops::Range<usize>> = Vec::new();
        let mut current_key: Option<&str> = None;
        for (index, entry) in entries.iter().enumerate() {
            let key = snapshot
                .workspaces
                .get(entry.index)
                .and_then(|ws| ws.worktree.as_ref())
                .map(|wt| wt.key.as_str())
                .filter(|key| grouped.contains(key));
            let same_group = entry.indented || (key.is_some() && key == current_key);
            if same_group {
                if let Some(last) = spans.last_mut() {
                    last.end = index + 1;
                    continue;
                }
            }
            current_key = key;
            spans.push(index..index + 1);
        }
        let Some(source_slot) = spans.iter().position(|span| {
            entries[span.clone()].iter().any(|entry| {
                snapshot
                    .workspaces
                    .get(entry.index)
                    .is_some_and(|ws| ws.workspace_id == self.source_workspace_id)
            })
        }) else {
            return;
        };
        let target_slot = self.preview_slot.min(spans.len() - 1);
        if target_slot == source_slot {
            return;
        }
        let src = spans[source_slot].clone();
        if target_slot < source_slot {
            let dst = spans[target_slot].start;
            entries[dst..src.end].rotate_right(src.len());
        } else {
            let dst = spans[target_slot].end;
            entries[src.start..dst].rotate_left(src.len());
        }
    }

    pub(super) fn holds_workspace(&self, workspace: &ClientShellWorkspace) -> bool {
        workspace.workspace_id == self.source_workspace_id
            || self
                .held_group_key
                .as_deref()
                .is_some_and(|key| workspace.worktree.as_ref().is_some_and(|wt| wt.key == key))
    }

    pub(super) fn commit_method(
        &self,
        snapshot: &ClientShellSnapshot,
    ) -> Option<crate::api::schema::Method> {
        if self.preview_slot == self.original_slot {
            return None;
        }
        let remaining = slot_roots(snapshot)
            .into_iter()
            .filter(|id| *id != self.source_workspace_id)
            .collect::<Vec<_>>();
        let before_workspace_id = remaining.get(self.preview_slot).copied();
        plan_workspace_move_before(snapshot, &self.source_workspace_id, before_workspace_id)
    }
}

pub(super) fn plan_workspace_move_before(
    snapshot: &ClientShellSnapshot,
    source_workspace_id: &str,
    before_workspace_id: Option<&str>,
) -> Option<crate::api::schema::Method> {
    let source = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == source_workspace_id)?;
    if source
        .worktree
        .as_ref()
        .is_some_and(|worktree| worktree.is_linked_worktree)
        || before_workspace_id == Some(source_workspace_id)
    {
        return None;
    }
    let grouped = grouped_worktree_keys(snapshot);
    let roots = snapshot
        .workspaces
        .iter()
        .filter(|workspace| {
            !workspace.worktree.as_ref().is_some_and(|worktree| {
                worktree.is_linked_worktree && grouped.contains(worktree.key.as_str())
            })
        })
        .collect::<Vec<_>>();
    let source_position = roots
        .iter()
        .position(|workspace| workspace.workspace_id == source_workspace_id)?;
    let remaining = roots
        .iter()
        .copied()
        .filter(|workspace| workspace.workspace_id != source_workspace_id)
        .collect::<Vec<_>>();
    let insert_position = match before_workspace_id {
        Some(target) => remaining
            .iter()
            .position(|workspace| workspace.workspace_id == target)?,
        None => remaining.len(),
    };
    if source.worktree.is_none() && insert_position == source_position {
        return None;
    }

    if let Some(worktree) = source.worktree.as_ref() {
        let workspace_ids = std::iter::once(source.workspace_id.clone())
            .chain(
                snapshot
                    .workspaces
                    .iter()
                    .filter(|workspace| workspace.workspace_id != source.workspace_id)
                    .filter(|workspace| {
                        workspace
                            .worktree
                            .as_ref()
                            .is_some_and(|candidate| candidate.key == worktree.key)
                    })
                    .map(|workspace| workspace.workspace_id.clone()),
            )
            .collect::<Vec<_>>();
        if before_workspace_id.is_some_and(|target| workspace_ids.iter().any(|id| id == target)) {
            return None;
        }
        Some(crate::api::schema::Method::WorkspaceMoveBlock(
            crate::api::schema::WorkspaceMoveBlockParams {
                workspace_ids,
                before_workspace_id: before_workspace_id.map(str::to_owned),
            },
        ))
    } else {
        let insert_index = before_workspace_id
            .and_then(|target| {
                snapshot
                    .workspaces
                    .iter()
                    .position(|workspace| workspace.workspace_id == target)
            })
            .unwrap_or(snapshot.workspaces.len());
        Some(crate::api::schema::Method::WorkspaceMove(
            crate::api::schema::WorkspaceMoveParams {
                workspace_id: source.workspace_id.clone(),
                insert_index,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{Method, WorkspaceMoveBlockParams, WorkspaceMoveParams};
    use crate::protocol::ClientShellWorktree;

    fn make_workspace(
        id: &str,
        number: usize,
        focused: bool,
        worktree: Option<(&str, bool)>,
    ) -> ClientShellWorkspace {
        let mut ws = super::super::tests::snapshot().workspaces.remove(0);
        ws.workspace_id = id.to_owned();
        ws.active_tab_id = format!("tab_{id}");
        ws.number = number;
        ws.label = id.to_owned();
        ws.focused = focused;
        ws.worktree = worktree.map(|(key, is_linked)| ClientShellWorktree {
            key: key.to_owned(),
            label: key.to_owned(),
            is_linked_worktree: is_linked,
        });
        ws
    }

    fn snapshot_with_workspaces(workspaces: Vec<ClientShellWorkspace>) -> ClientShellSnapshot {
        let mut snap = super::super::tests::snapshot();
        snap.focused_workspace_id = workspaces
            .iter()
            .find(|ws| ws.focused)
            .map(|ws| ws.workspace_id.clone());
        snap.workspaces = workspaces;
        snap.tabs.clear();
        snap.panes.clear();
        snap
    }

    fn standalone_snapshot(ids: &[&str]) -> ClientShellSnapshot {
        snapshot_with_workspaces(
            ids.iter()
                .enumerate()
                .map(|(idx, id)| make_workspace(id, idx + 1, idx == 0, None))
                .collect(),
        )
    }

    #[test]
    fn start_resolves_worktree_roots_and_rejects_unmovable_targets() {
        let single_group = snapshot_with_workspaces(vec![
            make_workspace("ws_parent", 1, true, Some(("repo", false))),
            make_workspace("ws_child", 2, false, Some(("repo", true))),
        ]);
        assert!(WorkspaceReorderState::start(&single_group, "ws_parent").is_none());
        assert!(WorkspaceReorderState::start(&single_group, "ws_child").is_none());

        let with_duplicate_parent = snapshot_with_workspaces(vec![
            make_workspace("ws_other", 1, true, None),
            make_workspace("ws_parent", 2, false, Some(("repo", false))),
            make_workspace("ws_child", 3, false, Some(("repo", true))),
            make_workspace("ws_duplicate", 4, false, Some(("repo", false))),
        ]);
        for target in ["ws_child", "ws_duplicate"] {
            let resolved =
                WorkspaceReorderState::start(&with_duplicate_parent, target).expect("group root");
            assert_eq!(resolved.source_workspace_id, "ws_parent");
            assert_eq!(resolved.original_slot, 1);
            assert!(resolved.holds_workspace(&with_duplicate_parent.workspaces[1]));
            assert!(resolved.holds_workspace(&with_duplicate_parent.workspaces[2]));
            assert!(resolved.holds_workspace(&with_duplicate_parent.workspaces[3]));
            assert!(!resolved.holds_workspace(&with_duplicate_parent.workspaces[0]));
        }

        let with_orphan = snapshot_with_workspaces(vec![
            make_workspace("ws_a", 1, true, None),
            make_workspace("ws_orphan", 2, false, Some(("orphan_repo", true))),
            make_workspace("ws_b", 3, false, None),
        ]);
        assert!(WorkspaceReorderState::start(&with_orphan, "ws_orphan").is_none());
        assert!(WorkspaceReorderState::start(&with_orphan, "missing").is_none());
    }

    #[test]
    fn apply_preview_entries_slides_expanded_and_collapsed_worktree_groups() {
        let group_snap = snapshot_with_workspaces(vec![
            make_workspace("ws_parent", 1, false, Some(("repo", false))),
            make_workspace("ws_child1", 2, true, Some(("repo", true))),
            make_workspace("ws_child2", 3, false, Some(("repo", true))),
            make_workspace("ws_2", 4, false, None),
            make_workspace("ws_3", 5, false, None),
        ]);
        let mut group_state =
            WorkspaceReorderState::start(&group_snap, "ws_parent").expect("group");
        group_state.jump_to_slot(&group_snap, 1);

        let mut expanded = sidebar::workspace_entries(&group_snap, &HashSet::new());
        group_state.apply_preview_entries(&group_snap, &mut expanded);
        assert_eq!(
            expanded
                .iter()
                .map(|entry| (entry.index, entry.indented, entry.last_child))
                .collect::<Vec<_>>(),
            vec![
                (3, false, false),
                (0, false, false),
                (1, true, false),
                (2, true, true),
                (4, false, false),
            ]
        );

        let collapsed_groups = HashSet::from(["repo".to_owned()]);
        let mut collapsed = sidebar::workspace_entries(&group_snap, &collapsed_groups);
        group_state.jump_to_slot(&group_snap, 2);
        group_state.apply_preview_entries(&group_snap, &mut collapsed);
        assert_eq!(
            collapsed
                .iter()
                .map(|entry| (entry.index, entry.indented, entry.last_child))
                .collect::<Vec<_>>(),
            vec![
                (3, false, false),
                (4, false, false),
                (0, false, false),
                (1, true, true),
            ]
        );
    }

    #[test]
    fn commit_method_handles_groups_orphans_and_duplicate_parent_guard() {
        let around_group = snapshot_with_workspaces(vec![
            make_workspace("ws_a", 1, true, None),
            make_workspace("ws_parent", 2, false, Some(("repo", false))),
            make_workspace("ws_child", 3, false, Some(("repo", true))),
            make_workspace("ws_b", 4, false, None),
        ]);
        let mut move_a = WorkspaceReorderState::start(&around_group, "ws_a").expect("start ws_a");
        move_a.jump_to_slot(&around_group, 1);
        assert_eq!(
            move_a.commit_method(&around_group),
            Some(Method::WorkspaceMove(WorkspaceMoveParams {
                workspace_id: "ws_a".into(),
                insert_index: 3,
            }))
        );

        let mut move_b = WorkspaceReorderState::start(&around_group, "ws_b").expect("start ws_b");
        move_b.jump_to_slot(&around_group, 1);
        assert_eq!(
            move_b.commit_method(&around_group),
            Some(Method::WorkspaceMove(WorkspaceMoveParams {
                workspace_id: "ws_b".into(),
                insert_index: 1,
            }))
        );

        let with_orphan = snapshot_with_workspaces(vec![
            make_workspace("ws_a", 1, true, None),
            make_workspace("ws_b", 2, false, None),
            make_workspace("ws_orphan", 3, false, Some(("orphan_repo", true))),
        ]);
        let mut move_before_orphan =
            WorkspaceReorderState::start(&with_orphan, "ws_a").expect("start before orphan");
        move_before_orphan.jump_to_slot(&with_orphan, 1);
        assert_eq!(
            move_before_orphan.commit_method(&with_orphan),
            Some(Method::WorkspaceMove(WorkspaceMoveParams {
                workspace_id: "ws_a".into(),
                insert_index: 2,
            }))
        );

        let group_snap = snapshot_with_workspaces(vec![
            make_workspace("ws_parent", 1, true, Some(("repo", false))),
            make_workspace("ws_child", 2, false, Some(("repo", true))),
            make_workspace("ws_other", 3, false, None),
            make_workspace("ws_duplicate", 4, false, Some(("repo", false))),
        ]);
        assert_eq!(
            plan_workspace_move_before(&group_snap, "ws_parent", Some("ws_other")),
            Some(Method::WorkspaceMoveBlock(WorkspaceMoveBlockParams {
                workspace_ids: vec!["ws_parent".into(), "ws_child".into(), "ws_duplicate".into()],
                before_workspace_id: Some("ws_other".into()),
            }))
        );
        assert_eq!(
            plan_workspace_move_before(&group_snap, "ws_parent", Some("ws_duplicate")),
            None
        );
    }

    #[test]
    fn reconcile_tracks_snapshot_changes_and_stops_when_invalid() {
        let initial = standalone_snapshot(&["ws_1", "ws_2", "ws_3"]);
        let mut state = WorkspaceReorderState::start(&initial, "ws_2").expect("start");
        state.jump_to_slot(&initial, 2);

        let prepended = standalone_snapshot(&["ws_0", "ws_1", "ws_2", "ws_3"]);
        assert!(state.reconcile(&prepended));
        assert_eq!(state.original_slot, 2);
        assert_eq!(state.preview_slot, 2);

        state.jump_to_slot(&prepended, 3);
        let trimmed = standalone_snapshot(&["ws_0", "ws_1", "ws_2"]);
        assert!(state.reconcile(&trimmed));
        assert_eq!(state.original_slot, 2);
        assert_eq!(state.preview_slot, 2);

        assert!(!state.reconcile(&standalone_snapshot(&["ws_0", "ws_1"])));
        assert!(!state.reconcile(&standalone_snapshot(&["ws_2"])));
    }
}
