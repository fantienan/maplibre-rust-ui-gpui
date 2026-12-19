# 项目命令。需要 GNU Make（Windows 上使用 mingw32-make）。
# 如有需要，可通过 `make build CARGO=...` 覆盖工具链。

# 使用的 Cargo 命令。
CARGO ?= cargo
# 传给子模块更新器的额外参数。
ARGS ?=

.DEFAULT_GOAL := help
.PHONY: help build check run test fmt fmt-check clippy submodules submodules-remote update-maplibre clean

# 显示所有可用目标、变量及其中文说明。
help:
	@powershell -NoProfile -ExecutionPolicy Bypass -File scripts/make-help.ps1

# 构建桌面应用（根包）。
build:
	$(CARGO) build

# 对工作区全部成员及其所有目标执行类型检查。
check:
	$(CARGO) check --workspace --all-targets

# 编译并运行桌面应用。
run:
	$(CARGO) run

# 运行工作区全部成员的测试。
test:
	$(CARGO) test --workspace

# 格式化全部 Rust 代码。
fmt:
	$(CARGO) fmt --all

# 检查全部 Rust 代码格式，但不修改文件。
fmt-check:
	$(CARGO) fmt --all -- --check

# 对工作区所有目标运行 Clippy，并将警告视为错误。
clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

# 检查全部子模块的远端，仅更新有新提交的子模块，已最新的保持不变；可通过 ARGS 追加更新器参数。
submodules:
	$(CARGO) update-submodules $(ARGS)

# 与 submodules 行为相同，保留以兼容旧用法；更新后的 gitlink 需按需提交。
submodules-remote:
	$(CARGO) update-submodules --remote $(ARGS)

# 仅检查 maplibre-rust-ui 子模块，远端有新提交时才更新，否则保持不变。
update-maplibre:
	$(CARGO) update-submodules vendor/maplibre-rust-ui

# 清理工作区的 Cargo 构建产物。
clean:
	$(CARGO) clean
