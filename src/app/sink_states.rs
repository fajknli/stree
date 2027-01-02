// src/app/sink_states.rs
// ============================================================================
// 【I1 编译级 · 容器】每端投影态的容器。
// ----------------------------------------------------------------------------
// 单独成模块的理由：Rust 的私有字段对「定义模块及其子模块」可见。容器若留在 app/mod.rs，
// app::engine::*、app::navigation 等 app 的子模块就仍能拿到 &mut HashMap 整份替换某个端的
// 投影态。放在只有本类型的模块里，整份投影态的创建 / 取可变引用 / 移除就只经下面的方法：
//   * 取 &mut ProjectionViewState 要 engine::write 签发的 WritePermit（代数写入）；
//   * 渲染 / 异步回填 / 布局只能拿到 view_data（内容槽）与 view_rect（矩形表）两份代数之外
//     的直写数据；
//   * 其余全是只读。
// ============================================================================

use crate::app::engine::write::WritePermit;
use crate::app::ProjectionViewState;
use std::collections::HashMap;

/// per-sink 演示态容器：每个在线端一份完整的投影态。
///
/// 【阶段 3-1】不再有「活动端」游标：读取一律显式带端（sink 参数），数据面按端直取
/// （plane_of），端就位时经 seed_projection 播种，投影态一定完整。
#[derive(Debug, Default)]
pub struct SinkStates {
    /// 【I1 编译级 · 容器】私有：整份投影态的创建 / 取可变引用 / 移除只经本类型的方法。
    /// 拿 `&mut ProjectionViewState` 需要 engine::write 签发的写许可；渲染 / 异步回填 / 布局
    /// 只拿得到内容槽（view_data）与矩形表（view_rect）这两份代数之外的直写数据。
    /// 于是「整份投影态被 Default 替换」在 write.rs 之外不可表达。
    states: HashMap<u64, ProjectionViewState>,
}

impl SinkStates {
    /// 只读：某端的投影态（未播种的端 = None）。
    pub fn get(&self, sink: u64) -> Option<&ProjectionViewState> {
        self.states.get(&sink)
    }

    /// 只读：整张表（给按数据面枚举端的纯函数用；`&HashMap` 不能改）。
    pub fn map(&self) -> &HashMap<u64, ProjectionViewState> {
        &self.states
    }

    pub fn contains_key(&self, sink: u64) -> bool {
        self.states.contains_key(&sink)
    }

    pub fn keys(&self) -> std::collections::hash_map::Keys<'_, u64, ProjectionViewState> {
        self.states.keys()
    }

    /// 端断开：移除它的投影态（生命周期操作，只删不写）。
    pub fn disconnect(&mut self, sink: u64) {
        self.states.remove(&sink);
    }

    /// 代数之外的两份直写数据之一：本端的视图内容槽。
    pub fn content_mut(
        &mut self,
        sink: u64,
    ) -> Option<&mut HashMap<String, crate::app::view::ViewSlot>> {
        self.states.get_mut(&sink).map(|p| &mut p.view_data)
    }

    /// 所有端的内容槽（operator 面的全局刷新：清缓存标、清过期加载态）。
    pub fn each_content_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut HashMap<String, crate::app::view::ViewSlot>> {
        self.states.values_mut().map(|p| &mut p.view_data)
    }

    /// 代数之外的直写数据之二：本端的布局矩形表。
    pub fn rects_mut(&mut self, sink: u64) -> Option<&mut HashMap<String, (u16, u16)>> {
        self.states.get_mut(&sink).map(|p| &mut p.view_rect)
    }

    /// 代数写入：取某端投影态的可变引用（需 engine::write 的许可）。
    pub(crate) fn get_mut(
        &mut self,
        _permit: WritePermit,
        sink: u64,
    ) -> Option<&mut ProjectionViewState> {
        self.states.get_mut(&sink)
    }

    /// 代数写入：所有端的投影态（需许可）。
    pub(crate) fn values_mut(
        &mut self,
        _permit: WritePermit,
    ) -> std::collections::hash_map::ValuesMut<'_, u64, ProjectionViewState> {
        self.states.values_mut()
    }

    /// 代数写入：端就位 —— 尚无投影态则插入一份空白的（需许可）。这是唯一的创建入口。
    pub(crate) fn seed_blank(
        &mut self,
        _permit: WritePermit,
        sink: u64,
    ) -> &mut ProjectionViewState {
        self.states.entry(sink).or_default()
    }

    /// 测试专用：直接访问整张表（构造夹具 / 断言）。
    #[cfg(test)]
    pub fn states_for_test(&self) -> &HashMap<u64, ProjectionViewState> {
        &self.states
    }

    #[cfg(test)]
    pub fn states_mut_for_test(&mut self) -> &mut HashMap<u64, ProjectionViewState> {
        &mut self.states
    }
}
