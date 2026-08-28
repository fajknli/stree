# stree 实战食谱 (V4.0)

---

## 1. 零闪烁多视图切换

**场景**：切换视图时不退出 Alternate Screen，无黑屏闪烁。

**脚本 `bin/switch-view.sh`**：
```bash
#!/bin/sh
TARGET="$1"
echo "$TARGET" > /tmp/current_view
# IPC 调用放入后台，让脚本瞬间退出，防死锁
(generate-data.sh "$TARGET" | stree update MainTree) &
```

**配置**：
```bash
stree --bind "ctrl-t=@bin/switch-view.sh inbox" \
```

---

## 2. 后台异步任务推流

**场景**：执行耗时任务（如 AI 总结），不阻塞 TUI，完成后自动推送到预览窗。

**脚本 `bin/ai-task.sh`**：
```bash
#!/bin/sh
# nohup 让脚本秒退，任务作为孙进程独立运行
nohup sh -c '
    RESULT=$(ollama run llama3 "Summarize" 2>/dev/null)
    echo "$RESULT" | stree update Preview
' >/dev/null 2>&1 &
```

**配置**：
```bash
stree --bind "ctrl-l=@bin/ai-task.sh {id}" \
```

---

## 3. 状态栏动态变量注入

**场景**：将外部脚本的业务状态（如 Git 分支、标记数量）实时显示在状态栏。

**脚本 `bin/scan.sh` (数据源结尾处)**：
```bash
#!/bin/sh
# ... 输出 TSV 数据 ...
# 推送自定义变量给引擎
MARK_COUNT=$(wc -l < /tmp/mark_pool 2>/dev/null || echo 0)
stree update "@set-var MARKED_COUNT $MARK_COUNT" >/dev/null 2>&1 &
```

**配置**：
```bash
stree --statusbar "Status: Marked: {stree_var_MARKED_COUNT} | PWD: {stree_var_LOCKED_PWD}" \
```

---

## 4. 智能预览路由与零 I/O 滚动

**场景**：根据文件类型自适应预览（代码高亮、图片转字符画），且万级节点滚动时零延迟。

**脚本 `bin/preview.sh`**：
```bash
#!/bin/sh
FILE="$1"; WIDTH="$2"; HEIGHT="$3"
MIME=$(file -b --mime-type "$FILE")
case "$MIME" in
    text/*) bat --terminal-width="$WIDTH" --color=always "$FILE" ;;
    image/*) chafa --size="${WIDTH}x${HEIGHT}" "$FILE" ;;
esac
```

**配置**：
```bash
stree --view "Preview:bin/preview.sh {path} {width} {height}" \
```
*原理：引擎内置 `cached_entity_id` 防抖，连续滚动同类文件时跳过脚本执行，直接复用内存缓存。*

---

## 5. 多树焦点隔离与联动

**场景**：多棵树并存，只有当前聚焦的树驱动 Preview 刷新。

**配置**：
```bash
stree \
  --layout "horizontal(area(30%):Files, area(30%):Tags, area(40%):Preview)" \
  --tree "Files:ls-files.sh" \
  --tree "Tags:ls-tags.sh" \
  --view "Preview:cat {path}" \
```
*原理：引擎严格检查 `is_focused_tree`，非焦点树的选中变化不触发外部命令。*

---

## 6. 批量操作与外部标记池

**场景**：用 `Space` 键批量标记节点，按某键统一归档。引擎不管标记，全交外部脚本。

**脚本 `bin/toggle-mark.sh`**：
```bash
#!/bin/sh
TARGET="$1"; POOL="/tmp/mark_pool"
if grep -qxF "$TARGET" "$POOL" 2>/dev/null; then
    grep -vxF "$TARGET" "$POOL" > "${POOL}.tmp"; mv "${POOL}.tmp" "$POOL"
else
    echo "$TARGET" >> "$POOL"
fi
# 脚本秒退后，引擎会自动 reload 数据源，数据源会读取 pool 渲染红标。
```

**脚本 `bin/batch-archive.sh`**：
```bash
#!/bin/sh
FALLBACK="$1"
# 统一目标解析：池子优先，空则回退当前光标项
if [ -s /tmp/mark_pool ]; then
    TARGETS=$(cat /tmp/mark_pool)
else
    TARGETS="$FALLBACK"
fi
for p in $TARGETS; do mv "$p" "${p}.archived"; done
: > /tmp/mark_pool # 清空池子
```

**配置**：
```bash
stree \
  --bind "MainTree:space=@bin/toggle-mark.sh {path}" \
  --bind "ctrl-d=@bin/batch-archive.sh {path}" \
```

---

## 7. 扁平化实时搜索与防幽灵

**场景**：按 `/` 搜索，输入即过滤，零延迟。防幽灵匹配。

**配置**：
```bash
stree --tree "Main:my-data.sh" \
```
*原理：引擎仅搜索 `ID`, `Display`, `Path`，绝不搜索 `Tags`。防止搜 "li" 时因隐藏的 "live" 标签导致全亮。*

---

## 8. 自定义样式与多维度标签

**场景**：根据文件类型、状态、优先级显示不同颜色。

**数据源输出**：
```text
# ID \t Display \t Path \t Tags (逗号分隔)
U-01 \t Note \t /a.md \t live,note,high
```

**配置**：
```bash
stree --status-col "live=white,note=blue,high=red,bold" \
```
*原理：后匹配的规则覆盖先匹配的颜色，`bold` 任意命中即累加。*

---

## 9. 与外部工具深度集成 (TTY 交接)

**场景**：无缝调用 `vim`、`fzf` 等全屏交互工具。

**配置**：
```bash
stree \
  --bind "enter=vi {path}" \
  --bind "ctrl-f=fzf < {path}" \
```
*原理：默认模式挂起 TUI，交接 TTY。子进程退出后，引擎排空挂起的输入事件（防误触），恢复 TUI。*

---

## 10. 浮动弹窗与 Z 轴图层控制

**场景**：按快捷键弹出帮助菜单，按 `Esc` 消失，底层状态保留。

**配置**：
```bash
stree \
  --layout "vertical(area:Main, area:Preview)" \
  --layout "|@(20,5) area(60,15)[box]:HelpMenu" \
  --view "HelpMenu:cat HELP.md" \
  --bind "f1=__SHOW_LAYOUT__ HelpMenu" \
  --bind "HelpMenu:esc=__HIDE_LAYOUT__ HelpMenu" \
```
*原理：`|` 前缀初始隐藏图层。内部指令直连 (`__SHOW_LAYOUT__`) 零延迟切换可见性，无需写脚本。*

---

## 11. AST 动态手术与拖拽重组

**场景**：鼠标拖拽窗口分割线，甚至把嵌套子窗口拖拽成平级窗口。

**配置**：
```bash
stree --layout "horizontal(area(30%)[drag]:Tree, area(70%)[drag]:Preview)" \
```
*原理：拖拽时注入物理像素覆盖，松手时 AST 树旋转拉平并用物理真相反算新百分比。其他无关窗口绝对不动。*

---

## 12. 综合实战：终端知识库 (brain-tui)

**场景**：综合运用以上所有特性，构建笔记管理与图谱系统。

**配置**：
```bash
stree \
  --relations "cache/links.tsv" \
  --layout "vertical(horizontal(area(50%):MainTree, vertical(area(30%):Links, area(70%):Preview)), area(1)[none]:Status)" \
  --layout "|@(20,5) area(60,15)[box]:HelpMenu" \
  --tree "MainTree:bin/brain-list-router" \
  --view "Links:bin/brain-context {id}" \
  --view "Preview:bin/preview.sh {path} {width} {height}" \
  --view "HelpMenu:cat HELP.md" \
  --input "search:SearchInput[Status]:/" \
  --input "instant:DeleteInput[Status]:Delete {stree_var_MARKED_COUNT} item(s)? (y/n):@bin/brain-delete-confirm {input} {id}" \
  --statusbar "Status: [{stree_idx}/{stree_visible}] ({stree_var_MARKED_COUNT} marked)" \
  --bind "MainTree:space=@bin/brain-toggle-mark {id}" \
  --bind "MainTree:d=__ACTIVATE_INPUT__ DeleteInput" \
  --bind "ctrl-l=__SHOW_LAYOUT__ HelpMenu" \
  --status-col "live=white,archived=gray,note=blue,__marked__=#c93b3b,bold" \
```
