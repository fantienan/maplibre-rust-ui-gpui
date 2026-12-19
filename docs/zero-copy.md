# Windows 零拷贝地图显示方案

本文记录 `maplibre-rust-ui-gpui` 在 Windows 上把 `maplibre-rust-ui` 的地图画面零拷贝交给 GPUI Kit 窗口显示的方案、实现位置与原因。对应分支 `feat/map`，实现提交为 `eab59d3`，后续 `c25b474` 移除了不再使用的依赖。

## 1. 目标与约束

- **目标**：在当前项目中用 `maplibre-rust-ui` 显示 OpenFreeMap 地图，并让地图帧以零拷贝方式进入 GPUI Kit 1.0.0 的窗口渲染。
- **约束一**：GPUI 0.3.0（GPUI Kit 1.0.0 的底层）没有通用的外部 GPU 纹理入口。macOS/iOS 有 `Window::paint_surface(CVPixelBuffer)`，但只接受 NV12 双平面；Linux 的 wgpu 渲染器忽略 Surfaces；Windows 的 D3D11 渲染器原本只有常规 sprite 绘制，没有外部纹理表面通道。
- **约束二**：`maplibre-rust-ui` 默认只启用 `webgpu` 特性；它的 `mln-rs-runtime 0.0.21` 提供 `d3d12` 后端，并能把渲染结果导出为 DXGI 共享纹理（`ExportKind::DxgiSharedHandle`）。
- **参考思路**：`maplibre-gpui` 在 macOS 上走 IOSurface 零拷贝——`mln-rs` 用 Metal 在自己的线程渲染进 IOSurface，以 `CVPixelBuffer` 交给补丁版 Zed GPUI 的 Metal surface 原语，并用 `bgra-surfaces.diff` 让官方只认 NV12 的通道支持 BGRA。也就是说，**UI 框架没有现成入口时，自己维护一份补丁副本，在框架里增加外部纹理表面原语**。本项目在 Windows 上采用同一思路：自己维护 GPUI 的补丁副本，在 `Window` 上实现 DXGI 共享纹理的零拷贝显示。

用户原话（2026-12-19）：

> 参考maplibre-gpui的解题思路，自己维护gpui的补丁版本，在window上实现零拷贝方案，进行研究

## 2. 为什么不用其他方案

### 2.1 CPU 回读再上传（已否决并移除）

最初的“小型验证”走的是 CPU 回读路线：地图在 GPU 上离屏渲染 → 拷贝到 staging 纹理 → `map` 读回内存 → 转成 RGBA 像素 → 交给 GPUI 的 `RenderImage` 重新上传为 GPU 纹理并绘制。

这条路径每帧有两次额外拷贝（GPU→CPU 回读、CPU→GPU 上传）和一次同步等待。按 1920×1080、每像素 4 字节估算，单帧就是约 8 MB，60 帧/秒时每个方向约 480 MB/s，分辨率和帧率越高越严重，而且回读等待会直接增加输入到画面的延迟。用户因此否决了该路线：

> 之前给你的“先做一个小型验证”的指令，我觉得这会有很大的性能瓶颈，丢弃到该指令中所有的修改，

验证阶段的实现代码与直接依赖（`image`、`pollster`、回读版 `src/map.rs`）已被零拷贝实现整体替换或移除，从未单独提交；`c25b474` 清掉了清单里不再使用的 `image` 与 `pollster`。`Cargo.lock` 中仍能看到 `image`，那是因为它是 `gpui` 的传递依赖，与回读路线无关。

### 2.2 为什么改 GPUI 而不是改地图库

缺口在 GPUI 的 Windows 渲染器没有外部纹理入口，而地图库已经能把帧导出为 DXGI 共享纹理。补丁只涉及：`scene.rs` 的数据结构、`window.rs` 的一个入队方法、D3D11 渲染器里一个着色器和一条管线，范围小、边界清晰，升级时按清单重新移植即可。

### 2.3 为什么选 D3D12 + DXGI 共享纹理

- 共享纹理留在显存里：地图在 D3D12 设备上渲染到共享纹理，GPUI 的 D3D11 渲染器用 `ID3D11Device1::OpenSharedResource1` 打开同一张纹理并采样，没有 GPU→CPU 回读，也没有再次上传。
- NT 共享句柄（`u64`）是跨 D3D12/D3D11 的通用交接方式，不需要改动 GPUI 的交换链或窗口合成方式。
- 代价是 D3D12 与 D3D11 设备必须在同一适配器上（见第 7 节限制）。

## 3. 总体数据流

```
maplibre-rust-ui Component（内部 D3D12 渲染）
  │  D3D12 渲染一帧到 DXGI 共享纹理（BGRA8）
  ▼
MapView::tick（后台任务每 4ms 轮询；地图 waker 置位唤醒）
  │  component.frame_shared(viewport, &[ExportKind::DxgiSharedHandle])
  │  AcquiredFrame → DxgiSharedTexture { handle, format, width, height, producer_sync: None }
  ▼
MapView 持有 surface + held: VecDeque<AcquiredFrame>（HELD_FRAMES = 2）
  │  render() → canvas 绘制回调 paint() → window.paint_surface(bounds, texture)
  ▼
GPUI scene：Primitive::Surface(PaintSurface { dxgi_shared_texture: Some(...) })
  ▼
gpui_renderer_d3d11::draw_surfaces
  │  按 NT 句柄查缓存；未命中则 OpenSharedResource1 → ID3D11Texture2D → CreateShaderResourceView
  │  surface_pipeline（surface_vs / surface_ps）采样共享纹理
  ▼
D3D11 窗口交换链呈现
```

## 4. 地图侧实现（`src/map.rs` 与 `Cargo.toml`）

### 4.1 依赖与后端选择

`Cargo.toml` 的 `[workspace.dependencies]`：

```toml
maplibre-rust-ui = "0.4.0"
mln-rs-runtime = { version = "=0.0.21", default-features = false, features = ["d3d12"] }
```

`maplibre-rust-ui 0.4.0` 自身默认只启用 `webgpu` 特性，没有把 `d3d12` 透传出来。根包直接依赖同一版本的 `mln-rs-runtime` 并打开 `d3d12`，Cargo 特性统一后运行时在 Windows 上就会选择 D3D12 后端。版本用 `=0.0.21` 锁定，确保与 `maplibre-rust-ui` 内部依赖的是同一个 crate。

### 4.2 取帧

`src/map.rs` 的 `shared_texture_from`：

```rust
let texture = acquired.texture()?;
let FrameTextureKind::Exported(ExportedImage::DxgiSharedTexture { handle, format }) =
    &texture.kind
else {
    return None;
};
Some(DxgiSharedTexture {
    handle: *handle,
    format: *format,
    width: texture.size.width,
    height: texture.size.height,
    producer_sync: None,
})
```

- 地图以 `ExportKind::DxgiSharedHandle` 导出，格式为 `B8G8R8A8_UNORM`（BGRA8）。
- 视口由绘制回调给出：宽高取逻辑像素四舍五入后至少为 1，`scale` 为 `window.scale_factor()`。
- 返回的帧如果不是 DXGI 共享纹理，记录警告并立即归还。

### 4.3 视口与尺寸变化

`MapView::paint` 每次绘制都会重新计算 `Viewport`。尺寸或缩放比变化时：

1. 更新 `viewport` 并置 `needs_frame`；
2. 丢弃当前 `surface`，把 `held` 里所有帧归还给地图端；
3. 等待新尺寸的帧。

原因：视口尺寸变化后地图端会重建纹理环，旧句柄不再对应新画面，必须等新帧到达再绘制。

### 4.4 帧的生命周期

`frame_shared` 返回的 `AcquiredFrame` 必须归还，否则地图端无法复用纹理；但也不能取到下一帧就立刻归还，因为 GPUI 可能还在绘制上一帧。

当前约定（`HELD_FRAMES = 2`）：

- 新帧到达后先 `push_back` 进 `held`；
- 当 `held.len() > 2` 时 `pop_front` 最旧的帧，调用 `release(ConsumerSync::of(GpuSync::of(SyncKind::CpuComplete)))` 归还；
- 视口变化时归还全部持有帧；`release` 被地图端拒绝时由 `AcquiredFrame` 的 `Drop` 兜底归还。

即宿主始终保留“当前帧 + 上一帧”，多留一帧的缓冲避免地图端过早复用纹理导致闪烁或撕裂。

### 4.5 同步方式

`maplibre-rust-ui 0.4.0` 固定以 `CpuComplete` 交接：取回 `AcquiredFrame` 时地图端的 GPU 工作已经完成，宿主无需再等待共享 fence，所以 `producer_sync` 填 `None`。这里的 `CpuComplete` 是交接语义，**不表示发生了 GPU→CPU 回读**。真正的 GPU 侧同步（`D3d12Fence`）需要给 `mln-rs-engine` / `maplibre-rust-ui` 打补丁，列为后续待办。

### 4.6 渲染循环与输入

- 后台任务每 `TICK_INTERVAL = 4ms` 调用一次 `tick`，地图的 waker 只把一个 `AtomicBool` 置位；只有 `needs_frame`（输入或视口变化）、`again`（加载、动画或手势进行中）或 `woken` 时才真正出帧，空闲时只检查标志位，不产生渲染。
- 鼠标按下/移动/抬起、滚轮、触控板双指缩放经 `listen` 转发为 `Press` 与 `Input::Delta` / `Input::Pinch`，并 `note_input` 记录“输入到新画面”的延迟起点；随后 `cx.notify()` 让 GPUI 重绘。
- 底部状态栏显示地图帧率、界面帧率、单帧渲染耗时，以及输入到新画面的最近值、均值和峰值。

## 5. GPUI 侧补丁

`vendor/gpui` 与 `vendor/gpui_renderer_d3d11` 是 0.3.0 的本地补丁副本，由根 `Cargo.toml` 的 `[patch.crates-io]` 接管：

```toml
[patch.crates-io]
gpui = { path = "vendor/gpui" }
gpui_renderer_d3d11 = { path = "vendor/gpui_renderer_d3d11" }
```

### 5.1 `vendor/gpui`

**`src/scene.rs`**

- `PaintSurface` 增加 Windows 专用字段 `dxgi_shared_texture: Option<DxgiSharedTexture>`（macOS/iOS 的 `image_buffer` 字段保持不变）。
- 新增两个类型：

```rust
pub struct DxgiSharedTexture {
    pub handle: u64,                        // NT 共享句柄
    pub format: u32,                        // DXGI_FORMAT 数值
    pub width: u32,
    pub height: u32,
    pub producer_sync: Option<DxgiSharedFence>,
}

pub struct DxgiSharedFence {
    pub handle: u64,                        // 共享 fence 的 NT 句柄
    pub value: u64,                         // 要等待的 fence 值
}
```

句柄由生产方（地图侧）持有，并在其生命周期内保持有效；GPUI 只借用它打开纹理，不负责关闭句柄。`producer_sync` 目前只是预留字段，渲染器尚未消费。

**`src/window.rs`**

新增 `#[cfg(target_os = "windows")] pub fn paint_surface(&mut self, bounds: Bounds<Pixels>, texture: DxgiSharedTexture)`：在绘制阶段把 `PaintSurface { order: 0, bounds: snap_bounds(bounds), content_mask: snapped_content_mask(), dxgi_shared_texture: Some(texture) }` 插入 `next_frame.scene`，与 macOS/iOS 的同名方法并列。这样共享纹理表面自然参与 GPUI 已有的 z 序、裁剪和合成。

### 5.2 `vendor/gpui_renderer_d3d11`

**`src/directx_renderer.rs`**

- `DirectXRenderer` 增加 `surface_textures: HashMap<u64, ID3D11ShaderResourceView>`，按 NT 句柄缓存已打开的纹理视图；设备/资源重建时清空。
- `draw_surfaces` 对每个 `PaintSurface`：
  - 命中缓存直接复用 SRV；未命中调用 `open_shared_texture_srv`：`ID3D11Device1::OpenSharedResource1(HANDLE(handle))` 得到 `ID3D11Texture2D`，再 `CreateShaderResourceView`；
  - 没有共享纹理的 surface 不绘制，但保留实例占位以保持下标对齐；
  - 缓存超过 8 项时只保留本帧出现过的句柄（尺寸变化后的旧句柄随之释放），平时保留纹理环里的几个句柄，避免每帧重新打开；
  - 每个表面用 `surface_pipeline.draw_range_with_texture` 逐个绑定 SRV 与采样器绘制。
- `DirectXRenderPipelines` 新增 `surface_pipeline: PipelineState<SurfaceInstance>`，使用 `ShaderModule::Surface` 和现有混合状态。

**`src/shaders.hlsl`**

新增 `Surface` 结构体（`order`、`pad`、`bounds`、`content_mask`）、`StructuredBuffer<Surface> surfaces : register(t1)`、`surface_vertex` 与 `surface_fragment`：顶点着色器按 `unit_vertex` 与 `clip_to_mask` 生成裁剪后的四边形并传递表面下标与纹理坐标；片元着色器采样 `t_sprite.Sample(s_sprite, input.tile_position)`，输出 `float4(color.rgb, 1.0)`——**alpha 固定为 1**，避免共享纹理 alpha 通道异常时被混合冲淡。

### 5.3 `vendor/gpui_platform_web`（与零拷贝无关的依赖补丁）

`gpui-kit` 的 Web 平台依赖 `gpui_platform_web 0.3.0` 把 `unicode-properties` 钉死在 `=0.1.3`，而 `maplibre-rust-ui` 依赖的 `mln-rs-engine` 要求 `^0.1.5`，Cargo 在解析阶段就会冲突。`vendor/gpui_platform_web` 是 0.3.0 的原样副本，仅把该要求放宽为 `=0.1.5`。它只在 wasm 目标下参与编译，桌面构建不会编译它。

## 6. 原因记录

| 决定 | 原因 |
| --- | --- |
| 放弃 CPU 回读 + `RenderImage` | 每帧两次额外拷贝和同步等待，带宽与延迟随分辨率和帧率增长；用户明确否决 |
| 自维护 GPUI 补丁副本 | 上游 GPUI 0.3.0 没有通用外部纹理入口；参考 `maplibre-gpui` 在 macOS 上给 GPUI 加外部 surface 原语的思路；补丁范围小、边界清晰 |
| 地图走 D3D12，GPUI 保持 D3D11 | `mln-rs-runtime 0.0.21` 已提供 `d3d12` 后端和 `DxgiSharedHandle` 导出；GPUI 的 Windows 渲染器是 D3D11，用共享纹理即可对接，无需改交换链 |
| 通过 `PaintSurface` 进入场景 | 复用 GPUI 已有的 z 序、裁剪与合成；地图作为 canvas 放在地图区域，标题栏、状态栏等 UI 正常叠加 |
| 保留当前帧与上一帧（`HELD_FRAMES = 2`） | GPUI 可能还在绘制上一帧；多留一帧缓冲避免地图端过早复用纹理 |
| 暂用 `CpuComplete`、`producer_sync: None` | `maplibre-rust-ui 0.4.0` 固定 CPU 侧完成交接，取回的帧可直接采样；GPU 侧 fence 同步需改地图库，列为待办 |
| 按需出帧（4ms 轮询 + 标志位） | 地图空闲时不渲染，省 GPU 和电量；加载、动画、手势进行中才持续出帧 |
| 视口变化时清空 surface 与 held | 地图端重建纹理环，旧句柄失效 |
| 片元着色器固定 alpha 为 1 | 地图画面不透明，避免纹理 alpha 异常导致画面被混合冲淡 |
| 不关闭共享句柄 | NT 句柄由地图侧（生产方）创建并持有；GPUI 只借用打开纹理，句柄生命周期归生产方 |

## 7. 验证情况与已知限制

已验证：

- `cargo build` 通过。
- 实际运行日志显示 D3D11 渲染器成功打开 D3D12 共享纹理，地图加载，约 55/51 帧/秒（地图/界面）。

限制与待办：

1. **仅 Windows**：依赖 D3D11 渲染器与 DXGI 共享纹理；macOS/Linux 需要各自的方案（如 IOSurface、dmabuf）。
2. **同适配器要求**：`OpenSharedResource1` 要求 D3D12 与 D3D11 在同一适配器上；多显卡机器（核显 + 独显）的跨显卡共享尚未处理。
3. **同步仍是保守方案**：`producer_sync` 只是接口预留，渲染器未消费；后续需给 `mln-rs-engine` / `maplibre-rust-ui` 打补丁改用 `D3d12Fence` 做 GPU 侧同步，并在 D3D11 侧等待共享 fence。
4. **尚未截图目视确认**：实际窗口画面与交互（平移、缩放、旋转）还需要运行应用并截图检查。
5. **GPUI 升级需重新移植**：升级 `gpui` / `gpui_renderer_d3d11` 时，对照上游重新移植第 5 节列出的改动；`gpui_platform_web` 的放宽在依赖冲突解决后可移除。

## 8. 关键代码位置

| 内容 | 位置 |
| --- | --- |
| 地图视图、取帧与归还、渲染循环、输入转发 | `src/map.rs`：`shared_texture_from`（47–63）、`release`（198–206）、`tick`（209–294）、`paint`（297–329）、`listen`（497–611） |
| `HELD_FRAMES`、`TICK_INTERVAL` 等常量 | `src/map.rs` 32–44 |
| 依赖与本地补丁声明 | `Cargo.toml` 11–12、41–50 |
| 共享纹理表面类型 | `vendor/gpui/src/scene.rs` 1169–1212 |
| `Window::paint_surface` | `vendor/gpui/src/window.rs` 6059–6074 |
| D3D11 渲染器表面绘制与缓存 | `vendor/gpui_renderer_d3d11/src/directx_renderer.rs`：`surface_textures` 98、`draw_surfaces` 922–1000、`surface_pipeline` 1160–1167、`open_shared_texture_srv` 1763–1776 |
| 表面着色器 | `vendor/gpui_renderer_d3d11/src/shaders.hlsl` 1424–1460 |
| `unicode-properties` 放宽 | `vendor/gpui_platform_web/Cargo.toml` 44 |
