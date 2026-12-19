mod agents;
mod awake;
mod codex_sessions;
mod commands;
mod appcore;
mod engine;
mod limits;
mod models;
mod notify;
mod report;
mod worktree;

use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

/// 图形界面启动时（尤其 macOS 从访达启动）拿不到 shell 里的 PATH，
/// 导致找不到 claude / codex 等命令。这里从登录 shell 读取一次 PATH。
fn fix_path_env() {
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        if let Ok(out) = std::process::Command::new(&shell).args(["-ilc", "printf '__NSPATH__%s' \"$PATH\""]).output() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(idx) = s.rfind("__NSPATH__") {
                let p = s[idx + 10..].trim();
                if !p.is_empty() {
                    std::env::set_var("PATH", p);
                }
            }
        }
    }
    // 再补上常见安装目录
    let mut dirs: Vec<std::path::PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for d in agents::extra_bin_dirs() {
        if d.is_dir() && !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    if let Ok(joined) = std::env::join_paths(dirs) {
        std::env::set_var("PATH", joined);
    }
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    fix_path_env();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
        .setup(|app| {
            let data_dir = app.path().app_data_dir().expect("无法获取数据目录");
            let core = Arc::new(appcore::Core::new(app.handle().clone(), data_dir));
            app.manage(core.clone());
            tauri::async_runtime::spawn(engine::scheduler_loop(core.clone()));

            // 托盘
            let show = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "暂停 / 继续调度", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出 AI 夜班", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&show, &toggle, &sep, &quit])?;
            let core_tray = core.clone();
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("AI 夜班 NightShift")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "show" => show_main(app),
                    "toggle" => core_tray.update(|s| s.running = !s.running),
                    "quit" => {
                        core_tray.awake.set(false);
                        app.exit(0)
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            // 开机自启时最小化到托盘
            if std::env::args().any(|a| a == "--minimized") {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // 点关闭只是隐藏到托盘，任务继续跑
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::add_task,
            commands::add_tasks_batch,
            commands::edit_task,
            commands::cancel_task,
            commands::delete_task,
            commands::retry_task,
            commands::bump_task,
            commands::clear_finished,
            commands::set_running,
            commands::run_now,
            commands::run_task_now,
            commands::clear_cooldown,
            commands::save_settings,
            commands::test_notify,
            commands::check_agent,
            commands::get_log,
            commands::open_path,
            commands::open_data_dir,
            commands::remove_worktree,
            commands::is_git_repo,
            commands::make_report_now,
            commands::send_report,
            commands::delete_report,
            commands::list_codex_sessions,
            commands::takeover_codex_session,
        ])
        .build(tauri::generate_context!())
        .expect("启动失败")
        .run(|app, event| {
            // macOS 点 Dock 图标时重新显示窗口
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main(app);
            }
            let _ = (app, event);
        });
}
