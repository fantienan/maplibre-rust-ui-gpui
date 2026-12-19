//! 地图输入监听：把鼠标、滚轮与触控板手势翻译成地图引擎的输入，并跟踪鼠标位置
//! 供经纬度读数使用。

use gpui_kit::*;
use maplibre_rust_ui::Phase;
use maplibre_rust_ui::geo::ScreenCoordinate;
use maplibre_rust_ui::gestures::{Input, PinchPhase};

use super::MapView;

/// 注册到窗口上的输入监听。`hitbox` 是地图绘制区域的可命中区域。
pub(super) fn listen(view: Entity<MapView>, hitbox: Hitbox, window: &mut Window) {
    let origin = hitbox.bounds.origin;
    let at = move |position: Point<Pixels>| {
        let at = position - origin;
        ScreenCoordinate::new(f64::from(f32::from(at.x)), f64::from(f32::from(at.y)))
    };

    // 鼠标左键按下：开始拖动地图。只有地图区域在指针下方且未被控件遮挡时才处理。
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
                view.cursor = Some(event.position - origin);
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

    // 鼠标移动：更新鼠标位置读数；按住按键时同时把移动交给地图。
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseMoveEvent, phase, window, cx: &mut App| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let over_map = hitbox.is_hovered(window);
            view.update(cx, |view, cx| {
                let cursor = if over_map {
                    Some(event.position - origin)
                } else {
                    None
                };
                if view.cursor != cursor {
                    view.cursor = cursor;
                    cx.notify();
                }
                if let Some(button) = view.pressed {
                    view.note_input();
                    view.press(Phase::Move, at(event.position), button, event.modifiers);
                    cx.notify();
                }
            });
        }
    });

    // 鼠标抬起：结束拖动。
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

    // 滚轮与触控板滚动：换算为缩放增量。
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
            let input = Input::Delta {
                position: at(event.position),
                discrete,
                pan: ScreenCoordinate::new(0.0, 0.0),
                zoom,
                bearing: 0.0,
                pitch: 0.0,
            };
            view.update(cx, |view, cx| {
                view.gesture(input);
                view.note_input();
                cx.notify();
            });
        }
    });

    // 触控板双指捏合：开始、更新、结束与取消。
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &PinchEvent, phase, window, cx: &mut App| {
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
                view.gesture(Input::Pinch {
                    center: at(event.position),
                    scale: 1.0 + f64::from(event.delta),
                    rotation: 0.0,
                    phase: pinch_phase,
                });
                view.note_input();
                cx.notify();
            });
        }
    });

    // 鼠标离开窗口：清空位置读数。
    window.on_mouse_event({
        let view = view.clone();
        move |_event: &MouseExitEvent, phase, _, cx: &mut App| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            view.update(cx, |view, cx| {
                if view.cursor.take().is_some() {
                    cx.notify();
                }
            });
        }
    });
}
