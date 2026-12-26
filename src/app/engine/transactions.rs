// src/app/engine/transactions.rs
// ============================================================================
// 【设计文档 v1.2.2 §3.3 / 附录 C】事务层：四原语的固定编排（阶段 1 形态）
// ----------------------------------------------------------------------------
// 事务是编排函数，不进 intent enum；原语层保持四变体正交（write.rs）。
// handle_ipc_update 只做分发（R5）：
//   全局树帧   → 复合数据帧事务（换代 → Broadcast(select, All) → 标题）
//   分区树帧   → apply_data_update(partition) → 标题 → Broadcast(select, ClientKey)
//   View / 状态栏帧 → 直写（R1：单权威 + 单实例，不设 Intent）
//   @select    → operator_select（Broadcast，作用域由 --sink 决定）
//
// apply_data_update（附录 C）的固定次序，单 handler 栈，flush 后才渲染：
//   1. 换代：蓝本或分区换入新数据；展开态在新数据里剔除已不存在的 id（E2 / E3）
//   2. 种子重解析（仅蓝本换代）：Seed —— 旧种子有效则保持，否则原位回退，
//      原无种子则取首项（附录 B 的 S17 / S18 / S20）
//   3. 逐端保持性重校验：Revalidate（S22–S24），各端按自身数据面解析
// 阶段 3（代际化）落地后，第 1 步改为换入 Rc<TreeData> 新代，本文件的编排次序不变。
//
// 【与迁移前的差异（均为设计文档的目标态）】
//   * 全局 meta.select 不再强制写进带分区的端：目标不在其分区时该端保持自己的选中（§3.2）。
//   * 全局数据更新重校验带分区的端时按其分区解析。原实现按蓝本解析，会把这类端的
//     选中改成一个其分区里不存在的 id。
//   * meta.select 的目标失效时，各端保持自己的选中。原实现把光标移到原来的行位置。
//   * 不带 --sink 的 @select 写全部端与蓝本种子。原实现只写「当前活动端」。
//
// 【刷新副作用】值写入只经 apply_*；依赖选中的 View 刷新与 select / reload 信号属于
// 读取侧，沿用原实现的调用点、次序与参数。分区作用域的刷新仍要把渲染游标
// （sinks.active）依次指到各端 —— 这是 pass 之外的读取，不是 write 路径；阶段 2
// 「单源读取」落地后改为按端读取。
//
// 【标题】meta.title 与 @title 目前直写全局 title_override（原行为）。设计文档对标题
// 的存储归属（全局单槽，还是按端）尚待裁定，裁定前不引入 TitleIntent。
// ============================================================================

use crate::app::engine::write::{ApplyResult, BroadcastScope, ExpandIntent, SelectionIntent};
use crate::app::{Component, Engine, VOID_SINK};
use crate::ipc::FrameMeta;
use crate::protocol::Dataset;

impl Engine {
    // ================= 薄分发器（R5） =================

    /// IPC 入口：只按目标类型与作用域分发。
    /// meta 以极简键值对串随帧携带（sink=…|select=…|title=…，解析在 ipc::read_frame）。
    pub fn handle_ipc_update(
        &mut self,
        target: &str,
        data: &str,
        meta: &FrameMeta,
        term_width: u16,
        term_height: u16,
    ) {
        let sink = meta.sink_or_empty();
        if self.handle_system_command(target, meta, term_width, term_height) {
            return;
        }
        match self.components.get(target) {
            Some(Component::Tree(_)) => {
                if sink.is_empty() {
                    self.apply_global_tree_frame(target, data, meta, term_width, term_height);
                } else {
                    self.apply_partition_tree_frame(
                        target,
                        sink,
                        data,
                        meta,
                        term_width,
                        term_height,
                    );
                }
            }
            Some(Component::View(_)) => self.apply_view_frame(target, data, meta),
            Some(Component::StatusBar(_)) => self.apply_status_bar_frame(target, data),
            _ => {}
        }
    }

    // ================= 数据更新事务 =================

    /// 数据更新事务（设计文档 §3.3 的 apply_data_update，阶段 1 形态）。
    /// partition：None = 蓝本换代；Some(key) = 该 client_key 的分区换代。
    /// 返回 None = 数据无法解析，什么都没有应用。
    pub(in crate::app) fn apply_data_update(
        &mut self,
        tree: &str,
        data: &str,
        partition: Option<&str>,
    ) -> Option<ApplyResult> {
        // 事务在 pass 之外运行，TreeState 此时必须装着蓝本：先归位任何逃逸路径留下的水合。
        self.stash_tree_partitions();

        let dataset = self.parse_tree_data(tree, data)?;
        match partition {
            None => self.swap_blueprint(tree, dataset),
            Some(key) => self.swap_partition(tree, key, dataset),
        }

        let mut result = ApplyResult::default();
        if partition.is_none() {
            // 种子重解析（S17 / S18 / S20）：旧种子有效则保持，否则原位回退；
            // 原无种子（例如启动时数据为空）则取新数据的首项。
            let target = match self.components.get(tree) {
                Some(Component::Tree(t)) => t
                    .selected_id
                    .clone()
                    .or_else(|| t.visible_ids.first().cloned()),
                _ => None,
            };
            result.merge(self.apply_selection(SelectionIntent::Seed {
                tree: tree.to_string(),
                target,
            }));
        }
        // 逐端保持性重校验（S22，R13）：只处理解析时依据「被换代的那个数据面」的端。
        // 蓝本换代 → 全部端（分区端按各自分区解析，数据没有变化的端保持原值）；
        // 分区换代 → 只有该 client_key 的在线端，作用域外的端零触碰。
        let scope = match partition {
            None => BroadcastScope::All,
            Some(key) => BroadcastScope::ClientKey(key.to_string()),
        };
        result.merge(self.apply_selection(SelectionIntent::Revalidate {
            tree: tree.to_string(),
            scope,
        }));
        Some(result)
    }

    /// 解析一帧树数据。relations 规则与原实现相同：配置了 relations_path 则重读，
    /// 否则沿用现有 relations。
    fn parse_tree_data(&self, tree: &str, data: &str) -> Option<Dataset> {
        let t = match self.components.get(tree) {
            Some(Component::Tree(t)) => t,
            _ => return None,
        };
        let mut dataset =
            crate::protocol::parse_entities(std::io::Cursor::new(data.to_string())).ok()?;
        dataset.relations = if let Some(p) = &t.relations_path {
            crate::protocol::parse_relations(Some(p)).unwrap_or_default()
        } else {
            t.dataset.relations.clone()
        };
        dataset.child_index = crate::protocol::build_child_index(&dataset.relations);
        Some(dataset)
    }

    /// 蓝本换代（第 1 步）：数据面换入新数据；展开态重校验（E2）与清搜索经动词代数
    /// 的入口落地，重建可见集。选中字段不动，由随后的 Seed 重解析。
    fn swap_blueprint(&mut self, tree: &str, dataset: Dataset) {
        let Some(Component::Tree(t)) = self.components.get_mut(tree) else {
            return;
        };
        t.dataset = dataset;
        t.root_tree = crate::tree::build_tree(&t.dataset);
        self.apply_expand(ExpandIntent::Revalidate {
            tree: tree.to_string(),
            partition: None,
        });
        self.clear_search_after_data_update(tree, None);
    }

    /// 分区换代（第 1 步）：首次写入时以当前蓝本播种（数据 + 展开态克隆），
    /// 此后整体替换该分区的数据面；展开态重校验（E3）与清搜索经动词代数的入口落地。
    /// 全局数据面不动。
    fn swap_partition(&mut self, tree: &str, key: &str, dataset: Dataset) {
        let Some(Component::Tree(t)) = self.components.get_mut(tree) else {
            return;
        };
        if !t.sink_partitions.contains_key(key) {
            let seed = t.seed_partition();
            t.sink_partitions.insert(key.to_string(), seed);
        }
        let part = t.sink_partitions.get_mut(key).expect("分区条目刚插入");
        part.dataset = dataset;
        part.root_tree = crate::tree::build_tree(&part.dataset);
        self.apply_expand(ExpandIntent::Revalidate {
            tree: tree.to_string(),
            partition: Some(key.to_string()),
        });
        self.clear_search_after_data_update(tree, Some(key));
    }

    /// 【W1】operator 点名的 client_key 此刻没有在线端（--sink 拼写错误，或该端不在线）。
    fn warn_if_no_online_sink(&mut self, key: &str, what: &str) {
        if self
            .sinks_in_scope(&BroadcastScope::ClientKey(key.to_string()))
            .is_empty()
        {
            self.warn_operator(&format!(
                "{what}，但 client_key {key} 没有在线端（--sink 是否拼错？）"
            ));
        }
    }

    /// 标题直写（T1 / T2 / T3 共用）：全局单槽 title_override。
    pub(in crate::app) fn set_tree_title(&mut self, tree: &str, title: &str) {
        if let Some(Component::Tree(t)) = self.components.get_mut(tree) {
            t.title_override = Some(title.to_string());
        }
    }

    // ================= 树帧 =================

    /// 复合数据帧事务（附录 C）的值写入部分：换代 → Broadcast(select, All) → 标题。
    /// 返回 None = 数据无法解析，整帧丢弃，meta 也不半应用。
    pub(in crate::app) fn apply_composite_frame(
        &mut self,
        tree: &str,
        data: &str,
        meta: &FrameMeta,
    ) -> Option<ApplyResult> {
        let mut result = self.apply_data_update(tree, data, None)?;
        if let Some(sel) = &meta.select {
            result.merge(self.apply_selection(SelectionIntent::Broadcast {
                tree: tree.to_string(),
                target: Some(sel.clone()),
                scope: BroadcastScope::All,
            }));
        }
        if let Some(title) = &meta.title {
            self.set_tree_title(tree, title);
        }
        Some(result)
    }

    /// 全局树帧：复合数据帧事务 + 刷新副作用。
    fn apply_global_tree_frame(
        &mut self,
        tree: &str,
        data: &str,
        meta: &FrameMeta,
        term_width: u16,
        term_height: u16,
    ) {
        if self.apply_composite_frame(tree, data, meta).is_some() {
            self.broadcast_selection_changed(self.sinks.active, tree, term_width, term_height);
            // IPC 单帧原子更新是明确意图，绕过 200ms 节流强制发出 select 信号
            // 【I8】全局帧由 operator 触发，没有事件来源：信号脚本不拿到任何端的身份
            self.emit_select_if_changed(VOID_SINK, term_width, term_height, true);
            // 数据刷新后触发 reload 信号：脚本可据完整选中载荷刷新依赖该树的预览或状态
            self.emit(VOID_SINK, "reload", term_width, term_height, false);
        }
        self.mark_dirty(tree);
    }

    /// 分区树帧（`stree update <Tree> --sink <client_key>`）：分区换代 → 标题 →
    /// 定向广播 meta.select → 逐端刷新。全局数据面与蓝本种子不动。
    fn apply_partition_tree_frame(
        &mut self,
        tree: &str,
        key: &str,
        data: &str,
        meta: &FrameMeta,
        term_width: u16,
        term_height: u16,
    ) {
        if let Some(mut result) = self.apply_data_update(tree, data, Some(key)) {
            // 【W1】点名了一个没有在线端的 client_key：数据照常写入（分区跨重连存活），
            // 但要有警告 —— 此前 --sink 拼错只会静默播种一个没人读取的分区。
            self.warn_if_no_online_sink(key, &format!("{tree} 的分区数据已写入"));
            if let Some(title) = &meta.title {
                self.set_tree_title(tree, title);
            }
            if let Some(sel) = &meta.select {
                result.merge(self.apply_selection(SelectionIntent::Broadcast {
                    tree: tree.to_string(),
                    target: Some(sel.clone()),
                    scope: BroadcastScope::ClientKey(key.to_string()),
                }));
            }
            self.refresh_partition_sinks(tree, key, true, true, term_width, term_height);
        }
        self.mark_dirty(tree);
    }

    // ================= operator 的选中意图 =================

    /// operator 的选中意图（`@select`、启动参数 `--select`）：按作用域广播，
    /// 各端按自身数据面解析；不带 --sink 时同时更新蓝本种子。
    pub fn operator_select(
        &mut self,
        tree: &str,
        id: &str,
        scope: BroadcastScope,
        term_width: u16,
        term_height: u16,
    ) {
        self.last_error = None;
        self.apply_selection(SelectionIntent::Broadcast {
            tree: tree.to_string(),
            target: Some(id.to_string()),
            scope: scope.clone(),
        });
        if let BroadcastScope::ClientKey(key) = &scope {
            // 【W1】作用域内没有在线端：无人观看，选中无处落，也不挂起刷新（原行为），
            // 并发出警告。
            if self
                .sinks_in_scope(&BroadcastScope::ClientKey(key.clone()))
                .is_empty()
            {
                self.warn_operator(&format!(
                    "@select：client_key {key} 没有在线端（--sink 是否拼错？）"
                ));
                return;
            }
            self.refresh_partition_sinks(tree, key, false, false, term_width, term_height);
        }
        self.mark_dirty(tree);
        self.pending_selection_changed = Some(tree.to_string());
    }

    /// 分区作用域写入后的逐端刷新：把渲染游标依次指到该 client_key 的每个端，
    /// 换入其分区 → 刷新依赖选中的 View → 发 select / reload 信号 → 换回。
    /// 游标与按键来源端在前后做快照 / 恢复，@update 在 pass 之外处理的约束不变。
    fn refresh_partition_sinks(
        &mut self,
        tree: &str,
        key: &str,
        force_select: bool,
        reload: bool,
        term_width: u16,
        term_height: u16,
    ) {
        let sids: Vec<u64> = self
            .sink_client_keys
            .iter()
            .filter(|(_, k)| k.as_str() == key)
            .map(|(sid, _)| *sid)
            .collect();
        let saved_active = self.sinks.active;
        for sid in sids {
            // sinks.active 是水合游标（该端的分区换入 TreeState）；信号的身份按 sid 显式传入
            self.sinks.active = sid;
            self.hydrate_tree_partitions();
            self.broadcast_selection_changed(self.sinks.active, tree, term_width, term_height);
            self.emit_select_if_changed(sid, term_width, term_height, force_select);
            if reload {
                self.emit(sid, "reload", term_width, term_height, false);
            }
            self.stash_tree_partitions();
        }
        self.sinks.active = saved_active;
    }

    // ================= View / 状态栏帧（直写） =================

    /// View 帧（D3）：meta.pixels 存在且 base64 解出足够字节 → 像素帧；否则纯文本。
    /// 解码失败不静默画烂：回退 Text（producer 配错时看得见乱码而不是黑屏）。
    /// @update 属 operator 面：写所有端的槽（原共享内容全局生效语义保持）。
    fn apply_view_frame(&mut self, target: &str, data: &str, meta: &FrameMeta) {
        if !matches!(self.components.get(target), Some(Component::View(_))) {
            return;
        }
        let decoded = meta.pixels_dims().and_then(|(w, h)| {
            crate::ipc::b64_decode(data).and_then(|rgba| {
                if rgba.len() >= w as usize * h as usize * 4 {
                    Some(crate::app::view::ViewContent::Pixels { w, h, rgba })
                } else {
                    None
                }
            })
        });
        let sids: Vec<u64> = self.sinks.states.keys().cloned().collect();
        for sid in sids {
            let slot = self
                .sinks
                .states
                .entry(sid)
                .or_default()
                .view_data
                .entry(target.to_string())
                .or_default();
            slot.content = decoded
                .clone()
                .unwrap_or_else(|| crate::app::view::ViewContent::Text(data.to_string()));
            slot.cached_entity_id = None;
            slot.is_loading = false;
        }
        // 流式更新 (stream=1) 绝不清零滚动，否则 30fps 推送会让视图永远锁在顶部。
        // 一次性更新保持旧语义：新内容来了，旧滚动位置无意义，全部归零。
        if meta.stream.as_deref() != Some("1") {
            self.reset_view_scroll_all(target);
        }
        self.mark_dirty(target);
    }

    /// 状态栏帧（D4）：消息直写，3 秒后过期。
    fn apply_status_bar_frame(&mut self, target: &str, data: &str) {
        let Some(Component::StatusBar(s)) = self.components.get_mut(target) else {
            return;
        };
        s.message = Some(data.to_string());
        s.message_expire = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        self.mark_dirty(target);
    }
}
