// src/app/tree.rs

use crate::protocol::Dataset;
use crate::tree::TreeNode;
use std::collections::{HashMap, HashSet};

/// 【P12b】per-client_key 数据分区（脚本私有缓存，设计评审 §3.3）：
/// 首次 `stree update --sink <key>` 写入某树时，以该树当前全局内容播种（数据 + 展开态克隆），
/// 此后与全局独立演化 —— reload/全局 IPC 不碰分区（引擎 owns 全局，分区由脚本推送自愈）。
/// 读取规则唯一收口在 Engine 的 pass 级水合（hydrate/stash_tree_partitions）：
/// 活动端登记了 client_key 且该树存在其分区 → 分区换入 TreeState，pass 尾换回；
/// 无分区端逐位走全局，渲染/导航/状态栏代码零改动。
///
/// 【展开态与搜索词】阶段 1 两者都按数据面存放（蓝本一份、每个分区一份），随水合一起换入
/// 换出；写入只经动词代数（engine/write.rs 的 apply_expand / apply_search），按事件 origin 端
/// 定位到所属数据面。设计文档裁定它们属于交互面（D1），搬到每端的投影状态是阶段 2 的工作。
#[derive(Debug)]
pub struct TreePartition {
    pub dataset: Dataset,
    pub root_tree: Vec<TreeNode>,
    pub expanded_ids: HashSet<String>,
    /// 本分区的搜索词；None 或空串 = 无搜索。
    pub search_query: Option<String>,
    pub visible_ids: Vec<String>,
    pub visible_depths: Vec<usize>,
}

/// 可见集的派生规则（设计文档 §2.4）：数据 × 展开态 × 搜索词。蓝本与分区共用这一份实现。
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
            TreeState::collect_matched(root, &matched, visible_ids, visible_depths);
        }
        return;
    }
    for root in root_tree {
        TreeState::collect_visible(root, expanded_ids, visible_ids, visible_depths);
    }
}

/// id 处的节点是否有子节点（没有子节点时展开 / 收起是无操作）。
fn node_has_children(root_tree: &[TreeNode], id: &str) -> bool {
    crate::tree::find_node_in_roots(root_tree, id).is_some_and(|n| !n.children.is_empty())
}

/// 切换一个 id 的展开态。
fn toggle_expanded_id(expanded_ids: &mut HashSet<String>, id: &str) {
    if expanded_ids.contains(id) {
        expanded_ids.remove(id);
    } else {
        expanded_ids.insert(id.to_string());
    }
}

/// 展开态的保持性重校验（E2 / E3 的展开半边）：剔除数据面里已不存在的 id。
/// 返回是否剔除过（调用方据此决定是否重建可见集）。
fn retain_existing_expanded(dataset: &Dataset, expanded_ids: &mut HashSet<String>) -> bool {
    let before = expanded_ids.len();
    expanded_ids.retain(|id| dataset.entity_map.contains_key(id));
    expanded_ids.len() != before
}

impl TreePartition {
    /// 分区可见集重建（与蓝本同一条派生规则）。搜索范围 search_scope 属配置面，只存在
    /// 蓝本 TreeState 上，由调用方传入。
    pub fn rebuild_visible_ids(&mut self, search_scope: &str) {
        collect_visible_set(
            &self.dataset,
            &self.root_tree,
            &self.expanded_ids,
            self.search_query.as_deref(),
            search_scope,
            &mut self.visible_ids,
            &mut self.visible_depths,
        );
    }

    /// 与 TreeState::toggle_expanded 同契约：只动展开态 + 重建可见集，不碰选中；
    /// 返回是否实际发生了切换（无子节点 = false）。
    pub fn toggle_expanded(&mut self, id: &str, search_scope: &str) -> bool {
        if !node_has_children(&self.root_tree, id) {
            return false;
        }
        toggle_expanded_id(&mut self.expanded_ids, id);
        self.rebuild_visible_ids(search_scope);
        true
    }

    /// 展开态的保持性重校验（E3 的展开半边）：剔除数据面里已不存在的 id。
    /// 返回是否剔除过（调用方据此决定是否重建可见集）。
    pub fn retain_existing_expanded(&mut self) -> bool {
        retain_existing_expanded(&self.dataset, &mut self.expanded_ids)
    }

    /// 【P8】resolve_selection 的分区形态：对分区数据集按同一契约解析（Bug #12 契约不变）：
    /// id 在分区数据集 → 选中该 id（可见跟行 / 不可见 idx 原地）；不在 → 回退可见项。
    pub fn resolve_selection(&self, id: &str, cur_idx: usize) -> (Option<String>, usize) {
        if self.dataset.entity_map.contains_key(id) {
            let idx = self
                .visible_ids
                .iter()
                .position(|v| v == id)
                .unwrap_or(cur_idx);
            (Some(id.to_string()), idx)
        } else {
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

#[derive(Debug)]
pub struct TreeState {
    pub dataset: Dataset,
    pub root_tree: Vec<TreeNode>,
    pub selected_id: Option<String>,
    pub expanded_ids: HashSet<String>,
    /// 【P12b】client_key → 数据分区。写入面：handle_tree_partition_update（IPC --sink）；
    /// 读取面：Engine::hydrate_tree_partitions 按 active_sink 的 client_key 换入。
    /// 分区生命周期 = daemon 进程内（重连同 key 直接着上；daemon 退出即清，§7.2）。
    pub sink_partitions: HashMap<String, TreePartition>,
    pub markable: bool,
    pub visible_ids: Vec<String>,
    pub visible_depths: Vec<usize>,
    pub selected_idx: usize,
    pub source_cmd: Option<String>,
    pub shell: bool,
    pub relations_path: Option<String>,
    pub click_to_fire: bool,          // click: 前缀
    pub focus_to_fire: bool,          // focus: 前缀
    pub search_query: Option<String>, // 搜索状态
    pub h_scroll: usize,
    // 【S6】v_scroll 已迁 Engine.sink_view_states（每投影视图状态）；渲染只读，回写收口
    // 在 recalc_tree_scroll / scroll_half_page（均走当前活动投影的 context）。
    pub title_override: Option<String>, // 动态边框标题
    pub no_hover: bool,                 // 免疫鼠标悬停夺焦
    pub no_focus: bool,                 // 【新增】完全不可聚焦
    pub search_scope: String,
    pub keymap: String,
}

impl TreeState {
    /// 【P12b】以当前全局内容播种新分区（首次 `--sink <key>` 写入该树时调用）：
    /// 数据集深拷贝 + 树重建（不克隆 TreeNode，build_tree 同款重建）+ 展开态克隆。
    /// 播种后分区展开独立演化（§3.3：A 折叠的节点 B 未必该折叠）。
    /// 搜索词不随播种克隆：新分区从无搜索开始（蓝本上正在生效的搜索是别的观看者的交互态）。
    pub fn seed_partition(&self) -> TreePartition {
        let mut part = TreePartition {
            dataset: self.dataset.clone(),
            root_tree: Vec::new(),
            expanded_ids: self.expanded_ids.clone(),
            search_query: None,
            visible_ids: Vec::new(),
            visible_depths: Vec::new(),
        };
        part.root_tree = crate::tree::build_tree(&part.dataset);
        part.rebuild_visible_ids(&self.search_scope);
        part
    }

    pub fn rebuild_visible_ids(&mut self) {
        collect_visible_set(
            &self.dataset,
            &self.root_tree,
            &self.expanded_ids,
            self.search_query.as_deref(),
            &self.search_scope,
            &mut self.visible_ids,
            &mut self.visible_depths,
        );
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
                Self::collect_visible(child, expanded_ids, visible_ids, visible_depths);
            }
        }
    }

    fn collect_matched(
        node: &TreeNode,
        matched: &std::collections::HashSet<String>,
        visible_ids: &mut Vec<String>,
        visible_depths: &mut Vec<usize>,
    ) {
        if matched.contains(&node.entity.id) {
            visible_ids.push(node.entity.id.clone());
            visible_depths.push(node.depth);
        }
        for child in &node.children {
            Self::collect_matched(child, matched, visible_ids, visible_depths);
        }
    }

    pub fn get_selected_entity(&self) -> Option<&crate::protocol::Entity> {
        let id = self.selected_id.as_ref()?;
        self.dataset.entity_map.get(id)
    }

    /// 【P8】选中解析纯函数（select_id 的无副作用形态，Bug #12 契约单一事实源）：
    /// - id 在数据集中：选中该 id；可见则 idx 跟到它的行，不可见（被折叠）则 idx 原地不动（防视图跳动）；
    /// - id 不在数据集中（数据集更新丢失）：尽量保持原地索引，回退到当前可见项。
    /// 返回 (新选中 id, 新 idx)。Engine 层 per-sink 导航与全局 select_id 共用本契约。
    pub fn resolve_selection(&self, id: &str, cur_idx: usize) -> (Option<String>, usize) {
        if self.dataset.entity_map.contains_key(id) {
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

    pub fn select_id(&mut self, id: &str) {
        let cur_idx = self.selected_idx;
        let (new_id, new_idx) = self.resolve_selection(id, cur_idx);
        self.selected_id = new_id;
        self.selected_idx = new_idx;
    }

    /// 【P8】toggle_expand 的展开/收起半边：只动 expanded_ids + 重建可见集，
    /// 不碰选中（选中随投影，由 Engine 层按本端覆盖解析）。返回是否实际发生了切换
    /// （无子节点 = false，调用方据此保持旧的无操作语义）。
    /// 唯一的调用方是动词代数 apply_expand（engine/write.rs）。
    pub fn toggle_expanded(&mut self, id: &str) -> bool {
        if !node_has_children(&self.root_tree, id) {
            return false;
        }
        toggle_expanded_id(&mut self.expanded_ids, id);
        self.rebuild_visible_ids();
        true
    }

    /// 展开态的保持性重校验（E2 的展开半边）：剔除数据面里已不存在的 id。
    /// 返回是否剔除过（调用方据此决定是否重建可见集）。
    pub fn retain_existing_expanded(&mut self) -> bool {
        retain_existing_expanded(&self.dataset, &mut self.expanded_ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Dataset, Entity};

    fn create_test_tree() -> TreeState {
        let mut dataset = Dataset::new();
        dataset.entities.push(Entity {
            id: "U-01".into(),
            display: "Root".into(),
            path: "/root.md".into(),
            tags: "live".into(),
        });
        dataset
            .entity_map
            .insert("U-01".into(), dataset.entities[0].clone());

        let root_tree = vec![TreeNode::new(dataset.entities[0].clone(), 0)];

        let mut state = TreeState {
            dataset,
            markable: true,
            root_tree,
            selected_id: None,
            expanded_ids: HashSet::new(),
            sink_partitions: HashMap::new(),
            visible_ids: vec!["U-01".into()],
            visible_depths: vec![0],
            selected_idx: 0,
            source_cmd: None,
            shell: false,
            relations_path: None,
            click_to_fire: false,
            focus_to_fire: false,
            search_query: None,
            h_scroll: 0,
            title_override: None,
            no_hover: false,
            no_focus: false,
            search_scope: "all".to_string(),
            keymap: "default".to_string(), // 【修复】补上测试用例的初始化
        };
        state.select_id("U-01");
        state
    }

    #[test]
    fn test_select_id_invisible_keeps_logical_selection() {
        let mut state = create_test_tree();
        state.visible_ids.clear();
        state.visible_ids.push("U-02".into());
        state.select_id("U-01");
        // 【契约更新】对齐 select_id 的 Bug #12 修复注释：节点存在但被折叠不可见时，
        // 逻辑选中保持在该节点本身（selected_id = "U-01"），selected_idx 不动（防视图跳动），
        // 不再回退到当前可见项（旧断言期待 Some("U-02")，是修复前的行为）。
        assert_eq!(state.selected_idx, 0);
        assert_eq!(state.selected_id, Some("U-01".into()));
    }

    #[test]
    fn test_select_id_nonexistent() {
        let mut state = create_test_tree();
        state.select_id("NONEXISTENT");
        assert_eq!(state.selected_idx, 0);
        assert_eq!(state.selected_id, Some("U-01".into()));
    }
}
