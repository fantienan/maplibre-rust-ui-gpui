# 代理说明

本项目使用 [GPUI Kit](https://gpui-kit.com)（底层为 [GPUI](https://gpui.rs)）构建用户界面。
项目按照 GPUI Kit 官方文档 [Getting Started](https://gpui-kit.com/zh-CN/docs/getting-started/) 初始化。
本文件的内容可能落后于代码。
如二者不一致，请以代码为准，并更新本文件。

## 语言要求

本项目面向中文用户，核心要求是对中文用户友好。

- 界面文案、提示、错误信息、命令行帮助和文档使用自然、准确、易懂的中文；避免生硬直译、机翻腔和不必要的英文术语。
- 代码注释、日志和测试断言等项目自撰的自然语言统一使用中文，保持简洁一致。
- 代码标识符、命令与选项、协议字段等保留英文；确需使用的英文术语应在上下文中说明，让中文用户能够直接理解。
- 处理中文文本时注意编码、换行和界面排版，避免乱码、截断或影响阅读。

## 设计规范与 GPUI Kit

在开始处理 UI 之前，请先阅读 `gpui-kit` 与 `gpui-kit-design-guides` 两个技能的说明：
前者讲解 GPUI Kit 的组件、主题与 GPUI 机制，后者是布局、间距、视觉层级、交互状态与界面文案的规范。
如需检索最新 API，可使用 `find-docs` 技能或访问 [GPUI Kit 文档](https://gpui-kit.com/zh-CN/docs)。

- 应用只依赖 `gpui-kit` 一个 UI crate：`use gpui_kit::*;` 引入 GPUI，`gpui_kit::component::*` 引入组件，`gpui_kit::base` 与 `gpui_kit::assets` 分别是基础层与默认图标资源。
- 入口遵循 Getting Started：`application().with_assets(assets::Assets).run(|cx| { init(cx); open_window(...).detach_and_log_err(cx); })`。`init(cx)` 只调用一次，且先于打开窗口或构造组件。
- 跨帧状态保存在实现 `Render` 的视图（`Entity<T>`）中；无状态的展示部分用 `RenderOnce` 值型组件；不要在 `render` 中无条件 `cx.notify()` 或创建实体。
- 颜色、圆角等视觉属性从 `cx.theme()` 的语义 token 读取（如 `background`、`foreground`、`primary`、`muted_foreground`、`border`），不要在界面代码中写死十六进制颜色。
- 使用 GPUI Kit 自带的标准组件（`Button`、`Label` 等），保留其几何、状态与键盘行为。

## 构建与运行

优先使用根目录的 `Makefile`（在 Windows 上，如果 `make` 不在 PATH 中，请使用 `mingw32-make`）：

```sh
make build
make run
```

`make help` 会列出 `check`、`test`、`fmt`、`fmt-check`、`clippy`、`submodules`、`submodules-remote`、`update-maplibre` 和 `clean`。直接使用 `cargo build` / `cargo run` 也能达到相同效果。

## 工作区

仓库是一个 Cargo 工作区，在根目录的 `Cargo.toml` 中声明。根包是 `src/` 下的桌面应用；辅助 crate 位于 `crates/` 下（例如 `crates/update-submodules`）。共享依赖的版本和特性应放在 `[workspace.dependencies]` 中，各成员通过 `workspace = true` 继承；不要在成员各自的清单中重复声明版本要求。工作区在根目录只有一个 `Cargo.lock`。使用 `make check`、`make test`、`make fmt-check` 或 `make clippy`（或 Cargo 的 `--workspace` 标志）来覆盖所有成员。

## 地图与 GPUI 本地补丁

- 地图显示实现在 `src/map.rs`：`maplibre-rust-ui` 走 `mln-rs-runtime` 的 `d3d12` 特性在 D3D12 上渲染，帧以 DXGI 共享纹理句柄交给 GPUI 的 D3D11 渲染器直接采样，没有 GPU→CPU 回读。修改显示链路时保持 `ExportKind::DxgiSharedHandle` 与 `CpuComplete` 的取帧/归还约定（当前保留当前帧与上一帧）。
- `vendor/gpui` 与 `vendor/gpui_renderer_d3d11` 是自行维护的 0.3.0 补丁副本，由根 `Cargo.toml` 的 `[patch.crates-io]` 引用；它们不是上游原样代码，升级 GPUI 前先查看 `git diff` 或对照上游重新移植 `DxgiSharedTexture`、`Window::paint_surface`、`surface` 着色器与管线。`vendor/gpui_platform_web` 只放宽了 `unicode-properties` 的版本要求以解决依赖冲突。

## 日志与平台相关代码

- 运行时配置集中在 `src/config.rs`（`Config::load`）中。它负责加载 `.env` 文件和环境变量；各功能模块接收一个 `Config` 值，而不是自行读取环境。根目录的 `.env` 将 `BIZ_WORKSPACE` 设置为被 Git 忽略的 `.maplibre-ui` 工作区。日志配置项（`MAPLIBRE_UI_LOG_DIR`、`MAPLIBRE_UI_LOG_FILE_PREFIX`、`MAPLIBRE_UI_LOG_LEVEL` 或 `RUST_LOG`、`MAPLIBRE_UI_LOG_MAX_FILES`）的记录见 `README.md`。
- 在 Rust 代码中，使用 `tracing` 宏（`info!`、`debug!`、`warn!`、`error!`）记录运行时日志；不要使用 `println!` / `eprintln!` 输出运行日志。日志在 `main` 中通过 `logging::init(&config)` 初始化一次。`src/logging.rs` 必须从 `Config` 获取所有设置，而不是自行读取环境变量。`RUST_LOG` 会覆盖 `MAPLIBRE_UI_LOG_LEVEL`（由 `src/config.rs` 处理）。让 `LogGuard` 保持存活直到 `main` 结束，以便刷新缓冲的文件日志。
- 平台条件使用 `build.rs` 中声明的 `cfg_aliases` 别名（`wasm`、`native`、`android`、`ios`、`desktop`、`windows_gui`）。新增的平台条件也应声明在那里，并用这些别名控制 Rust 代码的条件编译，而不是重复编写原始的 `target_os` / `target_arch` 判断。

## 进行 UI 开发

- GPUI 界面全部由 Rust 代码构建，没有独立的界面描述文件，也没有实时预览或独立的界面查看器；修改后需要重新编译并运行应用。
- 在结束 UI 工作之前，先查看实际渲染效果：运行应用并截图检查布局、配色与文字；改动交互逻辑时，用真实窗口验证点击、键盘焦点与状态更新。
- 当 UI 出现可见变化时，同步更新 `README.md` 中的相关说明。
