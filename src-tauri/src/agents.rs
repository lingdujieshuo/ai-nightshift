//! 各家 AI 命令行工具的调用方式与输出解析。
//! 任务内容一律通过标准输入传给工具，避免 Windows 下命令行转义问题。

use crate::models::{AgentKind, PermissionMode, Settings, Task};
use serde_json::Value;
use std::path::PathBuf;

pub const CONTINUE_PROMPT: &str = "你之前的工作因为额度用完被中断了，现在额度已经恢复。请检查当前进度，从中断的地方继续把任务做完，不要重复已经完成的部分。完成后用几句话总结做了什么。";

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub stdin: String,
}

/// 生成本次运行的命令。`resume` 表示这是被限额打断后的续跑。
pub fn build_command(task: &Task, settings: &Settings, resume: bool) -> Result<CommandSpec, String> {
    let cfg = settings
        .agents
        .get(&task.agent)
        .ok_or_else(|| format!("没有找到 {} 的配置", task.agent.label()))?;
    let model = task.model.trim();
    let mut args: Vec<String> = Vec::new();
    let stdin;
    let program_name;

    match task.agent {
        AgentKind::Claude => {
            program_name = cfg.command.clone();
            args.extend(["-p", "--output-format", "stream-json", "--verbose"].map(String::from));
            match settings.permission_mode {
                PermissionMode::Safe => args.extend(["--permission-mode", "acceptEdits"].map(String::from)),
                PermissionMode::Full => args.push("--dangerously-skip-permissions".into()),
            }
            if !model.is_empty() {
                args.extend(["--model".to_string(), model.to_string()]);
            }
            match (&task.session_id, resume) {
                (Some(sid), true) => {
                    args.extend(["--resume".to_string(), sid.clone()]);
                    stdin = CONTINUE_PROMPT.to_string();
                }
                (None, true) => stdin = continuation_prompt(&task.prompt),
                _ => stdin = task.prompt.clone(),
            }
        }
        AgentKind::Codex => {
            program_name = cfg.command.clone();
            // 参数顺序：exec [全局参数] [resume <会话ID>] <提示词>，额外参数必须放在子命令前
            args.extend(["exec", "--json", "--skip-git-repo-check"].map(String::from));
            match settings.permission_mode {
                PermissionMode::Safe => args.extend(["--sandbox", "workspace-write"].map(String::from)),
                PermissionMode::Full => args.push("--dangerously-bypass-approvals-and-sandbox".into()),
            }
            if !model.is_empty() {
                args.extend(["-m".to_string(), model.to_string()]);
            }
            args.extend(split_args(&cfg.extra_args));
            match (&task.session_id, resume) {
                (Some(sid), true) => {
                    let sub = if task.fork_next { "fork" } else { "resume" };
                    args.extend([sub.to_string(), sid.clone(), "-".to_string()]);
                    stdin = CONTINUE_PROMPT.to_string();
                }
                (None, true) => {
                    args.push("-".into());
                    stdin = continuation_prompt(&task.prompt);
                }
                _ => {
                    args.push("-".into());
                    stdin = task.prompt.clone();
                }
            }
        }
        AgentKind::Gemini => {
            program_name = cfg.command.clone();
            match settings.permission_mode {
                PermissionMode::Safe => args.extend(["--approval-mode", "auto_edit"].map(String::from)),
                PermissionMode::Full => args.push("--yolo".into()),
            }
            if !model.is_empty() {
                args.extend(["-m".to_string(), model.to_string()]);
            }
            stdin = if resume { continuation_prompt(&task.prompt) } else { task.prompt.clone() };
        }
        AgentKind::Custom => {
            let parts = split_args(&settings.custom_command);
            let (first, rest) = parts.split_first().ok_or("自定义命令为空，请在设置里填写")?;
            program_name = first.clone();
            args.extend(rest.iter().cloned());
            stdin = if resume { continuation_prompt(&task.prompt) } else { task.prompt.clone() };
        }
    }
    if task.agent != AgentKind::Codex {
        args.extend(split_args(&cfg.extra_args));
    }
    if program_name.trim().is_empty() {
        return Err(format!("{} 的命令为空，请在设置里填写", task.agent.label()));
    }
    let program = resolve_program(program_name.trim())
        .ok_or_else(|| format!("找不到命令 `{}`，请确认已安装并在设置里填写完整路径", program_name.trim()))?;
    Ok(CommandSpec { program, args, stdin })
}

/// 没有会话 ID 可以续接时，用“提示词 + 原任务”的方式继续
pub fn continuation_prompt(original: &str) -> String {
    format!(
        "注意：这个任务之前执行到一半因为额度用完被中断了，当前目录里可能已经有部分进度。\n请先检查现状（例如看看文件和 git 改动），然后从中断处继续完成，不要重复已经完成的部分。\n\n原始任务：\n{}",
        original
    )
}

/// 解析工具输出，提取会话 ID、最终回复，并把 JSON 事件转成人能看懂的日志
#[derive(Debug, Default)]
pub struct OutputParser {
    pub session_id: Option<String>,
    pub final_text: Option<String>,
    pub reported_error: bool,
    pub last_text: Option<String>,
}

impl OutputParser {
    /// 输入一行原始输出，返回要显示的日志（None 表示不显示）
    pub fn feed(&mut self, agent: AgentKind, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        if !trimmed.starts_with('{') {
            self.last_text = Some(trimmed.to_string());
            return Some(trimmed.to_string());
        }
        let v: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return Some(trimmed.to_string()),
        };
        match agent {
            AgentKind::Claude => self.feed_claude(&v),
            AgentKind::Codex => self.feed_codex(&v),
            _ => Some(trimmed.to_string()),
        }
    }

    fn feed_claude(&mut self, v: &Value) -> Option<String> {
        if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
            self.session_id = Some(sid.to_string());
        }
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "system" => {
                let model = v.get("model").and_then(|m| m.as_str()).unwrap_or("");
                Some(format!("▶ 会话开始 {}", model))
            }
            "assistant" => {
                let mut out = Vec::new();
                if let Some(arr) = v.pointer("/message/content").and_then(|c| c.as_array()) {
                    for item in arr {
                        match item.get("type").and_then(|t| t.as_str()) {
                            Some("text") => {
                                if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                                    self.last_text = Some(t.to_string());
                                    out.push(t.trim().to_string());
                                }
                            }
                            Some("tool_use") => {
                                let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
                                let input = item.get("input").map(short_json).unwrap_or_default();
                                out.push(format!("🔧 {} {}", name, input));
                            }
                            _ => {}
                        }
                    }
                }
                if out.is_empty() {
                    None
                } else {
                    Some(out.join("\n"))
                }
            }
            "user" => None,
            "result" => {
                let is_error = v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false);
                let text = v.get("result").and_then(|r| r.as_str()).unwrap_or("").to_string();
                self.reported_error = is_error;
                if !text.is_empty() {
                    self.final_text = Some(text.clone());
                }
                let cost = v.get("total_cost_usd").and_then(|c| c.as_f64());
                let turns = v.get("num_turns").and_then(|c| c.as_u64());
                let mut s = format!("{} 结束", if is_error { "✖" } else { "✔" });
                if let Some(t) = turns {
                    s.push_str(&format!("（{} 轮", t));
                    if let Some(c) = cost {
                        s.push_str(&format!("，折合 API 价 ${:.2}", c));
                    }
                    s.push('）');
                }
                if is_error && !text.is_empty() {
                    s.push_str(&format!("：{}", text));
                }
                Some(s)
            }
            _ => None,
        }
    }

    fn feed_codex(&mut self, v: &Value) -> Option<String> {
        // 兼容新旧两种事件格式
        for key in ["thread_id", "session_id", "conversation_id"] {
            if let Some(s) = v.get(key).and_then(|s| s.as_str()) {
                self.session_id = Some(s.to_string());
            }
        }
        let ty = v
            .get("type")
            .and_then(|t| t.as_str())
            .or_else(|| v.pointer("/msg/type").and_then(|t| t.as_str()))
            .unwrap_or("");
        let item = v.get("item").or_else(|| v.get("msg")).unwrap_or(v);
        let item_ty = item.get("type").and_then(|t| t.as_str()).unwrap_or(ty);
        let text = item
            .get("text")
            .or_else(|| item.get("message"))
            .and_then(|t| t.as_str())
            .map(|s| s.to_string());

        if ty.contains("error") || ty == "turn.failed" {
            let msg = v
                .pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("未知错误");
            self.reported_error = true;
            self.last_text = Some(msg.to_string());
            return Some(format!("✖ {}", msg));
        }
        match item_ty {
            "agent_message" => {
                if let Some(t) = &text {
                    self.last_text = Some(t.clone());
                    self.final_text = Some(t.clone());
                }
                text
            }
            "command_execution" | "exec_command_begin" => {
                let cmd = item.get("command").map(short_json).unwrap_or_default();
                if ty.ends_with("started") || item_ty == "exec_command_begin" {
                    Some(format!("🔧 {}", cmd))
                } else {
                    None
                }
            }
            "file_change" | "patch_apply_begin" => Some("📝 修改文件".into()),
            "reasoning" | "agent_reasoning" => None,
            _ => {
                if ty == "thread.started" {
                    Some("▶ 会话开始".into())
                } else if ty == "turn.completed" {
                    Some("✔ 本轮完成".into())
                } else {
                    None
                }
            }
        }
    }

    /// 结果摘要：优先用最终结果，没有就用最后一段文字
    pub fn summary(&self) -> Option<String> {
        self.final_text.clone().or_else(|| self.last_text.clone())
    }
}

fn short_json(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            // 常见字段优先展示
            for k in ["command", "file_path", "path", "pattern", "url", "description"] {
                if let Some(Value::String(s)) = map.get(k) {
                    return truncate(s, 160);
                }
            }
            v.to_string()
        }
        _ => v.to_string(),
    };
    truncate(&s, 160)
}

pub fn truncate(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// 简单的参数拆分，支持双引号/单引号
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for ch in s.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                has = true;
            }
            None if ch.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            None => cur.push(ch),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 在 PATH 里找可执行文件（Windows 下会补 .exe/.cmd/.bat）
pub fn resolve_program(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(name);
    if p.components().count() > 1 || p.is_absolute() {
        return if p.exists() { Some(p) } else { None };
    }
    let exts: Vec<String> = if cfg!(windows) {
        let mut v: Vec<String> = vec![".exe".into(), ".cmd".into(), ".bat".into(), ".com".into()];
        if std::path::Path::new(name).extension().is_some() {
            v.insert(0, String::new());
        }
        v
    } else {
        vec![String::new()]
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(extra_bin_dirs());
    for dir in dirs {
        for ext in &exts {
            let cand = dir.join(format!("{}{}", name, ext));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// 常见的 CLI 安装位置（图形界面启动时 PATH 往往不完整）
pub fn extra_bin_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if let Some(h) = &home {
        v.push(h.join(".local").join("bin"));
        v.push(h.join(".claude").join("local"));
        v.push(h.join(".npm-global").join("bin"));
        v.push(h.join(".bun").join("bin"));
        v.push(h.join(".volta").join("bin"));
        v.push(h.join(".cargo").join("bin"));
    }
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA") {
            v.push(PathBuf::from(a).join("npm"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            v.push(PathBuf::from(&l).join("Programs").join("claude"));
            v.push(PathBuf::from(l).join("pnpm"));
        }
    } else {
        v.push(PathBuf::from("/opt/homebrew/bin"));
        v.push(PathBuf::from("/usr/local/bin"));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_quotes() {
        assert_eq!(split_args(r#"aider --yes "--message-file" -"#), vec!["aider", "--yes", "--message-file", "-"]);
        assert_eq!(split_args(r#"a "b c" '' d"#), vec!["a", "b c", "", "d"]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn codex_resume_command_shape() {
        let mut settings = Settings::default();
        settings.agents.get_mut(&AgentKind::Codex).unwrap().command = std::env::current_exe().unwrap().to_string_lossy().to_string();
        settings.agents.get_mut(&AgentKind::Codex).unwrap().extra_args = "-c foo=bar".into();
        let t: Task = serde_json::from_value(serde_json::json!({
            "id":"x","title":"t","prompt":"p","agent":"codex","status":"queued",
            "created_at":"2026-12-19T10:00:00+11:00","session_id":"019b-abc","external":true
        })).unwrap();
        let spec = build_command(&t, &settings, true).unwrap();
        assert_eq!(
            spec.args,
            vec!["exec","--json","--skip-git-repo-check","--sandbox","workspace-write","-c","foo=bar","resume","019b-abc","-"]
        );
        assert_eq!(spec.stdin, CONTINUE_PROMPT);
        let mut tf = t.clone();
        tf.fork_next = true;
        let specf = build_command(&tf, &settings, true).unwrap();
        assert_eq!(&specf.args[7..], &["fork", "019b-abc", "-"]);
        let spec2 = build_command(&t, &settings, false).unwrap();
        assert_eq!(spec2.args.last().unwrap(), "-");
        assert_eq!(spec2.stdin, "p");
    }

    #[test]
    fn parse_claude_stream() {
        let mut p = OutputParser::default();
        p.feed(AgentKind::Claude, r#"{"type":"system","subtype":"init","session_id":"abc-123","model":"claude-opus"}"#);
        let line = p
            .feed(
                AgentKind::Claude,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"npm test"}}]},"session_id":"abc-123"}"#,
            )
            .unwrap();
        assert!(line.contains("Bash") && line.contains("npm test"));
        p.feed(
            AgentKind::Claude,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"全部完成","num_turns":5,"total_cost_usd":0.42,"session_id":"abc-123"}"#,
        );
        assert_eq!(p.session_id.as_deref(), Some("abc-123"));
        assert_eq!(p.summary().as_deref(), Some("全部完成"));
        assert!(!p.reported_error);
    }

    #[test]
    fn parse_codex_events() {
        let mut p = OutputParser::default();
        p.feed(AgentKind::Codex, r#"{"type":"thread.started","thread_id":"t-9"}"#);
        p.feed(AgentKind::Codex, r#"{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"改好了"}}"#);
        assert_eq!(p.session_id.as_deref(), Some("t-9"));
        assert_eq!(p.summary().as_deref(), Some("改好了"));
        let l = p.feed(AgentKind::Codex, r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#).unwrap();
        assert!(l.contains("usage limit"));
        assert!(p.reported_error);
    }
}
