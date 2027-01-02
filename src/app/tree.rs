// src/app/tree.rs

use crate::protocol::Dataset;
use crate::tree::TreeNode;
use std::collections::HashSet;

/// 数据面（一代）：dataset + 由它建出的树。蓝本与每个 client_key 的分区各持一份，
/// 按 Rc 共享（设计文档 §4 代际化）：某端解析所依据的数据 = 它 client_key 的分区（有则用之），
/// 否则蓝本的当前代。换代 = 换入新的 Rc，不做任何字段搬运，所以不需要 pass 级水合。
#[derive(Debug)]
pub struct TreeData {
    pub dataset: Dataset,
    pub root_tree: Vec<TreeNode>,
}

impl TreeData {
    /// 由数据集建出一代数据面（root_tree 与 dataset 同源）。
    pub fn build(dataset: Dataset) -> Self {
        let root_tree = crate::tree::build_tree(&dataset);
        Self { dataset, root_tree }
    }
}

/// 【阶段 2-1 / D1】一棵树在某个端上的交互面投影。
/// 展开态与搜索词是输入（属观看者：一个端折叠的节点，另一个端未必该折叠，§3.3）；
/// visible_ids / visible_depths 是派生缓存（设计文档 §2.4：数据 × 展开态 × 搜索词，
/// 写入时重建，永不独立演化）。蓝本 TreeState 与分区 TreePartition 都不再持有这四项。
#[derive(Debug, Default, Clone)]
pub struct TreeProjection {
    pub expanded_ids: HashSet<String>,
    /// 本端的搜索词；None 或空串 = 无搜索。
    pub search_query: Option<String>,
    pub visible_ids: Vec<String>,
    pub visible_depths: Vec<usize>,
}

fn collect_visible(
    node: &TreeNode,
    expanded_ids: &HashSet<String>,
    visible_ids: &mut Vec<String>,
    visible_depths: &mut Vec<usize>,
) {
    visible_ids.push(node.entity.id.clone());
    visible_depths.push(node.depth);
    if expanded_ids.contains(&node.entity.id) {
        for child in &node.children {
            collect_visible(child, expanded_ids, visible_ids, visible_depths);
        }
    }
}

fn collect_matched(
    node: &TreeNode,
    matched: &HashSet<String>,
    visible_ids: &mut Vec<String>,
    visible_depths: &mut Vec<usize>,
) {
    if matched.contains(&node.entity.id) {
        visible_ids.push(node.entity.id.clone());
        visible_depths.push(node.depth);
    }
    for child in &node.children {
        collect_matched(child, matched, visible_ids, visible_depths);
    }
}

/// 可见集的派生规则（设计文档 §2.4）：数据 × 展开态 × 搜索词。
/// 有搜索词 = 只列匹配项（不看展开态）；否则按展开态裁剪。
fn collect_visible_set(
    dataset: &Dataset,
    root_tree: &[TreeNode],
    expanded_ids: &HashSet<String>,
    search_query: Option<&str>,
    search_scope: &str,
    visible_ids: &mut Vec<String>,
    visible_depths: &mut Vec<usize>,
) {
    visible_ids.clear();
    visible_depths.clear();
    if let Some(query) = search_query.filter(|q| !q.is_empty()) {
        let matched = crate::search::match_entities(&dataset.entities, query, search_scope);
        for root in root_tree {
            collect_matched(root, &matched, visible_ids, visible_depths);
        }
        return;
    }
    for root in root_tree {
        collect_visible(root, expanded_ids, visible_ids, visible_depths);
    }
}

/// id 处的节点是否有子节点（没有子节点时展开 / 收起是无操作）。
fn node_has_children(root_tree: &[TreeNode], id: &str) -> bool {
    crate::tree::find_node_in_roots(root_tree, id).is_some_and(|n| !n.children.is_empty())
}

impl TreeProjection {
    /// 派生缓存重建：按该端此刻的数据面（dataset / root_tree）与本端的展开态、搜索词。
    /// search_scope 属配置面（蓝本 TreeState 常驻），由调用方传入。
    /// 任何一项输入变化（展开切换、搜索写入、数据换代、端的数据面切换）之后都必须调用。
    pub fn rebuild(&mut self, dataset: &Dataset, root_tree: &[TreeNode], search_scope: &str) {
        collect_visible_set(
            dataset,
            root_tree,
            &self.expanded_ids,
            self.search_query.as_deref(),
            search_scope,
            &mut self.visible_ids,
            &mut self.visible_depths,
        );
    }

    /// 全折叠、无搜索的规范投影：只列根节点。蓝本种子没有观看者，其行号按这份规范视图解析。
    pub fn canonical(dataset: &Dataset, root_tree: &[TreeNode]) -> Self {
        let mut proj = Self::default();
        proj.rebuild(dataset, root_tree, "");
        proj
    }

    /// E1：切换一个 id 的展开态（无子节点 = 无操作，返回 false）。调用方随后须 rebuild。
    pub fn toggle_expanded(&mut self, root_tree: &[TreeNode], id: &str) -> bool {
        if !node_has_children(root_tree, id) {
            return false;
        }
        if !self.expanded_ids.remove(id) {
            self.expanded_ids.insert(id.to_string());
        }
        true
    }

    /// 展开态的保持性重校验（E2 / E3）：剔除数据面里已不存在的 id。
    /// 返回是否剔除过。调用方随后须 rebuild（数据换代本身就需要重建）。
    pub fn retain_existing_expanded(&mut self, dataset: &Dataset) -> bool {
        let before = self.expanded_ids.len();
        self.expanded_ids
            .retain(|id| dataset.entity_map.contains_key(id));
        self.expanded_ids.len() != before
    }

    /// 本数据面的首项（无可见项 = 空选）。
    pub fn first_visible(&self) -> Option<String> {
        self.visible_ids.first().cloned()
    }

    /// 【P8】选中解析（Bug #12 契约的单一事实源）：
    /// - id 在数据集中：选中该 id；可见则 idx 跟到它的行，不可见（被折叠 / 被过滤）则 idx 原地不动（防视图跳动）；
    /// - id 不在数据集中（数据集更新丢失）：尽量保持原地索引，回退到当前可见项。
    /// `contains` = 该端数据面的成员判定（蓝本或其分区）。
    pub fn resolve_selection(
        &self,
        contains: impl Fn(&str) -> bool,
        id: &str,
        cur_idx: usize,
    ) -> (Option<String>, usize) {
        if contains(id) {
            let idx = self
                .visible_ids
                .iter()
                .position(|v| v == id)
                .unwrap_or(cur_idx);
            (Some(id.to_string()), idx)
        } else {
            // 【修复 Bug #12】契约延续：不存在/不可见时不强行跳第一项
            let new_len = self.visible_ids.len();
            let idx = if cur_idx >= new_len && new_len > 0 {
                new_len - 1
            } else {
                cur_idx
            };
            (self.visible_ids.get(idx).cloned(), idx)
        }
    }
}

/// 蓝本：数据面当前代 + 各 client_key 分区的当前代 + 配置面 + 种子。
#[derive(Debug)]
pub struct TreeState {
    /// 蓝本数据面的当前代（全局帧 / reload 换代时替换整个 Rc）。
    pub data: std::rc::Rc<TreeData>,
    /// 【P12b】client_key → 该分区的当前代。首次 `stree update --sink <key>` 写入某树时以蓝本
    /// 当前代播种（Rc 克隆），此后与蓝本独立演化 —— reload/全局 IPC 不碰分区。
    /// 分区生命周期 = daemon 进程内（重连同 key 直接着上；daemon 退出即清，§7.2）。
    pub partitions: std::collections::HashMap<String, std::rc::Rc<TreeData>>,
    /// 蓝本种子（R8）：operator 的全局选中意图落在这里，是新端选中覆盖层的初值来源。
    /// 【I1 编译级】写入只经 engine::write（Protected）。
    pub selected_id: crate::app::engine::write::Protected<Option<String>>,
    /// 种子的行号：按规范视图（全折叠、无搜索，只列根节点）解析的行；种子 id 不可见时原地不动。
    pub selected_idx: crate::app::engine::write::Protected<usize>,
    pub markable: bool,
    pub source_cmd: Option<String>,
    pub shell: bool,
    pub relations_path: Option<String>,
    pub click_to_fire: bool,          // click: 前缀
    pub focus_to_fire: bool,          // focus: 前缀
    pub h_scroll: usize,
    // 【S6】v_scroll 已迁每端投影态（ProjectionViewState.tree_v_scroll）；渲染只读，写入只走
    // ScrollIntent（动词代数）与选中跟随滚动的派生步骤（write.rs follow_selection）。
    // 【阶段 2-1】展开态 / 搜索词 / 可见集已迁 TreeProjection（每端交互面）。
    pub title_override: Option<String>, // 动态边框标题
    pub no_hover: bool,                 // 免疫鼠标悬停夺焦
    pub no_focus: bool,                 // 【新增】完全不可聚焦
    pub search_scope: String,
    pub keymap: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Dataset, Entity};

    fn dataset_of(ids: &[&str]) -> Dataset {
        let mut ds = Dataset::new();
        for id in ids {
            let e = Entity {
                id: id.to_string(),
                display: id.to_string(),
                path: format!("/{}.md", id),
                tags: String::new(),
            };
            ds.entities.push(e.clone());
            ds.entity_map.insert(e.id.clone(), e);
        }
        ds
    }

    #[test]
    fn resolve_selection_keeps_the_logical_selection_when_the_node_is_collapsed() {
        let ds = dataset_of(&["U-01", "U-02"]);
        // 端上的可见集被人为改成只列 U-02（等价于 U-01 被折叠 / 过滤）
        let mut proj = TreeProjection::default();
        proj.visible_ids = vec!["U-02".into()];
        let contains = |id: &str| ds.entity_map.contains_key(id);
        // 【契约】对齐 Bug #12 修复注释：节点存在但不可见时，逻辑选中保持在该节点本身
        // （selected_id = "U-01"），idx 不动（防视图跳动），不再回退到当前可见项。
        assert_eq!(
            proj.resolve_selection(contains, "U-01", 0),
            (Some("U-01".into()), 0)
        );
        assert_eq!(proj.resolve_selection(contains, "U-01", 3), (Some("U-01".into()), 3));
        // 可见：idx 跟到所在行
        assert_eq!(
            proj.resolve_selection(contains, "U-02", 0),
            (Some("U-02".into()), 0)
        );
    }

    #[test]
    fn resolve_selection_falls_back_to_the_row_for_a_missing_id() {
        let ds = dataset_of(&["U-01", "U-02"]);
        let mut proj = TreeProjection::default();
        proj.visible_ids = vec!["U-01".into(), "U-02".into()];
        let contains = |id: &str| ds.entity_map.contains_key(id);
        assert_eq!(
            proj.resolve_selection(contains, "NONEXISTENT", 0),
            (Some("U-01".into()), 0)
        );
        // 原地索引越界 → 钳到末行
        assert_eq!(
            proj.resolve_selection(contains, "NONEXISTENT", 9),
            (Some("U-02".into()), 1)
        );
    }

    #[test]
    fn canonical_projection_lists_roots_only_and_full_rebuild_follows_expand_state() {
        let mut ds = dataset_of(&["P", "C"]);
        ds.relations = vec![crate::protocol::Relation {
            parent_id: "P".into(),
            child_id: "C".into(),
        }];
        ds.child_index = crate::protocol::build_child_index(&ds.relations);
        let roots = crate::tree::build_tree(&ds);
        let canonical = TreeProjection::canonical(&ds, &roots);
        assert_eq!(canonical.visible_ids, vec!["P".to_string()]);

        let mut proj = TreeProjection::default();
        proj.rebuild(&ds, &roots, "all");
        assert_eq!(proj.visible_ids, vec!["P".to_string()]);
        assert!(proj.toggle_expanded(&roots, "P"));
        assert!(!proj.toggle_expanded(&roots, "C"), "叶子节点 = 无操作");
        proj.rebuild(&ds, &roots, "all");
        assert_eq!(proj.visible_ids, vec!["P".to_string(), "C".to_string()]);
        assert_eq!(proj.visible_depths, vec![0, 1]);

        // 搜索只列匹配项，不看展开态
        proj.search_query = Some("c".into());
        proj.rebuild(&ds, &roots, "all");
        assert_eq!(proj.visible_ids, vec!["C".to_string()]);
    }
}
