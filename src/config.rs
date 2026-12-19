//! 应用配置。
//!
//! `Config::load` 是运行时配置的唯一入口：它加载 `.env` 文件、读取环境变量，
//! 并填入默认值。其他模块接收 [`Config`] 值，而不是自行读取环境变量。

use std::env;
use std::path::PathBuf;

const ENV_WORKSPACE: &str = "BIZ_WORKSPACE";
const ENV_LOG_DIR: &str = "MAPLIBRE_UI_LOG_DIR";
const ENV_LOG_LEVEL: &str = "MAPLIBRE_UI_LOG_LEVEL";
const ENV_LOG_FILE_PREFIX: &str = "MAPLIBRE_UI_LOG_FILE_PREFIX";
const ENV_LOG_MAX_FILES: &str = "MAPLIBRE_UI_LOG_MAX_FILES";

const DEFAULT_WORKSPACE_DIR_NAME: &str = ".maplibre-ui";
const DEFAULT_LOG_FILE_PREFIX: &str = "app.log";
const DEFAULT_LOG_MAX_FILES: usize = 7;

/// 当 `RUST_LOG` 与 `MAPLIBRE_UI_LOG_LEVEL` 均未设置时使用的过滤规则。
pub(crate) const DEFAULT_LOG_FILTER: &str = "maplibre_rust_ui_gpui=debug,info";

/// 应用各模块共享的运行时配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// 工作区根目录，日志和其他运行时数据都存放在它的下方。
    pub workspace_dir: PathBuf,
    /// 滚动日志文件所在目录。
    pub log_dir: PathBuf,
    /// 日志文件名前缀，例如 `app.log` 会生成 `app.log.<date>`。
    pub log_file_prefix: String,
    /// `tracing` 过滤指令（`RUST_LOG` 语法）。
    pub log_filter: String,
    /// 最多保留的按天日志文件数量。
    pub log_max_files: usize,
}

impl Config {
    /// 加载 `.env` 文件，并根据环境变量构建配置。
    ///
    /// 进程中已经存在的环境变量优先于 `.env` 文件中的值。
    pub fn load() -> Self {
        init_env();
        Self::from_env()
    }

    /// 根据当前进程的环境变量构建配置。
    pub fn from_env() -> Self {
        Self::from_lookup(|name| env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let workspace_dir = read_env(&lookup, ENV_WORKSPACE)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(DEFAULT_WORKSPACE_DIR_NAME)
            });
        let log_dir = read_env(&lookup, ENV_LOG_DIR)
            .map(PathBuf::from)
            .unwrap_or_else(|| workspace_dir.join("logs"));
        let log_file_prefix = read_env(&lookup, ENV_LOG_FILE_PREFIX)
            .unwrap_or_else(|| DEFAULT_LOG_FILE_PREFIX.to_owned());
        // `RUST_LOG` 是标准的覆盖变量，优先级高于应用专用的变量名。
        let log_filter = read_env(&lookup, "RUST_LOG")
            .or_else(|| read_env(&lookup, ENV_LOG_LEVEL))
            .unwrap_or_else(|| DEFAULT_LOG_FILTER.to_owned());
        let log_max_files = read_env(&lookup, ENV_LOG_MAX_FILES)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&count| count > 0)
            .unwrap_or(DEFAULT_LOG_MAX_FILES);

        Self {
            workspace_dir,
            log_dir,
            log_file_prefix,
            log_filter,
            log_max_files,
        }
    }
}

/// 从当前工作目录逐级向上查找并加载 `.env` 文件。缺失的文件会被忽略，
/// 已有的环境变量不会被覆盖。
pub fn init_env() {
    let _ = dotenv_flow::dotenv_flow();
}

/// 返回去除首尾空白后的非空环境变量值。
fn read_env(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config_with(env: &[(&str, &str)]) -> Config {
        let values: HashMap<&str, &str> = env.iter().copied().collect();
        Config::from_lookup(|name| values.get(name).map(|value| (*value).to_owned()))
    }

    #[test]
    fn defaults_are_derived_from_the_workspace() {
        let config = config_with(&[]);
        let cwd = env::current_dir().expect("current directory");
        let workspace = cwd.join(DEFAULT_WORKSPACE_DIR_NAME);

        assert_eq!(config.workspace_dir, workspace);
        assert_eq!(config.log_dir, workspace.join("logs"));
        assert_eq!(config.log_file_prefix, "app.log");
        assert_eq!(config.log_filter, DEFAULT_LOG_FILTER);
        assert_eq!(config.log_max_files, DEFAULT_LOG_MAX_FILES);
    }

    #[test]
    fn environment_overrides_all_fields() {
        let config = config_with(&[
            ("BIZ_WORKSPACE", "  C:/runtime/workspace  "),
            ("MAPLIBRE_UI_LOG_DIR", "D:/logs/maplibre"),
            ("MAPLIBRE_UI_LOG_FILE_PREFIX", "desktop"),
            ("MAPLIBRE_UI_LOG_LEVEL", "my_app=trace"),
            ("MAPLIBRE_UI_LOG_MAX_FILES", "30"),
        ]);

        assert_eq!(config.workspace_dir, PathBuf::from("C:/runtime/workspace"));
        assert_eq!(config.log_dir, PathBuf::from("D:/logs/maplibre"));
        assert_eq!(config.log_file_prefix, "desktop");
        assert_eq!(config.log_filter, "my_app=trace");
        assert_eq!(config.log_max_files, 30);
    }

    #[test]
    fn rust_log_takes_precedence_over_the_app_log_level() {
        let config = config_with(&[
            ("RUST_LOG", "my_app=debug"),
            ("MAPLIBRE_UI_LOG_LEVEL", "my_app=trace"),
        ]);

        assert_eq!(config.log_filter, "my_app=debug");
    }

    #[test]
    fn blank_values_fall_back_to_defaults() {
        let config = config_with(&[
            ("BIZ_WORKSPACE", "   "),
            ("MAPLIBRE_UI_LOG_DIR", " "),
            ("MAPLIBRE_UI_LOG_FILE_PREFIX", ""),
            ("RUST_LOG", ""),
            ("MAPLIBRE_UI_LOG_LEVEL", " "),
            ("MAPLIBRE_UI_LOG_MAX_FILES", ""),
        ]);
        let cwd = env::current_dir().expect("current directory");

        assert_eq!(config.workspace_dir, cwd.join(DEFAULT_WORKSPACE_DIR_NAME));
        assert_eq!(config.log_dir, config.workspace_dir.join("logs"));
        assert_eq!(config.log_file_prefix, DEFAULT_LOG_FILE_PREFIX);
        assert_eq!(config.log_filter, DEFAULT_LOG_FILTER);
        assert_eq!(config.log_max_files, DEFAULT_LOG_MAX_FILES);
    }

    #[test]
    fn invalid_log_max_files_falls_back_to_default() {
        for value in ["0", "-1", "seven", "1.5"] {
            let config = config_with(&[("MAPLIBRE_UI_LOG_MAX_FILES", value)]);
            assert_eq!(config.log_max_files, DEFAULT_LOG_MAX_FILES, "{value}");
        }
    }

    #[test]
    fn log_dir_defaults_to_logs_below_custom_workspace() {
        let config = config_with(&[("BIZ_WORKSPACE", "C:/runtime/workspace")]);

        assert_eq!(config.log_dir, PathBuf::from("C:/runtime/workspace/logs"));
    }
}
