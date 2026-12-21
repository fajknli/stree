// src/app/engine/write.rs
// ============================================================================
// 【设计文档 v1.2.2 §3】动词代数：值域写入的唯一入口（阶段 1 骨架）
// ----------------------------------------------------------------------------
// I1「每值单存储；所有写入走动词代数（原语或事务）」的落点。本文件先落选中值域
// （SelectionIntent + apply_selection）；焦点 / 滚动 / 展开 / 搜索 / 标题按 §3.4
// 裁剪表逐值域追加，形态与此同构。
//
// 四原语（§3.1）：
//   Write       user      本端交互态写入：目标按该端自己的数据面解析。
//   Broadcast   operator  传播意图不传值：作用域内每个端各按自身数据面解析同一目标。
//   Seed        seed      写蓝本种子（t.selected_id / t.selected_idx）。
//   Revalidate  user      保持性重校验：各端原值仍有效则保留，否则种子回退。
//
// 解析链只有一条（§3.2），四原语共用：
//   目标在该端数据面存在           → Applied      写目标
//   否则，原值在该端数据面仍存在   → Revalidated  保持原值（idx 按可见行刷新）
//   否则                           → Seeded       蓝本种子值在该端数据面解析；
//                                                种子值也不在 → 原位回退
//                                                （resolve_selection 的「id 不在
//                                                数据集」分支）
// ApplyResult 的三个计数 = 这条链三个出口各走了多少端。
//
// 【数据面】某端解析所依据的数据 = 该端 client_key 的分区（有则用之），否则蓝本。
// pass 内水合期间（partitions.rs 的 swap 水合）坐标会变：
//   * TreeState 此时装的是活动端的分区，蓝本被换到 tree_partition_scratch；
//   * t.sink_partitions 里此刻没有活动端 key 的条目（它就是 TreeState 本身）。
// 所以「某端的数据面」不能直接读 t，统一由 plane_of 判定。阶段 3 代际化
// （Rc<TreeData>，按 sink_client_keys[sid] 直取）后，本判定收敛为一次查表。
//
// 【种子在写入集里的位置】scope: All 的 Broadcast 与 Seed 会写蓝本种子：种子是
// 晚附着端的初值来源（§3.4 判据 c），operator 的全局意图必须落到种子上，后来者
// 才看得到。scope: ClientKey 的 Broadcast 与 Revalidate 不触碰种子。
// 一次 apply 内所有实例都按「进入 apply 时」的状态解析（种子回退用的是写入前的
// 种子值），结果与实例的处理顺序无关。
//
// 【R3 / I8】write 路径不读 self.sinks.active：Write 的 sink 来自参数，
// Broadcast / Revalidate 按作用域枚举在线端，与「当前正在给谁渲染」无关。
//
// 【副作用边界】apply_* 只写值域并返回 ApplyResult；不标脏、不挂起
// pending_selection_changed、不发信号、不触发 View 刷新。这些由调用点（用户
// 路径）或事务编排函数（IPC 路径）按返回的 dirty 落地。
//
// 【用户路径已接入】附录 B 的 S1–S14 与鼠标点选经 Write 落地，sink 来自事件
// origin 参数链（handle_key_event / handle_mouse_event → 导航函数）。operator
// 路径（S15–S26）仍走 data_loader 的既有代码，待事务层（R5）收编。
//
// 【临时】Broadcast / Seed / Revalidate 与 BroadcastScope::ClientKey 由事务层构造，
// 目前只有 Write 有生产调用点，所以这两个类型上各挂了一条 allow(dead_code)。
// 事务层（R5）落地、这些变体有了生产调用点时，删除那两条。
// ============================================================================

use crate::app::tree::{TreePartition, TreeState};
use crate::app::{Component, Engine};

/// ApplyResult.dirty 的元素类型：组件名。
pub type ComponentKey = String;

/// Broadcast 的作用域（R2）。
#[allow(dead_code)] // 【临时】见文件头：事务层（R5）落地时删除
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BroadcastScope {
    /// 全部在线端，并同步蓝本种子。
    All,
    /// 仅该 client_key 的在线端：不触碰无关端，也不触碰蓝本种子。
    ClientKey(String),
}

/// 选中值域的意图。按值域分 enum，不做大一统 WriteIntent（§3.4 取舍）。
///
/// id / target 一律是绝对 id，不接受 idx：selected_idx 是 visible_ids 里的位置，
/// 属派生缓存，由 apply 内部维护；相对操作（上移 / 下移）在调用点换算成绝对 id。
/// None = 显式空选（沿用 P8 两态契约：覆盖层有键但值为 None = 本端明确不选）。
#[allow(dead_code)] // 【临时】见文件头：事务层（R5）落地时删除
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionIntent {
    /// 本端交互态写入（user）。sink 来自事件 origin 参数链（R3）。
    Write { sink: u64, tree: String, id: Option<String> },
    /// 传播意图（operator）：作用域内各端按自身数据面解析同一目标。
    Broadcast { tree: String, target: Option<String>, scope: BroadcastScope },
    /// 写蓝本种子（seed）：供新端播种与回退。
    Seed { tree: String, target: Option<String> },
    /// 保持性重校验（user）：全部在线端，原值仍有效则保留，否则种子回退。
    ///
    /// 不触碰种子本身。数据更新后调用前，事务须已按新蓝本重解析种子
    /// （apply_data_update 的固定次序），否则无覆盖层的端会按陈旧种子回退。
    Revalidate { tree: String },
}

/// 一次 apply 的正向验收面。三个计数是解析链三个出口各走了多少端（只计端，
/// 不计蓝本种子）；dirty 是本次 apply 触达、调用方应当标脏的组件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyResult {
    pub applied: usize,
    pub revalidated: usize,
    pub seeded: usize,
    pub dirty: Vec<ComponentKey>,
}

/// 解析链的三个出口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
    Applied,
    Revalidated,
    Seeded,
}

/// 解析目标：意图目标（Some = 绝对 id，None = 显式空选），或纯保持（Revalidate）。
#[derive(Clone, Copy)]
enum Target<'a> {
    Select(Option<&'a str>),
    Keep,
}

/// 某端解析所依据的数据面（只读借用，解析期间有效）。
enum Plane<'a> {
    /// TreeState 的当前内容：无水合时是蓝本；水合期间是活动端的分区。
    Tree(&'a TreeState),
    /// 未被换入的分区，或被水合换出的蓝本（两者同为 TreePartition）。
    Partition(&'a TreePartition),
}

impl Plane<'_> {
    fn contains(&self, id: &str) -> bool {
        match self {
            Plane::Tree(t) => t.dataset.entity_map.contains_key(id),
            Plane::Partition(p) => p.dataset.entity_map.contains_key(id),
        }
    }

    /// Bug #12 契约的事实源仍是 TreeState::resolve_selection 与
    /// TreePartition::resolve_selection（二者同体），这里只做分派：
    /// id 在数据集 → 选中它（可见则 idx 跟到所在行，不可见则 idx 原地）；
    /// id 不在 → 保持原地索引，回退到该行的可见项。
    fn resolve(&self, id: &str, cur_idx: usize) -> (Option<String>, usize) {
        match self {
            Plane::Tree(t) => t.resolve_selection(id, cur_idx),
            Plane::Partition(p) => p.resolve_selection(id, cur_idx),
        }
    }

    /// 带空选的解析：None = 显式空选（idx 原地）。
    fn resolve_opt(&self, target: Option<&str>, cur_idx: usize) -> (Option<String>, usize) {
        match target {
            Some(id) => self.resolve(id, cur_idx),
            None => (None, cur_idx),
        }
    }
}

/// 单端解析结论。纯数据：解析阶段只持只读借用，全部算完后再落地。
struct SinkWrite {
    sink: u64,
    id: Option<String>,
    idx: usize,
}

impl Engine {
    /// 选中值域的唯一写入入口。
    pub fn apply_selection(&mut self, intent: SelectionIntent) -> ApplyResult {
        match intent {
            SelectionIntent::Write { sink, tree, id } => {
                self.apply_selection_to(&tree, &[sink], false, Target::Select(id.as_deref()))
            }
            SelectionIntent::Broadcast { tree, target, scope } => {
                let sids = self.sinks_in_scope(&scope);
                let with_seed = scope == BroadcastScope::All;
                self.apply_selection_to(&tree, &sids, with_seed, Target::Select(target.as_deref()))
            }
            SelectionIntent::Seed { tree, target } => {
                self.apply_selection_to(&tree, &[], true, Target::Select(target.as_deref()))
            }
            SelectionIntent::Revalidate { tree } => {
                let sids = self.sinks_in_scope(&BroadcastScope::All);
                self.apply_selection_to(&tree, &sids, false, Target::Keep)
            }
        }
    }

    /// 作用域内的在线端（升序，结果与 HashMap 迭代序无关）。
    /// 在线 = 已有投影态（sinks.states 有条目）。
    fn sinks_in_scope(&self, scope: &BroadcastScope) -> Vec<u64> {
        let mut sids: Vec<u64> = match scope {
            BroadcastScope::All => self.sinks.states.keys().copied().collect(),
            BroadcastScope::ClientKey(key) => self.sink_client_keys
                .iter()
                .filter(|(sid, k)| k.as_str() == key.as_str() && self.sinks.states.contains_key(sid))
                .map(|(sid, _)| *sid)
                .collect(),
        };
        sids.sort_unstable();
        sids
    }

    /// 该端解析所依据的数据面。
    fn plane_of<'a>(&'a self, t: &'a TreeState, tree: &str, sink: u64) -> Plane<'a> {
        let key = self.sink_client_keys.get(&sink);
        if let Some((hydrated_key, scratch)) = &self.tree_partition_scratch {
            if let Some(blueprint) = scratch.get(tree) {
                // 水合期：TreeState 装的是 hydrated_key 那份分区，蓝本在 scratch。
                return if key == Some(hydrated_key) {
                    Plane::Tree(t)
                } else if let Some(part) = key.and_then(|k| t.sink_partitions.get(k)) {
                    Plane::Partition(part)
                } else {
                    Plane::Partition(blueprint)
                };
            }
        }
        match key.and_then(|k| t.sink_partitions.get(k)) {
            Some(part) => Plane::Partition(part),
            None => Plane::Tree(t),
        }
    }

    /// 蓝本所在的数据面：水合期间蓝本在 scratch，否则就是 TreeState 本身。
    fn blueprint_plane<'a>(&'a self, t: &'a TreeState, tree: &str) -> Plane<'a> {
        match &self.tree_partition_scratch {
            Some((_, scratch)) => match scratch.get(tree) {
                Some(blueprint) => Plane::Partition(blueprint),
                None => Plane::Tree(t),
            },
            None => Plane::Tree(t),
        }
    }

    /// 指定端的生效选中（覆盖层优先，无覆盖层跟随蓝本种子）。显式指定端，不读 active。
    fn selection_of_sink(&self, t: &TreeState, tree: &str, sink: u64) -> (Option<String>, usize) {
        match self.sinks.states.get(&sink) {
            Some(p) if p.tree_selected.contains_key(tree) => (
                p.tree_selected.get(tree).cloned().flatten(),
                p.tree_selected_idx.get(tree).copied().unwrap_or(0),
            ),
            _ => (t.selected_id.clone(), t.selected_idx),
        }
    }

    /// 解析链（§3.2）。cur = 该端生效选中；seed = 进入 apply 时的蓝本种子值。
    fn resolve_chain(
        plane: Plane,
        target: Target,
        cur: (Option<String>, usize),
        seed: Option<&str>,
    ) -> (Branch, (Option<String>, usize)) {
        match target {
            Target::Select(Some(id)) if plane.contains(id) => {
                (Branch::Applied, plane.resolve(id, cur.1))
            }
            Target::Select(None) => (Branch::Applied, (None, cur.1)),
            _ => match cur.0.as_deref() {
                Some(id) if plane.contains(id) => (Branch::Revalidated, plane.resolve(id, cur.1)),
                None => (Branch::Revalidated, (None, cur.1)),
                Some(_) => (Branch::Seeded, plane.resolve_opt(seed, cur.1)),
            },
        }
    }

    /// 核心编排：先对「种子（可选）+ 作用域内各端」逐实例解析，再统一落地。
    ///
    /// with_seed = 是否把蓝本种子当作写入集里的一个实例（All / Seed 为真）。
    fn apply_selection_to(
        &mut self,
        tree: &str,
        sids: &[u64],
        with_seed: bool,
        target: Target,
    ) -> ApplyResult {
        let mut result = ApplyResult::default();
        let Some(Component::Tree(t)) = self.components.get(tree) else {
            return result;
        };

        // ---- 解析阶段（全部只读）----
        let seed = t.selected_id.as_deref();
        let mut writes: Vec<SinkWrite> = Vec::new();
        for &sid in sids {
            let plane = self.plane_of(t, tree, sid);
            let cur = self.selection_of_sink(t, tree, sid);
            let (branch, (id, idx)) = Self::resolve_chain(plane, target, cur, seed);
            match branch {
                Branch::Applied => result.applied += 1,
                Branch::Revalidated => result.revalidated += 1,
                Branch::Seeded => result.seeded += 1,
            }
            // 保持分支：已有覆盖层的端刷新 idx；无覆盖层的端不写，继续跟随种子。
            let has_overlay = self.sinks.states.get(&sid)
                .map_or(false, |p| p.tree_selected.contains_key(tree));
            if branch != Branch::Revalidated || has_overlay {
                writes.push(SinkWrite { sink: sid, id, idx });
            }
        }

        // 种子实例：目标有效或显式空选 → 写；否则原样保留。
        // 种子自身就是回退源，不再往下回退。
        let seed_write: Option<(Option<String>, usize)> = if !with_seed {
            None
        } else {
            let plane = self.blueprint_plane(t, tree);
            match target {
                Target::Select(Some(id)) if plane.contains(id) => Some(plane.resolve(id, t.selected_idx)),
                Target::Select(None) => Some((None, t.selected_idx)),
                _ => None,
            }
        };

        // ---- 落地阶段 ----
        let seed_written = seed_write.is_some();
        for w in writes {
            let p = self.sinks.states.entry(w.sink).or_default();
            p.tree_selected.insert(tree.to_string(), w.id);
            p.tree_selected_idx.insert(tree.to_string(), w.idx);
        }
        if let Some((id, idx)) = seed_write {
            if let Some(Component::Tree(t)) = self.components.get_mut(tree) {
                t.selected_id = id;
                t.selected_idx = idx;
            }
        }

        if result.applied + result.revalidated + result.seeded > 0 || seed_written {
            result.dirty.push(tree.to_string());
        }
        result
    }
}
