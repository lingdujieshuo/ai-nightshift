//! 有任务在跑时阻止电脑自动睡眠。
//! - Windows：SetThreadExecutionState
//! - macOS：caffeinate
//! - Linux：systemd-inhibit

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct KeepAwake {
    want: Arc<AtomicBool>,
}

impl KeepAwake {
    pub fn start() -> Self {
        let want = Arc::new(AtomicBool::new(false));
        let w = want.clone();
        std::thread::Builder::new()
            .name("keep-awake".into())
            .spawn(move || worker(w))
            .ok();
        Self { want }
    }

    pub fn set(&self, on: bool) {
        self.want.store(on, Ordering::SeqCst);
    }

    pub fn is_on(&self) -> bool {
        self.want.load(Ordering::SeqCst)
    }
}

#[cfg(windows)]
fn worker(want: Arc<AtomicBool>) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    let mut active = false;
    loop {
        let on = want.load(Ordering::SeqCst);
        if on != active {
            unsafe {
                if on {
                    SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                } else {
                    SetThreadExecutionState(ES_CONTINUOUS);
                }
            }
            active = on;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(not(windows))]
fn worker(want: Arc<AtomicBool>) {
    use std::process::{Child, Command, Stdio};
    let mut child: Option<Child> = None;
    loop {
        let on = want.load(Ordering::SeqCst);
        // 子进程意外退出时重新拉起
        if let Some(c) = child.as_mut() {
            if let Ok(Some(_)) = c.try_wait() {
                child = None;
            }
        }
        if on && child.is_none() {
            let pid = std::process::id().to_string();
            let spawned = if cfg!(target_os = "macos") {
                Command::new("caffeinate").args(["-i", "-w", &pid]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
            } else {
                Command::new("systemd-inhibit")
                    .args(["--what=idle:sleep", "--who=AI夜班", "--why=AI 任务执行中", "--mode=block", "sleep", "infinity"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            };
            child = spawned.ok();
        } else if !on {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}
