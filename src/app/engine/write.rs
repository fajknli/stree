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
// 【数据面 · 阶段 3-1 代际化】某端解析所依据的数据 = 该端 client_key 的分区（有则用之），
// 否则蓝本 —— 两处各持一个 Rc<TreeData>（当前代）。plane_of 就是这一次查表，没有 pass 级
// 水合、没有暂存区、没有坐标变换：换代 = 换入新的 Rc，所有读该数据面的端下一刻就看到新代。
//
// 【阶段 2-1 / D1】展开态与搜索词属交互面：存放在每端的投影（ProjectionViewState.trees，
// TreeProjection），不再随数据面存放。Write 落到事件 origin 端的投影，解析「能否展开」
// （有无子节点）与重建可见集时按该端的数据面取数据；Revalidate 只处理数据面被换代的
// 那些端（sinks_on_plane），作用域外的端零触碰。蓝本与分区只剩数据面。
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
use crate::app::tree::{TreeData, TreeProjection};
use crate::app::{Component, Engine, Focus, ProjectionViewState};
use std::collections::HashMap;

// ============================================================================
// 【I1 编译级】受保护的值域存储
// ----------------------------------------------------------------------------
// I1「每值单存储；所有写入走动词代数（原语或事务）」此前靠约定：值域字段是 pub 的，任何拿到
// &mut Engine 的代码都能 `engine.sinks.get_mut(&1)..tree_selected.insert(..)` 绕过代数。
// Rust 没有「字段只读可见」的修饰，所以把交互面的存储包进 Protected：
//   * 读取走 Deref —— `p.tree_selected.get(..)`、`p.focused.clone()` 等读取代码零改动；
//   * 写入只有 get_mut(permit)，而 WritePermit 的构造函数是本模块私有 —— 只有本文件能签发；
//   * 没实现 DerefMut，Default 只能造出空值：别的文件对值域的任何 &mut 访问都是编译错误。
// 覆盖：选中（覆盖层 + 蓝本种子）、焦点（覆盖层 + 全局种子）、四条滚动轴、树的投影
// （展开 / 搜索 / 可见集）。视图内容槽（R1：单权威直写）与布局矩形不在代数之内，保持原样。
// 容器层（阶段 3-5）：投影态的容器 SinkStates 也收成私有字段（见 app/sink_states.rs），
// 取 &mut ProjectionViewState 要本模块签发的许可；整份替换在 write.rs 之外不可表达。
// ============================================================================
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Protected<T>(T);

impl<T> std::ops::Deref for Protected<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> Protected<T> {
    /// 值域写入的唯一入口（许可只由本模块签发）。
    pub(crate) fn get_mut(&mut self, _permit: WritePermit) -> &mut T {
        &mut self.0
    }

    /// 测试夹具直接摆状态（特征测试需要构造代数之外的初态）；生产代码不可达。
    #[cfg(test)]
    pub(crate) fn get_mut_for_test(&mut self) -> &mut T {
        &mut self.0
    }
}

/// 写入许可：字段私有，只能在 engine::write 内构造。
#[derive(Clone, Copy)]
pub struct WritePermit(());

fn permit() -> WritePermit {
    WritePermit(())
}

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
/// 展开态属交互面（D1），存放在每端的投影（阶段 2-1 起）。Write 落事件 origin 端；
/// Revalidate 只处理数据面被换代的那些端，逐端剔除其数据面里已不存在的 id。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandIntent {
    /// 本端切换一个节点的展开 / 收起（E1）。无子节点的 id 是无操作。
    Write { sink: u64, tree: String, id: String },
    /// 数据换代后的保持性重校验（E2 / E3）：只处理读被换代那个数据面的在线端
    /// （None = 蓝本，Some(key) = 该 client_key 的分区，与 apply_data_update 的 partition 同义），
    /// 在各端自己的展开态里剔除已不存在的 id。其他端的数据没有变化，零触碰。
    Revalidate {
        tree: String,
        partition: Option<String>,
    },
}

/// 搜索值域的意图（§3.4 裁剪表：单变体）。
///
/// 搜索词属交互面，存放在每端的投影（阶段 2-1 起）。搜索引起的选中调整是 apply 内部的派生步骤：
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
///
/// 【阶段 3-4 / R18】`#[must_use]`：dirty 与计数是交给调用方处理的（标脏、挂起刷新），
/// 语句位置直接丢弃返回值等于放弃这些后果。确实不需要后果的调用点必须写 `let _ =`，
/// 让「有意识地丢弃」在源码里可见。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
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

/// 某端数据面的判定（读路径与写路径共用同一套判定，所以写入展开 / 搜索时取到的数据，
/// 就是该端读取时解析所依据的数据）：该端 client_key 的分区当前代，否则蓝本当前代。
/// 返回 (数据面, 是否分区)。字段逐一传入而非 `&self`：调用方常需同时可变借用
/// `self.sinks`（投影），disjoint 借用只有直取字段才成立。
fn plane_of<'a>(
    components: &'a HashMap<String, Component>,
    keys: &HashMap<u64, String>,
    tree: &str,
    sink: u64,
) -> Option<(&'a TreeData, bool)> {
    let Some(Component::Tree(t)) = components.get(tree) else {
        return None; // 无此树：调用方按「无此树」早退
    };
    match keys.get(&sink).and_then(|k| t.partitions.get(k)) {
        Some(part) => Some((part, true)),
        None => Some((&t.data, false)),
    }
}

/// 蓝本所在的数据面（种子没有观看者，按蓝本解析）。
fn blueprint_of<'a>(components: &'a HashMap<String, Component>, tree: &str) -> Option<&'a TreeData> {
    match components.get(tree) {
        Some(Component::Tree(t)) => Some(&t.data),
        _ => None,
    }
}

/// 数据面被换代时受影响的在线端（升序）：None = 读蓝本的端；Some(key) = 该 client_key 的端。
/// 其他端的数据没有变化，任何换代派生的重校验都不得触碰它们（R13 / R20）。
fn sinks_on_plane(
    components: &HashMap<String, Component>,
    states: &HashMap<u64, crate::app::ProjectionViewState>,
    keys: &HashMap<u64, String>,
    tree: &str,
    partition: Option<&str>,
) -> Vec<u64> {
    let mut sids: Vec<u64> = states
        .keys()
        .copied()
        .filter(|sid| match partition {
            Some(key) => keys.get(sid).map(String::as_str) == Some(key),
            None => matches!(plane_of(components, keys, tree, *sid), Some((_, false))),
        })
        .collect();
    sids.sort_unstable();
    sids
}

/// 空选：行号归零。resolve_selection 在空可见集上会保留原行号；行号非零的空选在数据恢复后
/// 会让「下移」原地不动，所以在这里归零（与迁移前数据更新路径的钳制一致）。
fn empty_selection() -> (Option<String>, usize) {
    (None, 0)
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
            BroadcastScope::All => self.sinks.keys().copied().collect(),
            BroadcastScope::ClientKey(key) => self
                .sink_client_keys
                .iter()
                .filter(|(sid, k)| {
                    k.as_str() == key.as_str() && self.sinks.contains_key(**sid)
                })
                .map(|(sid, _)| *sid)
                .collect(),
        };
        sids.sort_unstable();
        sids
    }

    /// 解析链（§3.2）。cur = 该端生效选中；seed = 进入 apply 时的蓝本种子值。
    /// 成员判定按数据面 plane，行号按该端的可见集 proj 解析（可见集随端的展开 / 搜索走）。
    fn resolve_chain(
        plane: &TreeData,
        proj: &TreeProjection,
        target: Target,
        cur: (Option<String>, usize),
        seed: Option<&str>,
    ) -> (Branch, (Option<String>, usize)) {
        let contains = |id: &str| plane.dataset.entity_map.contains_key(id);
        // 种子回退：种子为空（蓝本无种子）时取本端数据面的首项 —— 种子是蓝本里的 id，
        // 未必在该端的分区里，所以始终按本端数据面解析
        let seed_fallback = |cur_idx: usize| match seed {
            Some(s) => proj.resolve_selection(contains, s, cur_idx),
            None => (proj.first_visible(), 0),
        };
        match target {
            Target::Select(Some(id)) if plane.dataset.entity_map.contains_key(id) => {
                (Branch::Applied, proj.resolve_selection(contains, id, cur.1))
            }
            Target::Select(None) => (Branch::Applied, (None, cur.1)),
            _ => match cur.0.as_deref() {
                Some(id) if plane.dataset.entity_map.contains_key(id) => {
                    (Branch::Revalidated, proj.resolve_selection(contains, id, cur.1))
                }
                // 原本无选中的端：数据换代后仍无可选项 → 保持空选；有了可选项（端附着时数据面
                // 还是空的，分区 / 数据随后才到）→ 与「原无种子取首项」同一条规则：按种子在
                // 本端数据面解析，种子为空取首项
                None if !proj.visible_ids.is_empty() => {
                    (Branch::Seeded, seed_fallback(cur.1))
                }
                None => (Branch::Revalidated, (None, cur.1)),
                Some(_) => (Branch::Seeded, seed_fallback(cur.1)),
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
        if !matches!(self.components.get(tree), Some(Component::Tree(_))) {
            return result;
        }
        // 各端的交互面就位（尚未播种的端在此播种；正常流程里端创建时已播种）。
        for &sid in sids {
            self.ensure_projection_seeded(sid);
        }
        let Some(Component::Tree(t)) = self.components.get(tree) else {
            return result;
        };

        // ---- 解析阶段（全部只读）----
        let seed = t.selected_id.as_deref();
        let mut writes: Vec<SinkWrite> = Vec::new();
        for &sid in sids {
            let Some((plane, _)) = plane_of(
                &self.components,
                &self.sink_client_keys,
                tree,
                sid,
            ) else {
                continue;
            };
            let Some(proj) = self.tree_projection_of(sid, tree) else {
                continue;
            };
            let has_overlay = self
                .sinks
                .get(sid)
                .map_or(false, |p| p.tree_selected.contains_key(tree));
            // 【阶段 2-2】cur 就是本端自己的选中（端创建时已由种子播入覆盖层，seed_projection）。
            let cur = self.tree_selection_of(sid, tree);
            let no_visible = proj.visible_ids.is_empty();
            let (branch, (mut id, mut idx)) = Self::resolve_chain(&plane, proj, target, cur, seed);
            if no_visible {
                (id, idx) = empty_selection();
            }
            match branch {
                Branch::Applied => result.applied += 1,
                Branch::Revalidated => result.revalidated += 1,
                Branch::Seeded => result.seeded += 1,
            }
            // 保持分支刷新 idx（不可见选中按本端可见集重解析）；无覆盖层 = 未播种的端，不写。
            if branch != Branch::Revalidated || has_overlay {
                writes.push(SinkWrite { sink: sid, id, idx });
            }
        }

        // 种子实例：与各端走同一条解析链，回退源是种子自己的原值 ——
        // 目标失效而原值也失效时原位回退（数据更新后旧选中不复存在的情形）。
        let seed_write: Option<(Option<String>, usize)> = if !with_seed {
            None
        } else {
            let Some(plane) = blueprint_of(&self.components, tree) else {
                return result;
            };
            // 种子没有观看者：行号按规范视图（全折叠、无搜索）解析。
            let canonical = TreeProjection::canonical(&plane.dataset, &plane.root_tree);
            let cur = ((*t.selected_id).clone(), *t.selected_idx);
            let own = cur.0.clone();
            let no_visible = canonical.visible_ids.is_empty();
            let (_, value) = Self::resolve_chain(&plane, &canonical, target, cur, own.as_deref());
            Some(if no_visible {
                empty_selection()
            } else {
                value
            })
        };

        // ---- 落地阶段 ----
        let seed_written = seed_write.is_some();
        let permit = permit();
        let follow: Vec<u64> = writes.iter().map(|w| w.sink).collect();
        for w in writes {
            let Some(p) = self.sinks.get_mut(permit, w.sink) else {
                continue;
            };
            p.tree_selected.get_mut(permit).insert(tree.to_string(), w.id);
            p.tree_selected_idx.get_mut(permit).insert(tree.to_string(), w.idx);
        }
        if let Some((id, idx)) = seed_write {
            if let Some(Component::Tree(t)) = self.components.get_mut(tree) {
                *t.selected_id.get_mut(permit) = id;
                *t.selected_idx.get_mut(permit) = idx;
            }
        }

        // 派生步骤：选中 / 行号变了的端，让选中项留在视口内
        for sid in follow {
            self.follow_selection(sid, tree);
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
                self.ensure_projection_seeded(sink);
                let Some(p) = self.sinks.get_mut(permit(), sink) else {
                    return ApplyResult::default();
                };
                let cur = (*p.focused).clone();
                *p.focused.get_mut(permit()) = target.clone();
                Self::push_focus_history(p, permit(), cur.as_deref(), target.as_deref());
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
                    *self.focus.current.get_mut(permit()) = Focus::Component(target.clone());
                }
                let sids = self.sinks_in_scope(&scope);
                for sid in &sids {
                    let Some(p) = self.sinks.get_mut(permit(), *sid) else {
                        continue;
                    };
                    let cur = (*p.focused).clone();
                    *p.focused.get_mut(permit()) = Some(target.clone());
                    Self::push_focus_history(p, permit(), cur.as_deref(), Some(target.as_str()));
                }
                result.applied = sids.len();
                result.dirty.push(target);
                result
            }
            FocusIntent::Revalidate { scope } => {
                let mut result = ApplyResult::default();
                let sids = self.sinks_in_scope(&scope);
                for sid in sids {
                    let Some(name) = self
                        .sinks
                        .get(sid)
                        .and_then(|p| (*p.focused).clone())
                    else {
                        continue;
                    };
                    if self.focus_target_visible(&name) {
                        result.revalidated += 1;
                    } else {
                        let permit = permit();
                        if let Some(p) = self.sinks.get_mut(permit, sid) {
                            *p.focused.get_mut(permit) = None;
                        }
                        result.seeded += 1;
                        result.dirty.push(name);
                    }
                }
                result
            }
        }
    }

    /// 【D2】焦点轨迹的推进：本端「离开的生效焦点」入本端历史（与原 set_focus 同款：去重、
    /// 上限 10）。cur 为空或与 target 相同时不记。只在 Write / Broadcast 落地处调用；
    /// Revalidate 是结构变化后的重解析，不算用户移动，不记。
    fn push_focus_history(
        p: &mut ProjectionViewState,
        permit: WritePermit,
        cur: Option<&str>,
        target: Option<&str>,
    ) {
        let Some(old) = cur else { return };
        if target == Some(old) {
            return;
        }
        let h = p.focus_history.get_mut(permit);
        h.retain(|n| n != old);
        h.push(old.to_string());
        if h.len() > 10 {
            h.remove(0);
        }
    }

    /// 【D2】本端的焦点轨迹（只读）。未播种的端 = 空。
    pub fn focus_history_of(&self, sink: u64) -> &[String] {
        self.sinks
            .get(sink)
            .map(|p| p.focus_history.as_slice())
            .unwrap_or(&[])
    }

    /// 【D2】从本端轨迹里弹出最近一个（图层关闭时的恢复用）。未播种 / 轨迹为空 = None。
    pub fn pop_focus_history(&mut self, sink: u64) -> Option<String> {
        let permit = permit();
        self.sinks
            .get_mut(permit, sink)
            .and_then(|p| p.focus_history.get_mut(permit).pop())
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
        self.ensure_projection_seeded(sink);
        let permit = permit();
        let Some(p) = self.sinks.get_mut(permit, sink) else {
            return ApplyResult::default();
        };
        match axis {
            ScrollAxis::TreeV => {
                p.tree_v_scroll.get_mut(permit).insert(target.clone(), position);
            }
            ScrollAxis::ViewV => {
                p.view_scroll.get_mut(permit).insert(target.clone(), position);
            }
            ScrollAxis::TreeH => {
                p.tree_h_scroll.get_mut(permit).insert(target.clone(), position);
            }
            ScrollAxis::ViewH => {
                p.view_h_scroll.get_mut(permit).insert(target.clone(), position);
            }
        }
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec![target],
        }
    }

    // ================= 投影播种（阶段 2-1） =================

    /// 某端某树的数据面（该端 client_key 的分区当前代，否则蓝本当前代）。
    /// 导航 / 信号载荷 / 指标里读实体、父子关系一律经这里，按端直取（阶段 3-1）。
    pub fn tree_data_of(&self, sink: u64, tree: &str) -> Option<&TreeData> {
        plane_of(&self.components, &self.sink_client_keys, tree, sink).map(|(d, _)| d)
    }

    /// 同上，但交出一代的 Rc 克隆（引用计数 +1，零拷贝）：调用方随后还要可变借用 components
    /// 的场合（渲染路径）用它，不把引擎的不可变借用压在后面。
    pub fn tree_generation_of(&self, sink: u64, tree: &str) -> Option<std::rc::Rc<TreeData>> {
        let Some(Component::Tree(t)) = self.components.get(tree) else {
            return None;
        };
        let generation = match self.sink_client_keys.get(&sink).and_then(|k| t.partitions.get(k)) {
            Some(part) => part,
            None => &t.data,
        };
        Some(std::rc::Rc::clone(generation))
    }

    /// 某端某树的交互面投影（只读）。端尚未播种 → None（读取无副作用，不建条目）。
    pub fn tree_projection_of(&self, sink: u64, tree: &str) -> Option<&TreeProjection> {
        self.sinks.get(sink)?.trees.get(tree)
    }

    /// sink 端某树的投影（端尚未播种 = 空投影，不建条目）。渲染器需要完整投影
    /// （展开标记 / 搜索高亮 / 深度）时读这里。
    pub fn tree_projection_or_empty(&self, sink: u64, tree: &str) -> &TreeProjection {
        static EMPTY: std::sync::OnceLock<TreeProjection> = std::sync::OnceLock::new();
        self.tree_projection_of(sink, tree)
            .unwrap_or_else(|| EMPTY.get_or_init(TreeProjection::default))
    }

    /// sink 端某树的可见 id（端尚未播种 = 空集）。导航 / 点击映射 / 滚动重算 / 指标统一读这里。
    pub fn visible_ids_of(&self, sink: u64, tree: &str) -> &[String] {
        &self.tree_projection_or_empty(sink, tree).visible_ids
    }

    /// 【阶段 2】投影播种（seed 权威）：端就位时给它一份完整的交互面初值，此后读取零合并
    /// （I2：本端投影里有的就是本端的值，没有的就是零值，不回退任何别的来源）。
    /// 种子来源分三类：
    /// * 蓝本种子（operator 的全局意图，R8）：焦点 = 全局焦点 focus.current；
    ///   选中 = 蓝本种子 id 在本端数据面上的解析值（种子为空 → 本端数据面首项）；
    /// * 主屏（sink 0）的当前值：树的展开态（设计文档 E4「展开克隆 = 数据播种，保持」在
    ///   投影模型下的形态；sink 0 自己从全折叠开始）、视图内容槽（P10：新接入端立即看到
    ///   前台已加载内容）；
    /// * 零值：四条滚动轴（每个组件一条记录）、搜索词（R16：瞬态输入，不是种子值）。
    /// 可见集按该端此刻的数据面（分区或蓝本）重建。
    pub fn seed_projection(&mut self, sink: u64) {
        let from_zero = if sink == 0 {
            None
        } else {
            self.sinks.get(0).map(|p| {
                (
                    p.trees.clone(),
                    p.view_data
                        .iter()
                        .map(|(n, s)| (n.clone(), s.seed_clone()))
                        .collect::<HashMap<_, _>>(),
                )
            })
        };
        let global_focus = match &*self.focus.current {
            Focus::Component(n) => Some(n.clone()),
            Focus::None => None,
        };
        // 【D2】焦点轨迹随端播种：新端复制 sink 0 的轨迹（它隐含跟随过的 operator 焦点序列）
        let history_seed = if sink == 0 {
            Vec::new()
        } else {
            self.sinks
                .get(0)
                .map(|p| p.focus_history.to_vec())
                .unwrap_or_default()
        };
        let mut trees = HashMap::new();
        let mut selected = HashMap::new();
        let mut selected_idx = HashMap::new();
        let mut scroll = Vec::new(); // (组件名, 是否树组件)
        let mut view_slots = HashMap::new();
        for (name, comp) in &self.components {
            match comp {
                Component::Tree(t) => {
                    let Some((plane, _)) = plane_of(
                        &self.components,
                        &self.sink_client_keys,
                        name,
                        sink,
                    ) else {
                        continue;
                    };
                    let mut proj = TreeProjection::default();
                    if let Some((src, _)) = from_zero.as_ref() {
                        if let Some(src) = src.get(name) {
                            proj.expanded_ids = src.expanded_ids.clone();
                        }
                    }
                    proj.rebuild(&plane.dataset, &plane.root_tree, &t.search_scope);
                    // 选中种子按本端数据面解析：可见则 idx 跟到所在行，不可见（折叠）则 idx 原地（种子行号）
                    let contains = |id: &str| plane.dataset.entity_map.contains_key(id);
                    let (id, idx) = match &*t.selected_id {
                        Some(id) => proj.resolve_selection(contains, id, *t.selected_idx),
                        None => (proj.first_visible(), 0),
                    };
                    selected.insert(name.clone(), id);
                    selected_idx.insert(name.clone(), idx);
                    scroll.push((name.clone(), true));
                    trees.insert(name.clone(), proj);
                }
                Component::View(v) => {
                    scroll.push((name.clone(), false));
                    // 每个视图在本端都有一个槽（sink 0 空槽；其他端随后复制 sink 0 的内容）。
                    // tab_width 取自配置（渲染读槽，此前槽里恒为 8、与配置脱节）。
                    let mut slot = crate::app::view::ViewSlot::default();
                    slot.tab_width = v.tab_width;
                    view_slots.insert(name.clone(), slot);
                }
                _ => {}
            }
        }
        let permit = permit();
        let p = self.sinks.seed_blank(permit, sink);
        *p.trees.get_mut(permit) = trees;
        *p.focused.get_mut(permit) = global_focus;
        *p.focus_history.get_mut(permit) = history_seed;
        *p.tree_selected.get_mut(permit) = selected;
        *p.tree_selected_idx.get_mut(permit) = selected_idx;
        for (name, is_tree) in scroll {
            if is_tree {
                p.tree_v_scroll.get_mut(permit).insert(name.clone(), 0);
                p.tree_h_scroll.get_mut(permit).insert(name.clone(), 0);
            } else {
                p.view_scroll.get_mut(permit).insert(name.clone(), 0);
                p.view_h_scroll.get_mut(permit).insert(name.clone(), 0);
            }
        }
        // 视图槽：sink 0 每个视图一个空槽；其他端在此基础上覆盖 sink 0 当前的槽
        // （内容 clone 一次；tab_width 仍以配置为准）
        p.view_data = view_slots;
        if let Some((_, slots)) = from_zero {
            for (name, slot) in p.view_data.iter_mut() {
                if let Some(src) = slots.get(name) {
                    *slot = src.seed_clone();
                    slot.tab_width = self
                        .components
                        .get(name)
                        .and_then(|c| match c {
                            Component::View(v) => Some(v.tab_width),
                            _ => None,
                        })
                        .unwrap_or(slot.tab_width);
                }
            }
        }
    }

    /// 端就位（幂等）：尚未播种则播种。正常流程里端在创建时（Engine::new / 首个 pass 起点）
    /// 播种；写路径与读取器也经它兜底，保证任何端在被写到时交互面完整。
    pub fn ensure_projection_seeded(&mut self, sink: u64) {
        if !self.sinks.contains_key(sink) {
            self.seed_projection(sink);
        }
    }

    /// 端的数据面切换后（HELLO 登记身份而该 client_key 已有分区）：保留本端的展开态与搜索词，
    /// 只按新数据面重建可见集。未播种的端无操作。
    pub fn rebuild_tree_projections(&mut self, sink: u64) {
        let permit = permit();
        let Some(mut trees) = self
            .sinks
            .get_mut(permit, sink)
            .map(|p| std::mem::take(p.trees.get_mut(permit)))
        else {
            return;
        };
        for (name, proj) in trees.iter_mut() {
            if let Some(Component::Tree(t)) = self.components.get(name) {
                let Some((plane, _)) = plane_of(
                    &self.components,
                    &self.sink_client_keys,
                    name,
                    sink,
                ) else {
                    continue;
                };
                proj.rebuild(&plane.dataset, &plane.root_tree, &t.search_scope);
            }
        }
        if let Some(p) = self.sinks.get_mut(permit, sink) {
            *p.trees.get_mut(permit) = trees;
        }
    }

    /// 蓝本种子的初始化（Engine::new 末尾调用；构造期唯一一次值域写入）：
    /// 全局焦点 = 首棵树（配置顺序）；每棵树的选中种子 = 规范视图首项，即第一个根节点。
    pub(in crate::app) fn init_seeds(&mut self, first_tree: Option<&str>) {
        let permit = permit();
        *self.focus.current.get_mut(permit) = match first_tree {
            Some(n) => Focus::Component(n.to_string()),
            None => Focus::None,
        };
        for comp in self.components.values_mut() {
            if let Component::Tree(t) = comp {
                let first = t.data.root_tree.first().map(|n| n.entity.id.clone());
                *t.selected_id.get_mut(permit) = first;
                *t.selected_idx.get_mut(permit) = 0;
            }
        }
    }

    // ================= 派生步骤：选中跟随滚动 =================
    // 【I3 / C14】「选中项必须在视口内」是选中值域的派生规则，不是渲染的工作：选中（或它所在的
    // 可见集）变化的每一次 apply 都在这里重算该端 Tree 的竖向滚动。此前它是主循环渲染前的
    // 全体重算（recalc_all_tree_scrolls）加事件路径的事后补算 —— 渲染路径写交互态，正是 C14。
    // 视口高度取本端记录的布局矩形（update_view_rects 每帧维护）；尚无记录（端还没经历过
    // 一次布局）时不做，首次布局后由 update_view_rects 补做一次。

    fn follow_selection(&mut self, sink: u64, tree: &str) {
        let permit = permit();
        let Some(p) = self.sinks.get_mut(permit, sink) else {
            return;
        };
        let Some(&(_, height)) = p.view_rect.get(tree) else {
            return;
        };
        let (sel_idx, visible_len, old) = {
            let sel_idx = p.tree_selected_idx.get(tree).copied().unwrap_or(0);
            let visible_len = p.trees.get(tree).map(|t| t.visible_ids.len()).unwrap_or(0);
            let old = p.tree_v_scroll.get(tree).copied().unwrap_or(0);
            (sel_idx, visible_len, old)
        };
        let new = crate::ui::calc_scroll_offset(sel_idx, visible_len, height as usize, old);
        if new != old {
            p.tree_v_scroll.get_mut(permit).insert(tree.to_string(), new);
        }
    }

    /// 布局步骤的入口：sink 端某 Tree 的视口高度变化后（首次布局 / resize）补做一次跟随。
    pub fn follow_selection_after_layout(&mut self, sink: u64, tree: &str) {
        self.follow_selection(sink, tree);
    }

    // ================= 事务内部步骤：滚动整批归零 / 钳制 =================
    // 设计文档 §3.4：滚动值域只有 Write；内容变更后的整批归零与布局钳制不是「某个端的意图」，
    // 是事务 / 布局的内部步骤，所以放在代数文件里、不经 Intent，但同样只在这里写滚动槽。

    /// 内容变更后仅 sink 端该 View 的两条滚动轴归零。
    pub fn reset_view_scroll(&mut self, sink: u64, name: &str) {
        let permit = permit();
        if let Some(p) = self.sinks.get_mut(permit, sink) {
            p.view_scroll.get_mut(permit).insert(name.to_string(), 0);
            p.view_h_scroll.get_mut(permit).insert(name.to_string(), 0);
        }
    }

    /// operator 面全局内容写入后，所有端该 View 的两条滚动轴归零。
    pub fn reset_view_scroll_all(&mut self, name: &str) {
        let permit = permit();
        for p in self.sinks.values_mut(permit) {
            p.view_scroll.get_mut(permit).insert(name.to_string(), 0);
            p.view_h_scroll.get_mut(permit).insert(name.to_string(), 0);
        }
    }

    /// 布局钳制：sink 端该 View 的竖向滚动不超过 max_off。
    pub fn clamp_view_scroll(&mut self, sink: u64, name: &str, max_off: usize) {
        let permit = permit();
        if let Some(p) = self.sinks.get_mut(permit, sink) {
            let cur = p.view_scroll.get(name).copied().unwrap_or(0);
            if cur > max_off {
                p.view_scroll.get_mut(permit).insert(name.to_string(), max_off);
            }
        }
    }

    // ================= 展开值域 =================

    /// 展开值域的写入入口。
    pub fn apply_expand(&mut self, intent: ExpandIntent) -> ApplyResult {
        match intent {
            ExpandIntent::Write { sink, tree, id } => {
                if !matches!(self.components.get(&tree), Some(Component::Tree(_))) {
                    return ApplyResult::default();
                }
                self.ensure_projection_seeded(sink);
                let Some(Component::Tree(t)) = self.components.get(&tree) else {
                    unreachable!("上方已确认是 Tree")
                };
                let Some((plane, _)) = plane_of(&self.components, &self.sink_client_keys, &tree, sink) else {
                    unreachable!("上方已确认是 Tree")
                };
                let scope = t.search_scope.clone();
                let toggled = match self
                    .sinks
                    .get_mut(permit(), sink)
                    .and_then(|p| p.trees.get_mut(permit()).get_mut(&tree))
                {
                    Some(proj) => {
                        // 能否展开按该端的数据面判定（分区里没有子节点的 id = 无操作）
                        let toggled = proj.toggle_expanded(&plane.root_tree, &id);
                        if toggled {
                            proj.rebuild(&plane.dataset, &plane.root_tree, &scope);
                        }
                        toggled
                    }
                    None => false,
                };
                if toggled {
                    // 可见集变了，行号随之移动：选中项留在视口内
                    self.follow_selection(sink, &tree);
                }
                ApplyResult {
                    applied: usize::from(toggled),
                    dirty: if toggled { vec![tree] } else { Vec::new() },
                    ..Default::default()
                }
            }
            ExpandIntent::Revalidate { tree, partition } => {
                let mut result = ApplyResult::default();
                let sids = sinks_on_plane(
                    &self.components,
                    self.sinks.map(),
                    &self.sink_client_keys,
                    &tree,
                    partition.as_deref(),
                );
                if sids.is_empty() {
                    return result;
                }
                let Some(Component::Tree(t)) = self.components.get(&tree) else {
                    return result;
                };
                let scope = t.search_scope.clone();
                for sid in sids {
                    let Some((plane, _)) = plane_of(&self.components, &self.sink_client_keys, &tree, sid) else {
                        continue;
                    };
                    let Some(proj) = self
                        .sinks
                        .get_mut(permit(), sid)
                        .and_then(|p| p.trees.get_mut(permit()).get_mut(&tree))
                    else {
                        continue;
                    };
                    if proj.retain_existing_expanded(&plane.dataset) {
                        result.applied += 1;
                    } else {
                        result.revalidated += 1;
                    }
                    // 数据换代了，可见集无论如何都要重建
                    proj.rebuild(&plane.dataset, &plane.root_tree, &scope);
                }
                result.dirty.push(tree);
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
        if !matches!(self.components.get(&tree), Some(Component::Tree(_))) {
            return ApplyResult::default();
        }
        self.ensure_projection_seeded(sink);
        let Some(Component::Tree(t)) = self.components.get(&tree) else {
            unreachable!("上方已确认是 Tree")
        };
        let Some((plane, _)) = plane_of(&self.components, &self.sink_client_keys, &tree, sink) else {
            unreachable!("上方已确认是 Tree")
        };
        let scope = t.search_scope.clone();
        let outcome = self
            .sinks
            .get_mut(permit(), sink)
            .and_then(|p| p.trees.get_mut(permit()).get_mut(&tree))
            .map(|proj| {
                let changed = proj.search_query != query;
                proj.search_query = query;
                proj.rebuild(&plane.dataset, &plane.root_tree, &scope);
                (changed, proj.first_visible())
            });
        let Some((changed, first)) = outcome else {
            return ApplyResult::default();
        };
        let mut result = ApplyResult::default();
        if changed {
            // 可见集变了：先让原选中留在视口内（随后的派生选中写入会再跟随一次）
            self.follow_selection(sink, &tree);
            // 搜索引起的选中调整（派生步骤）：落到重建后可见集的首项；无可见项 = 显式空选。
            // applied 只计搜索词这一次写入；派生的选中写入不并入计数（同一棵树，已在 dirty 里）。
            result.applied = 1;
            result.dirty.push(tree.clone());
            let _ = self.apply_selection(SelectionIntent::Write {
                sink,
                tree,
                id: first,
            });
        }
        result
    }

    /// 数据换代的派生步骤，只在事务 apply_data_update 内部调用：读被换代那个数据面的各端，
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
        let sids = sinks_on_plane(
            &self.components,
            self.sinks.map(),
            &self.sink_client_keys,
            tree,
            partition,
        );
        let Some(Component::Tree(t)) = self.components.get(tree) else {
            return result;
        };
        let scope = t.search_scope.clone();
        for sid in sids {
            let Some((plane, _)) = plane_of(
                &self.components,
                &self.sink_client_keys,
                tree,
                sid,
            ) else {
                continue;
            };
            let Some(proj) = self
                .sinks
                .get_mut(permit(), sid)
                .and_then(|p| p.trees.get_mut(permit()).get_mut(tree))
            else {
                continue;
            };
            proj.search_query = None;
            proj.rebuild(&plane.dataset, &plane.root_tree, &scope);
            result.dirty.push(tree.to_string());
        }
        result
    }
}
