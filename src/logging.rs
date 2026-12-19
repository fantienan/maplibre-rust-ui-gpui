//! 应用级 tracing 配置：开发时输出到 stderr，桌面诊断日志按天滚动写入文件。
//! 所有设置均来自 [`Config`]；本模块从不自行读取环境变量。

use tracing::{info, warn};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::config::{Config, DEFAULT_LOG_FILTER};

/// 持有后台文件写入器，确保退出前刷新缓冲的事件。
pub struct LogGuard {
    _file_guard: Option<WorkerGuard>,
}

/// 初始化全局 tracing 订阅器。控制台日志输出到 stderr；文件日志在 `config.log_dir`
/// 中按天滚动，最多保留 `config.log_max_files` 个文件。若日志目录无法创建，
/// 应用仍会继续运行，只是仅输出控制台日志。
pub fn init(config: &Config) -> LogGuard {
    let (filter, filter_error) = match EnvFilter::try_new(&config.log_filter) {
        Ok(filter) => (filter, None),
        Err(error) => (EnvFilter::new(DEFAULT_LOG_FILTER), Some(error.to_string())),
    };
    let console = fmt::layer().with_writer(std::io::stderr);

    let log_dir = &config.log_dir;
    let file_appender = std::fs::create_dir_all(log_dir)
        .map_err(|error| format!("failed to create {}: {error}", log_dir.display()))
        .and_then(|()| {
            RollingFileAppender::builder()
                .rotation(Rotation::DAILY)
                .filename_prefix(&config.log_file_prefix)
                .max_log_files(config.log_max_files)
                .build(log_dir)
                .map_err(|error| {
                    format!("failed to open log files in {}: {error}", log_dir.display())
                })
        });

    match file_appender {
        Ok(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            tracing_subscriber::registry()
                .with(filter)
                .with(console)
                .with(fmt::layer().with_ansi(false).with_writer(writer))
                .init();
            warn_if_invalid_filter(filter_error.as_deref(), &config.log_filter);
            info!(
                path = %log_dir.display(),
                prefix = %config.log_file_prefix,
                max_files = config.log_max_files,
                "file logging enabled"
            );
            LogGuard {
                _file_guard: Some(guard),
            }
        }
        Err(error) => {
            tracing_subscriber::registry()
                .with(filter)
                .with(console)
                .init();
            warn_if_invalid_filter(filter_error.as_deref(), &config.log_filter);
            warn!(
                path = %log_dir.display(),
                %error,
                "file logging unavailable; logging to stderr only"
            );
            LogGuard { _file_guard: None }
        }
    }
}

fn warn_if_invalid_filter(error: Option<&str>, configured: &str) {
    if let Some(error) = error {
        warn!(%error, filter = configured, "invalid log filter; using the default filter");
    }
}
