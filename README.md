# stree

## 简介

> 声明式终端树形 TUI 响应引擎。Unix 管道驱动。

stree 不绑定任何业务。它只做一件事：接收标准化的 4 列 TSV 数据流与父子关联表，渲染成可交互的多面板 TUI，再把用户的按键/鼠标意图路由回外部脚本。

- 引擎负责：渲染、双缓冲 Diff、ANSI 透传、焦点/选中/展开/滚动、布局、拖拽、事件路由、异步执行、多端投影。

- 脚本负责：数据来源、动作执行、数据变化、状态持久化。

## 文档

| 文档 | 内容 |
| :--- | :--- |
| [CLI.md](docs/CLI.md) | 字段级契约：参数文法、占位符全表、内部指令全集、IPC 协议 |
| [MECHANISMS.md](docs/MECHANISMS.md) | 声明语法教程：每个前缀的动机、设计取舍、常见坑 |
| [ARCHITECTURE.md](docs/ARCHITECTURE.md) | 内核设计推演 |
| [SUITE_DEV.md](docs/SUITE_DEV.md) | daemon / 多端模式下编写脚本的契约与排障 |

第一次接触读本页；查字段读 CLI.md；声明写了没生效读 MECHANISMS.md；读源码前读 ARCHITECTURE.md。

## 特性

- 树形视图：平铺 TSV 加两列关联表即可折叠成树；环引用自动截断并告警。

- 多面板布局：vertical() / horizontal() / area() 递归嵌套，几何尺寸 () 与视觉边框 [] 正交解耦。

- 异步预览：--view 走后台线程，带防抖与竞态保护；支持 Sixel/Kitty 图形与 Tab 宽度可调。

- 声明式绑定：--on "Where:What=Do"，8 个信号，配套 __EXIT__ / __EXPAND__ / __SCROLL_*__ 内部指令。

- 双向 IPC：stree update 经 Unix Socket 推数据、选中、标题；--after-select / --after-title 单帧原子提交，无中间帧闪烁。

- 流式推送：--follow（按行）、--follow --nul（按块）、--follow --pixels WxH（裸 RGBA，引擎负责重采样）。

- 多端投影：--daemon 加 attach，多终端同看一个实例，各端焦点/选中/滚动/预览互不串扰。

- 样式引擎：--status-col 标签映射样式；--ui-colors 定义 11 个框架配色。


## 安装

```
git clone https://github.com/fajknli/stree.git
cd stree
cargo build --release   # 二进制：target/release/stree
```

无第三方 TUI 库，渲染层基于 crossterm 。

## 用法

```
stree --layout    <布局声明>                  # 每条 = 一个图层，声明顺序即 Z 轴
      --tree      "[前缀]* Name:SourceCmd"    # stdout 必须是 4 列 TSV
      --view      "[前缀]* Name:CmdTpl"       # {path} 随选中变化替换
      --input     "[instant:][search:] Name[Target]:Prompt:[@]Tpl"
      --statusbar "Name:FormatTpl"
      --relations <file.tsv>                  # ParentID \t ChildID
      --on        "Where:What=Do"             # 按键/信号 → 命令或 __INTERNAL__
      --status-col "tag=style" --ui-colors "key=value"
```


数据协议：ID \t Display \t Path \t Tags。少于 4 列或 ID 为空的行静默跳过，首行若为 VERSION:x 则跳过。按 q 退出，最终选中 ID 输出到 stdout，因此支持 selected=$(stree ...) 。

## 示例

进程树浏览器：

```
stree \
  --layout "horizontal(area(35%)[box,drag]:ProcTree, area(65%)[box]:Detail)" \
  --relations <(ps -eo pid,ppid --no-headers | awk '$2 != 0 {print $2"\t"$1}') \
  --tree 'shell:ProcTree:ps -eo pid,comm,args --no-headers | awk "{pid=\$1; comm=\$2; \$1=\"\"; \$2=\"\"; args=substr(\$0,3); print pid \"\t\" comm \"\t\" args \"\t\" comm}"' \
  --view 'nohover:shell:Detail:ps -p {id} -o pid,ppid,user,%cpu,%mem,args | head -20' \
  --on "enter=echo Selected: {display} ({id})"
```

删掉 --relations 那行，树立刻退化成平铺列表。

## License

MIT
