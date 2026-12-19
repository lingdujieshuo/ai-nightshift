<p align="center">
  <img src="app-icon.png" width="110" alt="AI 夜班" />
</p>

<h1 align="center">AI 夜班 NightShift</h1>

<p align="center">
  <b>你睡觉，AI 加班。</b><br/>
  任务队列 + 额度窗口调度 —— Claude Code / Codex / Gemini CLI 额度用完自动等重置、接着干，早上推送战报。
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="截图" width="860" />
</p>

---

## 为什么要做这个

现在主流的 AI 编程工具（Claude Code、Codex、Gemini CLI……）都有 **5 小时 / 每周的额度窗口**。
人要睡觉，可额度窗口不管你睡没睡，到点就重置 —— **你睡着的 8 小时里，至少有一两个额度窗口白白浪费了。**

AI 夜班把这些窗口用起来：

1. 白天/睡前把想让 AI 做的事丢进队列
2. 夜里按顺序自动执行，**额度用完就自动识别重置时间，到点接着原会话继续跑**
3. 每个任务在独立的 git 分支里干活，不碰你的工作区
4. 早上手机收到战报：完成了什么、改了哪些文件、哪些失败了

## ⭐ 接管 Codex 桌面版里跑到一半的任务

在 Codex 桌面版（或命令行、VS Code 插件）里干活，**额度用完停在一半，要等 5 小时才重置？不用管它。**

AI 夜班在托盘里一直盯着 Codex 的会话记录（`%USERPROFILE%\.codex\sessions`），发现有对话因为额度用完中断，就会：

1. **自动接管**：读出精确的额度重置时间，把这个对话排进队列
2. **到点续跑**：额度一恢复，用 `codex exec resume <会话ID>` 从**原对话**接着做（上下文完整保留）
3. **再撞额度就再等**：直到任务做完
4. **完成后推送通知**，回到桌面版打开这个对话就能看到续跑的内容

全程不用点任何按钮（“Codex 会话”页面里的“自动接管”默认开启）。也可以在“Codex 会话”页面里手动点“额度恢复后续跑”。

> 💡 Codex 桌面版开着时会一直占着这个对话（切到别的对话也不放）。遇到这种情况，AI 夜班会**立刻**用 `codex exec fork` 把完整对话历史复制到新会话里接着做，上下文不丢，你什么都不用管。区别只是续跑内容在新会话里（结果文件照样写进项目目录）；想让续跑内容出现在原对话里，睡前把桌面版关掉即可。
>
> 前提：电脑上装了 Codex 命令行（`npm install -g @openai/codex`），它和桌面版共用同一个登录和额度，不需要重新登录。

## 功能

- **任务队列**：单个添加或批量添加（每行一个任务），支持优先级、置顶、编辑、取消、重试
- **多工具**：Claude Code、Codex CLI、Gemini CLI，以及任意自定义命令（例如 aider）
- **额度用完自动续跑**：识别各家的限额提示并解析重置时间，到点自动继续；Claude Code 会接着原会话（`--resume`），其他工具会让 AI 先检查已有进度再继续
- **按工具独立冷却**：Claude 额度用完不影响 Codex 任务继续跑
- **夜间时段**：可设置只在夜间跑（白天额度留给自己用），也可以“立即开跑”
- **git worktree 隔离**：每个任务一个新分支 `nightshift/xxx`，结束后自动提交，早上 `git diff` 验收再合并
- **防睡眠**：有任务时阻止电脑自动睡眠（Windows / macOS / Linux）
- **战报推送**：Telegram、Bark（iPhone）、Server酱（微信）、ntfy、企业微信 / 飞书 / 钉钉机器人、通用 Webhook
- **托盘常驻 + 开机自启**：关掉窗口任务照跑
- **实时日志**：看 AI 正在调用哪些工具、写了哪些文件

## 安装

到 [Releases](../../releases) 下载对应系统的安装包：

| 系统 | 文件 |
| --- | --- |
| Windows | `AI夜班_x.x.x_x64-setup.exe` |
| macOS | `AI夜班_x.x.x_aarch64.dmg` / `x64.dmg` |
| Linux | `.deb` / `.AppImage` |

**前提**：你已经装好并登录了至少一个 AI 命令行工具，并且在终端里能直接运行：

```bash
claude --version   # Claude Code
codex --version    # Codex CLI
gemini --version   # Gemini CLI
```

打开 AI 夜班 → 设置 → AI 工具，点“检测”确认能找到。找不到就填完整路径。

## 使用

1. **新建任务**：写清楚目标和验收标准，例如
   > 给设置页加一个深色模式开关，跟随系统主题，写好单元测试并保证 `npm test` 全部通过。
2. **选项目目录**：是 git 仓库的话，建议勾选“在独立分支里执行”
3. **睡觉**。如果开了“只在夜间时段跑”，到点会自动开始；想现在就跑，点 **⚡ 立即开跑**
4. **早上验收**：
   ```bash
   cd 你的项目
   git log nightshift/xxxx-任务名
   git diff main...nightshift/xxxx-任务名
   git merge nightshift/xxxx-任务名   # 满意就合并
   ```
   验收完可以在任务卡片上点“删除工作树”清理目录（分支保留）。

### 不填项目目录

适合纯调研、写作类任务（例如“调研 XX 方案写成 notes.md”）。会在应用数据目录下的独立临时目录执行，结果在任务卡片上点“打开目录”查看。

## 权限模式

夜里没人在电脑前点“允许”，所以必须提前定好 AI 能做什么：

| 模式 | Claude Code | Codex CLI | Gemini CLI |
| --- | --- | --- | --- |
| 安全（默认） | `--permission-mode acceptEdits` 只能改文件 | `--sandbox workspace-write` 只能改项目目录 | `--approval-mode auto_edit` |
| 完全放开 | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | `--yolo` |

> ⚠️ “完全放开”允许 AI 不经确认执行任意命令。**只在你信任的项目里、配合独立分支使用。**

## 额度识别原理

任务失败退出时，扫描输出尾部的限额提示并解析重置时间，覆盖这些常见格式：

```
Claude AI usage limit reached|1766150400          → Unix 时间戳
5-hour limit reached ∙ resets 3pm                 → 时钟时间
You've hit your limit · resets 3am (Asia/Shanghai) → 带时区
Weekly limit reached ∙ resets Dec 22, 10am         → 周额度
try again in 2 hours 13 minutes                    → Codex
try again at 3:45 PM                               → Codex
"retryDelay": "34s" / retry in 1h2m3s              → Gemini
```

识别到额度用完但解析不出时间时，按设置里的“兜底等待时间”（默认 30 分钟）重试。

## 常见问题

**电脑会睡眠吗？**
默认开启防睡眠：有任务在跑或在等额度时阻止系统自动睡眠。但笔记本**合盖**、手动睡眠仍然会睡，过夜请插电并保持开盖（或在系统设置里把合盖动作改成“不做任何操作”）。

**会违反服务条款吗？**
AI 夜班只是按时间调用各家**官方命令行工具的非交互模式**（`claude -p`、`codex exec`、`gemini`），不会模拟网页聊天、不会绕过任何限额 —— 额度用完就老老实实等重置。用量仍然算在你自己的订阅里。

**Claude Code 桌面版不是自带“额度重置后自动继续”吗？**
是的，它只续跑当前这一轮。AI 夜班做的是**队列 + 多工具 + 时段调度 + 分支隔离 + 战报**，以及 Codex / Gemini 这类还没有自动续跑的工具。

**数据存在哪里？**
全部在本地应用数据目录（设置 → 打开数据目录）：`state.json`、每个任务的日志、worktree。没有任何遥测。

## 从源码构建

需要 [Rust](https://rustup.rs) 和 Node.js 18+，以及 [Tauri 的系统依赖](https://tauri.app/start/prerequisites/)。

```bash
git clone https://github.com/lingdujieshuo/ai-nightshift.git
cd ai-nightshift
npm install
npm run dev      # 开发运行
npm run build    # 打包
```

也可以直接用仓库里的脚本：

```bash
bash scripts/build-mac.sh          # macOS
bash scripts/build-linux.sh        # Linux（Ubuntu/Debian）
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1   # Windows
```

打包产物在 `src-tauri/target/release/bundle/` 下。

### 项目结构

```
ai-nightshift/
├── ui/                      前端（原生 HTML/CSS/JS，无需打包）
│   ├── index.html
│   ├── style.css
│   └── app.js
└── src-tauri/src/           Rust 后端
    ├── engine.rs            调度器 + 任务执行
    ├── limits.rs            额度提示识别 / 重置时间解析（含单元测试）
    ├── codex_sessions.rs    读取 Codex 会话记录，识别额度中断，自动接管
    ├── agents.rs            各 AI 工具的调用方式与输出解析
    ├── worktree.rs          git worktree 隔离
    ├── notify.rs            推送通知
    ├── report.rs            战报
    ├── awake.rs             防睡眠
    ├── appcore.rs           状态存储
    ├── commands.rs          前端调用的命令
    └── lib.rs               入口、托盘
```

运行单元测试：

```bash
cd src-tauri && cargo test
```

## License

MIT
