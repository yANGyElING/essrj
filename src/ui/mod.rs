mod activity_clock;
#[cfg(target_os = "windows")]
pub(crate) mod agent_ask_center;
#[cfg(target_os = "windows")]
pub(crate) mod agent_ask_notification;
pub mod app;
pub mod assets;
pub mod code_editor;
pub mod diff_list;
pub mod diff_overlay;
pub mod diff_rows;
pub mod document_column;
#[cfg(target_os = "windows")]
pub(crate) mod emma_gate;
pub mod file_copy;
pub mod file_tree;
pub mod forwards;
pub mod github;
pub mod hints;
pub mod home;
pub mod host_ops;
pub mod host_registry;
pub mod i18n;
pub mod ideas;
pub mod inbox_tasks;
pub mod keymap;
pub mod local_link;
mod lsp;
pub mod machine_mirror;
pub mod menu_fade;
pub mod model_bar;
pub(crate) mod motion;
pub mod notice;
pub mod palette;
pub mod pane;
pub mod pane_drag;
mod pane_focus;
pub(crate) mod pane_header;
pub(crate) mod pane_surface;
pub mod panel_github;
pub mod path_display;
pub mod pending_pane;
pub mod perf;
pub mod prefill;
pub mod presets;
pub mod proc_usage;
pub mod recent_sessions;
pub mod remote_connect;
pub mod remote_workspace;
pub mod reorder;
pub mod right_panel;
pub mod rounding;
pub mod scm;
pub mod scrollbar;
pub mod settings;
pub mod settings_providers;
pub(crate) mod settings_style;
pub mod settings_window;
pub mod sftp;
pub mod sftp_host;
pub mod sidebar_brand;
pub(crate) mod sidebar_motion;
pub(crate) mod sidebar_panes;
pub(crate) mod sidebar_preview;
pub mod sidebar_recent;
pub mod sidebar_rows;
pub(crate) mod sidebar_usage;
pub(crate) mod sidebar_width;
pub mod ssh_connect;
pub mod ssh_prompt;
pub mod subagent_runtime;
pub mod subagent_side;
pub mod subagent_view;
pub mod tab_sidebar;
pub mod tab_strip;
pub mod theme;
pub mod todo;
pub mod todo_board;
pub mod todo_chrome;
pub mod todo_list;
pub mod todo_panel;
pub mod todo_state;
pub mod tray;
pub mod tree_sync;
pub(crate) mod window_drag;
pub mod windows;
pub mod worktree_prompt;

/// The two answers a confirmation dialog gets, arranged the way macOS arranges
/// them: the action on the right, where Return lands and where every other app
/// on the machine puts it, and the safe answer on the left, marked as the
/// cancel so it also answers Escape, Space and the initial keyboard focus.
///
/// gpui renders answer 0 rightmost, so the action goes first — `Ok(0)` is
/// "they meant it" and everything else, including a dropped channel, is "leave
/// it alone".
pub(crate) fn confirm_answers(action: &str, keep: &str) -> [gpui::PromptButton; 2] {
    [
        gpui::PromptButton::ok(action),
        gpui::PromptButton::cancel(keep),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_action_answers_return_and_the_safe_one_answers_escape() {
        // gpui hands answer 0 to the platform first, and both NSAlert and
        // TaskDialog draw that one on the right and give it Return. Reversing
        // these two puts Delete under the mouse where Cancel belongs.
        let [action, keep] = super::confirm_answers("Delete", "Cancel");
        assert_eq!(action.label(), "Delete");
        assert!(!action.is_cancel(), "answer 0 has to keep Return");
        assert_eq!(keep.label(), "Cancel");
        assert!(keep.is_cancel(), "only a cancel answer is given Escape");
    }
}

/// How far a window-level modal card hangs below the window's top edge.
pub(crate) const MODAL_CARD_TOP: f32 = 120.0;
