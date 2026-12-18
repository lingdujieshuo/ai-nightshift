//! 全局状态：读写 state.json、向界面推送事件

use crate::awake::KeepAwake;
use crate::models::*;
use chrono::{Local, NaiveTime};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};

pub struct Core {
    pub app: AppHandle,
    pub data_dir: PathBuf,
    pub state: Mutex<AppState>,
    pub kills: Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>,
    pub awake: KeepAwake,
}

impl Core {
    pub fn new(app: AppHandle, data_dir: PathBuf) -> Self {
        std::fs::create_dir_all(data_dir.join("logs")).ok();
        let path = data_dir.join("state.json");
        let mut state: AppState = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // 补齐新版本加入的工具配置
        let defaults = Settings::default();
        for (k, v) in defaults.agents {
            state.settings.agents.entry(k).or_insert(v);
        }
        // 上次退出时还在跑的任务：改回排队，之后会自动续跑
        for t in state.tasks.iter_mut() {
            if t.status == TaskStatus::Running {
                t.status = TaskStatus::Queued;
            }
        }
        Self { app, data_dir, state: Mutex::new(state), kills: Mutex::new(HashMap::new()), awake: KeepAwake::start() }
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.data_dir.join("logs").join(format!("{}.log", id))
    }

    /// 修改状态并保存、通知界面
    pub fn update<R>(&self, f: impl FnOnce(&mut AppState) -> R) -> R {
        self.update_if(|s| (f(s), true))
    }

    /// 同上，但只有闭包返回 true（确实改了东西）时才落盘和通知
    pub fn update_if<R>(&self, f: impl FnOnce(&mut AppState) -> (R, bool)) -> R {
        let (r, json) = {
            let mut s = self.state.lock().unwrap();
            let (r, changed) = f(&mut s);
            if !changed {
                return r;
            }
            (r, serde_json::to_string_pretty(&*s).ok())
        };
        if let Some(json) = json {
            let path = self.data_dir.join("state.json");
            let tmp = self.data_dir.join("state.json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
        let _ = self.app.emit("state-changed", ());
        r
    }

    pub fn read<R>(&self, f: impl FnOnce(&AppState) -> R) -> R {
        let s = self.state.lock().unwrap();
        f(&s)
    }

    pub fn update_task(&self, id: &str, f: impl FnOnce(&mut Task)) {
        self.update(|s| {
            if let Some(t) = s.tasks.iter_mut().find(|t| t.id == id) {
                f(t);
            }
        });
    }

    pub fn emit_log(&self, id: &str, line: &str) {
        let _ = self.app.emit("task-log", serde_json::json!({ "id": id, "line": line }));
    }

    pub fn overview(&self) -> Overview {
        self.read(|s| {
            let now = Local::now();
            let mut counts: HashMap<String, usize> = HashMap::new();
            for t in &s.tasks {
                let k = serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                *counts.entry(k).or_default() += 1;
            }
            let mut cooldowns: Vec<CooldownView> = s
                .cooldowns
                .iter()
                .filter(|(_, c)| c.until > now)
                .map(|(k, c)| CooldownView { agent: *k, label: k.label().into(), until: c.until, reason: c.reason.clone() })
                .collect();
            cooldowns.sort_by_key(|c| c.until);
            Overview {
                running: s.running,
                run_now: s.run_now,
                in_window: in_window(&s.settings, s.run_now),
                awake: self.awake.is_on(),
                cooldowns,
                counts,
            }
        })
    }
}

pub fn parse_hm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

/// 现在是否允许跑任务
pub fn in_window(settings: &Settings, run_now: bool) -> bool {
    if !settings.night_only || run_now {
        return true;
    }
    let (Some(start), Some(end)) = (parse_hm(&settings.night_start), parse_hm(&settings.night_end)) else {
        return true;
    };
    let now = Local::now().time();
    time_in_range(now, start, end)
}

pub fn time_in_range(now: NaiveTime, start: NaiveTime, end: NaiveTime) -> bool {
    if start <= end {
        now >= start && now < end
    } else {
        // 跨午夜，例如 23:00 - 08:00
        now >= start || now < end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range() {
        let t = |s: &str| parse_hm(s).unwrap();
        assert!(time_in_range(t("23:30"), t("23:00"), t("08:00")));
        assert!(time_in_range(t("03:00"), t("23:00"), t("08:00")));
        assert!(!time_in_range(t("12:00"), t("23:00"), t("08:00")));
        assert!(time_in_range(t("12:00"), t("09:00"), t("18:00")));
        assert!(!time_in_range(t("18:00"), t("09:00"), t("18:00")));
    }
}
