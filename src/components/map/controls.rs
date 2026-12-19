//! 地图控件：悬浮在地图之上的缩放级别、放大/缩小按钮、鼠标位置经纬度与数据来源。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, IconName, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::MapView;

/// 悬浮在地图之上的控件层。它不拦截指针，只有各个面板会挡住下方的地图。
#[derive(IntoElement)]
pub struct MapControls {
    map: Entity<MapView>,
}

impl MapControls {
    pub fn new(map: Entity<MapView>) -> Self {
        Self { map }
    }
}

impl RenderOnce for MapControls {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (zoom, cursor, attribution) = {
            let map = self.map.read(cx);
            (
                map.zoom_level(),
                map.cursor_lng_lat(),
                map.attribution().to_string(),
            )
        };

        // 左上角：当前缩放级别与放大/缩小按钮。
        let map_out = self.map.clone();
        let map_in = self.map.clone();
        let zoom_panel = div()
            .id("map-zoom-controls")
            .occlude()
            .absolute()
            .top_3()
            .left_3()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .child(
                Label::new(format!("缩放级别 {:.1}", zoom))
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .px_2(),
            )
            .child(
                Button::new("map-zoom-out")
                    .icon(IconName::Minus)
                    .ghost()
                    .small()
                    .accessibility_label("缩小地图")
                    .tooltip("缩小")
                    .on_click(move |_, _, cx| {
                        map_out.update(cx, |view, cx| view.zoom_out(cx));
                    }),
            )
            .child(
                Button::new("map-zoom-in")
                    .icon(IconName::Plus)
                    .ghost()
                    .small()
                    .accessibility_label("放大地图")
                    .tooltip("放大")
                    .on_click(move |_, _, cx| {
                        map_in.update(cx, |view, cx| view.zoom_in(cx));
                    }),
            );

        // 左下角：鼠标位置对应的经纬度（十进制度）。
        let coordinate_panel = div()
            .id("map-coordinate-readout")
            .occlude()
            .absolute()
            .bottom_3()
            .left_3()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .when_some(cursor, |panel, (longitude, latitude)| {
                panel
                    .child(Label::new(format!("经度 {longitude:.6}°")).text_sm())
                    .child(Label::new(format!("纬度 {latitude:.6}°")).text_sm())
            })
            .when(cursor.is_none(), |panel| {
                panel.child(
                    Label::new("移动鼠标查看经纬度")
                        .text_sm()
                        .text_color(theme.muted_foreground),
                )
            });

        // 右下角：地图数据来源。
        let attribution_panel = (!attribution.is_empty()).then(|| {
            div()
                .id("map-attribution")
                .occlude()
                .absolute()
                .bottom_3()
                .right_3()
                .max_w_64()
                .px_3()
                .py_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .child(
                    Label::new(format!(
                        "数据来源：{}",
                        attribution.chars().take(160).collect::<String>()
                    ))
                    .text_xs()
                    .text_color(theme.muted_foreground),
                )
        });

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(zoom_panel)
            .child(coordinate_panel)
            .when_some(attribution_panel, |overlay, panel| overlay.child(panel))
    }
}
