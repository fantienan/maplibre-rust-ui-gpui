// 在 Windows 发布构建中隐藏控制台窗口，例如用户从文件管理器启动应用时。
#![cfg_attr(windows_gui, windows_subsystem = "windows")]

mod config;
mod logging;

use config::Config;
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    label::Label,
};
use gpui_kit::*;
use tracing::{debug, info};

/// 应用主窗口视图：持有计数器状态，每次状态变化后由 GPUI 重新渲染。
struct AppWindow {
    counter: i32,
}

impl AppWindow {
    fn new() -> Self {
        Self { counter: 42 }
    }

    /// 响应“增加计数”按钮：计数器加一，并记录调试日志。
    fn increase_value(&mut self, cx: &mut Context<Self>) {
        self.counter += 1;
        debug!(counter = self.counter, "计数已增加");
        cx.notify();
    }
}

impl Render for AppWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Label::new(format!("计数1：{}", self.counter))
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Button::new("increase-value")
                    .primary()
                    .label("增加计数")
                    .on_click(cx.listener(|this, _, _, cx| this.increase_value(cx))),
            )
    }
}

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

        // 与 Slint 版本的窗口行为保持一致：启动后即最大化，占满当前屏幕的可用区域，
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
        open_window(options, cx, |_, cx| cx.new(|_| AppWindow::new())).detach_and_log_err(cx);
    });

    info!("事件循环已退出，正在关闭应用");
}
