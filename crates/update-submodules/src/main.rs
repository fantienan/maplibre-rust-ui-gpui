//! 检查并更新当前仓库的 Git 子模块。
//!
//! 每次运行都会从 `.gitmodules` 重新发现子模块，因此新增子模块后命令仍然可用。
//! 对已初始化的子模块先获取远端跟踪分支并与当前提交比较，只更新远端有新提交的
//! 子模块；已经是最新提交的子模块保持不变。诊断日志通过 `tracing` 输出；既可
//! 直接运行，也可通过根目录的 `cargo update-submodules` 别名运行。

use std::env;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use tracing::{error, info};
use tracing_subscriber::filter::EnvFilter;

const USAGE: &str = "\
检查并更新当前仓库的 Git 子模块。

用法：
    update-submodules [选项] [路径]...

未指定路径时，检查 .gitmodules 中配置的所有子模块，并递归处理其中的嵌套子模块。
只有远端存在可更新内容时才执行更新；已经是最新提交的子模块保持不变。
新添加的子模块会被自动发现。

选项：
    --remote        兼容旧用法；现在默认即检查并更新到远端跟踪分支的最新提交
    --jobs <N>      并行获取和更新子模块，最多同时运行 N 个任务（N >= 1）
    -h, --help      显示此帮助

退出状态：
    0  所有请求的子模块均已检查并处于最新状态（或未配置任何子模块）
    1  git 执行失败或无法确定仓库位置
    2  参数无效
";

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    jobs: Option<usize>,
    paths: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Invocation {
    Help,
    Run(Options),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Submodule {
    name: String,
    path: String,
}

#[derive(Debug, PartialEq, Eq)]
enum SubmoduleState {
    NeedsInitialization,
    UpToDate { commit: String },
    UpdateAvailable { current: String, latest: String },
}

#[derive(Debug, Default, PartialEq, Eq)]
struct UpdateStats {
    updated: usize,
    up_to_date: usize,
}

fn main() -> ExitCode {
    init_tracing();

    let invocation = match parse_args(env::args_os().skip(1)) {
        Ok(invocation) => invocation,
        Err(message) => {
            error!("{message}");
            eprintln!("\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match invocation {
        Invocation::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Invocation::Run(options) => match run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                error!("{message}");
                ExitCode::FAILURE
            }
        },
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_target(false)
        .compact()
        .init();
}

fn parse_args<I>(args: I) -> Result<Invocation, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut options = Options::default();
    let mut args = args.into_iter();
    let mut positional_only = false;

    while let Some(raw) = args.next() {
        let arg = raw
            .into_string()
            .map_err(|_| "参数必须是有效的 UTF-8".to_string())?;

        if positional_only {
            options.paths.push(normalize_submodule_path(&arg)?);
            continue;
        }

        match arg.as_str() {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--" => positional_only = true,
            // 保留旧选项以兼容已有命令；现在默认行为就是检查并更新远端最新提交。
            "--remote" => {}
            "--jobs" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--jobs 需要一个值".to_string())?
                    .into_string()
                    .map_err(|_| "--jobs 的值必须是有效的 UTF-8".to_string())?;
                options.jobs = Some(parse_jobs(&value)?);
            }
            _ if arg.starts_with("--jobs=") => {
                options.jobs = Some(parse_jobs(&arg["--jobs=".len()..])?);
            }
            _ if arg.starts_with('-') => return Err(format!("未知选项：{arg}")),
            _ => options.paths.push(normalize_submodule_path(&arg)?),
        }
    }

    Ok(Invocation::Run(options))
}

fn parse_jobs(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(jobs) if jobs >= 1 => Ok(jobs),
        _ => Err(format!("--jobs 的值 {value:?} 无效：应为正整数")),
    }
}

/// 同时接受用户在 Windows 上习惯的路径写法（`vendor\foo`）和 git 在
/// `.gitmodules` 中保存的斜杠分隔写法（`vendor/foo`）。
fn normalize_submodule_path(raw: &str) -> Result<String, String> {
    let mut path = raw.replace('\\', "/");
    while let Some(stripped) = path.strip_prefix("./") {
        path = stripped.to_string();
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path.is_empty() || path == "." {
        return Err(format!("无效的子模块路径：{raw:?}"));
    }
    Ok(path)
}

/// 解析 `git config --file .gitmodules --get-regexp '^submodule\..*\.path$'`
/// 的输出。每行格式为 `submodule.<name>.path <path>`。
fn parse_submodules(output: &str) -> Vec<Submodule> {
    let mut submodules = Vec::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        if !(key.starts_with("submodule.") && key.ends_with(".path")) {
            continue;
        }
        let name = &key["submodule.".len()..key.len() - ".path".len()];
        let path = value.trim();
        if !name.is_empty()
            && !path.is_empty()
            && !submodules
                .iter()
                .any(|known: &Submodule| known.path == path)
        {
            submodules.push(Submodule {
                name: name.to_string(),
                path: path.to_string(),
            });
        }
    }
    submodules
}

fn run(options: Options) -> Result<(), String> {
    let root = find_repo_root()?;
    let submodules = list_submodules(&root)?;

    if submodules.is_empty() {
        info!(root = %root.display(), "未配置任何 Git 子模块");
        return Ok(());
    }

    let selected = if options.paths.is_empty() {
        None
    } else {
        Some(options.paths.as_slice())
    };

    if let Some(paths) = selected {
        let unknown: Vec<&str> = paths
            .iter()
            .map(String::as_str)
            .filter(|path| !submodules.iter().any(|known| known.path == *path))
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "未知的子模块路径：{}\n已配置的子模块：\n{}",
                unknown.join(", "),
                submodules
                    .iter()
                    .map(|submodule| format!("  - {}", submodule.path))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        info!(count = paths.len(), "正在检查选定的子模块");
        for path in paths {
            info!(submodule = %path, "选定的子模块");
        }
    } else {
        info!(count = submodules.len(), "发现已配置的子模块");
        for submodule in &submodules {
            info!(submodule = %submodule.path, "已配置的子模块");
        }
    }

    let mut stats = UpdateStats::default();
    process_repo(&root, selected, options.jobs, &mut stats)?;

    if stats.updated == 0 {
        info!(
            up_to_date = stats.up_to_date,
            "远端没有可更新内容，未执行更新"
        );
    } else {
        info!(
            updated = stats.updated,
            up_to_date = stats.up_to_date,
            "子模块更新完成；请检查父仓库中变更的子模块指针并按需提交"
        );
    }
    Ok(())
}

/// 处理一个仓库的直接子模块，并在更新或初始化后递归处理各自的嵌套子模块。
fn process_repo(
    repo_root: &Path,
    selected: Option<&[String]>,
    jobs: Option<usize>,
    stats: &mut UpdateStats,
) -> Result<(), String> {
    let submodules: Vec<Submodule> = list_submodules(repo_root)?
        .into_iter()
        .filter(|submodule| {
            selected.is_none_or(|paths| paths.iter().any(|path| path == &submodule.path))
        })
        .collect();
    if submodules.is_empty() {
        return Ok(());
    }

    run_git(
        repo_root,
        &[
            OsString::from("submodule"),
            OsString::from("sync"),
            OsString::from("--recursive"),
        ],
    )?;

    for submodule in &submodules {
        info!(submodule = %submodule.path, "正在检查远端更新");
    }
    let states = inspect_submodules(repo_root, &submodules, jobs);

    let mut needs_update: Vec<(&Submodule, bool)> = Vec::new();
    for (submodule, state) in submodules.iter().zip(states) {
        match state? {
            SubmoduleState::NeedsInitialization => {
                info!(
                    submodule = %submodule.path,
                    "子模块尚未初始化，需要初始化并更新到远端最新提交"
                );
                needs_update.push((submodule, true));
            }
            SubmoduleState::UpToDate { commit } => {
                info!(
                    submodule = %submodule.path,
                    commit = %short_commit(&commit),
                    "远端没有可更新内容，跳过更新"
                );
                stats.up_to_date += 1;
            }
            SubmoduleState::UpdateAvailable { current, latest } => {
                info!(
                    submodule = %submodule.path,
                    current = %short_commit(&current),
                    latest = %short_commit(&latest),
                    "远端有可更新内容，将进行更新"
                );
                needs_update.push((submodule, false));
            }
        }
    }

    if !needs_update.is_empty() {
        let mut update_args: Vec<OsString> = ["submodule", "update", "--remote", "--init"]
            .into_iter()
            .map(OsString::from)
            .collect();
        if let Some(jobs) = jobs {
            update_args.push(OsString::from("--jobs"));
            update_args.push(OsString::from(jobs.to_string()));
        }
        // `--` 必须位于所有选项之后，后面只能跟子模块路径。
        update_args.push(OsString::from("--"));
        update_args.extend(
            needs_update
                .iter()
                .map(|(submodule, _)| OsString::from(submodule.path.as_str())),
        );
        run_git(repo_root, &update_args)?;

        for (submodule, needs_initialization) in &needs_update {
            if *needs_initialization {
                info!(
                    submodule = %submodule.path,
                    "已完成初始化并更新到远端最新提交"
                );
            } else {
                info!(submodule = %submodule.path, "已更新到远端最新提交");
            }
            stats.updated += 1;
        }
    }

    for submodule in &submodules {
        let worktree = repo_root.join(&submodule.path);
        if worktree.is_dir() {
            process_repo(&worktree, None, jobs, stats)?;
        }
    }
    Ok(())
}

/// 并行检查各子模块的远端跟踪分支；返回顺序与 `submodules` 一致。
fn inspect_submodules(
    repo_root: &Path,
    submodules: &[Submodule],
    jobs: Option<usize>,
) -> Vec<Result<SubmoduleState, String>> {
    if submodules.is_empty() {
        return Vec::new();
    }
    let worker_count = jobs.unwrap_or(1).min(submodules.len());
    let next = AtomicUsize::new(0);

    let results = thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..worker_count {
            let sender = sender.clone();
            let next = &next;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(submodule) = submodules.get(index) else {
                        break;
                    };
                    let worktree = repo_root.join(&submodule.path);
                    let result = if worktree.join(".git").exists() {
                        check_remote_update(repo_root, &worktree, submodule)
                    } else {
                        Ok(SubmoduleState::NeedsInitialization)
                    };
                    if sender.send((index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);

        let mut results: Vec<Option<Result<SubmoduleState, String>>> =
            (0..submodules.len()).map(|_| None).collect();
        for (index, result) in receiver {
            results[index] = Some(result);
        }
        results
    });

    results
        .into_iter()
        .map(|result| result.expect("每个子模块都应完成远端更新检查"))
        .collect()
}

/// 获取子模块跟踪的远端分支，比较远端最新提交是否包含当前提交尚未拥有的新提交。
fn check_remote_update(
    parent_root: &Path,
    worktree: &Path,
    submodule: &Submodule,
) -> Result<SubmoduleState, String> {
    let configured_branch = configured_submodule_branch(parent_root, &submodule.name)?;
    let branch = match configured_branch.as_deref() {
        Some(".") => Some(current_branch(parent_root)?.ok_or_else(|| {
            format!(
                "子模块 {} 配置了 branch = \".\"，但父仓库处于分离 HEAD 状态，无法确定跟踪分支",
                submodule.path
            )
        })?),
        Some(branch) => Some(
            branch
                .strip_prefix("refs/heads/")
                .unwrap_or(branch)
                .to_string(),
        ),
        None => None,
    };

    let remote = match current_branch(worktree)? {
        Some(local_branch) => {
            local_config_value(worktree, &format!("branch.{local_branch}.remote"))?
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "origin".to_string())
        }
        None => "origin".to_string(),
    };

    if let Some(branch) = &branch {
        let refspec = format!("refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        git_output(
            worktree,
            &["fetch", "--prune", remote.as_str(), refspec.as_str()],
        )?;
    } else {
        git_output(worktree, &["fetch", "--prune", remote.as_str()])?;
    }

    let target_ref = match &branch {
        Some(branch) => format!("refs/remotes/{remote}/{branch}"),
        None => format!("refs/remotes/{remote}/HEAD"),
    };
    let target_spec = format!("{target_ref}^{{commit}}");
    let latest = git_output_optional(
        worktree,
        &["rev-parse", "--verify", "--quiet", target_spec.as_str()],
    )?
    .ok_or_else(|| {
        format!(
            "无法确定子模块 {} 的远端跟踪分支（{target_ref}），请确认远端分支存在且已配置跟踪关系",
            submodule.path
        )
    })?;

    let current = git_output_optional(
        worktree,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    )?
    .ok_or_else(|| format!("无法读取子模块 {} 的当前提交", submodule.path))?;

    if current == latest {
        return Ok(SubmoduleState::UpToDate { commit: current });
    }

    let commits = format!("HEAD..{latest}");
    let output = git_output(worktree, &["rev-list", "--count", commits.as_str()])?;
    let incoming: usize = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|_| format!("无法解析子模块 {} 的新提交数量", submodule.path))?;

    if incoming > 0 {
        Ok(SubmoduleState::UpdateAvailable { current, latest })
    } else {
        Ok(SubmoduleState::UpToDate { commit: current })
    }
}

fn configured_submodule_branch(parent_root: &Path, name: &str) -> Result<Option<String>, String> {
    let key = format!("submodule.{name}.branch");
    if let Some(branch) = local_config_value(parent_root, &key)? {
        return Ok(Some(branch));
    }
    git_output_optional(
        parent_root,
        &["config", "--file", ".gitmodules", "--get", key.as_str()],
    )
    .map(|branch| branch.filter(|value| !value.is_empty()))
}

fn local_config_value(repo: &Path, key: &str) -> Result<Option<String>, String> {
    git_output_optional(repo, &["config", "--local", "--get", key])
        .map(|value| value.filter(|value| !value.is_empty()))
}

fn current_branch(repo: &Path) -> Result<Option<String>, String> {
    git_output_optional(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
}

fn short_commit(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

fn find_repo_root() -> Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| format!("无法运行 `git rev-parse --show-toplevel`：{error}"))?;

    if !output.status.success() {
        return Err(format!(
            "当前目录不在 Git 仓库中：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let root =
        String::from_utf8(output.stdout).map_err(|_| "仓库路径不是有效的 UTF-8".to_string())?;
    let root = root.trim();
    if root.is_empty() {
        return Err("git 返回了空的仓库路径".to_string());
    }
    Ok(PathBuf::from(root))
}

fn list_submodules(root: &Path) -> Result<Vec<Submodule>, String> {
    if !root.join(".gitmodules").is_file() {
        return Ok(Vec::new());
    }

    let output = Command::new("git")
        .current_dir(root)
        .args([
            "config",
            "--file",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.path$",
        ])
        .output()
        .map_err(|error| format!("无法运行 git config：{error}"))?;

    if !output.status.success() {
        // 没有匹配项时，`git config --get-regexp` 会以退出码 1 结束且不输出任何内容。
        if output.status.code() == Some(1) && output.stdout.is_empty() {
            return Ok(Vec::new());
        }
        return Err(format!(
            "无法读取 .gitmodules：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| ".gitmodules 包含非 UTF-8 数据".to_string())?;
    Ok(parse_submodules(&stdout))
}

fn run_git(root: &Path, args: &[OsString]) -> Result<(), String> {
    let printable = std::iter::once("git".to_string())
        .chain(args.iter().map(|arg| arg.to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join(" ");
    info!(command = %printable, "正在运行 git");

    let status = Command::new("git")
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|error| format!("无法运行 `{printable}`：{error}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("`{printable}` 执行失败，状态为 {status}"))
    }
}

/// 运行 git 并捕获输出；失败时把 stderr 或退出状态包含在错误信息中。
fn git_output(root: &Path, args: &[&str]) -> Result<Output, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|error| format!("无法运行 `git {}`：{error}", args.join(" ")))?;
    if output.status.success() {
        return Ok(output);
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        Err(format!(
            "`git {}` 执行失败，状态为 {}",
            args.join(" "),
            output.status
        ))
    } else {
        Err(format!("`git {}` 执行失败：{detail}", args.join(" ")))
    }
}

/// 读取 git 的标准输出；退出码 1 表示未找到目标，返回 `Ok(None)`。
fn git_output_optional(root: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|error| format!("无法运行 `git {}`：{error}", args.join(" ")))?;
    if output.status.success() {
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Ok((!value.is_empty()).then_some(value));
    }
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    Err(format!(
        "`git {}` 执行失败：{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Invocation, String> {
        parse_args(args.iter().map(OsString::from))
    }

    fn run_options(args: &[&str]) -> Options {
        match parse(args).expect("参数应能成功解析") {
            Invocation::Run(options) => options,
            Invocation::Help => panic!("期望得到运行选项，实际得到帮助"),
        }
    }

    #[test]
    fn defaults_to_updating_every_submodule() {
        assert_eq!(run_options(&[]), Options::default());
    }

    #[test]
    fn accepts_remote_jobs_and_multiple_paths() {
        let options = run_options(&["--remote", "--jobs", "4", "vendor/a", "vendor/b"]);
        assert_eq!(
            options,
            Options {
                jobs: Some(4),
                paths: vec!["vendor/a".into(), "vendor/b".into()],
            }
        );
    }

    #[test]
    fn accepts_equals_form_for_jobs() {
        assert_eq!(run_options(&["--jobs=8"]).jobs, Some(8));
    }

    #[test]
    fn normalizes_paths_from_other_platforms() {
        let options = run_options(&[r".\vendor\a\", "./vendor/b/"]);
        assert_eq!(options.paths, vec!["vendor/a", "vendor/b"]);
    }

    #[test]
    fn double_dash_treats_following_arguments_as_paths() {
        let options = run_options(&["--", "--odd-path"]);
        assert_eq!(options.paths, vec!["--odd-path"]);
    }

    #[test]
    fn rejects_invalid_jobs_values() {
        for args in [
            vec!["--jobs"],
            vec!["--jobs", "0"],
            vec!["--jobs", "many"],
            vec!["--jobs="],
        ] {
            assert!(parse(&args).is_err(), "期望 {args:?} 被拒绝");
        }
    }

    #[test]
    fn rejects_unknown_options_and_empty_paths() {
        assert!(parse(&["--force"]).is_err());
        assert!(parse(&[""]).is_err());
        assert!(parse(&["."]).is_err());
    }

    #[test]
    fn help_stops_argument_parsing() {
        assert_eq!(
            parse(&["--help", "--jobs", "bad"]).unwrap(),
            Invocation::Help
        );
        assert_eq!(parse(&["--jobs", "4", "--help"]).unwrap(), Invocation::Help);
        assert_eq!(parse(&["-h"]).unwrap(), Invocation::Help);
    }

    #[test]
    fn parses_every_submodule_from_git_config_output() {
        let output = "\
submodule.vendor/a.path vendor/a
submodule.vendor/b.path vendor/b
submodule.other.name value
submodule.vendor/a.path vendor/a
";
        assert_eq!(
            parse_submodules(output),
            vec![
                Submodule {
                    name: "vendor/a".to_string(),
                    path: "vendor/a".to_string(),
                },
                Submodule {
                    name: "vendor/b".to_string(),
                    path: "vendor/b".to_string(),
                },
            ]
        );
    }

    #[test]
    fn ignores_empty_config_output() {
        assert!(parse_submodules("").is_empty());
    }

    #[test]
    fn shortens_commit_hashes_for_display() {
        assert_eq!(
            short_commit("82f24fecd16119bb7ea5948f30a9cd9535b70729"),
            "82f24fe"
        );
        assert_eq!(short_commit("abc"), "abc");
    }
}
