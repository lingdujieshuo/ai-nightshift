//! 读取 Codex（桌面版 / CLI / VS Code 插件共用）的本地会话记录 ~/.codex/sessions，
//! 识别“因额度用完而中断”的会话，并算出额度重置时间。
//!
//! 记录文件格式（每行一个 JSON）：
//! {"timestamp":"…","type":"session_meta","payload":{"id":"<thread id>","cwd":"…","originator":"…"}}
//! {"timestamp":"…","type":"event_msg","payload":{"type":"user_message","message":"…"}}
//! {"timestamp":"…","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":100,"resets_at":1766…}}}}
//! {"timestamp":"…","type":"event_msg","payload":{"type":"error","message":"You've hit your usage limit…","codex_error_info":"usage_limit_exceeded"}}

use crate::limits;
use chrono::{DateTime, Local, TimeZone};
use serde::Serialize;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime};

#[derive(Debug, Clone, Serialize)]
pub struct CodexSession {
    pub id: String,
    pub title: String,
    pub cwd: String,
    /// 桌面版 / 命令行 / VS Code …
    pub source: String,
    pub file: String,
    pub updated_at: DateTime<Local>,
    /// limit = 额度中断；active = 正在运行；idle = 正常结束/空闲
    pub status: String,
    pub limit_at: Option<DateTime<Local>>,
    pub limit_message: Option<String>,
    pub reset_at: Option<DateTime<Local>>,
    /// 最后一条 AI 回复（预览）
    pub last_reply: Option<String>,
    /// 由界面填写：是否已被 AI 夜班接管
    #[serde(default)]
    pub taken_over: bool,
}

/// Codex 数据目录：设置里填的 > 环境变量 CODEX_HOME > ~/.codex
pub fn codex_home(custom: &str) -> PathBuf {
    if !custom.trim().is_empty() {
        return PathBuf::from(custom.trim());
    }
    if let Some(h) = std::env::var_os("CODEX_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    home.join(".codex")
}

/// 列出最近 `max_age` 内更新过的会话（新的在前）
pub fn scan(home: &Path, max_age: StdDuration, limit: usize) -> Vec<CodexSession> {
    let root = home.join("sessions");
    let cutoff = SystemTime::now().checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    collect(&root, 0, cutoff, &mut files);
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().take(limit).filter_map(|(_, p)| parse_file(&p)).collect()
}

fn collect(dir: &Path, depth: usize, cutoff: SystemTime, out: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            if depth < 4 {
                // 目录按 年/月/日 组织，太旧的目录也会被跳过（mtime 早于 cutoff 的日目录不会再有新文件）
                if depth >= 2 {
                    if let Ok(m) = md.modified() {
                        if m < cutoff {
                            continue;
                        }
                    }
                }
                collect(&p, depth + 1, cutoff, out);
            }
        } else if p.extension().map(|x| x == "jsonl").unwrap_or(false) {
            if let Ok(m) = md.modified() {
                if m >= cutoff {
                    out.push((m, p));
                }
            }
        }
    }
}

/// 解析单个会话记录
pub fn parse_file(path: &Path) -> Option<CodexSession> {
    let md = std::fs::metadata(path).ok()?;
    let mtime: DateTime<Local> = md.modified().ok()?.into();
    let head = read_head(path, 256 * 1024)?;
    let tail = read_tail(path, 1024 * 1024)?;
    let mut s = parse_text(&head, &tail, mtime)?;
    s.file = path.to_string_lossy().to_string();
    if s.id.is_empty() {
        s.id = id_from_filename(path).unwrap_or_default();
    }
    if s.id.is_empty() {
        return None;
    }
    Some(s)
}

/// 从文件头（会话信息、标题）和文件尾（最近状态）解析
pub fn parse_text(head: &str, tail: &str, mtime: DateTime<Local>) -> Option<CodexSession> {
    let mut id = String::new();
    let mut cwd = String::new();
    let mut originator = String::new();
    let mut title: Option<String> = None;

    for line in head.lines().take(400) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let (ty, p) = split(&v);
        if ty == "session_meta" && id.is_empty() {
            id = str_of(p, "id").or_else(|| str_of(p, "session_id")).unwrap_or_default();
            cwd = str_of(p, "cwd").unwrap_or_default();
            originator = str_of(p, "originator").unwrap_or_default();
        }
        if title.is_none() {
            if let Some(t) = user_text(ty, p) {
                title = Some(t);
            }
        }
        if !id.is_empty() && title.is_some() {
            break;
        }
    }

    // 扫描尾部，按时间顺序跟踪状态
    let mut limit: Option<(DateTime<Local>, String)> = None;
    let mut rate_reset: Option<DateTime<Local>> = None;
    let mut last_reply: Option<String> = None;
    let mut last_ts: Option<DateTime<Local>> = None;
    let mut turn_open = false;

    let mut lines = tail.lines();
    if tail.len() >= 1024 * 1024 {
        lines.next(); // 第一行可能被截断
    }
    for line in lines {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ts = v
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Local));
        if ts.is_some() {
            last_ts = ts;
        }
        let now_ts = ts.or(last_ts).unwrap_or(mtime);
        let (ty, p) = split(&v);
        if ty != "event_msg" {
            continue;
        }
        let ety = p.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ety {
            "user_message" => {
                limit = None;
                turn_open = true;
            }
            "agent_message" => {
                if let Some(m) = str_of(p, "message") {
                    last_reply = Some(m);
                }
                limit = None;
            }
            "task_started" | "turn_started" => turn_open = true,
            "task_complete" | "turn_complete" | "turn_aborted" => turn_open = false,
            "token_count" => {
                if let Some(rl) = p.get("rate_limits") {
                    rate_reset = exhausted_reset(rl, now_ts).or(rate_reset.filter(|r| *r > now_ts));
                }
            }
            "error" | "stream_error" => {
                let msg = str_of(p, "message").unwrap_or_default();
                let info = p.get("codex_error_info").map(|x| x.to_string()).unwrap_or_default();
                let is_limit = info.contains("usage_limit_exceeded")
                    || info.contains("rate_limit_exceeded")
                    || limits::detect_limit(&msg, now_ts).is_some();
                if is_limit {
                    limit = Some((now_ts, msg));
                }
            }
            _ => {}
        }
    }

    let (status, limit_at, limit_message, reset_at) = match &limit {
        Some((at, msg)) => {
            let reset = rate_reset.filter(|r| r > at).or_else(|| limits::parse_reset(msg, *at));
            ("limit".to_string(), Some(*at), Some(first_line(msg)), reset)
        }
        None => {
            let recent = (Local::now() - mtime).num_seconds() < 120;
            (if turn_open && recent { "active" } else { "idle" }.to_string(), None, None, None)
        }
    };

    Some(CodexSession {
        id,
        title: title.unwrap_or_else(|| "（无标题会话）".into()),
        cwd,
        source: source_label(&originator),
        file: String::new(),
        updated_at: mtime,
        status,
        limit_at,
        limit_message,
        reset_at,
        last_reply: last_reply.map(|r| crate::agents::truncate(&r, 200)),
        taken_over: false,
    })
}

fn split(v: &Value) -> (&str, &Value) {
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let p = v.get("payload").unwrap_or(v);
    (ty, p)
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string()).filter(|s| !s.is_empty())
}

/// 取用户真正输入的第一句话作为标题（跳过系统注入的上下文）
fn user_text(ty: &str, p: &Value) -> Option<String> {
    let raw = if ty == "event_msg" && p.get("type").and_then(|t| t.as_str()) == Some("user_message") {
        str_of(p, "message")
    } else if ty == "response_item"
        && p.get("type").and_then(|t| t.as_str()) == Some("message")
        && p.get("role").and_then(|t| t.as_str()) == Some("user")
    {
        p.get("content").and_then(|c| c.as_array()).and_then(|arr| {
            arr.iter().find_map(|i| i.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
        })
    } else {
        None
    }?;
    let t = raw.trim();
    if t.is_empty() || t.starts_with('<') || t.starts_with("# AGENTS.md") {
        return None;
    }
    Some(crate::agents::truncate(&clean_markdown(t.lines().next().unwrap_or(t)), 60))
}

/// [文字](链接) -> 文字，去掉 ** 等标记
fn clean_markdown(s: &str) -> String {
    static LINK: once_cell::sync::Lazy<regex::Regex> =
        once_cell::sync::Lazy::new(|| regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap());
    let s = LINK.replace_all(s, "$1");
    s.replace("**", "").replace('`', "").trim().to_string()
}

/// 从 rate_limits 里找“已用满”的窗口的重置时间
fn exhausted_reset(rl: &Value, at: DateTime<Local>) -> Option<DateTime<Local>> {
    let reached = rl.get("rate_limit_reached_type").map(|v| !v.is_null()).unwrap_or(false);
    let mut best: Option<DateTime<Local>> = None;
    let mut fallback: Option<(f64, DateTime<Local>)> = None;
    for key in ["primary", "secondary"] {
        let Some(w) = rl.get(key) else { continue };
        let used = w.get("used_percent").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let reset = w
            .get("resets_at")
            .and_then(|x| x.as_i64())
            .and_then(|s| Local.timestamp_opt(s, 0).single())
            .or_else(|| {
                w.get("resets_in_seconds").and_then(|x| x.as_i64()).map(|s| at + chrono::Duration::seconds(s))
            });
        let Some(reset) = reset else { continue };
        if used >= 99.5 {
            best = Some(best.map_or(reset, |b| b.max(reset)));
        }
        if fallback.map_or(true, |(u, _)| used > u) {
            fallback = Some((used, reset));
        }
    }
    best.or_else(|| if reached { fallback.map(|f| f.1) } else { None })
}

fn source_label(o: &str) -> String {
    let l = o.to_lowercase();
    if l.contains("desktop") || l.contains("app") || l.contains("chatgpt") {
        "桌面版".into()
    } else if l.contains("vscode") || l.contains("ide") {
        "VS Code".into()
    } else if l.contains("exec") {
        "命令行(exec)".into()
    } else if l.contains("cli") || l == "codex" {
        "命令行".into()
    } else if o.is_empty() {
        "Codex".into()
    } else {
        o.to_string()
    }
}

fn first_line(s: &str) -> String {
    crate::agents::truncate(s.lines().next().unwrap_or(s).trim(), 200)
}

fn id_from_filename(p: &Path) -> Option<String> {
    // rollout-2026-12-19T10-00-00-<uuid>.jsonl
    let name = p.file_stem()?.to_string_lossy().to_string();
    let name = name.split('_').next()?.to_string();
    if name.len() >= 36 {
        Some(name[name.len() - 36..].to_string())
    } else {
        None
    }
}

fn read_head(p: &Path, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut buf = Vec::new();
    f.by_ref().take(max).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).to_string())
}

fn read_tail(p: &Path, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"timestamp":"2026-12-19T02:00:00.000Z","type":"session_meta","payload":{"session_id":"s-1","id":"019b2f00-1111-7222-8333-944445555666","timestamp":"2026-12-19T02:00:00Z","cwd":"D:\\proj\\app","originator":"codex_desktop","cli_version":"0.179.0"}}
{"timestamp":"2026-12-19T02:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}
{"timestamp":"2026-12-19T02:00:01.000Z","type":"event_msg","payload":{"type":"user_message","message":"把登录页重构成 React 组件\n并补测试"}}
{"timestamp":"2026-12-19T02:00:02.000Z","type":"event_msg","payload":{"type":"task_started"}}
{"timestamp":"2026-12-19T02:10:00.000Z","type":"event_msg","payload":{"type":"agent_message","message":"已经完成一半，正在改表单"}}
{"timestamp":"2026-12-19T02:20:00.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":{"used_percent":100.0,"window_minutes":300,"resets_at":1797664800},"secondary":{"used_percent":40.0,"window_minutes":10080,"resets_at":1798164800},"rate_limit_reached_type":"rate_limit_reached"}}}
{"timestamp":"2026-12-19T02:20:01.000Z","type":"event_msg","payload":{"type":"error","message":"You've hit your usage limit. Upgrade to Pro or try again at 7:30 AM.","codex_error_info":"usage_limit_exceeded"}}
{"timestamp":"2026-12-19T02:20:01.000Z","type":"event_msg","payload":{"type":"task_complete","last_agent_message":null}}
"#;

    #[test]
    fn detects_limit_with_rate_limit_reset() {
        let mtime = Local::now();
        let s = parse_text(SAMPLE, SAMPLE, mtime).unwrap();
        assert_eq!(s.id, "019b2f00-1111-7222-8333-944445555666");
        assert_eq!(s.cwd, "D:\\proj\\app");
        assert_eq!(s.source, "桌面版");
        assert_eq!(s.title, "把登录页重构成 React 组件");
        assert_eq!(s.status, "limit");
        assert_eq!(s.reset_at.unwrap().timestamp(), 1797664800);
        assert!(s.limit_message.unwrap().contains("usage limit"));
        assert_eq!(s.last_reply.as_deref(), Some("已经完成一半，正在改表单"));
    }

    #[test]
    fn resumed_session_is_not_limit() {
        let more = format!(
            "{}{}\n{}\n",
            SAMPLE,
            r#"{"timestamp":"2026-12-19T08:00:00.000Z","type":"event_msg","payload":{"type":"user_message","message":"继续"}}"#,
            r#"{"timestamp":"2026-12-19T08:05:00.000Z","type":"event_msg","payload":{"type":"agent_message","message":"全部完成"}}"#
        );
        let s = parse_text(&more, &more, Local::now() - chrono::Duration::hours(1)).unwrap();
        assert_eq!(s.status, "idle");
        assert!(s.limit_at.is_none());
    }

    #[test]
    fn limit_without_rate_limits_uses_message() {
        let t = r#"{"timestamp":"2026-12-19T02:00:00.000Z","type":"session_meta","payload":{"id":"abc","cwd":"/p","originator":"codex_cli_rs"}}
{"timestamp":"2026-12-19T02:20:01.000Z","type":"event_msg","payload":{"type":"error","message":"You've hit your usage limit. try again in 3 hours 5 minutes."}}
"#;
        let s = parse_text(t, t, Local::now()).unwrap();
        assert_eq!(s.status, "limit");
        assert_eq!(s.source, "命令行");
        let at = DateTime::parse_from_rfc3339("2026-12-19T02:20:01Z").unwrap().with_timezone(&Local);
        assert_eq!(s.reset_at.unwrap(), at + chrono::Duration::minutes(185));
    }

    #[test]
    fn markdown_title() {
        assert_eq!(
            clean_markdown("[https://github.com/a/b](https://github.com/a/b) 这个项目做成 **Windows** 版"),
            "https://github.com/a/b 这个项目做成 Windows 版"
        );
    }

    #[test]
    fn id_from_name() {
        let p = Path::new("/x/rollout-2026-12-19T10-00-00-019b2f00-1111-7222-8333-944445555666.jsonl");
        assert_eq!(id_from_filename(p).unwrap(), "019b2f00-1111-7222-8333-944445555666");
    }
}

/// 为一个 Codex 会话生成“接管续跑”任务
pub fn takeover_task(s: &CodexSession, settings: &crate::models::Settings, now: DateTime<Local>) -> crate::models::Task {
    use crate::models::{AgentKind, Task, TaskStatus};
    let resume_at = s
        .reset_at
        .filter(|r| *r > now)
        .map(|r| r + chrono::Duration::minutes(settings.resume_grace_minutes.max(0)));
    Task {
        id: uuid::Uuid::new_v4().to_string(),
        title: format!("续跑：{}", s.title),
        prompt: format!(
            "接管 Codex {} 会话 {}\n原任务：{}\n中断原因：{}",
            s.source,
            s.id,
            s.title,
            s.limit_message.clone().unwrap_or_else(|| "手动续跑".into())
        ),
        agent: AgentKind::Codex,
        workdir: s.cwd.clone(),
        use_worktree: false,
        model: String::new(),
        priority: 10,
        status: if resume_at.is_some() { TaskStatus::WaitingReset } else { TaskStatus::Queued },
        attempts: 0,
        max_retries: 2,
        failures: 0,
        timeout_minutes: 240,
        created_at: now,
        started_at: None,
        finished_at: None,
        resume_at,
        session_id: Some(s.id.clone()),
        run_dir: None,
        branch: None,
        base_commit: None,
        result: None,
        error: resume_at.map(|r| format!("等待 Codex 额度恢复，{} 自动续跑", r.format("%m-%d %H:%M"))),
        limit_hits: if s.status == "limit" { 1 } else { 0 },
        changed_files: 0,
        external: true,
        busy_hits: 0,
        fork_next: false,
        forked: false,
    }
}
