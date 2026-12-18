//! 调度器 + 任务执行器

use crate::agents::{self, OutputParser};
use crate::appcore::{in_window, parse_hm, Core};
use crate::limits;
use crate::models::*;
use crate::{notify, report, worktree};
use chrono::{Duration, Local};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

static HAD_WORK: AtomicBool = AtomicBool::new(false);

/// 调度主循环
pub async fn scheduler_loop(core: Arc<Core>) {
    loop {
        tick(&core).await;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

async fn tick(core: &Arc<Core>) {
    let now = Local::now();
    let mut to_start: Vec<String> = Vec::new();

    core.update_if(|s| {
        let mut changed = false;
        // 清理过期的冷却
        let before = s.cooldowns.len();
        s.cooldowns.retain(|_, c| c.until > now);
        changed |= before != s.cooldowns.len();
        // 到点的等待任务重新排队
        for t in s.tasks.iter_mut() {
            if t.status == TaskStatus::WaitingReset {
                let due = t.resume_at.map(|r| r <= now).unwrap_or(true);
                let cooled = !s.cooldowns.contains_key(&t.agent);
                if due && cooled {
                    t.status = TaskStatus::Queued;
                    t.resume_at = None;
                    changed = true;
                }
            }
        }
        let has_pending = s.tasks.iter().any(|t| !t.status.is_finished());
        if s.run_now && !has_pending {
            s.run_now = false;
            changed = true;
        }
        if !s.running || !in_window(&s.settings, s.run_now) {
            return ((), changed);
        }
        for agent in AgentKind::all() {
            let Some(cfg) = s.settings.agents.get(&agent) else { continue };
            if !cfg.enabled || s.cooldowns.contains_key(&agent) {
                continue;
            }
            let running = s.tasks.iter().filter(|t| t.agent == agent && t.status == TaskStatus::Running).count();
            let slots = cfg.max_parallel.max(1).saturating_sub(running);
            if slots == 0 {
                continue;
            }
            let mut queued: Vec<&mut Task> =
                s.tasks.iter_mut().filter(|t| t.agent == agent && t.status == TaskStatus::Queued).collect();
            queued.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.created_at.cmp(&b.created_at)));
            for t in queued.into_iter().take(slots) {
                t.status = TaskStatus::Running;
                to_start.push(t.id.clone());
                changed = true;
            }
        }
        ((), changed)
    });

    for id in to_start {
        let c = core.clone();
        tauri::async_runtime::spawn(async move { run_task(c, id).await });
    }

    // 阻止睡眠：有任务在跑或在等额度时
    let (keep, has_work, running_flag) = core.read(|s| {
        let active = s.tasks.iter().any(|t| t.status == TaskStatus::Running);
        let pending = s.tasks.iter().any(|t| matches!(t.status, TaskStatus::Queued | TaskStatus::WaitingReset));
        (s.settings.keep_awake && (active || (s.running && pending)), active || pending, s.running)
    });
    core.awake.set(keep);

    // 队列清空时推送一次
    if HAD_WORK.swap(has_work, Ordering::SeqCst) && !has_work && running_flag {
        let (cfg, r) = core.read(|s| (s.settings.notify.clone(), report::build(s, s.last_report_at, "队列已全部跑完")));
        if r.done + r.failed > 0 && notify::any_configured(&cfg) {
            tauri::async_runtime::spawn(async move {
                notify::send(&cfg, &r.title, &r.body).await;
            });
        }
    }

    maybe_daily_report(core);
}

fn maybe_daily_report(core: &Arc<Core>) {
    let now = Local::now();
    let due = core.read(|s| {
        let Some(t) = parse_hm(&s.settings.report_time) else { return false };
        let Some(today_at) = now.date_naive().and_time(t).and_local_timezone(Local).earliest() else { return false };
        now >= today_at && s.last_report_at.map(|l| l < today_at).unwrap_or(true)
    });
    if !due {
        return;
    }
    let r = core.update(|s| {
        let r = report::build(s, s.last_report_at, "早安战报");
        s.last_report_at = Some(now);
        if r.done + r.failed + r.pending > 0 {
            s.reports.insert(0, r.clone());
            s.reports.truncate(60);
            Some((r, s.settings.notify.clone()))
        } else {
            None
        }
    });
    if let Some((r, cfg)) = r {
        if notify::any_configured(&cfg) {
            tauri::async_runtime::spawn(async move {
                notify::send(&cfg, &r.title, &r.body).await;
            });
        }
    }
}

enum Outcome {
    Done,
    Limit(limits::LimitInfo),
    StaleSession,
    Failed(String),
    Canceled,
}

/// 执行一个任务（一次运行）
pub async fn run_task(core: Arc<Core>, id: String) {
    let Some((task, settings)) = core.read(|s| s.tasks.iter().find(|t| t.id == id).cloned().map(|t| (t, s.settings.clone())))
    else {
        return;
    };
    let resume = task.attempts > 0;
    let log_path = core.log_path(&id);
    let log = LogWriter::open(core.clone(), id.clone(), log_path);

    log.line(&format!(
        "━━━━ 第 {} 次运行 · {} · {} ━━━━",
        task.attempts + 1,
        task.agent.label(),
        Local::now().format("%m-%d %H:%M:%S")
    ));

    // 准备目录
    let data_dir = core.data_dir.clone();
    let t2 = task.clone();
    let prepared = tokio::task::spawn_blocking(move || worktree::prepare(&t2, &data_dir)).await.unwrap_or_else(|e| Err(e.to_string()));
    let prepared = match prepared {
        Ok(p) => p,
        Err(e) => {
            log.line(&format!("✖ {}", e));
            finish_failed(&core, &id, e, false).await;
            return;
        }
    };
    if let Some(n) = &prepared.note {
        if !resume {
            log.line(&format!("ℹ {}", n));
        }
    }
    let run_dir = prepared.run_dir.clone();
    core.update_task(&id, |t| {
        t.attempts += 1;
        t.run_dir = Some(run_dir.to_string_lossy().to_string());
        t.branch = prepared.branch.clone();
        t.base_commit = prepared.base_commit.clone();
        if t.started_at.is_none() {
            t.started_at = Some(Local::now());
        }
        t.error = None;
    });

    let task = core.read(|s| s.tasks.iter().find(|t| t.id == id).cloned()).unwrap_or(task);
    let spec = match agents::build_command(&task, &settings, resume) {
        Ok(s) => s,
        Err(e) => {
            log.line(&format!("✖ {}", e));
            finish_failed(&core, &id, e, true).await;
            return;
        }
    };
    if resume {
        log.line(if task.session_id.is_some() && task.agent == AgentKind::Claude {
            "↻ 额度已恢复，接着原会话继续"
        } else {
            "↻ 继续执行（让 AI 先检查已有进度）"
        });
    }
    log.line(&format!("$ {} {}", spec.program.display(), spec.args.join(" ")));
    log.line(&format!("📁 {}", run_dir.display()));

    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&run_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("启动 {} 失败：{}", spec.program.display(), e);
            log.line(&format!("✖ {}", msg));
            finish_failed(&core, &id, msg, true).await;
            return;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let input = spec.stdin.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<(bool, String)>();
    if let Some(out) = child.stdout.take() {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send((false, l));
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send((true, l));
            }
        });
    }
    drop(tx);

    let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
    core.kills.lock().unwrap().insert(id.clone(), kill_tx);

    let mut parser = OutputParser::default();
    let mut raw_tail = String::new();
    let timeout = tokio::time::sleep(std::time::Duration::from_secs(task.timeout_minutes.max(1) * 60));
    tokio::pin!(timeout);
    let mut canceled = false;
    let mut timed_out = false;
    let mut stream_open = true;

    let status = loop {
        tokio::select! {
            msg = rx.recv(), if stream_open => {
                match msg {
                    Some((is_err, line)) => {
                        push_tail(&mut raw_tail, &line);
                        let shown = if is_err { Some(line.clone()) } else { parser.feed(task.agent, &line) };
                        if let Some(s) = shown { log.line(&s); }
                        if let Some(sid) = &parser.session_id {
                            let sid = sid.clone();
                            let changed = core.read(|s| s.tasks.iter().find(|t| t.id == id).map(|t| t.session_id.as_deref() != Some(&sid)).unwrap_or(false));
                            if changed { core.update_task(&id, |t| t.session_id = Some(sid)); }
                        }
                    }
                    None => stream_open = false,
                }
            }
            st = child.wait(), if !stream_open => break st.ok(),
            _ = &mut kill_rx => { canceled = true; break None; }
            _ = &mut timeout => { timed_out = true; break None; }
        }
    };
    if canceled || timed_out {
        let _ = child.kill().await;
    }
    core.kills.lock().unwrap().remove(&id);

    let exit_ok = status.map(|s| s.success()).unwrap_or(false);
    let summary = parser.summary();
    let now = Local::now();

    let outcome = if canceled {
        Outcome::Canceled
    } else if timed_out {
        Outcome::Failed(format!("超过 {} 分钟未完成，已强制结束", task.timeout_minutes))
    } else if exit_ok && !parser.reported_error {
        // 少数情况下额度提示是以“正常结果”返回的
        match summary.as_deref().filter(|s| s.chars().count() < 400).and_then(|s| limits::detect_limit(s, now)) {
            Some(info) => Outcome::Limit(info),
            None => Outcome::Done,
        }
    } else if resume && task.agent == AgentKind::Claude && raw_tail.contains("No conversation found") {
        Outcome::StaleSession
    } else if let Some(info) = summary
        .as_deref()
        .and_then(|s| limits::detect_limit(s, now))
        .or_else(|| limits::detect_limit(&raw_tail, now))
    {
        Outcome::Limit(info)
    } else {
        let code = status.and_then(|s| s.code()).map(|c| format!("退出码 {}", c)).unwrap_or_else(|| "进程异常结束".into());
        let detail = summary.clone().unwrap_or_else(|| raw_tail.lines().last().unwrap_or("").to_string());
        Outcome::Failed(format!("{}：{}", code, agents::truncate(&detail, 300)))
    };

    match outcome {
        Outcome::Done => {
            let run_dir2 = run_dir.clone();
            let title = task.title.clone();
            let base = core.read(|s| s.tasks.iter().find(|t| t.id == id).and_then(|t| t.base_commit.clone()));
            let changed = if task.use_worktree || task.workdir.trim().is_empty() {
                tokio::task::spawn_blocking(move || worktree::commit_changes(&run_dir2, &title, base.as_deref()))
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or(0)
            } else {
                0
            };
            log.line(&format!("✅ 任务完成{}", if changed > 0 { format!("，改动 {} 个文件已提交到分支", changed) } else { String::new() }));
            core.update_task(&id, |t| {
                t.status = TaskStatus::Done;
                t.finished_at = Some(Local::now());
                t.result = summary.clone();
                t.changed_files = changed;
            });
            notify_task(&core, &id).await;
        }
        Outcome::Limit(info) => {
            let fallback = info.reset_at.is_none();
            let reset = info.reset_at.unwrap_or(now + Duration::minutes(settings.fallback_wait_minutes.max(1)));
            let resume_at = reset.max(now) + Duration::minutes(settings.resume_grace_minutes.max(0));
            log.line(&format!("🔋 额度用完：{}", info.message));
            log.line(&format!(
                "⏳ {}{} 自动续跑",
                if fallback { "没识别出重置时间，" } else { "额度恢复后，" },
                resume_at.format("%m-%d %H:%M")
            ));
            let agent = task.agent;
            core.update(|s| {
                if let Some(t) = s.tasks.iter_mut().find(|t| t.id == id) {
                    t.status = TaskStatus::WaitingReset;
                    t.resume_at = Some(resume_at);
                    t.limit_hits += 1;
                    t.error = Some(format!("额度用完，{} 续跑", resume_at.format("%H:%M")));
                }
                s.cooldowns.insert(agent, Cooldown { until: resume_at, reason: info.message.clone() });
            });
            if settings.notify.on_limit && notify::any_configured(&settings.notify) {
                let body = format!("任务「{}」暂停，预计 {} 自动续跑。\n{}", task.title, resume_at.format("%m-%d %H:%M"), info.message);
                notify::send(&settings.notify, &format!("🔋 {} 额度用完", agent.label()), &body).await;
            }
        }
        Outcome::StaleSession => {
            log.line("ℹ 原会话已失效，改为新会话继续");
            core.update_task(&id, |t| {
                t.session_id = None;
                t.status = TaskStatus::Queued;
            });
        }
        Outcome::Failed(msg) => {
            log.line(&format!("✖ {}", msg));
            finish_failed(&core, &id, msg, false).await;
        }
        Outcome::Canceled => {
            log.line("■ 已取消");
            core.update_task(&id, |t| {
                t.status = TaskStatus::Canceled;
                t.finished_at = Some(Local::now());
            });
        }
    }
}

/// 失败处理：还有重试次数就 2 分钟后再试，否则标记失败
async fn finish_failed(core: &Arc<Core>, id: &str, msg: String, fatal: bool) {
    let mut final_fail = false;
    core.update_task(id, |t| {
        t.failures += 1;
        t.error = Some(msg.clone());
        if fatal || t.failures > t.max_retries {
            t.status = TaskStatus::Failed;
            t.finished_at = Some(Local::now());
            final_fail = true;
        } else {
            t.status = TaskStatus::WaitingReset;
            t.resume_at = Some(Local::now() + Duration::minutes(2));
        }
    });
    if final_fail {
        notify_task(core, id).await;
    }
}

async fn notify_task(core: &Arc<Core>, id: &str) {
    let (cfg, task) = core.read(|s| (s.settings.notify.clone(), s.tasks.iter().find(|t| t.id == id).cloned()));
    let Some(task) = task else { return };
    if !cfg.on_each_task || !notify::any_configured(&cfg) {
        return;
    }
    let (title, body) = report::task_line(&task);
    notify::send(&cfg, &title, &body).await;
}

fn push_tail(buf: &mut String, line: &str) {
    buf.push_str(line);
    buf.push('\n');
    const MAX: usize = 64 * 1024;
    if buf.len() > MAX {
        let mut cut = buf.len() - MAX;
        while !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

/// 日志：写文件 + 实时推给界面
struct LogWriter {
    core: Arc<Core>,
    id: String,
    file: std::sync::Mutex<Option<std::fs::File>>,
}

impl LogWriter {
    fn open(core: Arc<Core>, id: String, path: std::path::PathBuf) -> Self {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
        Self { core, id, file: std::sync::Mutex::new(file) }
    }
    fn line(&self, s: &str) {
        use std::io::Write;
        let stamped = format!("[{}] {}", Local::now().format("%H:%M:%S"), s);
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{}", stamped);
        }
        self.core.emit_log(&self.id, &stamped);
    }
}
