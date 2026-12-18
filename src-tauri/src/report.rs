//! 战报生成

use crate::agents::truncate;
use crate::models::*;
use chrono::{DateTime, Duration, Local};

pub fn status_label(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Queued => "排队中",
        TaskStatus::Running => "执行中",
        TaskStatus::WaitingReset => "等额度",
        TaskStatus::Done => "完成",
        TaskStatus::Failed => "失败",
        TaskStatus::Canceled => "已取消",
    }
}

/// 单个任务的推送内容
pub fn task_line(t: &Task) -> (String, String) {
    let ok = t.status == TaskStatus::Done;
    let title = format!("{} {}", if ok { "✅" } else { "❌" }, t.title);
    let mut body = format!("{} · {}", t.agent.label(), status_label(t.status));
    if let (Some(a), Some(b)) = (t.started_at, t.finished_at) {
        body.push_str(&format!(" · 用时 {}", fmt_dur(b - a)));
    }
    if t.limit_hits > 0 {
        body.push_str(&format!(" · 撞额度 {} 次", t.limit_hits));
    }
    if let Some(br) = &t.branch {
        body.push_str(&format!("\n分支：{}（改动 {} 个文件）", br, t.changed_files));
    }
    if ok {
        if let Some(r) = &t.result {
            body.push_str(&format!("\n结果：{}", truncate(r, 300)));
        }
    } else if let Some(e) = &t.error {
        body.push_str(&format!("\n原因：{}", truncate(e, 300)));
    }
    (title, body)
}

/// 汇总从 `since` 到现在结束的任务，以及还没跑完的任务
pub fn build(s: &AppState, since: Option<DateTime<Local>>, label: &str) -> Report {
    let now = Local::now();
    let since = since.unwrap_or(now - Duration::hours(24));
    let finished: Vec<&Task> = s
        .tasks
        .iter()
        .filter(|t| t.status.is_finished() && t.status != TaskStatus::Canceled && t.finished_at.map(|f| f >= since).unwrap_or(false))
        .collect();
    let pending: Vec<&Task> = s.tasks.iter().filter(|t| !t.status.is_finished()).collect();
    let done = finished.iter().filter(|t| t.status == TaskStatus::Done).count() as u32;
    let failed = finished.iter().filter(|t| t.status == TaskStatus::Failed).count() as u32;
    let limit_hits: u32 = finished.iter().chain(pending.iter()).map(|t| t.limit_hits).sum();

    let mut body = format!(
        "✅ 完成 {}   ❌ 失败 {}   ⏳ 未完成 {}   🔋 撞额度 {} 次\n",
        done,
        failed,
        pending.len(),
        limit_hits
    );
    for t in finished.iter().filter(|t| t.status == TaskStatus::Done) {
        body.push_str(&format!("\n✅ {}（{}）", t.title, t.agent.label()));
        if let Some(br) = &t.branch {
            body.push_str(&format!("\n   分支 {} · 改动 {} 个文件", br, t.changed_files));
        }
        if let Some(r) = &t.result {
            body.push_str(&format!("\n   {}", truncate(r, 140)));
        }
    }
    for t in finished.iter().filter(|t| t.status == TaskStatus::Failed) {
        body.push_str(&format!("\n❌ {}（{}）", t.title, t.agent.label()));
        if let Some(e) = &t.error {
            body.push_str(&format!("\n   {}", truncate(e, 140)));
        }
    }
    for t in &pending {
        let when = t.resume_at.map(|r| format!("，{} 续跑", r.format("%H:%M"))).unwrap_or_default();
        body.push_str(&format!("\n⏳ {}（{}{}）", t.title, status_label(t.status), when));
    }

    Report {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: now,
        title: format!("🌙 AI 夜班 · {} {}", label, now.format("%m/%d %H:%M")),
        done,
        failed,
        pending: pending.len() as u32,
        limit_hits,
        body,
    }
}

fn fmt_dur(d: Duration) -> String {
    let m = d.num_minutes();
    if m < 1 {
        format!("{} 秒", d.num_seconds().max(0))
    } else if m < 60 {
        format!("{} 分钟", m)
    } else {
        format!("{} 小时 {} 分", m / 60, m % 60)
    }
}
