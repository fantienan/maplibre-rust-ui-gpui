# make 的 help 文本统一放这里，由 Windows PowerShell 输出：
# PowerShell 读 UTF-8 脚本（本文件带 BOM）后按控制台编码写 stdout，
# 在 pwsh 里与父进程的 [Console]::OutputEncoding 一致，不会再出现 UTF-8 字节按 GBK 解码的乱码。
# 文本里带双引号，因此统一用单引号字符串。

$lines = @(
  '用法：make <目标>',
  '',
  '可用目标：',
  '  help               显示本帮助',
  '  build              构建桌面应用',
  '  check              检查应用与子模块更新器（类型检查）',
  '  run                运行桌面应用',
  '  test               运行应用与子模块更新器的测试',
  '  fmt                格式化全部 Rust 代码',
  '  fmt-check          检查 Rust 代码格式',
  '  clippy             对所有目标运行 Clippy，并将警告视为错误',
  '  submodules         检查所有子模块，仅更新远端有新提交的子模块',
  '  submodules-remote  与 submodules 行为相同（兼容旧用法）',
  '  update-maplibre    仅检查 maplibre-rust-ui 子模块，远端有新提交时才更新',
  '  clean              清理 Cargo 构建产物',
  '',
  '可用变量：',
  '  CARGO              使用的 Cargo 命令（默认 cargo）',
  '  ARGS               传给子模块更新器的额外参数',
  '  RUST_LOG           覆盖 tracing 日志过滤规则'
)

$lines | ForEach-Object { Write-Output $_ }
