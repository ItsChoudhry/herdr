use super::*;
use crate::api::schema::{Method, WorkspaceMoveBlockParams, WorkspaceMoveParams};
use crate::client::endpoint::{
    ClientEndpointId, ClientEndpointStatus, ProfileId, SavedSshEndpoint,
};
use crate::input::TerminalKey;
use crate::protocol::ClientShellWorktree;
use crossterm::event::{KeyCode, KeyModifiers};

fn reorder_config(extra_keys: &str) -> Config {
    toml::from_str(&format!("[keys]\n{extra_keys}\n")).expect("valid config")
}

fn workspaces_snapshot(count: usize) -> ClientShellSnapshot {
    let mut projected = snapshot();
    projected.workspaces = (1..=count)
        .map(|number| {
            let mut ws = projected.workspaces[0].clone();
            ws.workspace_id = format!("ws_{number}");
            ws.active_tab_id = format!("tab_{number}");
            ws.number = number;
            ws.label = format!("space-{number}");
            ws.focused = number == 1;
            ws
        })
        .collect();
    projected
}

fn hit_workspace_ids(state: &ClientShellState) -> Vec<String> {
    state
        .hits
        .workspaces
        .iter()
        .map(|hit| hit.workspace_id.clone())
        .collect()
}

fn press_key(
    state: &mut ClientShellState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> ClientShellInput {
    state.handle_raw_events(vec![RawInputEvent::Key(TerminalKey::new(code, modifiers))])
}

fn press_prefix_and(state: &mut ClientShellState, ch: char) -> ClientShellInput {
    let prefix = press_key(state, KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert!(prefix.actions.is_empty());
    press_key(state, KeyCode::Char(ch), KeyModifiers::empty())
}

fn state_with_reorder(config: &Config, snap: ClientShellSnapshot) -> ClientShellState {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(config));
    state.set_snapshot(Box::new(snap));
    state.set_pane_surface(surface());
    state.compose(100, 24).expect("initial frame");
    state
}

#[test]
fn workspace_reorder_enter_renders_pill_and_slides_preview_without_server_actions() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut state = state_with_reorder(&config, workspaces_snapshot(3));

    let entered = press_prefix_and(&mut state, 'm');
    assert!(entered.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);
    assert!(state.workspace_reorder.is_some());

    let frame = state.compose(100, 24).expect("reorder frame");
    let rows = frame_rows(&frame);
    let last_row = rows.last().expect("footer row");
    assert!(
        last_row.contains(" REORDER "),
        "expected REORDER footer pill in {last_row:?}"
    );
    assert_eq!(hit_workspace_ids(&state), vec!["ws_1", "ws_2", "ws_3"]);

    let buffer = frame.to_ratatui_buffer().expect("ratatui buffer");
    let palette = &state.config.palette;
    let reorder_bg = super::sidebar::workspace_reorder_background(palette);
    assert_ne!(reorder_bg, palette.selection_bg);
    assert_ne!(reorder_bg, palette.active_row_bg);
    let held_rect = state.hits.workspaces[0].rect;
    assert_eq!(buffer[(held_rect.x, held_rect.y)].symbol(), "▎");
    assert_eq!(buffer[(held_rect.x, held_rect.y)].fg, palette.peach);
    assert_eq!(buffer[(held_rect.x + 1, held_rect.y)].bg, reorder_bg);
    let pill_col = last_row.find(" REORDER ").expect("pill column") as u16;
    assert_eq!(buffer[(pill_col + 1, 23)].bg, palette.peach);

    let down1 = press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    assert!(down1.actions.is_empty());
    state.compose(100, 24).expect("slid to slot 1");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_1", "ws_3"]);

    let down2 = press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    assert!(down2.actions.is_empty());
    state.compose(100, 24).expect("slid to slot 2");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_3", "ws_1"]);

    let down_clamp = press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    assert!(down_clamp.actions.is_empty());
    state.compose(100, 24).expect("clamped at bottom");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_3", "ws_1"]);

    for _ in 0..3 {
        let up = press_key(&mut state, KeyCode::Up, KeyModifiers::empty());
        assert!(up.actions.is_empty());
    }
    state.compose(100, 24).expect("clamped back to top");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_1", "ws_2", "ws_3"]);
}

#[test]
fn workspace_reorder_numeric_jump_and_enter_commit_moves() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut state = state_with_reorder(&config, workspaces_snapshot(3));

    press_prefix_and(&mut state, 'm');
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);

    let jump9 = press_key(&mut state, KeyCode::Char('9'), KeyModifiers::empty());
    assert!(jump9.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);
    state.compose(100, 24).expect("clamped jump to last slot");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_3", "ws_1"]);

    let jump1 = press_key(&mut state, KeyCode::Char('1'), KeyModifiers::empty());
    assert!(jump1.actions.is_empty());
    let noop_enter = press_key(&mut state, KeyCode::Enter, KeyModifiers::empty());
    assert!(noop_enter.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::Terminal);
    assert!(state.workspace_reorder.is_none());

    press_prefix_and(&mut state, 'm');
    press_key(&mut state, KeyCode::Char('2'), KeyModifiers::empty());
    let commit = press_key(&mut state, KeyCode::Enter, KeyModifiers::empty());
    assert_eq!(state.mode, ClientShellMode::Terminal);
    assert!(state.workspace_reorder.is_none());
    assert!(matches!(
        &commit.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if request.method == Method::WorkspaceMove(WorkspaceMoveParams {
                workspace_id: "ws_1".into(),
                insert_index: 2,
            })
    ));

    let mut group_snap = workspaces_snapshot(4);
    group_snap.focused_workspace_id = Some("ws_2".into());
    for (idx, focused, linked) in [(0, false, false), (1, true, true)] {
        group_snap.workspaces[idx].focused = focused;
        group_snap.workspaces[idx].worktree = Some(ClientShellWorktree {
            key: "repo".into(),
            label: "repo".into(),
            is_linked_worktree: linked,
        });
    }
    let mut group_state = state_with_reorder(&config, group_snap);
    press_prefix_and(&mut group_state, 'm');
    assert_eq!(group_state.mode, ClientShellMode::ReorderWorkspace);
    press_key(&mut group_state, KeyCode::Char('2'), KeyModifiers::empty());
    let group_commit = press_key(&mut group_state, KeyCode::Enter, KeyModifiers::empty());
    assert_eq!(group_state.mode, ClientShellMode::Terminal);
    assert!(matches!(
        &group_commit.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if request.method == Method::WorkspaceMoveBlock(WorkspaceMoveBlockParams {
                workspace_ids: vec!["ws_1".into(), "ws_2".into()],
                before_workspace_id: Some("ws_4".into()),
            })
    ));
}

#[test]
fn workspace_reorder_escape_cancels_and_restores_original_order() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut state = state_with_reorder(&config, workspaces_snapshot(3));

    press_prefix_and(&mut state, 'm');
    press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    state.compose(100, 24).expect("preview moved");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_1", "ws_3"]);

    let cancelled = press_key(&mut state, KeyCode::Esc, KeyModifiers::empty());
    assert!(cancelled.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::Terminal);
    assert!(state.workspace_reorder.is_none());

    let restored = state.compose(100, 24).expect("restored frame");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_1", "ws_2", "ws_3"]);
    assert!(!frame_rows(&restored)
        .last()
        .is_some_and(|row| row.contains(" REORDER ")));
}

#[test]
fn workspace_reorder_reuses_navigate_direction_bindings() {
    let config = reorder_config(
        r#"
reorder_workspace = "prefix+m"
navigate_workspace_up = "k"
navigate_workspace_down = "j"
navigate_pane_up = ""
navigate_pane_down = ""
"#,
    );
    let mut state = state_with_reorder(&config, workspaces_snapshot(3));

    press_prefix_and(&mut state, 'm');
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);

    press_key(&mut state, KeyCode::Char('j'), KeyModifiers::empty());
    state.compose(100, 24).expect("navigate down");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_1", "ws_3"]);

    press_key(&mut state, KeyCode::Char('k'), KeyModifiers::empty());
    state.compose(100, 24).expect("navigate up");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_1", "ws_2", "ws_3"]);
}

#[test]
fn workspace_reorder_from_navigate_grabs_highlighted_and_blocks_inactive_endpoint() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = SavedSshEndpoint {
        id: ProfileId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        label: "Build".into(),
        target: "dev@build.example".into(),
        session: "agents".into(),
        enabled: true,
    };
    let remote = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&remote, ClientEndpointStatus::Online);
    state.set_snapshot(Box::new(workspaces_snapshot(3)));
    state.set_pane_surface(surface());
    let mut remote_snap = workspaces_snapshot(2);
    remote_snap.boot_id = "remote-boot".into();
    state.set_endpoint_snapshot(&remote, Box::new(remote_snap));
    state.compose(100, 24).expect("multi endpoint");

    press_prefix_and(&mut state, 'w');
    assert_eq!(state.mode, ClientShellMode::Navigate);

    press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    let grab_local = press_key(&mut state, KeyCode::Char('m'), KeyModifiers::empty());
    assert!(grab_local.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);
    assert_eq!(
        state
            .workspace_reorder
            .as_ref()
            .map(|r| (r.source_workspace_id.as_str(), r.original_slot)),
        Some(("ws_2", 1))
    );
    press_key(&mut state, KeyCode::Esc, KeyModifiers::empty());

    press_prefix_and(&mut state, 'w');
    for _ in 0..3 {
        press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    }
    assert!(state.workspace_preview_action_blocked());
    let blocked = press_key(&mut state, KeyCode::Char('m'), KeyModifiers::empty());
    assert!(blocked.actions.is_empty());
    assert_ne!(state.mode, ClientShellMode::ReorderWorkspace);
    assert!(state.workspace_reorder.is_none());
}

#[test]
fn workspace_reorder_reconciles_snapshot_and_noops_on_single_workspace() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut single = state_with_reorder(&config, workspaces_snapshot(1));
    let noop = press_prefix_and(&mut single, 'm');
    assert!(noop.actions.is_empty());
    assert_eq!(single.mode, ClientShellMode::Terminal);
    assert!(single.workspace_reorder.is_none());

    let mut state = state_with_reorder(&config, workspaces_snapshot(3));
    press_prefix_and(&mut state, 'm');
    assert_eq!(state.mode, ClientShellMode::ReorderWorkspace);

    let mut removed = workspaces_snapshot(3);
    removed.revision = 2;
    removed.workspaces.retain(|ws| ws.workspace_id != "ws_1");
    removed.focused_workspace_id = Some("ws_2".into());
    removed.workspaces[0].focused = true;
    state.set_snapshot(Box::new(removed));
    assert_eq!(state.mode, ClientShellMode::Terminal);
    assert!(state.workspace_reorder.is_none());

    let mut state2 = state_with_reorder(&config, workspaces_snapshot(2));
    press_prefix_and(&mut state2, 'm');
    assert_eq!(state2.mode, ClientShellMode::ReorderWorkspace);
    let mut shrunk = workspaces_snapshot(1);
    shrunk.revision = 2;
    state2.set_snapshot(Box::new(shrunk));
    assert_eq!(state2.mode, ClientShellMode::Terminal);
    assert!(state2.workspace_reorder.is_none());
}

#[test]
fn workspace_reorder_collapsed_sidebar_previews_and_highlights_held_row() {
    let config = reorder_config("reorder_workspace = \"prefix+m\"");
    let mut state = state_with_reorder(&config, workspaces_snapshot(3));
    state.sidebar_collapsed = true;
    state.compose(100, 24).expect("collapsed initial");

    press_prefix_and(&mut state, 'm');
    press_key(&mut state, KeyCode::Down, KeyModifiers::empty());
    let frame = state.compose(100, 24).expect("collapsed preview");
    assert_eq!(hit_workspace_ids(&state), vec!["ws_2", "ws_1", "ws_3"]);

    let buffer = frame.to_ratatui_buffer().expect("collapsed buffer");
    let palette = &state.config.palette;
    let held_rect = state.hits.workspaces[1].rect;
    assert_eq!(
        buffer[(held_rect.x, held_rect.y)].bg,
        super::sidebar::workspace_reorder_background(palette)
    );
    assert_eq!(buffer[(held_rect.x, held_rect.y)].fg, palette.peach);
}
