//! 前端调用的命令

use crate::appcore::Core;
use crate::models::*;
use crate::{notify, report, worktree};
use chrono::Local;
use serde::Serialize;
use std::sync::Arc;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

type C<'a> = State<'a, Arc<Core>>;

#[derive(Serialize)]
pub struct Snapshot {
    tasks: Vec<Task>,
    settings: Settings,
    reports: Vec<Report>,
    overview: Overview,
}

#[tauri::command]
pub fn get_state(core: C) -> Snapshot {
    let (tasks, settings, reports) = core.read(|s| (s.tasks.clone(), s.settings.clone(), s.reports.clone()));
    Snapshot { tasks, settings, reports, overview: core.overview() }
}

fn make_task(n: NewTask) -> Result<Task, String> {
    if n.prompt.trim().is_empty() {
        return Err("任务内容不能为空".into());
    }
    let title = if n.title.trim().is_empty() {
        crate::agents::truncate(n.prompt.lines().next().unwrap_or("未命名任务").trim(), 40)
    } else {
        n.title.trim().to_string()
    };
    Ok(Task {
        id: uuid::Uuid::new_v4().to_string(),
        title,
        prompt: n.prompt,
        agent: n.agent,
        workdir: n.workdir.trim().to_string(),
        use_worktree: n.use_worktree,
        model: n.model.trim().to_string(),
        priority: n.priority,
        status: TaskStatus::Queued,
        attempts: 0,
        max_retries: n.max_retries,
        failures: 0,
        timeout_minutes: n.timeout_minutes.max(1),
        created_at: Local::now(),
        started_at: None,
        finished_at: None,
        resume_at: None,
        session_id: None,
        run_dir: None,
        branch: None,
        base_commit: None,
        result: None,
        error: None,
        limit_hits: 0,
        changed_files: 0,
    })
}

#[tauri::command]
pub fn add_task(core: C, task: NewTask) -> Result<Task, String> {
    let t = make_task(task)?;
    core.update(|s| s.tasks.push(t.clone()));
    Ok(t)
}

/// 批量添加：每行一个任务，其余设置共用
#[tauri::command]
pub fn add_tasks_batch(core: C, lines: Vec<String>, template: NewTask) -> Result<usize, String> {
    let mut list = Vec::new();
    for l in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let mut n = template.clone();
        n.title = String::new();
        n.prompt = l.to_string();
        list.push(make_task(n)?);
    }
    let count = list.len();
    core.update(|s| s.tasks.extend(list));
    Ok(count)
}

#[tauri::command]
pub fn edit_task(core: C, id: String, task: NewTask) -> Result<(), String> {
    core.update(|s| {
        let t = s.tasks.iter_mut().find(|t| t.id == id).ok_or("任务不存在")?;
        if t.status == TaskStatus::Running {
            return Err("任务正在执行，不能修改".to_string());
        }
        t.title = if task.title.trim().is_empty() { t.title.clone() } else { task.title.trim().to_string() };
        t.prompt = task.prompt;
        t.agent = task.agent;
        t.workdir = task.workdir.trim().to_string();
        t.use_worktree = task.use_worktree;
        t.model = task.model.trim().to_string();
        t.priority = task.priority;
        t.max_retries = task.max_retries;
        t.timeout_minutes = task.timeout_minutes.max(1);
        Ok(())
    })
}

#[tauri::command]
pub fn cancel_task(core: C, id: String) {
    if let Some(tx) = core.kills.lock().unwrap().remove(&id) {
        let _ = tx.send(());
        return;
    }
    core.update_task(&id, |t| {
        if !t.status.is_finished() {
            t.status = TaskStatus::Canceled;
            t.finished_at = Some(Local::now());
        }
    });
}

#[tauri::command]
pub fn delete_task(core: C, id: String) {
    if let Some(tx) = core.kills.lock().unwrap().remove(&id) {
        let _ = tx.send(());
    }
    core.update(|s| s.tasks.retain(|t| t.id != id));
    let _ = std::fs::remove_file(core.log_path(&id));
}

/// 重试：保留已有进度（同一个分支/目录）继续跑
#[tauri::command]
pub fn retry_task(core: C, id: String) {
    core.update_task(&id, |t| {
        if t.status != TaskStatus::Running {
            t.status = TaskStatus::Queued;
            t.failures = 0;
            t.finished_at = None;
            t.resume_at = None;
            t.error = None;
        }
    });
}

/// 置顶
#[tauri::command]
pub fn bump_task(core: C, id: String) {
    core.update(|s| {
        let max = s.tasks.iter().map(|t| t.priority).max().unwrap_or(0);
        if let Some(t) = s.tasks.iter_mut().find(|t| t.id == id) {
            t.priority = max + 1;
        }
    });
}

#[tauri::command]
pub fn clear_finished(core: C) {
    let removed: Vec<String> = core.update(|s| {
        let ids = s.tasks.iter().filter(|t| t.status.is_finished()).map(|t| t.id.clone()).collect();
        s.tasks.retain(|t| !t.status.is_finished());
        ids
    });
    for id in removed {
        let _ = std::fs::remove_file(core.log_path(&id));
    }
}

#[tauri::command]
pub fn set_running(core: C, running: bool) {
    core.update(|s| {
        s.running = running;
        if !running {
            s.run_now = false;
        }
    });
}

/// 立即开跑：忽略夜间时段，直到队列清空
#[tauri::command]
pub fn run_now(core: C) {
    core.update(|s| {
        s.running = true;
        s.run_now = true;
    });
}

#[tauri::command]
pub fn clear_cooldown(core: C, agent: AgentKind) {
    core.update(|s| {
        s.cooldowns.remove(&agent);
        for t in s.tasks.iter_mut().filter(|t| t.agent == agent && t.status == TaskStatus::WaitingReset) {
            t.resume_at = None;
        }
    });
}

#[tauri::command]
pub fn save_settings(core: C, settings: Settings) {
    core.update(|s| s.settings = settings);
}

#[tauri::command]
pub async fn test_notify(core: C<'_>) -> Result<Vec<String>, String> {
    let cfg = core.read(|s| s.settings.notify.clone());
    if !notify::any_configured(&cfg) {
        return Err("还没有配置任何推送渠道".into());
    }
    let res = notify::send(&cfg, "🌙 AI 夜班测试通知", "收到这条消息说明推送配置成功。睡个好觉，活交给 AI。").await;
    Ok(res
        .into_iter()
        .map(|(name, r)| match r {
            Ok(()) => format!("{}：成功", name),
            Err(e) => format!("{}：失败 {}", name, e),
        })
        .collect())
}

/// 检测某个工具是否可用，返回版本号
#[tauri::command]
pub async fn check_agent(core: C<'_>, agent: AgentKind) -> Result<String, String> {
    let (cmd, custom) = core.read(|s| {
        (s.settings.agents.get(&agent).map(|a| a.command.clone()).unwrap_or_default(), s.settings.custom_command.clone())
    });
    let name = if agent == AgentKind::Custom {
        crate::agents::split_args(&custom).into_iter().next().unwrap_or_default()
    } else {
        cmd
    };
    let path = crate::agents::resolve_program(name.trim()).ok_or_else(|| format!("找不到 `{}`", name.trim()))?;
    let p2 = path.clone();
    let out = tokio::task::spawn_blocking(move || worktree::quiet_command(&p2).arg("--version").output())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let text = if text.is_empty() { String::from_utf8_lossy(&out.stderr).trim().to_string() } else { text };
    Ok(format!("{}  ({})", crate::agents::truncate(&text, 80), path.display()))
}

#[tauri::command]
pub fn get_log(core: C, id: String) -> String {
    let data = std::fs::read(core.log_path(&id)).unwrap_or_default();
    let max = 300 * 1024;
    let slice = if data.len() > max { &data[data.len() - max..] } else { &data[..] };
    String::from_utf8_lossy(slice).to_string()
}

#[tauri::command]
pub fn open_path(app: tauri::AppHandle, path: String) -> Result<(), String> {
    app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_data_dir(app: tauri::AppHandle, core: C) -> Result<(), String> {
    app.opener().open_path(core.data_dir.to_string_lossy().to_string(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_worktree(core: C, id: String) -> Result<(), String> {
    let task = core.read(|s| s.tasks.iter().find(|t| t.id == id).cloned()).ok_or("任务不存在")?;
    if task.status == TaskStatus::Running {
        return Err("任务正在执行".into());
    }
    worktree::remove(&task)?;
    core.update_task(&id, |t| t.run_dir = None);
    Ok(())
}

#[tauri::command]
pub fn is_git_repo(path: String) -> bool {
    worktree::repo_root(std::path::Path::new(path.trim())).is_some()
}

#[tauri::command]
pub fn make_report_now(core: C) -> Report {
    core.update(|s| {
        let r = report::build(s, None, "即时战报");
        s.reports.insert(0, r.clone());
        s.reports.truncate(60);
        r
    })
}

#[tauri::command]
pub async fn send_report(core: C<'_>, id: String) -> Result<(), String> {
    let (cfg, r) = core.read(|s| (s.settings.notify.clone(), s.reports.iter().find(|r| r.id == id).cloned()));
    let r = r.ok_or("战报不存在")?;
    if !notify::any_configured(&cfg) {
        return Err("还没有配置任何推送渠道".into());
    }
    let res = notify::send(&cfg, &r.title, &r.body).await;
    let errs: Vec<String> = res.into_iter().filter_map(|(n, r)| r.err().map(|e| format!("{}：{}", n, e))).collect();
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("\n"))
    }
}

#[tauri::command]
pub fn delete_report(core: C, id: String) {
    core.update(|s| s.reports.retain(|r| r.id != id));
}
