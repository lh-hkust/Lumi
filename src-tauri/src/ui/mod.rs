//! Tauri IPC commands — the UI-facing API surface.
//!
//! Commands are type-safe thin wrappers around the engine; heavy work is
//! dispatched to tokio blocking/async tasks and progress is reported via
//! events so the UI never blocks. T 0.3 lands the first commands
//! (`get_setting` / `set_setting`); T 0.4 adds `refresh_tray_menu` for
//! the language-switch tray rebuild; T 0.8 adds the typed settings
//! variants (`get_setting_i64` / `set_setting_i64`) and the read-only
//! `get_log_directory` for the settings page; T 1.8 adds the
//! single-work pipeline commands (`start_single_work` and the run-state
//! queries — `acquisition`); T 1.9 adds the smart-bar trio
//! (`preview_work` / `preview_naming` / `reveal_path` — `acquisition`)
//! and the account login pair (`open_login_window` / `list_accounts` —
//! `account`); T 2.5 adds the boolean settings pair
//! (`get_setting_bool` / `set_setting_bool`, the `redownload_missing`
//! toggle's face); T 2.8 adds the library browse trio (`query_library` /
//! `library_facets` / `read_library_file` — `library`); T 2.6 adds the
//! J2 batch creation pair (`probe_listing` / `create_list_task` —
//! `acquisition`); T 2.7 adds the task center's query/action surface
//! (`list_task_runs` / `get_task_run` / `task_run_items` /
//! `retry_task_item` / `cancel_task_run` — `tasks`); T 3.1 adds the
//! account management trio (`rename_account_label` /
//! `preview_delete_account` / `delete_account` — `account`); T 3.8 adds
//! the schedules surface (`list_schedules` / `schedule_runs` /
//! `set_schedule_enabled` / `update_schedule` /
//! `create_scheduled_task` — `schedules`); T 3.9 adds the J6 recovery
//! surface (`detect_restore_offer` / `import_manifest` /
//! `verify_library` / `redownload_missing` / `register_orphan` —
//! `recovery`); T U.8 adds the window-theme sync command
//! (`sync_window_theme` — `window_theme`, the title-bar/content
//! coordination seam); T U.17a adds the library organize surface
//! (`list_library_tags` / `list_library_groups` / the tag and group
//! mutations / `query_library_keys` — `organize`); T U.17b adds the
//! detail panel's on-demand read (`library_entry_detail` — `library`)
//! and the library media URI scheme the panel's `<video>` reads through
//! (`library_media`); T 4.6 adds the activation pair
//! (`get_activation_status` / `activate_with_code`) and the activation
//! gate the work-creating commands consult (`activation`); T 4.8 adds
//! the library cleanup pair (`remove_library_entries` /
//! `delete_library_orphan` — `cleanup`); M7 T7.3 adds the native-vibrancy
//! pair (`get_vibrancy_state` / `sync_vibrancy` — `vibrancy`, the
//! three-state chrome material machine coordinating with `window_theme`).

pub mod account;
pub mod acquisition;
pub mod activation;
pub mod autostart;
pub mod cleanup;
pub mod library;
pub mod library_media;
pub mod logging;
pub mod organize;
pub mod recovery;
pub mod schedules;
pub mod settings;
pub mod tasks;
#[cfg(desktop)]
pub mod tray;
#[cfg(desktop)]
pub mod update;
pub mod vibrancy;
pub mod window_theme;
