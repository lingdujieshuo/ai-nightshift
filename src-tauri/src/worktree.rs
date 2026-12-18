//! git worktree 隔离：每个任务在自己的分支和目录里干活，不碰你的工作区。

use crate::models::Task;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 创建一个不弹黑窗口的命令
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("无法运行 git：{}（请先安装 Git）", e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from)
}

pub struct Prepared {
    pub run_dir: PathBuf,
    pub branch: Option<String>,
    pub base_commit: Option<String>,
    pub note: Option<String>,
}

/// 准备本次运行的目录
pub fn prepare(task: &Task, data_dir: &Path) -> Result<Prepared, String> {
    // 续跑：沿用上次的目录
    if let Some(d) = &task.run_dir {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Ok(Prepared {
                run_dir: p,
                branch: task.branch.clone(),
                base_commit: task.base_commit.clone(),
                note: None,
            });
        }
    }
    if task.workdir.trim().is_empty() {
        let p = data_dir.join("scratch").join(&task.id);
        std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        return Ok(Prepared { run_dir: p, branch: None, base_commit: None, note: Some("未指定项目目录，在独立的临时目录里执行".into()) });
    }
    let workdir = PathBuf::from(task.workdir.trim());
    if !workdir.is_dir() {
        return Err(format!("工作目录不存在：{}", workdir.display()));
    }
    if !task.use_worktree {
        return Ok(Prepared { run_dir: workdir, branch: None, base_commit: None, note: None });
    }
    let Some(root) = repo_root(&workdir) else {
        return Ok(Prepared {
            run_dir: workdir,
            branch: None,
            base_commit: None,
            note: Some("这个目录不是 git 仓库，无法隔离，直接在原目录执行".into()),
        });
    };
    let short = &task.id[..8.min(task.id.len())];
    let branch = format!("nightshift/{}-{}", short, slug(&task.title));
    let repo_name = root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "repo".into());
    let wt = data_dir.join("worktrees").join(format!("{}-{}", repo_name, short));
    if let Some(parent) = wt.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let base = git(&root, &["rev-parse", "HEAD"]).map_err(|e| format!("仓库还没有任何提交，无法创建分支：{}", e))?;
    let wt_str = wt.to_string_lossy().to_string();
    git(&root, &["worktree", "add", "-b", &branch, &wt_str, "HEAD"]).map_err(|e| format!("创建 worktree 失败：{}", e))?;

    // 子目录项目：worktree 里对应的子目录
    let rel = workdir.strip_prefix(&root).ok().map(|p| p.to_path_buf()).unwrap_or_default();
    let run_dir = if rel.as_os_str().is_empty() { wt.clone() } else { wt.join(rel) };
    Ok(Prepared {
        run_dir,
        branch: Some(branch.clone()),
        base_commit: Some(base),
        note: Some(format!("已在新分支 {} 中隔离执行", branch)),
    })
}

/// 任务结束后把改动提交到分支，返回改动的文件数
pub fn commit_changes(run_dir: &Path, title: &str, base: Option<&str>) -> Result<u32, String> {
    if repo_root(run_dir).is_none() {
        return Ok(0);
    }
    git(run_dir, &["add", "-A"])?;
    let status = git(run_dir, &["status", "--porcelain"])?;
    if !status.is_empty() {
        let has_identity = git(run_dir, &["config", "user.email"]).map(|s| !s.is_empty()).unwrap_or(false);
        let msg = format!("AI夜班: {}", title);
        let mut args: Vec<&str> = Vec::new();
        if !has_identity {
            args.extend(["-c", "user.name=AI NightShift", "-c", "user.email=nightshift@localhost"]);
        }
        args.extend(["commit", "-q", "-m", &msg]);
        git(run_dir, &args)?;
    }
    match base {
        Some(b) => {
            let files = git(run_dir, &["diff", "--name-only", b, "HEAD"])?;
            Ok(files.lines().filter(|l| !l.trim().is_empty()).count() as u32)
        }
        None => Ok(status.lines().count() as u32),
    }
}

/// 删除 worktree 目录（分支保留，方便你合并）
pub fn remove(task: &Task) -> Result<(), String> {
    let Some(run_dir) = &task.run_dir else { return Ok(()) };
    if task.branch.is_none() {
        return Ok(());
    }
    let workdir = PathBuf::from(task.workdir.trim());
    let root = repo_root(&workdir).ok_or("找不到原仓库")?;
    let wt_root = repo_root(Path::new(run_dir)).unwrap_or_else(|| PathBuf::from(run_dir));
    let s = wt_root.to_string_lossy().to_string();
    git(&root, &["worktree", "remove", "--force", &s]).map(|_| ())
}

fn slug(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let s: String = s.chars().take(30).collect();
    if s.is_empty() {
        "task".into()
    } else {
        s.trim_end_matches('-').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slugs() {
        assert_eq!(slug("Add dark mode 开关"), "add-dark-mode");
        assert_eq!(slug("修复登录"), "task");
    }
}
