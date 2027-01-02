// src/app/engine/lifecycle.rs
// ============================================================================
// 【Phase 1 解耦】异步管线与引擎生命周期（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 职责边界：Engine 的三条异步通道（async_reload / async_exec / async_view）
// 的消费收口、状态栏临时消息生命周期、以及 initialize_if_needed 这个
// "首帧只跑一次"的闸门。main.rs 的前台循环与 daemon 循环都只调这里，
// 不再各写一份 drain 逻辑（这正是当初收口的动机，注释保留）。
//
// 两个易碎点（搬运时逐字保留，勿改）：
//   * process_async_view_updates 的"过期结果丢弃"靠 cached_entity_id 比对；
//     归零的是"发起端 sid"的滚动而不是 active_sink（【fix】注释是竞态修复记录）。
//   * drain_async_channels 的 async_exec 分支 = trigger_reload + 清全端缓存 +
//     按本端生效焦点重广播 —— P11 起静默脚本不再发完成通知，这条链只剩
//     显式 async_exec_tx 发送方在用，语义保持原样等待后续审计。
// ============================================================================

use crate::app::view::GraphicProto;
use crate::app::{Component, Engine, VOID_SINK};
use crate::log_warn;

impl Engine {
    /// 统一消费异步通道，收口 main.rs 的零散逻辑。
    /// 【阶段 2-2】sink = 这轮刷新为哪个端而做（async_exec 完成没有事件来源：前台传本地端，
    /// daemon 共享段传 VOID_SINK —— 与初始化信号同口径的 I8）。
    pub fn drain_async_channels(&mut self, sink: u64, columns: u16, rows: u16) {
        // 1. 接收异步重载数据
        while let Ok((tree_name, result)) = self.async_reload_rx.try_recv() {
            match result {
                Ok(stdout) => {
                    // 【P12b】reload 结果只落全局数据面（分层原则：reload 不碰分区，
                    // 分区由脚本推送自愈）—— sink 传空串走全局路径
                    self.handle_ipc_update(
                        &tree_name,
                        &stdout,
                        &crate::ipc::FrameMeta::default(),
                        columns,
                        rows,
                    );
                }
                Err(e) => {
                    self.last_error = Some(format!("Reload failed for {}: {}", tree_name, e));
                }
            }
        }

        // 2. 接收后台静默脚本执行完毕的信号，触发全局刷新
        while let Ok(()) = self.async_exec_rx.try_recv() {
            // 1. 重新加载 Tree 数据源
            self.trigger_reload();
            // 2. 清空 View 缓存
            // 【P10】缓存清所有端槽（operator 面全局刷新语义保持）
            for slots in self.sinks.each_content_mut() {
                for slot in slots.values_mut() {
                    slot.cached_entity_id = None;
                }
            }
            // 3. 刷新 View 内容
            // 读 sink 端生效焦点：静默脚本完成后的刷新落到该端聚焦的树
            if let Some(tree_name) = self.focused_view_of(sink) {
                self.broadcast_selection_changed(sink, &tree_name, columns, rows);
            }
            self.mark_all_dirty();
        }
    }

    /// operator 侧的警告（I9 / W1）：写日志（daemon 的标准错误即日志流），
    /// 并在状态栏提示 3 秒。布局里没有状态栏时只有日志。
    pub fn warn_operator(&mut self, msg: &str) {
        log_warn!("{}", msg);
        self.set_status_notice(&format!("WARN: {msg}"));
    }

    /// 状态栏临时提示（3 秒过期，复用 @message 系统命令的展示通道）。
    /// daemon 下被忽略的动词用它告知 attach 端"发生了什么"，而不是无声吞掉按键。
    pub fn set_status_notice(&mut self, msg: &str) {
        let expire = std::time::Instant::now() + std::time::Duration::from_secs(3);
        for comp in self.components.values_mut() {
            if let Component::StatusBar(s) = comp {
                s.message = Some(msg.to_string());
                s.message_expire = Some(expire);
            }
        }
        self.mark_all_dirty();
    }

    /// 【P10/E → D10a】交互段落收尾刷新：清所有端视图槽缓存 + 刷新本端生效焦点树的视图。
    ///
    /// 【D10a】不再 trigger_reload。P11 已裁定「脚本要改树数据就自己 stree update <Tree>」，
    /// 但那条只落在静默分支；非静默收尾仍全量重跑所有树数据源，其结果经
    /// apply_global_tree_frame 派生 select(force) / reload 信号 → 信号脚本改写状态栏，
    /// 把段落脚本刚推的消息冲掉（同一区域多写者）。此处与 P11 对齐，消灭引擎侧竞争写者。
    /// 代价：编辑器返回后树数据不再自动刷新，由绑定脚本自己推（同步推已安全）。
    pub fn post_interactive_refresh(&mut self, sink: u64, columns: u16, rows: u16) {
        for slots in self.sinks.each_content_mut() {
            for slot in slots.values_mut() {
                slot.cached_entity_id = None;
            }
        }
        if let Some(tree_name) = self.focused_view_of(sink) {
            self.broadcast_selection_changed(sink, &tree_name, columns, rows);
        }
    }

    /// 清理过期的状态栏临时消息
    pub fn expire_status_messages(&mut self) {
        let mut status_expired = false;
        for comp in self.components.values_mut() {
            if let Component::StatusBar(s) = comp {
                if let Some(expire) = s.message_expire {
                    if std::time::Instant::now() >= expire {
                        s.message = None;
                        s.message_expire = None;
                        status_expired = true;
                    }
                }
            }
        }
        if status_expired {
            self.mark_all_dirty();
        }
    }

    /// 统一接收并处理异步视图更新，收口 main.rs 的零散逻辑
    pub fn process_async_view_updates(&mut self, columns: u16, rows: u16) {
        while let Ok((sid, view_name, target_id, content_bytes, is_graphic)) =
            self.async_view_rx.try_recv()
        {
            // 【P10】结果写回"发起端"的槽（内容随端独立）；过期结果由 cached 比对丢弃
            let accepted = {
                // 端已断开（它的投影态已回收）→ 结果无处可写，丢弃
                let Some(p) = self.sinks.content_mut(sid) else {
                    continue;
                };
                let slot = p.entry(view_name.clone()).or_default();
                slot.is_loading = false;
                if slot.cached_entity_id != target_id {
                    false
                } else {
                    // 【修复】检测内容是否真的改变了，防止相同图片重复渲染导致卡顿！
                    let changed = match &slot.content {
                        crate::app::view::ViewContent::Graphic(old_bytes) => {
                            if is_graphic {
                                // 对比新旧字节流，只有不一样才重绘
                                old_bytes.as_slice() != content_bytes.as_slice()
                            } else {
                                true
                            }
                        }
                        _ => true,
                    };

                    if changed {
                        // 【修复缺失的代码】在这里检测是否从图片切换到了非图片
                        let was_graphic =
                            matches!(slot.content, crate::app::view::ViewContent::Graphic(_));
                        let will_be_graphic = is_graphic;

                        if was_graphic && !will_be_graphic {
                            slot.needs_graphic_clear = true; // 触发物理擦除旧图片像素！
                        }

                        if is_graphic {
                            // 【修复】Sixel 数据前可能有 SGR (\x1b[0m) 等序列，不能只看首字节。
                            // 扫描前 64 字节找协议标识，避免漏判。
                            let proto = detect_graphic_proto(&content_bytes);
                            //// Bad Smell：从字节前缀判断协议
                            //let proto = if content_bytes.starts_with(b"\x1b_G") {
                            //    Some(crate::app::view::GraphicProto::Kitty)
                            //} else if content_bytes.starts_with(b"\x1bP") {
                            //    Some(crate::app::view::GraphicProto::Sixel)
                            //} else {
                            //    None
                            //};
                            slot.last_graphic_proto = proto;

                            slot.content = crate::app::view::ViewContent::Graphic(content_bytes);
                            slot.max_line_width = 0; // 图形不需要行宽缓存
                        } else {
                            let text = String::from_utf8_lossy(&content_bytes).to_string();

                            // 核心逻辑 计算并缓存最大行宽 (O(N) 仅在此处执行一次)
                            let max_w = text
                                .lines()
                                .map(|line| {
                                    let mut width = 0;
                                    let mut chars = line.chars().peekable();

                                    while let Some(c) = chars.next() {
                                        if c == '\x1b' {
                                            // 健壮地跳过 ANSI 转义序列 (如 \x1b[38;2;255;0;0m)
                                            if chars.peek() == Some(&'[') {
                                                chars.next(); // 消耗 '['
                                                while let Some(ec) = chars.next() {
                                                    // ANSI 序列以 '@' 到 '~' 之间的字符结束
                                                    if ec >= '@' && ec <= '~' {
                                                        break;
                                                    }
                                                }
                                            }
                                        } else if c == '\t' {
                                            // Tab 宽度计算：补齐到下一个 tab_width 的倍数
                                            let rem = width % slot.tab_width;
                                            width += if rem == 0 {
                                                slot.tab_width
                                            } else {
                                                slot.tab_width - rem
                                            };
                                        } else {
                                            // 轻量级宽度估算：ASCII 占 1，非 ASCII (如中文/Emoji) 占 2
                                            width += if c.is_ascii() { 1 } else { 2 };
                                        }
                                    }
                                    width
                                })
                                .max()
                                .unwrap_or(0);

                            slot.content = crate::app::view::ViewContent::Text(text);
                            slot.max_line_width = max_w; // 写入缓存 拖拽时直接读取
                        }
                        slot.graphic_dirty = true; // 只有真正改变时才标记 dirty
                    }
                    true
                }
            };
            if accepted {
                // 【fix】归零"发起端"(sid) 的滚动（事务内部步骤，write.rs）
                self.reset_view_scroll(sid, &view_name);
                self.mark_dirty(&view_name);
            }
        }

        // 如果之前有因加载中而被挂起的更新，现在重新触发
        // 【P10】挂起项按 (端, 视图) 记账；【阶段 2-2】重触发按挂起项自己的端逐个广播
        if !self.pending_view_reload.is_empty() {
            let sids: Vec<u64> = {
                let mut v: Vec<u64> = self
                    .pending_view_reload
                    .iter()
                    .map(|(sid, _)| *sid)
                    .collect();
                v.sort_unstable();
                v.dedup();
                v
            };
            self.pending_view_reload.clear();
            for sid in sids {
                if let Some(tree_name) = self.focused_view_of(sid) {
                    self.broadcast_selection_changed(sid, &tree_name, columns, rows);
                }
            }
        }
    }

    /// 初始化引擎状态，触发首次加载。
    /// 【阶段 2-2】sink = 首个跑起来的端（前台 = 本地端；daemon = void 端 0）。
    pub fn initialize_if_needed(&mut self, sink: u64, columns: u16, rows: u16) {
        if !self.is_initialized {
            self.is_initialized = true;
            self.init_views(sink);
            // 【拆分 load】引擎初始化完成，触发 init 信号。
            // 此时不带选中载荷（selected_entity 为 None），纯粹通知脚本"引擎已就绪"，
            // 脚本可借此恢复 CWD、加载初始状态。需要选中项信息的脚本应绑定 select 信号。
            // 【I8】初始化没有事件来源：不带任何端的身份
            self.emit(VOID_SINK, "init", columns, rows, false);
        }
    }

    /// S4+S5
    /// 【P-episode I2】终端是否归子进程：前台存在段落即是（daemon 无屏，不抑制）。
    /// 一个状态，三个派生后果：不读尺寸/不判 layout_changed、不读本地键盘、不渲染。
    pub fn terminal_owned_by_child(&self) -> bool {
        self.interactive.is_some() && !self.is_daemon
    }

    /// 【I3】完成事件 ingest。返回 Some((origin, dims)) = 本 tick 有段落收尾，调用方
    /// 据此做终端恢复，并经 `complete_episode` 决定刷新义务（P-fg-exec I6）。
    /// 【P-fg-exec】刷新不再在此处做：`@exec` 请求方活着时刷新归请求方，引擎是否兜底
    /// 只有调用方知道（它持有 parked 连接表）。
    /// 终端恢复由调用方做：恢复序列必须与首帧写进同一个 writer（D11），Engine 不持有 writer。
    pub fn poll_interactive_episode(&mut self) -> Option<(u64, (u16, u16))> {
        let outcome = match self.interactive.as_mut() {
            None => return None,
            Some(ep) => match ep.child.try_wait() {
                Ok(None) => return None,
                Ok(Some(s)) => Ok(s),
                Err(e) => Err(e),
            },
        };
        let ep = self.interactive.take().expect("刚确认存在");
        match outcome {
            Ok(s) if s.success() => {}
            Ok(s) => {
                self.last_error = Some(format!(
                    "Command exited with code {}",
                    s.code().unwrap_or(-1)
                ));
            }
            Err(e) => self.last_error = Some(format!("Failed to wait for command: {}", e)),
        }
        crate::runner::note_episode_ended();
        Some((ep.origin, ep.dims))
    }

    /// 【P-fg-exec I6】段落收尾的刷新义务：判据是「有没有回执要写」。
    /// `requestor_alive` = 存在 parked 的 `@exec` 请求方 ⇒ 它活着、马上会推更聪明的原子帧
    /// （data+select+title），引擎再刷一次只会白起一个视图进程、结果注定被脚本帧丢弃；
    /// 没有请求方（键绑定路径 / daemon 本地 episode / attach ExecDone）⇒ 引擎兜底。
    /// 零新旗标：判据就是 finish_parked() 的返回值。
    pub fn complete_episode(&mut self, origin: u64, dims: (u16, u16), requestor_alive: bool) {
        if !requestor_alive {
            self.refresh_after_episode(origin, dims);
        }
        // 【D12 修 P-fg-exec-0001】I6 转移的只是「数据刷新义务」；「重绘义务」由终端事实决定，
        // 无条件：收尾时终端刚夺回并重进 alternate screen（空白），而 diff 基准 last_sent 仍是
        // 段落前那幅画面 ⇒ 不置旗标则 force_full=false ⇒ diff 为空 ⇒ 整屏空白，后续数据帧
        // 只画出改动的几格。撤销路径（parked_died）一直显式置这两个旗标，这里是补齐对称。
        self.mark_all_dirty();
        self.needs_relayout = true;
    }

    /// 【P-episode】段落收尾刷新：episode 退出与 attach ExecDone **共用**此函数。
    ///
    /// 【A2】按 origin 端刷新：数据面按端直取（plane_of），pass 之外读取与 pass 内同一口径。
    pub fn refresh_after_episode(&mut self, origin: u64, dims: (u16, u16)) {
        self.post_interactive_refresh(origin, dims.0, dims.1);
        self.mark_all_dirty();
        self.needs_relayout = true;
    }
}

fn detect_graphic_proto(bytes: &[u8]) -> Option<GraphicProto> {
    // Kitty: APC 序列 \x1b_G
    if bytes.starts_with(b"\x1b_G") {
        return Some(GraphicProto::Kitty);
    }
    // Sixel: DCS 序列 \x1bP，可能被 SGR 等前缀包裹
    let scan_len = bytes.len().min(64);
    for i in 0..scan_len.saturating_sub(1) {
        if bytes[i] == 0x1b {
            match bytes[i + 1] {
                b'P' => return Some(GraphicProto::Sixel),
                b'G' if i + 2 < bytes.len() && bytes[i + 2] == b'_' => {
                    return Some(GraphicProto::Kitty)
                }
                _ => {}
            }
        }
    }
    None
}
