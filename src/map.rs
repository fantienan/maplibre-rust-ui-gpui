//! 地图视图：用 `maplibre-rust-ui` 在 D3D12 设备上离屏渲染，再把渲染好的
//! DXGI 共享纹理句柄直接交给打过补丁的 GPUI D3D11 渲染器采样显示。
//!
//! 整条路径没有 GPU→CPU 回读，也没有再次上传：地图渲染进共享纹理，GPUI 的
//! 窗口渲染器用 `ID3D11Device1::OpenSharedResource1` 打开同一个纹理并采样。
//!
//! `maplibre-rust-ui 0.4.0` 默认只启用 `webgpu` 特性，这里在 `Cargo.toml` 中
//! 直接依赖 `mln-rs-runtime` 并打开 `d3d12` 特性，使运行时在 Windows 上选择
//! D3D12 后端；`frame_shared(..., &[ExportKind::DxgiSharedHandle])` 会返回由
//! D3D12 导出的、D3D11 可以直接打开的 BGRA8 共享纹理。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use maplibre_rust_ui::component::{Component, Press};
use maplibre_rust_ui::geo::ScreenCoordinate;
use maplibre_rust_ui::gestures::{Input, Modes, PinchPhase};
use maplibre_rust_ui::model::{Camera, Content, Event as MapEvent, Inputs, Options, Record};
use maplibre_rust_ui::style::size::Size;
use maplibre_rust_ui::{Phase, Viewport};
use mln_runtime::{
    AcquiredFrame, ConsumerSync, ExportKind, ExportedImage, FrameTextureKind, GpuSync, SyncKind,
};
use tracing::{debug, info, warn};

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

/// 地图视图：持有地图组件、共享纹理以及性能统计。
pub struct MapView {
    component: Component,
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
        let mut component = Component::with_inputs(inputs);
        let waker_flag = Arc::clone(&wake);
        component.set_waker(Some(Arc::new(move || {
            waker_flag.store(true, Ordering::Release);
        })));

        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(TICK_INTERVAL).await;
                if this.update(cx, |view, cx| view.tick(cx)).is_err() {
                    break;
                }
            }
        });

        Self {
            component,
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

    /// 标记有新的输入需要处理，并记录延迟统计的起点。
    fn note_input(&mut self) {
        if self.pending_input_at.is_none() {
            self.pending_input_at = Some(Instant::now());
        }
        self.needs_frame = true;
    }

    /// 把一次指针事件翻译为地图的 `Press`。
    fn press(&mut self, phase: Phase, at: ScreenCoordinate, button: MouseButton, keys: Modifiers) {
        let secondary = button == MouseButton::Right;
        let modes = Modes {
            rotate: secondary,
            ..key_modes(keys)
        };
        let press = Press {
            id: 0,
            phase,
            x: at.x,
            y: at.y,
            touch: false,
            secondary,
            modes,
        };
        self.component.pointer(&press);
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

        let render_start = Instant::now();
        let frame = self
            .component
            .frame_shared(viewport, &[ExportKind::DxgiSharedHandle]);
        let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
        self.again = frame.again;
        for post in &frame.posts {
            match post.event {
                MapEvent::Load => info!("地图样式与可见瓦片已加载"),
                MapEvent::Error => warn!(data = %post.data, "地图报告错误"),
                other => debug!(event = ?other, "地图事件"),
            }
        }
        self.record = self.component.record();

        let mut image_ready = false;
        if let Some(acquired) = frame.image {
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
        listen(cx.entity(), hitbox, window);
    }
}

impl Render for MapView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let map = cx.entity();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Label::new("MapLibre 地图验证")
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Label::new("左键拖拽平移 · 滚轮缩放 · 右键拖拽旋转/俯仰")
                    .text_sm()
                    .text_color(theme.muted_foreground),
            );

        let has_surface = self.surface.is_some();
        let map_area = div()
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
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
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Label::new(message).text_color(color)),
                )
            });

        let camera_line = match &self.record {
            Some(record) => format!(
                "中心 {:.4}, {:.4} · 缩放 {:.2} · 方位 {:.1}° · 俯仰 {:.1}° · {}",
                record.camera.center[0],
                record.camera.center[1],
                record.camera.zoom,
                record.camera.bearing,
                record.camera.pitch,
                if record.loaded {
                    "已加载"
                } else {
                    "加载中"
                }
            ),
            None => "等待地图初始化".to_string(),
        };
        let perf_line = format!(
            "地图 {:.0} 帧/秒 · 界面 {:.0} 帧/秒 · 单帧耗时 {:.1} 毫秒（地图渲染，DXGI 共享纹理零拷贝）",
            self.map_fps, self.ui_fps, self.avg_frame_ms
        );
        let latency_line = match (self.latency_last_ms, self.latency_avg_ms) {
            (Some(last), Some(avg)) => {
                format!(
                    "输入到新画面：最近 {last:.1} 毫秒 · 均值 {avg:.1} 毫秒 · 峰值 {:.1} 毫秒",
                    self.latency_max_ms
                )
            }
            _ => "输入到新画面：尚无操作".to_string(),
        };
        let failure_line = self
            .record
            .as_ref()
            .and_then(|record| record.failure.clone())
            .or_else(|| self.gpu_error.clone());
        let attribution = self
            .record
            .as_ref()
            .map(|record| record.attribution.clone())
            .unwrap_or_default();
        let attribution_line = if attribution.is_empty() {
            String::new()
        } else {
            format!(
                "数据来源：{}",
                attribution.chars().take(160).collect::<String>()
            )
        };

        let mut footer = div()
            .flex()
            .flex_col()
            .w_full()
            .gap_1()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.status_bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(Label::new(perf_line).text_sm())
                    .child(
                        Label::new(latency_line)
                            .text_sm()
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                Label::new(camera_line)
                    .text_sm()
                    .text_color(theme.muted_foreground),
            );
        if let Some(failure) = failure_line {
            footer = footer.child(
                Label::new(format!("错误：{failure}"))
                    .text_sm()
                    .text_color(theme.danger),
            );
        }
        if !attribution_line.is_empty() {
            footer = footer.child(
                Label::new(attribution_line)
                    .text_xs()
                    .text_color(theme.muted_foreground),
            );
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(map_area)
            .child(footer)
    }
}

/// 把鼠标、滚轮和触控板双指手势交给地图，逻辑与官方 GPUI 宿主一致。
fn listen(view: Entity<MapView>, hitbox: Hitbox, window: &mut Window) {
    let origin = hitbox.bounds.origin;
    let at = move |position: Point<Pixels>| {
        let at = position - origin;
        ScreenCoordinate::new(f64::from(f32::from(at.x)), f64::from(f32::from(at.y)))
    };
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx: &mut App| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            // 左键拖动平移，右键拖动旋转和俯仰，其余按键与地图无关。
            if !matches!(event.button, MouseButton::Left | MouseButton::Right) {
                return;
            }
            view.update(cx, |view, cx| {
                if view.pressed.is_none() {
                    view.pressed = Some(event.button);
                    view.note_input();
                    view.press(
                        Phase::Down,
                        at(event.position),
                        event.button,
                        event.modifiers,
                    );
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &MouseMoveEvent, phase, _, cx: &mut App| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            view.update(cx, |view, cx| {
                if let Some(button) = view.pressed {
                    view.note_input();
                    view.press(Phase::Move, at(event.position), button, event.modifiers);
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &MouseUpEvent, phase, _, cx: &mut App| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            view.update(cx, |view, cx| {
                if view.pressed == Some(event.button) {
                    view.pressed = None;
                    view.note_input();
                    view.press(Phase::Up, at(event.position), event.button, event.modifiers);
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &ScrollEvent, phase, window, cx: &mut App| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            // GPUI 中滚动 y 为正表示向上滚，对应地图放大。
            // 行模式是滚轮的刻度（每格三分之一级，带缓动），像素模式是触控板或高精度滚轮（每 300 像素一级）。
            let (discrete, zoom) = match event.delta {
                ScrollDelta::Pixels(delta) => (false, f64::from(f32::from(delta.y)) / 300.0),
                ScrollDelta::Lines(delta) => (true, f64::from(delta.y) / 3.0),
            };
            let pan = ScreenCoordinate::new(0.0, 0.0);
            let input = Input::Delta {
                position: at(event.position),
                discrete,
                pan,
                zoom,
                bearing: 0.0,
                pitch: 0.0,
            };
            view.update(cx, |view, cx| {
                view.component.gesture(input);
                view.note_input();
                cx.notify();
            });
        }
    });
    window.on_mouse_event(move |event: &PinchEvent, phase, window, cx: &mut App| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        view.update(cx, |view, cx| {
            let pinch_phase = match event.phase {
                TouchPhase::Started if hitbox.is_hovered(window) => PinchPhase::Begin,
                TouchPhase::Moved if view.pinching => PinchPhase::Update,
                TouchPhase::Ended if view.pinching => PinchPhase::End,
                TouchPhase::Cancelled if view.pinching => PinchPhase::Cancel,
                _ => return,
            };
            view.pinching = matches!(pinch_phase, PinchPhase::Begin | PinchPhase::Update);
            let scale = 1.0 + f64::from(event.delta);
            view.component.gesture(Input::Pinch {
                center: at(event.position),
                scale,
                rotation: 0.0,
                phase: pinch_phase,
            });
            view.note_input();
            cx.notify();
        });
    });
}

/// 键盘修饰键对拖动的影响：Control 旋转与俯仰，Shift 框选缩放（双击时缩小）。
fn key_modes(keys: Modifiers) -> Modes {
    Modes {
        rotate: keys.control,
        box_zoom: keys.shift,
        zoom_out: keys.shift,
    }
}
