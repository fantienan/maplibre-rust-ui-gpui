//! 地图页面：整页只显示地图组件，地图占满整个窗口，相关控件悬浮在地图之上。

use gpui_kit::*;

use crate::components::map::MapView;

/// 地图页面。
pub struct MapPage {
    map: Entity<MapView>,
}

impl MapPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            map: cx.new(MapView::new),
        }
    }
}

impl Render for MapPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.map.clone())
    }
}
