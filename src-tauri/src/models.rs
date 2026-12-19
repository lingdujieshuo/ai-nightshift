use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 支持的 AI 工具
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    Gemini,
    Custom,
}

impl AgentKind {
    pub fn all() -> [AgentKind; 4] {
        [AgentKind::Claude, AgentKind::Codex, AgentKind::Gemini, AgentKind::Custom]
    }
    pub fn label(&self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex CLI",
            AgentKind::Gemini => "Gemini CLI",
            AgentKind::Custom => "自定义命令",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 排队中
    Queued,
    /// 正在执行
    Running,
    /// 额度用完，等待重置后自动续跑
    WaitingReset,
    /// 完成
    Done,
    /// 失败（重试次数用完或出错）
    Failed,
    /// 用户取消
    Canceled,
}

impl TaskStatus {
    pub fn is_finished(&self) -> bool {
        matches!(self, TaskStatus::Done | TaskStatus::Failed | TaskStatus::Canceled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub agent: AgentKind,
    /// 工作目录（项目目录），可为空 —— 为空时在应用数据目录下的临时目录执行（适合纯调研任务）
    #[serde(default)]
    pub workdir: String,
    /// 在独立的 git worktree + 新分支里执行，不碰你的工作区
    #[serde(default)]
    pub use_worktree: bool,
    #[serde(default)]
    pub model: String,
    /// 数字越大越先执行
    #[serde(default)]
    pub priority: i32,
    pub status: TaskStatus,
    /// 已执行次数（每次被限额打断后续跑也算一次）
    #[serde(default)]
    pub attempts: u32,
    /// 因“非限额原因”失败时，最多重试几次
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// 非限额失败次数
    #[serde(default)]
    pub failures: u32,
    /// 单次运行超时（分钟）
    #[serde(default = "default_timeout")]
    pub timeout_minutes: u64,
    pub created_at: DateTime<Local>,
    #[serde(default)]
    pub started_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Local>>,
    /// 等到这个时间再续跑
    #[serde(default)]
    pub resume_at: Option<DateTime<Local>>,
    /// AI 工具的会话 ID（用于原会话续跑）
    #[serde(default)]
    pub session_id: Option<String>,
    /// 实际执行目录（worktree 路径或工作目录）
    #[serde(default)]
    pub run_dir: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// 创建 worktree 时的起点提交，用来统计改动
    #[serde(default)]
    pub base_commit: Option<String>,
    /// 最终结果摘要（AI 最后的回复）
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// 额度打断次数
    #[serde(default)]
    pub limit_hits: u32,
    /// 是否有文件改动被提交到分支
    #[serde(default)]
    pub changed_files: u32,
    /// 接管的外部会话（例如 Codex 桌面版里额度中断的对话），第一次运行就用原会话续跑
    #[serde(default)]
    pub external: bool,
    /// 会话被其他程序（如 Codex 桌面版）占用而推迟的次数
    #[serde(default)]
    pub busy_hits: u32,
    /// 下次运行改用 fork：复制原对话历史到新会话继续（原对话被桌面版占用时）
    #[serde(default)]
    pub fork_next: bool,
    /// 已经 fork 到新会话
    #[serde(default)]
    pub forked: bool,
}

fn default_max_retries() -> u32 {
    2
}
fn default_timeout() -> u64 {
    180
}

/// 新建任务时前端传来的数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewTask {
    pub title: String,
    pub prompt: String,
    pub agent: AgentKind,
    #[serde(default)]
    pub workdir: String,
    #[serde(default)]
    pub use_worktree: bool,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_timeout")]
    pub timeout_minutes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// 只允许改文件（较安全）
    Safe,
    /// 完全放开（跳过所有确认，建议只配合 worktree 隔离使用）
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub enabled: bool,
    /// 可执行文件名或完整路径
    pub command: String,
    /// 额外参数（空格分隔）
    #[serde(default)]
    pub extra_args: String,
    /// 同一工具同时运行几个任务
    #[serde(default = "one")]
    pub max_parallel: usize,
}

fn one() -> usize {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookKind {
    Generic,
    Wecom,
    Feishu,
    Dingtalk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotifyConfig {
    #[serde(default)]
    pub telegram_token: String,
    #[serde(default)]
    pub telegram_chat_id: String,
    /// Bark 地址，如 https://api.day.app/你的Key
    #[serde(default)]
    pub bark_url: String,
    /// Server酱 SendKey
    #[serde(default)]
    pub serverchan_key: String,
    /// ntfy 主题完整地址，如 https://ntfy.sh/my-topic
    #[serde(default)]
    pub ntfy_url: String,
    #[serde(default)]
    pub webhook_url: String,
    #[serde(default = "default_webhook_kind")]
    pub webhook_kind: WebhookKind,
    /// 每个任务结束都推送
    #[serde(default)]
    pub on_each_task: bool,
    /// 撞到额度上限时推送
    #[serde(default)]
    pub on_limit: bool,
}

fn default_webhook_kind() -> WebhookKind {
    WebhookKind::Generic
}

impl Default for NotifyConfig {
    fn default() -> Self {
        Self {
            telegram_token: String::new(),
            telegram_chat_id: String::new(),
            bark_url: String::new(),
            serverchan_key: String::new(),
            ntfy_url: String::new(),
            webhook_url: String::new(),
            webhook_kind: WebhookKind::Generic,
            on_each_task: false,
            on_limit: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub agents: HashMap<AgentKind, AgentConfig>,
    /// 自定义命令模板，任务内容通过标准输入传入，例如：aider --yes --message-file -
    #[serde(default)]
    pub custom_command: String,
    pub permission_mode: PermissionMode,
    /// 只在夜间时段跑
    pub night_only: bool,
    /// HH:MM
    pub night_start: String,
    pub night_end: String,
    /// 有任务时阻止电脑睡眠
    pub keep_awake: bool,
    /// 每天几点发战报 HH:MM，空表示不发
    pub report_time: String,
    /// 识别到额度用完但解析不出重置时间时，等多少分钟再试
    pub fallback_wait_minutes: i64,
    /// 重置后多等几分钟再续跑（防止边界时刻还没真正恢复）
    pub resume_grace_minutes: i64,
    /// 新建任务默认用 worktree 隔离
    pub default_worktree: bool,
    pub notify: NotifyConfig,
    /// 自动接管 Codex（桌面版/命令行/插件）里因额度用完而中断的会话
    pub codex_watch: bool,
    /// 只接管最近多少小时内中断的会话
    pub codex_watch_hours: i64,
    /// Codex 数据目录，留空 = 自动（CODEX_HOME 或 ~/.codex）
    pub codex_home: String,
}

impl Default for Settings {
    fn default() -> Self {
        let mut agents = HashMap::new();
        agents.insert(
            AgentKind::Claude,
            AgentConfig { enabled: true, command: "claude".into(), extra_args: String::new(), max_parallel: 1 },
        );
        agents.insert(
            AgentKind::Codex,
            AgentConfig { enabled: true, command: "codex".into(), extra_args: String::new(), max_parallel: 1 },
        );
        agents.insert(
            AgentKind::Gemini,
            AgentConfig { enabled: true, command: "gemini".into(), extra_args: String::new(), max_parallel: 1 },
        );
        agents.insert(
            AgentKind::Custom,
            AgentConfig { enabled: false, command: String::new(), extra_args: String::new(), max_parallel: 1 },
        );
        Self {
            agents,
            custom_command: String::new(),
            permission_mode: PermissionMode::Safe,
            night_only: false,
            night_start: "23:00".into(),
            night_end: "08:00".into(),
            keep_awake: true,
            report_time: "08:00".into(),
            fallback_wait_minutes: 30,
            resume_grace_minutes: 2,
            default_worktree: true,
            notify: NotifyConfig::default(),
            codex_watch: true,
            codex_watch_hours: 12,
            codex_home: String::new(),
        }
    }
}

/// 战报
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub created_at: DateTime<Local>,
    pub title: String,
    pub done: u32,
    pub failed: u32,
    pub pending: u32,
    pub limit_hits: u32,
    pub body: String,
}

/// 某个 AI 工具的额度冷却状态
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cooldown {
    pub until: DateTime<Local>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppState {
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub reports: Vec<Report>,
    #[serde(default)]
    pub cooldowns: HashMap<AgentKind, Cooldown>,
    /// 调度器是否开启
    #[serde(default = "yes")]
    pub running: bool,
    /// 上次发战报的时间
    #[serde(default)]
    pub last_report_at: Option<DateTime<Local>>,
    /// “立即运行”：忽略夜间时段直到队列清空
    #[serde(default)]
    pub run_now: bool,
    /// 已经处理过的 Codex 额度中断：会话 ID -> 中断时间（避免重复接管）
    #[serde(default)]
    pub codex_handled: HashMap<String, String>,
}

fn yes() -> bool {
    true
}

/// 前端看到的调度器状态
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub running: bool,
    pub run_now: bool,
    pub in_window: bool,
    pub awake: bool,
    pub cooldowns: Vec<CooldownView>,
    pub counts: HashMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CooldownView {
    pub agent: AgentKind,
    pub label: String,
    pub until: DateTime<Local>,
    pub reason: String,
}
