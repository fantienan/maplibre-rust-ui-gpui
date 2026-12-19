//! 地图组件：用 `maplibre-rust-ui` 在 D3D12 设备上离屏渲染，再把渲染好的
//! DXGI 共享纹理句柄直接交给打过补丁的 GPUI D3D11 渲染器采样显示。
//!
//! 整条路径没有 GPU→CPU 回读，也没有再次上传：地图渲染进共享纹理，GPUI 的
//! 窗口渲染器用 `ID3D11Device1::OpenSharedResource1` 打开同一个纹理并采样。
//!
//! `maplibre-rust-ui 0.4.0` 默认只启用 `webgpu` 特性，这里在 `Cargo.toml` 中
//! 直接依赖 `mln-rs-runtime` 并打开 `d3d12` 特性，使运行时在 Windows 上选择
//! D3D12 后端；以 `ExportKind::DxgiSharedHandle` 导出的 BGRA8 共享纹理可以
//! 被 D3D11 直接打开。
//!
//! 目录内的分工：
//! - 本文件：`MapView`，持有地图引擎与共享纹理，负责渲染循环与绘制；
//! - `input.rs`：鼠标、滚轮与触控板手势监听，并跟踪鼠标位置；
//! - `controls.rs`：悬浮在地图上的控件（缩放级别、放大/缩小按钮、经纬度读数、数据来源）。

mod controls;
mod input;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use maplibre_rust_ui::camera::{
    MapProjection, MapView as DrawnView, constants as camera_constants,
};
use maplibre_rust_ui::geo::ScreenCoordinate;
use maplibre_rust_ui::gestures::{Input, Modes, PointerKind};
use maplibre_rust_ui::model::{
    Animation, Camera, CameraChange, Command, Content, Event as MapEvent, Inputs, Options, Record,
};
use maplibre_rust_ui::style::constants::DEFAULT_MAX_ZOOM;
use maplibre_rust_ui::style::geo::WrapMode;
use maplibre_rust_ui::style::size::Size;
use maplibre_rust_ui::{Engine, Phase, Pointer, Viewport};
use mln_runtime::{
    AcquiredFrame, ConsumerSync, Driver, ExportKind, ExportKinds, ExportedImage, ExportedRing,
    FrameTextureKind, GpuSync, RenderTarget, SyncKind,
};
use tracing::{debug, error, info, warn};

use controls::MapControls;

/// 地图样式：OpenFreeMap 的 Liberty 风格，无需 API Key。
const STYLE_URL: &str = "https://tiles.openfreemap.org/styles/liberty";
/// 初始视角：北京天安门附近。
const INITIAL_CENTER: [f64; 2] = [116.3974, 39.9093];
const INITIAL_ZOOM: f64 = 10.5;

/// 渲染循环的轮询间隔。地图空闲时每次只检查一次标志位，不产生任何渲染。
const TICK_INTERVAL: Duration = Duration::from_millis(4);
/// 性能统计的结算窗口。
const STATS_WINDOW: Duration = Duration::from_secs(1);
/// 宿主保留的已取回帧数量。GPUI 可能还在绘制上一帧，因此当前帧与上一帧都不立即归还，
/// 多留一帧的缓冲避免地图端过早复用纹理。
const HELD_FRAMES: usize = 2;
/// 缩放按钮每次改变的级别数。
const ZOOM_STEP: f64 = 1.0;
/// 缩放按钮的过渡动画时长（毫秒）。
const ZOOM_ANIMATION_MS: f64 = 220.0;

/// 从地图取回的帧中提取 GPUI 可采样的 DXGI 共享纹理描述。
fn shared_texture_from(acquired: &AcquiredFrame) -> Option<DxgiSharedTexture> {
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
        // maplibre-rust-ui 0.4.0 固定以 CpuComplete 交接：取回时地图端 GPU 工作已完成，
        // 宿主无需再等待共享 fence。后续可改为 D3d12Fence 做 GPU 侧同步。
        producer_sync: None,
    })
}

/// 地图视图：持有地图引擎、共享纹理、当前画面视图以及性能统计。
pub struct MapView {
    /// 地图引擎；首次拿到视口尺寸后创建。
    engine: Option<Engine>,
    /// 地图声明（样式、初始相机、事件），用于创建引擎。
    inputs: Inputs,
    /// 宿主时钟的起点，引擎的所有时间戳都相对它计算。
    epoch: Instant,
    /// 最近一帧的 DXGI 共享纹理描述，供 GPUI 渲染器直接采样。
    surface: Option<DxgiSharedTexture>,
    /// 已取回但尚未归还给地图的帧。持有它们可保证纹理在 GPUI 绘制期间不被复用。
    held: VecDeque<AcquiredFrame>,
    /// 初始化或渲染失败时的错误信息。
    gpu_error: Option<String>,
    /// 地图区域在逻辑像素下的尺寸与缩放比，首次绘制后确定。
    viewport: Option<Viewport>,
    /// 有新的输入或视口变化，需要运行一帧。
    needs_frame: bool,
    /// 地图是否希望继续出帧（加载、动画或手势进行中）。
    again: bool,
    /// 运行时线程通知有地图事件到达。
    wake: Arc<AtomicBool>,
    /// 当前按下的鼠标键，用于拖动与抬起。
    pressed: Option<MouseButton>,
    /// 是否正在进行触控板双指缩放。
    pinching: bool,
    /// 最近一次输入事件的时间，用于统计“输入到新画面”的延迟。
    pending_input_at: Option<Instant>,
    /// 地图最近一次上报的状态快照（相机、加载状态、归属信息等）。
    record: Option<Record>,
    /// 最近一帧实际绘制的视图，用于读取实时缩放级别与换算屏幕坐标。
    drawn: Option<DrawnView>,
    /// 鼠标在地图区域内的位置（相对地图左上角的逻辑像素）。
    cursor: Option<Point<Pixels>>,

    // 性能统计
    window_start: Instant,
    window_frames: u32,
    window_paints: u32,
    window_ms: f64,
    window_latency_sum_ms: f64,
    window_latency_max_ms: f64,
    window_latency_count: u32,
    map_fps: f32,
    ui_fps: f32,
    avg_frame_ms: f32,
    latency_last_ms: Option<f32>,
    latency_avg_ms: Option<f32>,
    latency_max_ms: f32,

    /// 驱动渲染循环的后台任务，持有它才不会在创建后被取消。
    _task: Task<()>,
}

impl MapView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let wake = Arc::new(AtomicBool::new(false));
        let inputs = Inputs {
            style: STYLE_URL.to_string(),
            camera: Camera {
                center: INITIAL_CENTER,
                zoom: INITIAL_ZOOM,
                bearing: 0.0,
                pitch: 0.0,
            },
            content: Content::default(),
            options: Options::default(),
            events: vec![MapEvent::Load, MapEvent::Error],
        };

        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(TICK_INTERVAL).await;
                if this.update(cx, |view, cx| view.tick(cx)).is_err() {
                    break;
                }
            }
        });

        Self {
            engine: None,
            inputs,
            epoch: Instant::now(),
            surface: None,
            held: VecDeque::with_capacity(HELD_FRAMES + 1),
            gpu_error: None,
            viewport: None,
            needs_frame: true,
            again: true,
            wake,
            pressed: None,
            pinching: false,
            pending_input_at: None,
            record: None,
            drawn: None,
            cursor: None,
            window_start: Instant::now(),
            window_frames: 0,
            window_paints: 0,
            window_ms: 0.0,
            window_latency_sum_ms: 0.0,
            window_latency_max_ms: 0.0,
            window_latency_count: 0,
            map_fps: 0.0,
            ui_fps: 0.0,
            avg_frame_ms: 0.0,
            latency_last_ms: None,
            latency_avg_ms: None,
            latency_max_ms: 0.0,
            _task: task,
        }
    }

    /// 当前的缩放级别。优先取最近一帧实际绘制的视图，其次是静止相机，最后是初始相机。
    pub fn zoom_level(&self) -> f64 {
        self.drawn
            .as_ref()
            .map(|view| view.camera.zoom)
            .or_else(|| self.record.as_ref().map(|record| record.camera.zoom))
            .unwrap_or(self.inputs.camera.zoom)
    }

    /// 鼠标位置对应的经纬度（十进制度），返回 `(经度, 纬度)`。
    pub fn cursor_lng_lat(&self) -> Option<(f64, f64)> {
        let cursor = self.cursor?;
        let view = self.drawn.as_ref()?;
        let projection = MapProjection::from_view(view).ok()?;
        let pixel = ScreenCoordinate::new(
            f64::from(f32::from(cursor.x)),
            f64::from(f32::from(cursor.y)),
        );
        let lat_lng = projection
            .lat_lng_for_pixel(&pixel, WrapMode::Wrapped)
            .ok()?;
        Some((lat_lng.longitude(), lat_lng.latitude()))
    }

    /// 地图数据来源（归属信息），尚未加载时为空字符串。
    pub fn attribution(&self) -> &str {
        self.record
            .as_ref()
            .map(|record| record.attribution.as_str())
            .unwrap_or("")
    }

    /// 放大一级。
    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.zoom_by(ZOOM_STEP, cx);
    }

    /// 缩小一级。
    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.zoom_by(-ZOOM_STEP, cx);
    }

    /// 以缓动动画把缩放级别改变 `delta` 级，并限制在地图支持的范围内。
    fn zoom_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        let current = self.zoom_level();
        let target =
            (current + delta).clamp(camera_constants::MIN_ZOOM, f64::from(DEFAULT_MAX_ZOOM));
        if (target - current).abs() < 1e-6 {
            return;
        }
        let at_ms = self.now_ms();
        match self.engine.as_mut() {
            Some(engine) => {
                engine.command(
                    Command::EaseTo(Animation {
                        camera: CameraChange {
                            zoom: Some(target),
                            ..Default::default()
                        },
                        duration: Some(ZOOM_ANIMATION_MS),
                    }),
                    at_ms,
                );
            }
            None => {
                // 引擎尚未创建：直接更新初始相机，创建时即按新缩放级别显示。
                self.inputs.camera.zoom = target;
            }
        }
        self.note_input();
        cx.notify();
    }

    /// 宿主时钟：从视图创建起经过的毫秒数。
    fn now_ms(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }

    /// 标记有新的输入需要处理，并记录延迟统计的起点。
    fn note_input(&mut self) {
        if self.pending_input_at.is_none() {
            self.pending_input_at = Some(Instant::now());
        }
        self.needs_frame = true;
    }

    /// 把一次指针事件翻译为引擎的指针输入；地图可交互时同时交给手势识别。
    fn press(&mut self, phase: Phase, at: ScreenCoordinate, button: MouseButton, keys: Modifiers) {
        let secondary = button == MouseButton::Right;
        let modes = Modes {
            rotate: secondary,
            ..key_modes(keys)
        };
        let at_ms = self.now_ms();
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        engine.pointer(&Pointer {
            id: 0,
            phase,
            x: at.x,
            y: at.y,
            touch: false,
            secondary,
            at_ms,
        });
        if !engine.interactive() {
            return;
        }
        let position = ScreenCoordinate::new(at.x, at.y);
        let input = match phase {
            Phase::Down => Input::PointerDown {
                id: 0,
                kind: PointerKind::Mouse,
                position,
                modes,
            },
            Phase::Move => Input::PointerMove { id: 0, position },
            Phase::Up => Input::PointerUp { id: 0, position },
            Phase::Cancel => Input::PointerCancel { id: 0 },
        };
        engine.gesture(input, at_ms);
    }

    /// 把滚轮或触控板手势交给地图；引擎尚未创建或地图不可交互时忽略。
    fn gesture(&mut self, input: Input) {
        let at_ms = self.now_ms();
        if let Some(engine) = self.engine.as_mut()
            && engine.interactive()
        {
            engine.gesture(input, at_ms);
        }
    }

    /// 把一帧归还给地图端。宿主侧的读取视为已经完成，与 `AcquiredFrame` 的默认释放一致。
    fn release(frame: AcquiredFrame) {
        if frame
            .release(ConsumerSync::of(GpuSync::of(SyncKind::CpuComplete)))
            .is_err()
        {
            // 归还失败时帧会随错误一起返回，这里直接丢弃，由 `Drop` 兜底归还。
            debug!("归还地图帧时地图端拒绝了同步方式，改由 Drop 兜底");
        }
    }

    /// 渲染循环的一步：地图需要出帧时运行一帧、取回共享纹理并更新统计。
    fn tick(&mut self, cx: &mut Context<Self>) {
        let woken = self.wake.swap(false, Ordering::AcqRel);
        if !(self.needs_frame || self.again || woken) {
            return;
        }
        self.needs_frame = false;
        let Some(viewport) = self.viewport else {
            // 还没有完成首次布局，等绘制回调给出尺寸。
            self.needs_frame = true;
            return;
        };
        let now_ms = self.now_ms();

        // 首次拿到视口尺寸时创建引擎：D3D12 渲染进 DXGI 共享纹理环，由独立线程驱动。
        if self.engine.is_none() && self.gpu_error.is_none() {
            let ring = ExportedRing {
                depth: 3,
                kinds: ExportKinds::of(&[ExportKind::DxgiSharedHandle]),
                dma_buf_formats: Vec::new(),
                android_hardware_buffer_usage: 0,
                keep_depth: false,
            };
            let target = RenderTarget::Exported {
                size: viewport.size,
                ring,
                device: None,
            };
            match Engine::new(
                viewport,
                now_ms,
                self.inputs.clone(),
                target,
                Driver::CoreWorker,
            ) {
                Ok(mut engine) => {
                    let waker_flag = Arc::clone(&self.wake);
                    engine.set_waker(Some(Arc::new(move || {
                        waker_flag.store(true, Ordering::Release);
                    })));
                    info!("地图引擎已创建");
                    self.engine = Some(engine);
                }
                Err(message) => {
                    error!(%message, "地图引擎初始化失败");
                    self.gpu_error = Some(message);
                    cx.notify();
                    return;
                }
            }
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        if engine.viewport() != viewport
            && let Err(message) = engine.resize(viewport)
        {
            error!(%message, "地图视口调整失败");
            self.gpu_error = Some(message);
            cx.notify();
            return;
        }

        let render_start = Instant::now();
        let mut events = Vec::new();
        let again = engine.frame(now_ms, &HashMap::new(), &mut events);
        let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
        self.again = again;
        for event in &events {
            match event {
                MapEvent::Load => info!("地图样式与可见瓦片已加载"),
                MapEvent::Error => warn!("地图报告错误"),
                other => debug!(event = ?other, "地图事件"),
            }
        }
        if let Some(refusal) = engine.take_refusal() {
            warn!(%refusal, "地图拒绝了当前画面");
        }
        self.record = Some(engine.record());
        self.drawn = engine.drawn_view().cloned();
        let image = engine.take_frame();

        let mut image_ready = false;
        if let Some(acquired) = image {
            match shared_texture_from(&acquired) {
                Some(texture) => {
                    self.surface = Some(texture);
                    image_ready = true;
                    // 先压入新帧，再归还超出保留数量的旧帧，避免归还正在显示的那一帧。
                    self.held.push_back(acquired);
                    while self.held.len() > HELD_FRAMES {
                        if let Some(old) = self.held.pop_front() {
                            Self::release(old);
                        }
                    }
                }
                None => {
                    warn!("地图返回的帧不是 DXGI 共享纹理，已丢弃");
                    Self::release(acquired);
                }
            }
        }

        self.window_frames += 1;
        self.window_ms += render_ms;
        if image_ready && let Some(at) = self.pending_input_at.take() {
            let latency = at.elapsed().as_secs_f64() * 1000.0;
            self.latency_last_ms = Some(latency as f32);
            self.window_latency_sum_ms += latency;
            self.window_latency_max_ms = self.window_latency_max_ms.max(latency);
            self.window_latency_count += 1;
        }

        let elapsed = self.window_start.elapsed();
        if elapsed >= STATS_WINDOW {
            let secs = elapsed.as_secs_f64();
            self.map_fps = self.window_frames as f32 / secs as f32;
            self.ui_fps = self.window_paints as f32 / secs as f32;
            self.avg_frame_ms = (self.window_ms / f64::from(self.window_frames.max(1))) as f32;
            if self.window_latency_count > 0 {
                self.latency_avg_ms = Some(
                    (self.window_latency_sum_ms / f64::from(self.window_latency_count)) as f32,
                );
                self.latency_max_ms = self.window_latency_max_ms as f32;
            }
            debug!(
                map_fps = self.map_fps,
                ui_fps = self.ui_fps,
                avg_frame_ms = self.avg_frame_ms,
                "地图渲染统计"
            );
            self.window_start = Instant::now();
            self.window_frames = 0;
            self.window_paints = 0;
            self.window_ms = 0.0;
            self.window_latency_sum_ms = 0.0;
            self.window_latency_max_ms = 0.0;
            self.window_latency_count = 0;
        }
        cx.notify();
    }

    /// 绘制回调：记录地图区域的视口尺寸，把当前共享纹理交给 GPUI 渲染器，并注册输入监听。
    fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        hitbox: Hitbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = |pixels: Pixels| (f32::from(pixels).round() as u32).max(1);
        let viewport = Viewport {
            size: Size::new(size(bounds.size.width), size(bounds.size.height)),
            scale: window.scale_factor(),
        };
        if self.viewport != Some(viewport) {
            self.viewport = Some(viewport);
            self.needs_frame = true;
            // 尺寸变化后地图会重建纹理环，旧句柄不再对应新画面，先清空等待新帧。
            self.surface = None;
            while let Some(old) = self.held.pop_front() {
                Self::release(old);
            }
            debug!(
                width = viewport.size.width,
                height = viewport.size.height,
                scale = viewport.scale,
                "地图视口已更新"
            );
        }
        self.window_paints += 1;
        if let Some(texture) = self.surface {
            window.paint_surface(bounds, texture);
        }
        input::listen(cx.entity(), hitbox, window);
    }
}

impl Render for MapView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let map = cx.entity();
        let has_surface = self.surface.is_some();

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        map.update(cx, |view, cx| view.paint(bounds, hitbox, window, cx));
                    },
                )
                .size_full(),
            )
            .when(!has_surface, |area| {
                let message = match &self.gpu_error {
                    Some(error) => format!("地图初始化失败：{error}"),
                    None => "正在加载地图…".to_string(),
                };
                let color = if self.gpu_error.is_some() {
                    theme.danger
                } else {
                    theme.muted_foreground
                };
                area.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Label::new(message).text_color(color)),
                )
            })
            .child(MapControls::new(cx.entity()))
    }
}

/// 键盘修饰键对拖动的影响：Control 旋转与俯仰，Shift 框选缩放（双击时缩小）。
fn key_modes(keys: Modifiers) -> Modes {
    Modes {
        rotate: keys.control,
        box_zoom: keys.shift,
        zoom_out: keys.shift,
    }
}
