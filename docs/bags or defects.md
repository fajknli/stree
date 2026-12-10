1. [fixed]quit size < |@(25%,25%) area(75%,75%) floating window will reverse background's color (it will turn that bright) after quit the |@ floating window, but if |@(2%,2%) area(98%,98%) it won't reverse the color after open and quit the floating window

2. [cann't fixed, record it on doc]

    --view "nohover:nofocus:keymap:float:HelpMenu:cat ${BIN_PATH}/HELP.md" \
    --view "nohover:CompiledView:${BIN_PATH}/brain-compile-selected {path}" \
    --input "search:SearchInput[Status]:/" \
    --input "TagSearchInput[Status]:Tag #:@${BIN_PATH}/brain-grep-tags {input}" \

the view component: [window features] [kemap inherit] [window name] [data source of command/script]
the input component: [New window name for hijeck [Status](defined in --layout)] [prefix for prompt] [data source of command/script through IPC unblock way to pass] (why need @ for background IPC? because input need to interact with you, so it has put script behind and stree ahead.

the both component's define grammar didn't as same as enough for handle, may cause confuse, especially ':' to partition different part

3.

好问题。**`split_args` 的转义处理不是为 `SourceCmd` 设计的，它是为 `--on` 的外部命令（`Do`）设计的，`SourceCmd` 复用了它，才撞上这个矛盾。** 我说清楚。

## `split_args` 真正服务的是谁

看调用点：

1. **`execute_reload_hook`**（exec/mod.rs:123）——`SourceCmd`，**这是你撞上的**
2. **`replace_placeholders_in_args`**（exec/mod.rs:37）——`--on` 的 `Do` 命令、`--view` 的 `CmdTemplate`
3. **`runner::execute_binding`**——`--on` 执行时

**`--on` 的 `Do` 是用户写的命令模板**，里面有 `{id}`、`{path}` 等占位符。占位符替换后，**值可能含空格**（比如文件路径 `/home/user/my file.md`）。`split_args` 的职责是：**把"替换后的字符串"重新切成参数列表，且"含空格的值"当一个参数**。

看 `MECHANISMS.md` §7.2：

> **Split-Before-Replace**：`split_args` 发生在替换之前，无论业务变量（如 `{input}`）包含多少空格，都会被视为单个参数，杜绝参数截断 Bug。

**所以 `split_args` 的转义处理，是为"占位符替换后的值可能含空格/特殊字符"服务的。** 它要能处理 `"my file.md"` 这种引号包裹的值，所以必须理解引号和转义。

## 那 `SourceCmd` 为什么用它

因为 `SourceCmd` 也是"用户写的一串命令"，也需要切成参数列表。**开发者复用了同一个 `split_args`，没意识到 `SourceCmd` 的场景和 `--on Do` 不同**：

- `--on Do`：**先替换占位符，再 split**（Split-Before-Replace，实际是 split 在 replace 之后，文档措辞有点绕）——需要处理"值里的空格"
- `SourceCmd`：**没有占位符，纯命令字符串**——不需要处理"值里的空格"，但 `split_args` 还是会吃 `\`

**复用一个为"占位符替换"设计的切分器去切"静态命令"，就是矛盾的来源。**

## 为什么 `split_args` 要吃 `\`

要处理 `--on "e=vim \"{path}\""` 这种：用户想让 `{path}` 的值带引号传给 `vim`。`split_args` 必须理解 `\"` 是"字面引号"，不是"参数分隔"。所以它做了 shell 式的转义处理。

**这个设计对 `--on` 是合理的**（用户写命令模板，需要转义）。**对 `SourceCmd` 是多余的**（`SourceCmd` 是静态命令，不需要转义），但复用了同一个函数，所以也吃了。

## 所以"为什么需要 split_args 做转义处理"

**因为 `--on` 的命令模板需要它。** `--on "e=vim {path}"` 里 `{path}` 替换后可能是 `/home/user/my file.md`，`split_args` 要保证它当一个参数（靠引号包裹），而不是切成两个。这需要理解引号和转义。

**`SourceCmd` 不需要它，但复用了它，所以撞上。**

## 正确的修法（不是现在做）

两条路：

1. **`SourceCmd` 用另一套切分**：不做转义处理，只按空格切（或者干脆不过 `split_args`，直接 `sh -c`）。但这是行为变更，要评估。
2. **`split_args` 加参数**：`split_args(s, do_unescape: bool)`，`SourceCmd` 传 `false`。也是行为变更。

**现在不动**，因为改 `split_args` 影响 `--on` 的现有行为，风险大。**记 issue，用 `cat` 绕开。**

## 一句话

**`split_args` 的转义处理是为 `--on` 的占位符替换设计的（处理"值里的空格/引号"），`SourceCmd` 复用了它，但 `SourceCmd` 是静态命令不需要转义，所以吃 `\` 是"复用不当"，不是"转义本身没道理"。** 转义对 `--on` 是对的，对 `SourceCmd` 是多余的。

要我把这个"`split_args` 复用不当"的完整分析写成 issue 吗？比上一版更准——不是"设计缺陷"，是"两个场景复用一个切分器"。

---


