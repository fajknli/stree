// src/app/engine/write.rs
// ============================================================================
// 【设计文档 v1.2.2 §3】动词代数：值域写入的唯一入口（阶段 1）
// ----------------------------------------------------------------------------
// I1「每值单存储；所有写入走动词代数（原语或事务）」的落点。已按 §3.4 裁剪表落地的
// 值域：选中（SelectionIntent）、焦点（FocusIntent）、滚动（ScrollIntent）、展开
// （ExpandIntent）、搜索（SearchIntent）；标题的存储方式待定，暂未设 Intent。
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
// 所以「某端的数据面」不能直接读 t：读取统一由 plane_of 判定，写入统一由
// locate_plane_mut 定位（两者同一套判定）。阶段 3 代际化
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
// 路径）或事务编排函数（IPC 路径）按返回的 dirty 落地。唯一的例外是搜索：
// 「搜索词变化后选中落到首条可见项」是文档规定的 apply 内部派生步骤，经
// apply_selection(Write) 落地。
//
// 【调用点】用户路径（附录 B 的 S1–S14、鼠标点选）经 Write 落地，sink 来自事件
// origin 参数链（handle_key_event / handle_mouse_event → 导航函数）。operator 路径
// （S6、S15–S26）与数据更新事务由 transactions.rs 编排，在那里构造 Broadcast /
// Seed / Revalidate。
//
// 【无覆盖层的分区端】「跟随蓝本种子」只对数据面是蓝本的端成立：种子是蓝本里的 id，
// 未必在该端的分区里。所以保持分支对无覆盖层的分区端会把「种子在本端数据面的
// 解析值」写入覆盖层（种子为空时取分区首项）—— 即原分区更新路径里的「播种一次」，
// 现在任何一次重校验都会补上，带分区的端刚附着时不再读到一个不在其分区里的选中。
// ============================================================================

use crate::app::engine::layout::LayoutEngine;
use crate::app::tree::{TreePartition, TreeState};
use crate::app::{Component, Engine, Focus};
use std::collections::HashMap;

/// ApplyResult.dirty 的元素类型：组件名。
pub type ComponentKey = String;

/// Broadcast 的作用域（R2）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BroadcastScope {
    /// 全部在线端；该值域若有全局层（选中的蓝本种子、焦点的全局焦点），一并同步。
    All,
    /// 仅该 client_key 的在线端：不触碰无关端，也不触碰全局层。
    ClientKey(String),
}

/// 选中值域的意图。按值域分 enum，不做大一统 WriteIntent（§3.4 取舍）。
///
/// id / target 一律是绝对 id，不接受 idx：selected_idx 是 visible_ids 里的位置，
/// 属派生缓存，由 apply 内部维护；相对操作（上移 / 下移）在调用点换算成绝对 id。
/// None = 显式空选（沿用 P8 两态契约：覆盖层有键但值为 None = 本端明确不选）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionIntent {
    /// 本端交互态写入（user）。sink 来自事件 origin 参数链（R3）。
    Write {
        sink: u64,
        tree: String,
        id: Option<String>,
    },
    /// 传播意图（operator）：作用域内各端按自身数据面解析同一目标。
    Broadcast {
        tree: String,
        target: Option<String>,
        scope: BroadcastScope,
    },
    /// 写蓝本种子（seed）：目标按蓝本解析；目标失效时原值仍有效则保留原值，
    /// 否则原位回退。原无种子而需要默认值（首项）时，由事务算出首项后传入。
    Seed {
        tree: String,
        target: Option<String>,
    },
    /// 保持性重校验（R13）：只处理作用域内的在线端，原值仍有效则保留，否则种子回退；
    /// 无覆盖层的分区端按种子在其分区的解析值写入（见文件头）。
    ///
    /// 带作用域的原因：失败分支是一次写入，所以换了哪个数据面，就只重校验解析时依据
    /// 该数据面的端。蓝本换代用 All，分区换代用 ClientKey(key)——作用域外的端零触碰。
    /// 不触碰种子本身。数据更新后调用前，事务须已按新蓝本重解析种子
    /// （apply_data_update 的固定次序）。
    Revalidate { tree: String, scope: BroadcastScope },
}

/// 焦点值域的意图（§3.4 裁剪表：Write / Broadcast / Revalidate，无 Seed）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusIntent {
    /// 本端焦点写入（Tab / 方向键 / 图层循环 / 鼠标）：写事件 origin 端的覆盖层，
    /// 全局焦点与其他端不动。不做可聚焦性校验，由调用方把关。
    Write { sink: u64, target: Option<String> },
    /// operator 的焦点意图（图层显隐后的聚焦与恢复）：scope: All 时写全局焦点，并让
    /// 作用域内每个端都指向目标（原实现只清「当前活动端」的覆盖，附录 B 的 F2 判为 bug）；
    /// ClientKey 只写该 client_key 的端，不动全局焦点。
    /// 焦点历史与 blur 挂起不属于值写入，由调用方（set_focus）处理。
    Broadcast {
        target: String,
        scope: BroadcastScope,
    },
    /// 布局变化后的焦点校验（R13：带作用域）：作用域内各端的焦点若已不在任何可见层里，
    /// 回到全局焦点。跟随全局焦点的端不在此处理（全局焦点由图层显隐的恢复逻辑负责）。
    /// 图层显隐是全局布局事件，调用点一律传 All。
    Revalidate { scope: BroadcastScope },
}

/// 滚动轴。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    TreeV,
    ViewV,
    TreeH,
    ViewH,
}

/// 滚动值域的意图（§3.4 裁剪表：只有 Write —— 滚动纯 per-sink，无全局层）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollIntent {
    Write {
        sink: u64,
        target: String,
        axis: ScrollAxis,
        position: usize,
    },
}

/// 展开值域的意图（§3.4 裁剪表：Write / Revalidate，无 Broadcast ——
/// 祖先展开是 selection Broadcast 的解析步骤）。
///
/// 阶段 1 展开态仍按数据面存放：蓝本一份，每个 client_key 分区一份。Write 按事件 origin 端
/// 定位到它自己的数据面；Revalidate 只处理被换代的那个数据面，阶段 2 把展开态搬到每端的
/// 投影状态后改为按作用域逐端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandIntent {
    /// 本端切换一个节点的展开 / 收起（E1）。无子节点的 id 是无操作。
    Write { sink: u64, tree: String, id: String },
    /// 数据换代后的保持性重校验（E2 / E3）：只在被换代的那个数据面上剔除已不存在的 id
    /// （None = 蓝本，Some(key) = 该 client_key 的分区，与 apply_data_update 的 partition 同义）。
    /// 其他数据面的数据没有变化，不触碰。
    Revalidate {
        tree: String,
        partition: Option<String>,
    },
}

/// 搜索值域的意图（§3.4 裁剪表：单变体）。
///
/// 搜索词与展开态一样按数据面存放。搜索引起的选中调整是 apply 内部的派生步骤：
/// 搜索词变化后，该端的选中落到重建后可见集的首项（无可见项 = 显式空选）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchIntent {
    /// 本端搜索写入：query 写入事件 origin 端的数据面并重建可见集；空串 = 清除搜索。
    Write {
        sink: u64,
        tree: String,
        query: String,
    },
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

impl ApplyResult {
    /// 事务把多个原语步骤的结果汇总成一个返回值（计数相加，dirty 去重合并）。
    pub fn merge(&mut self, other: ApplyResult) {
        self.applied += other.applied;
        self.revalidated += other.revalidated;
        self.seeded += other.seeded;
        for key in other.dirty {
            if !self.dirty.contains(&key) {
                self.dirty.push(key);
            }
        }
    }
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

    /// 本数据面的首项（无可见项 = 空选）。
    fn first_visible(&self) -> (Option<String>, usize) {
        let first = match self {
            Plane::Tree(t) => t.visible_ids.first().cloned(),
            Plane::Partition(p) => p.visible_ids.first().cloned(),
        };
        (first, 0)
    }

    /// 本数据面当前没有任何可见项。
    fn has_no_visible(&self) -> bool {
        match self {
            Plane::Tree(t) => t.visible_ids.is_empty(),
            Plane::Partition(p) => p.visible_ids.is_empty(),
        }
    }

    /// 数据面没有可见项时的选中：空选，行号归零。
    /// resolve_selection 在空可见集上会保留原行号；行号非零的空选在数据恢复后
    /// 会让「下移」原地不动，所以在这里归零（与迁移前数据更新路径的钳制一致）。
    fn empty() -> (Option<String>, usize) {
        (None, 0)
    }
}

/// 某端数据面的可变定位（写入展开态 / 搜索词用）。判定与只读的 plane_of 同构，
/// 所以写入落到的数据面，就是该端读取时解析所依据的那个数据面。
enum PlaneMut<'a> {
    /// TreeState 的当前内容：无水合时是蓝本；水合期间是活动端自己的分区。
    Tree(&'a mut TreeState),
    /// 未被换入的分区，或水合期间被换出的蓝本。
    Partition(&'a mut TreePartition),
}

/// parked = 取出后的 tree_partition_scratch（水合期停放着被换出的蓝本）。
fn locate_plane_mut<'a>(
    t: &'a mut TreeState,
    parked: &'a mut Option<(String, HashMap<String, TreePartition>)>,
    keys: &HashMap<u64, String>,
    tree: &str,
    sink: u64,
) -> PlaneMut<'a> {
    let key = keys.get(&sink);
    let has_partition = |t: &TreeState| key.is_some_and(|k| t.sink_partitions.contains_key(k));
    if let Some((hydrated_key, scratch)) = parked {
        if let Some(blueprint) = scratch.get_mut(tree) {
            // 水合期：TreeState 装的是 hydrated_key 那份分区，蓝本在 parked 里。
            if key.map(String::as_str) == Some(hydrated_key.as_str()) {
                return PlaneMut::Tree(t);
            }
            if has_partition(t) {
                let k = key.expect("has_partition 已确认 key 存在");
                return PlaneMut::Partition(
                    t.sink_partitions.get_mut(k).expect("has_partition 已确认"),
                );
            }
            return PlaneMut::Partition(blueprint);
        }
    }
    if has_partition(t) {
        let k = key.expect("has_partition 已确认 key 存在");
        return PlaneMut::Partition(t.sink_partitions.get_mut(k).expect("has_partition 已确认"));
    }
    PlaneMut::Tree(t)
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
            SelectionIntent::Broadcast {
                tree,
                target,
                scope,
            } => {
                let sids = self.sinks_in_scope(&scope);
                let with_seed = scope == BroadcastScope::All;
                self.apply_selection_to(&tree, &sids, with_seed, Target::Select(target.as_deref()))
            }
            SelectionIntent::Seed { tree, target } => {
                self.apply_selection_to(&tree, &[], true, Target::Select(target.as_deref()))
            }
            SelectionIntent::Revalidate { tree, scope } => {
                let sids = self.sinks_in_scope(&scope);
                self.apply_selection_to(&tree, &sids, false, Target::Keep)
            }
        }
    }

    /// 作用域内的在线端（升序，结果与 HashMap 迭代序无关）。
    /// 在线 = 已有投影态（sinks.states 有条目）。
    pub(in crate::app) fn sinks_in_scope(&self, scope: &BroadcastScope) -> Vec<u64> {
        let mut sids: Vec<u64> = match scope {
            BroadcastScope::All => self.sinks.states.keys().copied().collect(),
            BroadcastScope::ClientKey(key) => self
                .sink_client_keys
                .iter()
                .filter(|(sid, k)| {
                    k.as_str() == key.as_str() && self.sinks.states.contains_key(sid)
                })
                .map(|(sid, _)| *sid)
                .collect(),
        };
        sids.sort_unstable();
        sids
    }

    /// 该端解析所依据的数据面，以及它是否是一份分区（而非蓝本）。
    fn plane_of<'a>(&'a self, t: &'a TreeState, tree: &str, sink: u64) -> (Plane<'a>, bool) {
        let key = self.sink_client_keys.get(&sink);
        let own_partition = || key.and_then(|k| t.sink_partitions.get(k));
        if let Some((hydrated_key, scratch)) = &self.tree_partition_scratch {
            if let Some(blueprint) = scratch.get(tree) {
                // 水合期：TreeState 装的是 hydrated_key 那份分区，蓝本在 scratch。
                return if key == Some(hydrated_key) {
                    (Plane::Tree(t), true)
                } else if let Some(part) = own_partition() {
                    (Plane::Partition(part), true)
                } else {
                    (Plane::Partition(blueprint), false)
                };
            }
        }
        match own_partition() {
            Some(part) => (Plane::Partition(part), true),
            None => (Plane::Tree(t), false),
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
            let (plane, partitioned) = self.plane_of(t, tree, sid);
            let has_overlay = self
                .sinks
                .states
                .get(&sid)
                .map_or(false, |p| p.tree_selected.contains_key(tree));
            let mut cur = self.selection_of_sink(t, tree, sid);
            if !has_overlay && partitioned {
                // 无覆盖层的分区端不能直接「跟随种子」：种子是蓝本里的 id，未必在该分区里。
                // 把种子按本端数据面解析成该端实际显示的值（种子为空 → 分区首项），
                // 这一步即原分区更新路径里的「播种」。
                cur = match seed {
                    Some(s) => plane.resolve(s, cur.1),
                    None => plane.first_visible(),
                };
            }
            let no_visible = plane.has_no_visible();
            let (branch, (mut id, mut idx)) = Self::resolve_chain(plane, target, cur, seed);
            if no_visible {
                (id, idx) = Plane::empty();
            }
            match branch {
                Branch::Applied => result.applied += 1,
                Branch::Revalidated => result.revalidated += 1,
                Branch::Seeded => result.seeded += 1,
            }
            // 保持分支：已有覆盖层的端刷新 idx；无覆盖层的蓝本端不写，继续跟随种子；
            // 无覆盖层的分区端写入（播种，此后随分区重校验）。
            if branch != Branch::Revalidated || has_overlay || partitioned {
                writes.push(SinkWrite { sink: sid, id, idx });
            }
        }

        // 种子实例：与各端走同一条解析链，回退源是种子自己的原值 ——
        // 目标失效而原值也失效时原位回退（数据更新后旧选中不复存在的情形）。
        let seed_write: Option<(Option<String>, usize)> = if !with_seed {
            None
        } else {
            let plane = self.blueprint_plane(t, tree);
            let cur = (t.selected_id.clone(), t.selected_idx);
            let own = cur.0.clone();
            let no_visible = plane.has_no_visible();
            let (_, value) = Self::resolve_chain(plane, target, cur, own.as_deref());
            Some(if no_visible { Plane::empty() } else { value })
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
    // ================= 焦点值域 =================

    /// 焦点值域的写入入口。
    pub fn apply_focus(&mut self, intent: FocusIntent) -> ApplyResult {
        match intent {
            FocusIntent::Write { sink, target } => {
                self.sinks.states.entry(sink).or_default().focused = target.clone();
                let mut result = ApplyResult {
                    applied: 1,
                    ..Default::default()
                };
                if let Some(name) = target {
                    result.dirty.push(name);
                }
                result
            }
            FocusIntent::Broadcast { target, scope } => {
                let mut result = ApplyResult::default();
                // 与原 set_focus 同款防线：绝不聚焦 StatusBar / nofocus
                if self.is_unfocusable(&target) {
                    return result;
                }
                if scope == BroadcastScope::All {
                    self.focus.current = Focus::Component(target.clone());
                }
                let sids = self.sinks_in_scope(&scope);
                for sid in &sids {
                    self.sinks
                        .states
                        .get_mut(sid)
                        .expect("作用域内的端必有投影态")
                        .focused = Some(target.clone());
                }
                result.applied = sids.len();
                result.dirty.push(target);
                result
            }
            FocusIntent::Revalidate { scope } => {
                let mut result = ApplyResult::default();
                let sids = self.sinks_in_scope(&scope);
                for sid in sids {
                    let Some(name) = self.sinks.states.get(&sid).and_then(|p| p.focused.clone())
                    else {
                        continue;
                    };
                    if self.focus_target_visible(&name) {
                        result.revalidated += 1;
                    } else {
                        self.sinks
                            .states
                            .get_mut(&sid)
                            .expect("作用域内的端必有投影态")
                            .focused = None;
                        result.seeded += 1;
                        result.dirty.push(name);
                    }
                }
                result
            }
        }
    }

    /// 焦点目标当前是否可见：位于某个可见层里。
    fn focus_target_visible(&self, name: &str) -> bool {
        self.layout
            .layout_layers
            .iter()
            .any(|l| l.visible && LayoutEngine::layout_contains_window(l, name))
    }

    // ================= 滚动值域 =================

    /// 滚动值域的写入入口：position 落到 sink 端、target 组件、axis 轴对应的槽。
    pub fn apply_scroll(&mut self, intent: ScrollIntent) -> ApplyResult {
        let ScrollIntent::Write {
            sink,
            target,
            axis,
            position,
        } = intent;
        let p = self.sinks.states.entry(sink).or_default();
        match axis {
            ScrollAxis::TreeV => {
                p.tree_v_scroll.insert(target.clone(), position);
            }
            ScrollAxis::ViewV => {
                p.view_scroll.insert(target.clone(), position);
            }
            ScrollAxis::TreeH => {
                p.tree_h_scroll.insert(target.clone(), position);
            }
            ScrollAxis::ViewH => {
                p.view_h_scroll.insert(target.clone(), position);
            }
        }
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec![target],
        }
    }

    // ================= 展开值域 =================

    /// 展开值域的写入入口。
    pub fn apply_expand(&mut self, intent: ExpandIntent) -> ApplyResult {
        match intent {
            ExpandIntent::Write { sink, tree, id } => {
                // 先把停放着的蓝本取出来：它可能正是这次写入的目标数据面。
                let mut parked = std::mem::take(&mut self.tree_partition_scratch);
                let toggled = match self.components.get_mut(&tree) {
                    Some(Component::Tree(t)) => {
                        let scope = t.search_scope.clone();
                        match locate_plane_mut(t, &mut parked, &self.sink_client_keys, &tree, sink)
                        {
                            PlaneMut::Tree(t) => t.toggle_expanded(&id),
                            PlaneMut::Partition(p) => p.toggle_expanded(&id, &scope),
                        }
                    }
                    _ => false,
                };
                self.tree_partition_scratch = parked;
                ApplyResult {
                    applied: usize::from(toggled),
                    dirty: if toggled { vec![tree] } else { Vec::new() },
                    ..Default::default()
                }
            }
            ExpandIntent::Revalidate { tree, partition } => {
                let mut parked = std::mem::take(&mut self.tree_partition_scratch);
                let mut result = ApplyResult::default();
                if let Some(Component::Tree(t)) = self.components.get_mut(&tree) {
                    let scope = t.search_scope.clone();
                    let mut pruned = false;
                    let mut found = false;
                    // 只处理被换代的那个数据面。水合期间被换入 TreeState 的就是活动端的分区，
                    // 此时蓝本停在 parked 里；其余情况下蓝本就是 TreeState，分区在 sink_partitions 里。
                    match partition.as_deref() {
                        None => {
                            found = true;
                            if matches!(&parked, Some((_, scratch)) if scratch.contains_key(&tree))
                            {
                                let Some((_, scratch)) = &mut parked else {
                                    unreachable!("上方已确认")
                                };
                                let blueprint = scratch.get_mut(&tree).expect("上方已确认");
                                pruned = blueprint.retain_existing_expanded();
                                if pruned {
                                    blueprint.rebuild_visible_ids(&scope);
                                }
                            } else {
                                pruned = t.retain_existing_expanded();
                                if pruned {
                                    t.rebuild_visible_ids();
                                }
                            }
                        }
                        Some(key) => {
                            let in_tree_state = matches!(&parked, Some((hydrated_key, _)) if hydrated_key.as_str() == key);
                            if in_tree_state {
                                found = true;
                                pruned = t.retain_existing_expanded();
                                if pruned {
                                    t.rebuild_visible_ids();
                                }
                            } else if let Some(part) = t.sink_partitions.get_mut(key) {
                                found = true;
                                pruned = part.retain_existing_expanded();
                                if pruned {
                                    part.rebuild_visible_ids(&scope);
                                }
                            }
                        }
                    }
                    if found {
                        if pruned {
                            result.applied = 1;
                        } else {
                            result.revalidated = 1;
                        }
                        result.dirty.push(tree);
                    }
                }
                self.tree_partition_scratch = parked;
                result
            }
        }
    }

    // ================= 搜索值域 =================

    /// 搜索值域的写入入口。搜索词没有变化时（包括本来就没有搜索时再次清除）
    /// 返回全零结果，也不触碰选中。
    pub fn apply_search(&mut self, intent: SearchIntent) -> ApplyResult {
        let SearchIntent::Write { sink, tree, query } = intent;
        let query = if query.is_empty() { None } else { Some(query) };
        let mut parked = std::mem::take(&mut self.tree_partition_scratch);
        let outcome = match self.components.get_mut(&tree) {
            Some(Component::Tree(t)) => {
                let scope = t.search_scope.clone();
                match locate_plane_mut(t, &mut parked, &self.sink_client_keys, &tree, sink) {
                    PlaneMut::Tree(t) => {
                        let changed = t.search_query != query;
                        t.search_query = query;
                        t.rebuild_visible_ids();
                        Some((changed, t.visible_ids.first().cloned()))
                    }
                    PlaneMut::Partition(p) => {
                        let changed = p.search_query != query;
                        p.search_query = query;
                        p.rebuild_visible_ids(&scope);
                        Some((changed, p.visible_ids.first().cloned()))
                    }
                }
            }
            _ => None,
        };
        self.tree_partition_scratch = parked;
        let Some((changed, first)) = outcome else {
            return ApplyResult::default();
        };
        let mut result = ApplyResult::default();
        if changed {
            // 搜索引起的选中调整（派生步骤）：落到重建后可见集的首项；无可见项 = 显式空选。
            // applied 只计搜索词这一次写入；派生的选中写入不并入计数（同一棵树，已在 dirty 里）。
            result.applied = 1;
            result.dirty.push(tree.clone());
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree,
                id: first,
            });
        }
        result
    }

    /// 数据换代的派生步骤，只在事务 apply_data_update 内部调用：换代的那个数据面上
    /// 搜索词清空、可见集按新数据重建（partition = Some(key) 指分区，None 指蓝本）。
    ///
    /// 这一步不带端，也不能触发 Write 的「选中落到首项」派生步骤 —— 数据更新后各端的选中
    /// 由事务随后的 Seed / Revalidate 负责。SearchIntent 只有面向事件 origin 端的 Write
    /// （§3.4），所以数据换代的清搜索作为事务的内部步骤放在这里，搜索词的写入不出本文件。
    pub(in crate::app) fn clear_search_after_data_update(
        &mut self,
        tree: &str,
        partition: Option<&str>,
    ) -> ApplyResult {
        let mut result = ApplyResult::default();
        let Some(Component::Tree(t)) = self.components.get_mut(tree) else {
            return result;
        };
        match partition {
            Some(key) => {
                let scope = t.search_scope.clone();
                if let Some(part) = t.sink_partitions.get_mut(key) {
                    part.search_query = None;
                    part.rebuild_visible_ids(&scope);
                    result.dirty.push(tree.to_string());
                }
            }
            None => {
                t.search_query = None;
                t.rebuild_visible_ids();
                result.dirty.push(tree.to_string());
            }
        }
        result
    }
}
