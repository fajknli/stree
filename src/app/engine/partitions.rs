// src/app/engine/partitions.rs
// ============================================================================
// 【Phase 1 解耦】per-client_key 树数据分区水合（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 分区读取规则唯一收口（P12b / 设计评审 §3.3：有分区读分区，无分区读全局）。
// 实现 = P10 视图槽同款 swap 水合：
//   * pass 起点把活动端 client_key 的分区五字段换入 TreeState（全局内容移入
//     Engine.tree_partition_scratch）；
//   * pass 尾换回（分区演化结果连同 key 入库，全局内容归位 TreeState）。
// 渲染/导航/状态栏/emit 载荷照旧读 TreeState 字段 —— 全部自动按分区取数，
// 代码零改动；无分区端 swap 不发生，逐位走全局旧管线。
//
// swap 集合 = 内容可见状态六字段（dataset/root_tree/expanded/search_query/visible_ids/depths）；
// 展开态与搜索词按数据面存放，随分区一起换入换出（写入经动词代数按 origin 端定位数据面）；
// 选中不进 swap（选中是 per-sid overlay + 全局层，P8 结构，与分区正交）。
//
// 配对性纪律（为什么两个方法都必须无条件幂等）：
//   render_all Err 提前逃逸时可能跳过 stash → 由下一次 hydrate 的入口防御
//   stash 兜底。任何对这对方法的"顺手简化"都可能造成分区数据卡在 scratch
//   里，表现为"attach 端数据永远不更新"这类难排查的症状。
// ============================================================================

use std::collections::HashMap;

use crate::app::{Component, Engine};

impl Engine {
    /// pass 起点水合：活动端登记了 client_key 且某树存在其分区 → 分区换入 TreeState。
    /// 幂等（入口先 stash 清理论上不可能的残留）；无分区端 = 无操作，逐位等价旧管线。
    /// 前台进程 sink_client_keys 恒空 → 本方法在恒为无操作，前台零调用亦安全。
    pub fn hydrate_tree_partitions(&mut self) {
        self.stash_tree_partitions(); // 防御：任何逃逸路径留下的暂存先归位（配对性自愈）
        let Some(key) = self.sink_client_keys.get(&self.sinks.active).cloned() else {
            return;
        };
        let mut scratch: HashMap<String, crate::app::tree::TreePartition> = HashMap::new();
        for (name, comp) in self.components.iter_mut() {
            if let Component::Tree(t) = comp {
                if let Some(mut part) = t.sink_partitions.remove(&key) {
                    // 六字段对换：TreeState 拿到分区，part 容器暂存全局内容
                    std::mem::swap(&mut t.dataset, &mut part.dataset);
                    std::mem::swap(&mut t.root_tree, &mut part.root_tree);
                    std::mem::swap(&mut t.expanded_ids, &mut part.expanded_ids);
                    std::mem::swap(&mut t.search_query, &mut part.search_query);
                    std::mem::swap(&mut t.visible_ids, &mut part.visible_ids);
                    std::mem::swap(&mut t.visible_depths, &mut part.visible_depths);
                    scratch.insert(name.clone(), part);
                }
            }
        }
        if !scratch.is_empty() {
            self.tree_partition_scratch = Some((key, scratch));
        }
    }

    /// pass 尾换回：分区演化结果（pass 内 toggle/rebuild/revalidate 的写回都在分区副本上）
    /// 连同 key 入库，全局内容归位 TreeState。无条件幂等；hydrate 入口亦调用（先清残留）。
    /// render_all Err 提前逃逸时由下一次 hydrate 的防御 stash 兜底（配对性不破）。
    pub fn stash_tree_partitions(&mut self) {
        let Some((key, mut scratch)) = self.tree_partition_scratch.take() else {
            return;
        };
        for (name, mut part) in scratch.drain() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&name) {
                std::mem::swap(&mut t.dataset, &mut part.dataset);
                std::mem::swap(&mut t.root_tree, &mut part.root_tree);
                std::mem::swap(&mut t.expanded_ids, &mut part.expanded_ids);
                std::mem::swap(&mut t.search_query, &mut part.search_query);
                std::mem::swap(&mut t.visible_ids, &mut part.visible_ids);
                std::mem::swap(&mut t.visible_depths, &mut part.visible_depths);
                t.sink_partitions.insert(key.clone(), part);
            }
            // 树组件消失（理论不达：components 启动后固定）→ 分区数据丢弃，无害
        }
    }
}
