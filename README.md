# maplibre-rust-ui-gpui

一个使用 [GPUI Kit](https://gpui-kit.com) 构建用户界面的 Rust 桌面应用脚手架，按照官方
[入门指南](https://gpui-kit.com/zh-CN/docs/getting-started/) 初始化。
GPUI Kit 把 GPUI、GPUI Base、带样式的 GPUI Component 组件库和默认图标打包成单个依赖。
当前窗口显示由 `maplibre-rust-ui` 渲染的 OpenFreeMap 地图，地图占满整个窗口，
支持左键拖拽平移、滚轮缩放和右键拖拽旋转/俯仰。地图上方悬浮着缩放级别显示、
放大/缩小按钮与鼠标位置的经纬度读数（十进制度），右下角显示数据来源。
Windows 上采用 DXGI 共享纹理零拷贝显示：地图在 D3D12 上渲染，GPUI 的 D3D11 渲染器直接采样同一张纹理。

## 环境要求

- Rust（稳定版，edition 2024）
- GNU Make（Windows 上若 `make` 不在 PATH 中，请使用 `mingw32-make`）
- GPUI 所需的平台系统库（参见[安装说明](https://gpui-kit.com/zh-CN/docs/installation)）
- GPUI Kit 1.0.0（由 Cargo 自动拉取）

## 构建与运行

常用命令都封装在根目录的 [Makefile](Makefile) 中：

```sh
make build
make run
```

运行 `make help` 可以查看全部目标，包括 `check`、`test`、`fmt`、`fmt-check`、`clippy`、
`submodules`、`submodules-remote`、`update-maplibre` 和 `clean`。
在 Windows 上，如果你的环境只提供 `mingw32-make`，把上文中的 `make` 换成它即可。
直接执行 `cargo build` / `cargo run` 同样有效。

首次构建需要编译整个 GPUI Kit，耗时较长。界面本身就是 `src/main.rs` 里的普通 Rust 代码，
没有单独的界面文件需要编译或预览。

## 工作区

本仓库是一个 Cargo 工作区。根包是 `src/` 下的 GPUI 桌面应用；子模块更新工具是
`crates/update-submodules/` 下的 `update-submodules` 包。两者都是根目录 `Cargo.toml`
中声明的成员。

共享依赖的版本和特性只在根目录 `Cargo.toml` 的 `[workspace.dependencies]` 中声明一次，
各成员通过 `workspace = true` 继承。整个工作区在根目录共用一份 `Cargo.lock`。
`make check`、`make test`、`make fmt-check` 和 `make clippy` 覆盖所有工作区成员。

## 配置

桌面应用的运行时配置集中在 [`src/config.rs`](src/config.rs)（`Config::load`）中。
启动时它会从当前工作目录及其上级目录加载 `.env` 文件，然后读取环境变量；
进程中已经设置的环境变量优先于 `.env` 中的值。

根目录的 [`.env`](.env) 把 `BIZ_WORKSPACE` 指向本项目的 `.maplibre-ui` 目录。
该目录存放日志等运行时数据，已被 Git 忽略；在其他检出位置运行时请自行调整路径。
在 Windows 上，`.env` 中的路径必须使用正斜杠（`/`），因为反斜杠在 dotenv 文件中是转义字符。

| 环境变量 | `Config` 字段 | 默认值 | 用途 |
| --- | --- | --- | --- |
| `BIZ_WORKSPACE` | `workspace_dir` | `<当前目录>/.maplibre-ui` | 运行时数据的工作区根目录 |
| `MAPLIBRE_UI_LOG_DIR` | `log_dir` | `<workspace>/logs` | 滚动日志文件所在目录 |
| `MAPLIBRE_UI_LOG_FILE_PREFIX` | `log_file_prefix` | `app.log` | 日志文件名前缀，生成 `app.log.<日期>` |
| `MAPLIBRE_UI_LOG_LEVEL` | `log_filter` | `maplibre_rust_ui_gpui=debug,info` | `tracing` 过滤指令；`RUST_LOG` 优先 |
| `MAPLIBRE_UI_LOG_MAX_FILES` | `log_max_files` | `7` | 最多保留的按天日志文件数量（正整数） |

空白值视为未设置。`MAPLIBRE_UI_LOG_MAX_FILES` 无效或不是正数时回退为 `7`。

## 日志

桌面应用和子模块更新工具都使用 [`tracing`](https://docs.rs/tracing) 记录诊断信息。

- `src/logging.rs` 根据 `main` 传入的 `Config` 构建订阅器，自身不读取环境变量。
  日志同时输出到 stderr 和按天滚动的文件 `<workspace>/logs/app.log.<日期>`
  （本检出对应 `.maplibre-ui/logs/`），默认保留最新的 7 个文件。
- 桌面应用接受 `RUST_LOG` 或 `MAPLIBRE_UI_LOG_LEVEL`，语法与 `EnvFilter` 相同；
  两者都设置时 `RUST_LOG` 优先。过滤指令无效时会输出一条警告，并回退到
  `maplibre_rust_ui_gpui=debug,info`。
- 子模块更新工具（`crates/update-submodules`）不使用 `src/config.rs`。它读取 `RUST_LOG`
  （默认 `info`）并把日志写到 stderr；`--help` 和参数错误仍然输出用法说明。

```sh
RUST_LOG=debug make run
```

在 PowerShell 中：

```powershell
$env:RUST_LOG = "debug"; mingw32-make run
```

## 平台别名

[build.rs](build.rs) 使用 [`cfg_aliases`](https://docs.rs/cfg-aliases) 统一定义平台条件，
这样 Rust 代码里可以使用简洁的 `#[cfg(...)]` / `#[cfg_attr(...)]` 名称：

| 别名 | 含义 |
| --- | --- |
| `wasm` | `target_arch = "wasm32"` |
| `native` | 非 wasm |
| `android` | `target_os = "android"` |
| `ios` | `target_os = "ios"` |
| `desktop` | 原生平台，且不是 Android 或 iOS |
| `windows_gui` | 桌面 Windows 发布构建（`not(debug_assertions)`） |

`src/main.rs` 用 `windows_gui` 在 Windows 发布构建中隐藏控制台窗口。
新增平台条件时请声明在 `build.rs` 中，不要在代码各处重复书写原始的 `target_os` / `target_arch` 判断。

## 项目结构

| 路径 | 用途 |
| --- | --- |
| `Cargo.toml` | Cargo 工作区清单：根应用包、`crates/` 下的成员和共享依赖 |
| `.env` | `src/config.rs` 读取的工作区路径；请按本地检出位置修改 |
| `src/main.rs` | Rust 入口：加载配置与日志、打开 GPUI 窗口并显示地图页面（`MapPage`） |
| `src/pages/map.rs` | 地图页面：引用地图组件并让它占满整个窗口 |
| `src/components/map/mod.rs` | 地图组件 `MapView`：`maplibre-rust-ui` 渲染、DXGI 共享纹理取帧与归还、性能统计 |
| `src/components/map/input.rs` | 地图输入转发：鼠标拖动、滚轮、触控板手势与鼠标位置跟踪 |
| `src/components/map/controls.rs` | 悬浮在地图上的控件：缩放级别、放大/缩小按钮、鼠标经纬度读数、数据来源 |
| `src/config.rs` | 集中的 `Config`：加载 `.env` / 环境变量中的工作区与日志设置 |
| `src/logging.rs` | 由 `Config` 构建的 `tracing` 订阅器：stderr 加按天滚动的日志文件 |
| `build.rs` | 注册 `cfg_aliases` 平台别名 |
| `Makefile` | 构建、运行、测试、检查、格式化和子模块命令的封装 |
| `scripts/make-help.ps1` | `make help` 的中文帮助文本（带 BOM 的 UTF-8），由 Windows PowerShell 输出以避免乱码 |
| `.cargo/config.toml` | `update-submodules` 命令别名，以及 Windows MSVC 调试构建的更大栈空间 |
| `vendor/` | 第三方依赖：以 Git 子模块跟踪的 `maplibre-rust-ui`，以及本项目自行维护的 GPUI 补丁副本（`gpui`、`gpui_renderer_d3d11`、`gpui_platform_web`） |
| `docs/zero-copy.md` | Windows 零拷贝地图显示方案：数据流、地图侧与 GPUI 补丁、原因记录、限制与待办 |
| `crates/update-submodules/` | 工作区成员：基于 tracing 的子模块更新命令 |

## 地图显示与零拷贝

`src/components/map/mod.rs` 中的 `MapView` 负责地图显示，数据流如下：

- 地图由 `maplibre-rust-ui 0.4.0` 渲染。根 `Cargo.toml` 直接依赖 `mln-rs-runtime 0.0.21` 并启用 `d3d12` 特性，
  运行时在 Windows 上选择 D3D12 后端，以 `ExportKind::DxgiSharedHandle` 导出 BGRA8 的 DXGI 共享纹理句柄。
- 每帧取回的 `AcquiredFrame` 会保留当前帧与上一帧（`HELD_FRAMES = 2`），更早的帧以 `CpuComplete` 归还给地图端，
  避免 GPUI 仍在绘制时纹理被复用；视口尺寸变化时清空旧帧，等待新尺寸的纹理。
- GPUI 侧由本地补丁副本支持：`vendor/gpui` 新增 `DxgiSharedTexture` / `DxgiSharedFence` 与
  `Window::paint_surface`；`vendor/gpui_renderer_d3d11` 新增 `surface` 着色器与管线，通过
  `ID3D11Device1::OpenSharedResource1` 打开共享纹理并直接采样。根 `Cargo.toml` 的 `[patch.crates-io]`
  把这两个 crate 指向 `vendor/` 下的本地路径，升级 GPUI 时需要重新核对并移植这些补丁。
- 整条路径没有 GPU→CPU 回读，也没有再次上传。目前同步方式固定为 `CpuComplete`（`producer_sync: None`），
  后续可改为共享 fence 做 GPU 侧同步。
- 渲染循环按需出帧：地图空闲时只轮询标志位，不产生渲染；加载、动画或手势进行中才持续出帧。
  地图帧率、界面帧率、单帧耗时与输入到新画面的延迟每秒以 `DEBUG` 级别写入日志。

更完整的方案说明、设计原因、GPUI 补丁清单与已知限制见 [docs/zero-copy.md](docs/zero-copy.md)。

## Git 子模块

第三方依赖以 Git 子模块的形式放在 `vendor/` 下：

| 路径 | 仓库 |
| --- | --- |
| `vendor/maplibre-rust-ui` | <https://github.com/birkskyum/maplibre-rust-ui> |

克隆仓库时请一并初始化子模块：

```sh
git clone --recurse-submodules https://github.com/fantienan/maplibre-rust-ui-gpui.git
```

已有的克隆可以用 Rust 更新工具检查远端，只更新有新提交的子模块：

```sh
# 通过 Makefile
make submodules
make update-maplibre
make submodules ARGS="--jobs 4 vendor/maplibre-rust-ui"

# 或者直接使用 Cargo 别名
# 检查远端跟踪分支，只更新远端有新提交的子模块
cargo update-submodules

# `--remote` 为兼容旧用法保留，行为与默认相同
cargo update-submodules --remote

# 并行检查更新，和/或只处理指定的子模块
cargo update-submodules --jobs 4
cargo update-submodules vendor/maplibre-rust-ui
```

`make submodules-remote` 作为 `make submodules` 的兼容别名保留。
工具每次运行都会重新读取 `.gitmodules`，之后新增的子模块会自动被发现。
对于每个选中的子模块，它会抓取远端跟踪分支（由 `submodule.<name>.branch` 配置，未配置时使用远端的默认分支），
把远端最新提交与当前检出的提交比较，只在远端有新提交时才更新。
已经是最新的子模块保持不动；尚未初始化的子模块会被初始化并更新。没有需要更新的内容时不会执行检出。
也可以直接运行：

```sh
cargo run -p update-submodules -- --help
```

新的子模块提交只会被检出，不会在本仓库中自动提交；
请自行检查 `git status` 并提交更新后的指针。

## 编辑器支持

使用 Zed 时请安装 `rust-analyzer` 扩展。界面开发遵循 GPUI Kit 指南
（`gpui-kit` 与 `gpui-kit-design-guides` 技能）。

## 许可证

[MIT](LICENSE)
