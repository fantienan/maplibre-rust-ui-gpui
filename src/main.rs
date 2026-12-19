// 在 Windows 发布构建中隐藏控制台窗口，例如用户从文件管理器启动应用时。
#![cfg_attr(windows_gui, windows_subsystem = "windows")]

mod components;
mod config;
mod logging;
mod pages;

use config::Config;
use gpui_kit::*;
use pages::map::MapPage;
use tracing::info;

fn main() {
    let config = Config::load();
    let _log_guard = logging::init(&config);
    info!(
        version = env!("CARGO_PKG_VERSION"),
        workspace = %config.workspace_dir.display(),
        "应用启动"
    );

    application().with_assets(assets::Assets).run(|cx| {
        init(cx);

        // 启动后即最大化，占满当前屏幕的可用区域，
        // 同时保留标题栏和任务栏，并非全屏。
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Maximized(Bounds::maximized(None, cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("MapLibre Rust UI".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        info!("主窗口已初始化，进入事件循环");
        open_window(options, cx, |_, cx| cx.new(MapPage::new)).detach_and_log_err(cx);
    });

    info!("事件循环已退出，正在关闭应用");
}
