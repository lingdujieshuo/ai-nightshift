const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

const AGENTS = { claude: 'Claude Code', codex: 'Codex CLI', gemini: 'Gemini CLI', custom: '自定义命令' };
const STATUS = { queued: '排队中', running: '执行中', waiting_reset: '等额度', done: '完成', failed: '失败', canceled: '已取消' };

let snap = null;
let filter = 'all';
let logTaskId = null;
let editingId = null;
let mode = 'single';

function toast(msg, ms = 2600) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.add('show');
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.remove('show'), ms);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast('出错了：' + e, 4000);
    throw e;
  }
}

function fmtTime(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  const p = (n) => String(n).padStart(2, '0');
  const today = new Date();
  const sameDay = d.toDateString() === today.toDateString();
  return (sameDay ? '' : `${d.getMonth() + 1}/${d.getDate()} `) + `${p(d.getHours())}:${p(d.getMinutes())}`;
}

function fmtLeft(iso) {
  const ms = new Date(iso) - Date.now();
  if (ms <= 0) return '马上';
  const m = Math.ceil(ms / 60000);
  if (m < 60) return `${m} 分钟后`;
  return `${Math.floor(m / 60)} 小时 ${m % 60} 分后`;
}

function fmtDur(a, b) {
  if (!a || !b) return '';
  const m = Math.round((new Date(b) - new Date(a)) / 60000);
  return m < 60 ? `${m} 分钟` : `${Math.floor(m / 60)} 小时 ${m % 60} 分`;
}

// ---------- 导航 ----------
$$('.nav').forEach((b) =>
  b.addEventListener('click', () => {
    $$('.nav').forEach((x) => x.classList.toggle('active', x === b));
    $$('.view').forEach((v) => v.classList.toggle('active', v.id === 'view-' + b.dataset.view));
    if (b.dataset.view === 'settings') fillSettings();
    if (b.dataset.view === 'codex') loadCodex();
  })
);

$$('.filter').forEach((b) =>
  b.addEventListener('click', () => {
    filter = b.dataset.f;
    $$('.filter').forEach((x) => x.classList.toggle('active', x === b));
    renderTasks();
  })
);

// ---------- 数据刷新 ----------
async function refresh() {
  snap = await invoke('get_state');
  renderOverview();
  renderTasks();
  renderReports();
}

let refreshTimer = null;
function scheduleRefresh() {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(refresh, 120);
}

function renderOverview() {
  const o = snap.overview;
  const s = snap.settings;
  const c = o.counts;
  const running = c.running || 0;
  const pending = (c.queued || 0) + (c.waiting_reset || 0) + running;
  let dot = 'off', text = '调度已暂停', sub = '点“继续调度”恢复，队列里的任务不会丢。';
  if (o.running) {
    if (!o.in_window) {
      dot = 'wait';
      text = `等待夜间时段（${s.night_start} 开始）`;
      sub = '想现在就跑，点“立即开跑”。';
    } else if (running > 0) {
      dot = 'on';
      text = `正在执行 ${running} 个任务`;
      sub = o.run_now ? '立即开跑模式：跑完队列后恢复按时段调度。' : '安心睡觉，额度用完会自动等重置后接着跑。';
    } else if (pending > 0) {
      dot = 'wait';
      if (o.cooldowns.length) {
        text = '等待额度重置';
        sub = '额度恢复后会自动续跑。';
      } else if (c.waiting_reset) {
        text = '等待重试';
        sub = '有任务在等待自动重试，点任务上的“马上执行”可以立刻开始。';
      } else {
        text = '准备开始…';
        sub = '';
      }
    } else {
      dot = 'on';
      text = '待命中';
      sub = '队列是空的。睡前把想让 AI 做的事丢进来。';
    }
  }
  $('#stateDot').className = 'dot ' + dot;
  $('#stateText').textContent = text;
  $('#stateSub').textContent = sub;
  $('#btnToggle').textContent = o.running ? '暂停调度' : '继续调度';

  $('#cooldowns').innerHTML = o.cooldowns
    .map(
      (cd) => `<span class="chip" title="${esc(cd.reason)}">🔋 ${esc(cd.label)} 额度 ${fmtTime(cd.until)} 恢复（${fmtLeft(cd.until)}）
        <button data-clear="${cd.agent}" title="我确定额度已经恢复了">立即恢复</button></span>`
    )
    .join('');
  $$('[data-clear]').forEach((b) => b.addEventListener('click', () => call('clear_cooldown', { agent: b.dataset.clear }).then(refresh)));

  const stats = [
    ['排队', c.queued || 0],
    ['执行中', running],
    ['等额度', c.waiting_reset || 0],
    ['完成', c.done || 0],
    ['失败', c.failed || 0],
  ];
  $('#stats').innerHTML = stats.map(([k, v]) => `<div class="stat"><b>${v}</b><span>${k}</span></div>`).join('');

  $('#sideStatus').innerHTML = [
    o.awake ? '☕ 防睡眠：已开启' : '💤 防睡眠：未开启',
    s.night_only ? `🌙 时段：${s.night_start}–${s.night_end}` : '🌙 时段：全天',
    s.report_time ? `📮 战报：每天 ${s.report_time}` : '📮 战报：关闭',
  ].join('<br>');
}

const ORDER = { running: 0, waiting_reset: 1, queued: 2, failed: 3, done: 4, canceled: 5 };

function renderTasks() {
  let list = [...snap.tasks];
  if (filter === 'active') list = list.filter((t) => ['queued', 'running', 'waiting_reset'].includes(t.status));
  if (filter === 'done') list = list.filter((t) => t.status === 'done');
  if (filter === 'failed') list = list.filter((t) => t.status === 'failed' || t.status === 'canceled');
  list.sort((a, b) => {
    const o = ORDER[a.status] - ORDER[b.status];
    if (o) return o;
    if (['done', 'failed', 'canceled'].includes(a.status)) return new Date(b.finished_at || 0) - new Date(a.finished_at || 0);
    return b.priority - a.priority || new Date(a.created_at) - new Date(b.created_at);
  });

  if (!list.length) {
    $('#tasks').innerHTML = `<div class="empty"><div class="moon">🌙</div><p>${
      filter === 'all' ? '还没有任务。点“新建任务”，把今晚要做的事交给 AI。' : '这里是空的。'
    }</p></div>`;
    return;
  }

  $('#tasks').innerHTML = list.map(taskCard).join('');
  $$('[data-act]').forEach((b) => b.addEventListener('click', () => onAction(b.dataset.act, b.dataset.id)));
}

function taskCard(t) {
  const meta = [];
  meta.push(`<span>创建 ${fmtTime(t.created_at)}</span>`);
  if (t.attempts) meta.push(`<span>运行 ${t.attempts} 次</span>`);
  if (t.limit_hits) meta.push(`<span>🔋 撞额度 ${t.limit_hits} 次</span>`);
  if (t.status === 'waiting_reset' && t.resume_at) meta.push(`<span style="color:var(--amber)">⏳ ${fmtTime(t.resume_at)} 续跑（${fmtLeft(t.resume_at)}）</span>`);
  if (t.finished_at && t.started_at) meta.push(`<span>用时 ${fmtDur(t.started_at, t.finished_at)}</span>`);
  if (t.workdir) meta.push(`<span>📁 <code>${esc(t.workdir)}</code></span>`);
  if (t.branch) meta.push(`<span>🌿 <code>${esc(t.branch)}</code>${t.status === 'done' ? `（改动 ${t.changed_files} 个文件）` : ''}</span>`);
  if (t.model) meta.push(`<span>模型 ${esc(t.model)}</span>`);
  if (t.priority) meta.push(`<span>优先级 ${t.priority}</span>`);

  let note = '';
  if (t.status === 'done' && t.result) note = `<div class="task-note">${esc(t.result)}</div>`;
  else if (t.error && t.status !== 'done') note = `<div class="task-note ${t.status === 'waiting_reset' ? '' : 'err'}">${esc(t.error)}</div>`;

  const a = (act, label, cls = '') => `<button class="btn small ${cls}" data-act="${act}" data-id="${t.id}">${label}</button>`;
  const acts = [a('log', '日志')];
  if (t.status === 'waiting_reset') acts.push(a('runnow', '马上执行', 'amber'));
  if (['queued', 'waiting_reset'].includes(t.status)) acts.push(a('bump', '置顶'), a('edit', '编辑'));
  if (['queued', 'running', 'waiting_reset'].includes(t.status)) acts.push(a('cancel', '取消', 'danger'));
  if (['failed', 'canceled', 'done'].includes(t.status)) acts.push(a('retry', t.status === 'done' ? '再跑一次' : '重试'));
  if (t.run_dir) acts.push(a('open', '打开目录'));
  if (t.branch && t.run_dir && t.status !== 'running') acts.push(a('rmwt', '删除工作树'));
  if (t.status !== 'running') acts.push(a('delete', '删除', 'danger'));

  return `<div class="task ${t.status}">
    <div class="task-main">
      <div class="task-top">
        <span class="badge ${t.agent}">${AGENTS[t.agent]}</span>${t.external ? '<span class="badge ext">接管</span>' : ''}
        <span class="pill ${t.status}">${STATUS[t.status]}</span>
        <span class="task-title" title="${esc(t.prompt)}">${esc(t.title)}</span>
      </div>
      <div class="task-meta">${meta.join('')}</div>
      ${note}
    </div>
    <div class="task-actions">${acts.join('')}</div>
  </div>`;
}

async function onAction(act, id) {
  const t = snap.tasks.find((x) => x.id === id);
  switch (act) {
    case 'log': return openLog(id);
    case 'bump': await call('bump_task', { id }); break;
    case 'runnow':
      if (snap.overview.cooldowns.some((c) => c.agent === t.agent) && !confirm(`${AGENTS[t.agent]} 的额度可能还没恢复，确定马上执行？\n（如果额度没恢复，会再次自动等待）`)) return;
      await call('run_task_now', { id });
      toast('马上开始执行');
      break;
    case 'edit': return openTaskModal(t);
    case 'cancel': if (confirm(`取消任务「${t.title}」？`)) await call('cancel_task', { id }); break;
    case 'retry': await call('retry_task', { id }); toast('已重新加入队列，会接着之前的进度做'); break;
    case 'open': await call('open_path', { path: t.run_dir }); break;
    case 'rmwt':
      if (confirm(`删除这个任务的工作树目录？\n分支 ${t.branch} 会保留，你仍然可以合并。`)) {
        await call('remove_worktree', { id });
        toast('已删除工作树，分支保留');
      }
      break;
    case 'delete': if (confirm(`删除任务「${t.title}」和它的日志？`)) await call('delete_task', { id }); break;
  }
  refresh();
}

// ---------- 日志 ----------
async function openLog(id) {
  const t = snap.tasks.find((x) => x.id === id);
  logTaskId = id;
  $('#drawerTitle').textContent = t.title;
  $('#drawerSub').textContent = `${AGENTS[t.agent]} · ${STATUS[t.status]}${t.run_dir ? ' · ' + t.run_dir : ''}`;
  const text = await invoke('get_log', { id });
  $('#logBox').textContent = text || '（还没有日志，任务开始执行后这里会实时显示）';
  $('#drawer').classList.add('open');
  scrollLog();
}
function scrollLog() {
  if ($('#autoScroll').checked) $('#logBox').scrollTop = $('#logBox').scrollHeight;
}
$('#drawerClose').addEventListener('click', () => {
  $('#drawer').classList.remove('open');
  logTaskId = null;
});

// ---------- 新建/编辑任务 ----------
function setMode(m) {
  mode = m;
  $('#tabSingle').classList.toggle('active', m === 'single');
  $('#tabBatch').classList.toggle('active', m === 'batch');
  $('#singleFields').hidden = m !== 'single';
  $('#batchFields').hidden = m !== 'batch';
}
$('#tabSingle').addEventListener('click', () => setMode('single'));
$('#tabBatch').addEventListener('click', () => setMode('batch'));

const LAST_KEY = 'nightshift.lastTask';
function lastDefaults() {
  try { return JSON.parse(localStorage.getItem(LAST_KEY)) || {}; } catch { return {}; }
}

function openTaskModal(t) {
  editingId = t ? t.id : null;
  const d = t || { ...lastDefaults(), title: '', prompt: '' };
  setMode('single');
  $('#tabBatch').style.display = t ? 'none' : '';
  $('#f_title').value = d.title || '';
  $('#f_prompt').value = d.prompt || '';
  $('#f_batch').value = '';
  $('#f_agent').value = d.agent || 'claude';
  $('#f_model').value = d.model || '';
  $('#f_priority').value = d.priority ?? 0;
  $('#f_workdir').value = d.workdir || '';
  $('#f_worktree').checked = t ? t.use_worktree : d.use_worktree ?? snap.settings.default_worktree;
  $('#f_timeout').value = d.timeout_minutes || 180;
  $('#f_retries').value = d.max_retries ?? 2;
  $('#btnSubmitTask').textContent = t ? '保存修改' : '加入队列';
  checkGit();
  $('#taskModal').classList.add('open');
  setTimeout(() => $('#f_prompt').focus(), 50);
}

function readTaskForm() {
  return {
    title: $('#f_title').value,
    prompt: $('#f_prompt').value,
    agent: $('#f_agent').value,
    workdir: $('#f_workdir').value,
    use_worktree: $('#f_worktree').checked,
    model: $('#f_model').value,
    priority: parseInt($('#f_priority').value) || 0,
    max_retries: Math.max(0, parseInt($('#f_retries').value) || 0),
    timeout_minutes: Math.max(1, parseInt($('#f_timeout').value) || 180),
  };
}

$('#btnAdd').addEventListener('click', () => openTaskModal(null));
$$('[data-close]').forEach((b) => b.addEventListener('click', () => $('#taskModal').classList.remove('open')));

$('#btnSubmitTask').addEventListener('click', async () => {
  const f = readTaskForm();
  const { title, prompt, ...rest } = f;
  localStorage.setItem(LAST_KEY, JSON.stringify(rest));
  if (editingId) {
    await call('edit_task', { id: editingId, task: f });
    toast('已保存');
  } else if (mode === 'batch') {
    const lines = $('#f_batch').value.split('\n').map((l) => l.trim()).filter(Boolean);
    if (!lines.length) return toast('请至少写一行任务');
    const n = await call('add_tasks_batch', { lines, template: { ...f, title: '', prompt: 'x' } });
    toast(`已加入 ${n} 个任务`);
  } else {
    if (!f.prompt.trim()) return toast('任务内容不能为空');
    await call('add_task', { task: f });
    toast('已加入队列');
  }
  $('#taskModal').classList.remove('open');
  refresh();
});

$('#btnPickDir').addEventListener('click', async () => {
  let dir = null;
  try {
    dir = T.dialog ? await T.dialog.open({ directory: true }) : await invoke('plugin:dialog|open', { options: { directory: true } });
  } catch (e) {
    toast('无法打开选择框：' + e);
  }
  if (dir) {
    $('#f_workdir').value = dir;
    checkGit();
  }
});

let gitTimer;
$('#f_workdir').addEventListener('input', () => {
  clearTimeout(gitTimer);
  gitTimer = setTimeout(checkGit, 400);
});
async function checkGit() {
  const p = $('#f_workdir').value.trim();
  const h = $('#gitHint');
  if (!p) {
    h.className = 'hint';
    h.textContent = '';
    return;
  }
  const ok = await invoke('is_git_repo', { path: p });
  h.className = 'hint ' + (ok ? 'ok' : 'warn');
  h.textContent = ok ? '✓ 是 git 仓库，可以用独立分支隔离' : '⚠ 不是 git 仓库，将直接在这个目录里修改（建议先 git init 并提交一次）';
}

// ---------- 顶部按钮 ----------
$('#btnToggle').addEventListener('click', async () => {
  await call('set_running', { running: !snap.overview.running });
  refresh();
});
$('#btnRunNow').addEventListener('click', async () => {
  await call('run_now');
  toast('已开始，忽略夜间时段直到队列跑完');
  refresh();
});
$('#btnClearFinished').addEventListener('click', async () => {
  if (confirm('清除所有已完成、失败、取消的任务？（工作树和分支不会删除）')) {
    await call('clear_finished');
    refresh();
  }
});

// ---------- Codex 会话 ----------
let codexData = null;
async function loadCodex(silent) {
  try {
    codexData = await invoke('list_codex_sessions');
  } catch (e) {
    if (!silent) toast('读取 Codex 会话失败：' + e);
    return;
  }
  renderCodex();
}

function renderCodex() {
  if (!codexData || !snap) return;
  $('#codexWatch').checked = snap.settings.codex_watch;
  const limitCount = codexData.sessions.filter((s) => s.status === 'limit' && !s.taken_over).length;
  const badge = $('#codexBadge');
  badge.hidden = !limitCount;
  badge.textContent = limitCount;
  $('#codexHome').textContent = codexData.found ? `会话记录目录：${codexData.home}` : '';
  if (!codexData.found || !codexData.sessions.length) {
    $('#codexList').innerHTML = `<div class="empty"><div class="moon">◎</div><p>${
      codexData.found
        ? '最近 7 天没有 Codex 会话。'
        : `没有找到 Codex 会话记录（${esc(codexData.home)}\\sessions）。<br>用 Codex 桌面版或命令行聊过一次就会出现；目录不在默认位置的话，可以在设置里指定。`
    }</p></div>`;
    return;
  }
  const order = { limit: 0, active: 1, idle: 2 };
  const list = [...codexData.sessions].sort((a, b) => (order[a.status] - order[b.status]) || new Date(b.updated_at) - new Date(a.updated_at));
  $('#codexList').innerHTML = list.map(codexCard).join('');
  $$('[data-takeover]').forEach((b) => b.addEventListener('click', () => takeover(b.dataset.takeover)));
  $$('[data-copen]').forEach((b) => b.addEventListener('click', () => call('open_path', { path: b.dataset.copen })));
  $$('[data-goqueue]').forEach((b) => b.addEventListener('click', () => document.querySelector('[data-view=queue]').click()));
}

function codexCard(s) {
  let pill, pillText;
  if (s.taken_over) { pill = 'taken'; pillText = '已接管'; }
  else if (s.status === 'limit') { pill = 'limit'; pillText = '额度中断'; }
  else if (s.status === 'active') { pill = 'active'; pillText = '进行中'; }
  else { pill = 'idle'; pillText = '空闲'; }
  const meta = [`<span>最后活动 ${fmtTime(s.updated_at)}</span>`];
  if (s.cwd) meta.push(`<span>📁 <code>${esc(s.cwd)}</code></span>`);
  if (s.status === 'limit') {
    meta.push(s.reset_at
      ? `<span style="color:var(--amber)">🔋 ${new Date(s.reset_at) > Date.now() ? `额度 ${fmtTime(s.reset_at)} 恢复（${fmtLeft(s.reset_at)}）` : '额度已恢复'}</span>`
      : `<span style="color:var(--amber)">🔋 额度用完（未知重置时间，会自动探测）</span>`);
  }
  let note = '';
  if (s.status === 'limit' && s.limit_message) note = `<div class="task-note">${esc(s.limit_message)}</div>`;
  else if (s.last_reply) note = `<div class="task-note">${esc(s.last_reply)}</div>`;
  const acts = [];
  if (s.taken_over) acts.push(`<button class="btn small" data-goqueue="1">查看队列</button>`);
  else if (s.status === 'limit') acts.push(`<button class="btn small primary" data-takeover="${s.id}">额度恢复后续跑</button>`);
  else if (s.status !== 'active') acts.push(`<button class="btn small" data-takeover="${s.id}">让它继续做</button>`);
  if (s.cwd) acts.push(`<button class="btn small" data-copen="${esc(s.cwd)}">打开目录</button>`);
  return `<div class="task">
    <div class="task-main">
      <div class="task-top">
        <span class="badge src">${esc(s.source)}</span>
        <span class="pill ${pill}">${pillText}</span>
        <span class="task-title" title="${esc(s.title)}">${esc(s.title)}</span>
      </div>
      <div class="task-meta">${meta.join('')}</div>
      ${note}
    </div>
    <div class="task-actions">${acts.join('')}</div>
  </div>`;
}

async function takeover(id) {
  const s = codexData.sessions.find((x) => x.id === id);
  if (s.status !== 'limit' && !confirm(`让 Codex 继续这个对话？\n「${s.title}」\n\nAI 夜班会发送“请从中断处继续完成任务”。`)) return;
  const t = await call('takeover_codex_session', { id });
  toast(t.resume_at ? `已安排：${fmtTime(t.resume_at)} 额度恢复后自动续跑` : '已加入队列，马上开始续跑');
  await refresh();
  loadCodex(true);
}

$('#btnCodexRefresh').addEventListener('click', () => loadCodex());
$('#codexWatch').addEventListener('change', async (e) => {
  const s = structuredClone(snap.settings);
  s.codex_watch = e.target.checked;
  await call('save_settings', { settings: s });
  snap.settings = s;
  toast(e.target.checked ? '已开启自动接管：Codex 额度中断的会话会自动续跑' : '已关闭自动接管');
});
listen('codex-takeover', (ev) => {
  toast(`🌙 已自动接管 Codex 会话：${ev.payload.title}\n${ev.payload.when}`, 6000);
  loadCodex(true);
});
setInterval(() => {
  if ($('#view-codex').classList.contains('active')) loadCodex(true);
}, 30000);

// ---------- 战报 ----------
function renderReports() {
  const list = snap.reports;
  if (!list.length) {
    $('#reports').innerHTML = `<div class="empty"><div class="moon">📮</div><p>还没有战报。每天 ${esc(snap.settings.report_time || '—')} 自动生成。</p></div>`;
    return;
  }
  $('#reports').innerHTML = list
    .map(
      (r) => `<div class="report">
      <div class="report-head">
        <b>${esc(r.title)}</b>
        <div class="row gap">
          <button class="btn small" data-rsend="${r.id}">推送到手机</button>
          <button class="btn small danger" data-rdel="${r.id}">删除</button>
        </div>
      </div>
      <pre>${esc(r.body)}</pre>
    </div>`
    )
    .join('');
  $$('[data-rsend]').forEach((b) => b.addEventListener('click', async () => { await call('send_report', { id: b.dataset.rsend }); toast('已推送'); }));
  $$('[data-rdel]').forEach((b) => b.addEventListener('click', async () => { await call('delete_report', { id: b.dataset.rdel }); refresh(); }));
}
$('#btnReportNow').addEventListener('click', async () => {
  await call('make_report_now');
  refresh();
});

// ---------- 设置 ----------
async function fillSettings() {
  const s = snap.settings;
  $('#s_night_only').checked = s.night_only;
  $('#s_night_start').value = s.night_start;
  $('#s_night_end').value = s.night_end;
  $('#s_report_time').value = s.report_time;
  $('#s_keep_awake').checked = s.keep_awake;
  $('#s_default_worktree').checked = s.default_worktree;
  $('#s_fallback_wait_minutes').value = s.fallback_wait_minutes;
  $('#s_resume_grace_minutes').value = s.resume_grace_minutes;
  $('#s_custom_command').value = s.custom_command || '';
  $('#s_codex_watch').checked = s.codex_watch;
  $('#s_codex_watch_hours').value = s.codex_watch_hours;
  $('#s_codex_home').value = s.codex_home || '';
  $$('input[name=perm]').forEach((r) => (r.checked = r.value === s.permission_mode));
  const n = s.notify;
  for (const k of ['telegram_token', 'telegram_chat_id', 'bark_url', 'serverchan_key', 'ntfy_url', 'webhook_url']) $('#n_' + k).value = n[k] || '';
  $('#n_webhook_kind').value = n.webhook_kind;
  $('#n_on_each_task').checked = n.on_each_task;
  $('#n_on_limit').checked = n.on_limit;

  $('#agentRows').innerHTML = ['claude', 'codex', 'gemini']
    .map((k) => {
      const a = s.agents[k];
      return `<div class="agent-row" data-agent="${k}">
        <div class="agent-name"><input type="checkbox" class="a_enabled" ${a.enabled ? 'checked' : ''}/> ${AGENTS[k]}</div>
        <label>命令<input type="text" class="a_command" value="${esc(a.command)}"/></label>
        <label>额外参数<input type="text" class="a_extra" value="${esc(a.extra_args)}"/></label>
        <label>同时跑<input type="number" min="1" max="8" class="a_parallel" value="${a.max_parallel}"/></label>
        <button class="btn small" data-check="${k}" type="button">检测</button>
        <div class="agent-check" id="check_${k}"></div>
      </div>`;
    })
    .join('');
  $$('[data-check]').forEach((b) =>
    b.addEventListener('click', async () => {
      await saveSettings(true);
      const el = $('#check_' + b.dataset.check);
      el.className = 'agent-check';
      el.textContent = '检测中…';
      try {
        el.textContent = '✓ ' + (await invoke('check_agent', { agent: b.dataset.check }));
        el.classList.add('ok');
      } catch (e) {
        el.textContent = '✗ ' + e;
        el.classList.add('bad');
      }
    })
  );

  try {
    $('#s_autostart').checked = await invoke('plugin:autostart|is_enabled');
  } catch {
    $('#s_autostart').disabled = true;
  }
}

function readSettings() {
  const s = structuredClone(snap.settings);
  s.night_only = $('#s_night_only').checked;
  s.night_start = $('#s_night_start').value || '23:00';
  s.night_end = $('#s_night_end').value || '08:00';
  s.report_time = $('#s_report_time').value || '';
  s.keep_awake = $('#s_keep_awake').checked;
  s.default_worktree = $('#s_default_worktree').checked;
  s.fallback_wait_minutes = Math.max(1, parseInt($('#s_fallback_wait_minutes').value) || 30);
  s.resume_grace_minutes = Math.max(0, parseInt($('#s_resume_grace_minutes').value) || 0);
  s.custom_command = $('#s_custom_command').value;
  s.codex_watch = $('#s_codex_watch').checked;
  s.codex_watch_hours = Math.max(1, parseInt($('#s_codex_watch_hours').value) || 12);
  s.codex_home = $('#s_codex_home').value.trim();
  s.agents.custom.enabled = !!s.custom_command.trim();
  s.permission_mode = ($$('input[name=perm]').find((r) => r.checked) || {}).value || 'safe';
  for (const row of $$('.agent-row')) {
    const a = s.agents[row.dataset.agent];
    a.enabled = row.querySelector('.a_enabled').checked;
    a.command = row.querySelector('.a_command').value.trim();
    a.extra_args = row.querySelector('.a_extra').value;
    a.max_parallel = Math.max(1, parseInt(row.querySelector('.a_parallel').value) || 1);
  }
  const n = s.notify;
  for (const k of ['telegram_token', 'telegram_chat_id', 'bark_url', 'serverchan_key', 'ntfy_url', 'webhook_url']) n[k] = $('#n_' + k).value.trim();
  n.webhook_kind = $('#n_webhook_kind').value;
  n.on_each_task = $('#n_on_each_task').checked;
  n.on_limit = $('#n_on_limit').checked;
  return s;
}

async function saveSettings(silent) {
  const s = readSettings();
  if (s.permission_mode === 'full' && snap.settings.permission_mode !== 'full' && !silent) {
    if (!confirm('完全放开后，AI 可以不经确认执行任意命令（包括删除文件）。\n确定只在你信任的项目、并配合独立分支使用吗？')) return;
  }
  await call('save_settings', { settings: s });
  snap.settings = s;
  if (!silent) toast('设置已保存');
  renderOverview();
}

$('#btnSave').addEventListener('click', () => saveSettings(false));
$('#s_autostart').addEventListener('change', async (e) => {
  try {
    await invoke(e.target.checked ? 'plugin:autostart|enable' : 'plugin:autostart|disable');
    toast(e.target.checked ? '已开启开机自启' : '已关闭开机自启');
  } catch (err) {
    toast('设置失败：' + err);
  }
});
$('#btnTestNotify').addEventListener('click', async () => {
  await saveSettings(true);
  $('#notifyResult').textContent = '发送中…';
  try {
    const r = await invoke('test_notify');
    $('#notifyResult').textContent = r.join('；');
  } catch (e) {
    $('#notifyResult').textContent = String(e);
  }
});
$('#btnDataDir').addEventListener('click', () => call('open_data_dir'));

// ---------- 事件 ----------
listen('state-changed', scheduleRefresh);
listen('task-log', (ev) => {
  if (ev.payload.id !== logTaskId) return;
  const box = $('#logBox');
  if (box.textContent.startsWith('（还没有日志')) box.textContent = '';
  box.textContent += ev.payload.line + '\n';
  scrollLog();
});

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    $('#taskModal').classList.remove('open');
    $('#drawer').classList.remove('open');
    logTaskId = null;
  }
  if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && $('#taskModal').classList.contains('open')) $('#btnSubmitTask').click();
});

setInterval(() => snap && (renderOverview(), renderTasks()), 30000);
refresh().then(() => loadCodex(true));
