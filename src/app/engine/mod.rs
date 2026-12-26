// src/app/engine/mod.rs
// ============================================================================
// 【Phase 1 解耦】Engine 行为分文件
// ----------------------------------------------------------------------------
// 背景：src/app/mod.rs 承担了 Engine 的全部职责（结构体 + 构造 + 布局计算 +
// per-sink 状态 + 信号 + 图层 + 异步管线），1855 行。本目录把"行为"按职责
// 拆开；Engine 结构体、构造函数与全部状态类型仍留在 src/app/mod.rs ——
// 字段是"数据真相"，方法是"行为视图"，两者分离但同属一个类型。
//
// 为什么这样拆是安全的（Rust 语言语义保证，不是团队约定）：
//   1. 同一个类型的 impl 块可以分布在 crate 内任意模块。调用点
//      `self.foo()` / `engine.foo()` 完全不变 —— 本次拆分是"纯搬运"，
//      方法体逐字保留（包括全部历史注释），不改任何调用语义。
//   2. 可见性：本目录是 app 的子模块。Rust 规定私有项对"定义模块及其
//      后代"可见，所以本目录可以自由读写 Engine 的 pub 字段；但反向不
//      成立 —— 本目录定义的方法若要被 src/app/mod.rs 或兄弟模块
//      （event_handler / navigation / data_loader ...）调用，必须显式
//      标可见性：
//        * 原来 pub 的 → 保持 pub（调用面零变化）；
//        * 原来私有（fn）的 → 统一标 `pub(in crate::app)`，精确等于
//          原来"app 模块树内可见"的范围，不扩大暴露面。
//
// 模块地图（对应解耦计划 Phase 1）：
//   state.rs      per-sink 演示态存取：滚动/矩形/选中/视图槽/exec 尺寸
//   partitions.rs per-client_key 树数据分区的水合/换回（P12b）
//   layout.rs     布局矩形计算 / 布局指纹 / Auto 高度预计算
//   layers.rs     图层显隐与焦点恢复
//   signals.rs    信号发射：emit / emit_select_if_changed / blur / keymap 解析
//   helpers.rs    脏标记、执行上下文、焦点树名等杂项
//   lifecycle.rs  异步通道消费 / 引擎初始化 / 状态栏生命周期
//   write.rs      动词代数：值域写入的唯一入口（设计文档 v1.2.2 §3，阶段 1）
//   transactions.rs 事务层：四原语的固定编排 + IPC 薄分发器（设计文档 §3.3 / 附录 C）
//   tests.rs      characterization 测试（仅 cargo test 时编译）
//
// 留在 src/app/mod.rs 的：全部结构体与枚举（Engine / EngineConfig /
// ProjectionViewState / DragState / FocusState / MouseState / SignalState /
// InternalCommand / ...）、Engine::new、parse_view_tree_prefixes /
// parse_component_prefixes、quote_if_needed。
// ============================================================================

pub mod helpers;
pub mod layers;
pub mod layout;
pub mod lifecycle;
pub mod partitions;
pub mod signals;
pub mod state;
pub mod transactions;
pub mod write;

// characterization 测试集中放这里：它们需要构造完整 Engine（走 Engine::new），
// 独立成文件避免污染生产代码的阅读动线。
#[cfg(test)]
mod tests;
