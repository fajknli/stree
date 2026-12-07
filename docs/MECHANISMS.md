stree declare layout by --layout, and it gives each window's name, so you can mount different views components on it, like --tree "xxx" or --view "xxx"

## --layout

the --layout use Flexbox now,
--layout "horizontal(area(50%)[line,drag]:A,area(50%):B)"
--layout "|@(10%,10%) area(90%,90%)[box,drag]:Float1"
--layout "@(10%,10%) area(90%,90%)[box,drag]:Float2"

the --layout only provide windows: basic window and floating window

the floating window have 2 state when stree start, no '|': it is obvious. has '|': it is hided(you have to binding a key to show it)

the area(xxx) only support 3 types: percent, absolute, auto
30%, 30, auto:3(3 cols by default).
wrong : area(30%,10) # 不能混用 area(30%,auto:3)# 不能混用

and there are difference which area() define between basic window and float window, float window's area() is for height and width , and its @() for the left and right point

and the window's name:引擎对名字没有限制！ 它是直接取 : 后面的字符串，不检查字符。
但是{window} 占位符会把名字传给脚本，如果名字有空格或特殊字符，脚本解析可能出问题。建议：a-zA-Z0-9_- 就够了，别作死。

## view component

there are 4 view components: Tree,View,Statusbar,Input

you have to define --layout and --tree for render UI, it's not ok for only --layout

### --tree view

tree view needs TSV to draw , if it less 4 cols, ignore it
and partition them by '\t', at last use '\n' for new line

like: id\tdisplay\tpath\ttags\n

--tree "prefix:name:command"
the name is binded to definition which --layout define. it means give xxx window xxx view component, for now,it's give it --tree view component

and the command is about how to provide the TSV data. for example: --tree "main:cat /path/to/test.tsv",the last one partition by ':' is talk about the data, you can use script or what,it just recive the data flow in prescribed format

ok, now let's talk about the prefix of --tree,there are:
click,focus,nohover,nofocus,nomark,keymap,search-scope

ok, let's figure out prefix, there are 9 prefixes in prefix pool, and each view component only support its own

let me list :

| Prefix | Applies To | Purpose |
| :--- | :--- | :--- |
| `nohover:` | Tree, View | Mouse hover does not steal keyboard focus. |
| `nofocus:` | Tree, View, Input | Completely unfocusable (Tab/mouse click will skip it). Pure display. |
| `click:` | Tree | Emit `click` signal on single mouse click. |
| `focus:` | Tree | Emit `focus` signal when gaining keyboard focus. |
| `nomark:` | Tree | Disable the engine's built-in `__marked__` tag rendering. |
| `keymap:` | Tree, View, Input | Assigns a keymap inheritance chain (e.g., `keymap:default+bookmarks`). |
| `instant:` | Input | Instant mode: submits immediately on any keypress, no Enter needed. |
| `search:` | Input | Marks as a real-time search input box. |
| **`search-scope:`** | **Tree only** | **Defines which TSV columns the engine searches.**<br>Since `--tree` ingests structured 4-column TSV data (`ID \t Display \t Path \t Tags`), this prefix controls the search target. Options: `all` (default), `id`, `display`, `path`. *Note: `Tags` are strictly excluded from search to prevent ghost matches.* |

nohover: it means if you want focus on the window, you have to press key, usually for mistouch

nofocus: you cann't focus on it, so if got this prefix, it means it just for display content

click: only works on tree view, because it designed for one click on item to excute something.(just like buttom for confirm in pop up windows?)

focus: only works on tree view, when it is hovered, it do something

nomark: only works on tree view, the items is could be marked by default, and this sign will let it unable to mark

keymap: works on Tree,view,input view . this mechanism is for keybind, give a name and give a keybind after it(separate with colon:), the keybind is only work on view which declare the name of keymap
the keymap has inheritance when you group some key and name the group, you can inherit that in tree,input,view view, the inheritance mechanism separate same keybinding in different view, make sure they won't mess up.

instant: only for input view, because it sometimes needs immediately fallback like press yes/no in input view

search: works on input view, and it use the input injection mechanism which make input view as search bar

search-scope: i think it just for tree view, we already know --tree needs 4 cols TSV data, by default, searching
all of TSV, the search mechanism is only for tree view now
and the search-scope is give you a choise that you can specify one or more placeholder (such as {id} {display} {path})(if you didn't set, the default is all of them)

### --view

view view is for content display

e.g.

--view "nohover:nofocus:keymap:none:Preview:$VIEW_BIN/fm-preview.sh {path} {width} {height}" \

the prefixes of it:
nohover,nofocus,keymap

the placeholder of it:
{id},{path},{display},{tags},{ids},{paths},{window},{width},{height},{stree_var_X}

### --input

recive what you type when you confirm

--input "MkdirInput[Status]:Name:@mkdir.sh"

prefixes: nofocus,keymap,instant,search

the placeholder:
{id},{path},{display},{tags},{ids},{paths},{window},{input},{stree_var_X}

```
--input "instant:DeleteInput[Status]:Delete {stree_var_EFFECTIVE_COUNT} file(s)? (y/n):@${BIN_PATH}/brain-delete-confirm {input} {path}" \
--input "instant:PromoteInput[Status]:Promote {stree_var_EFFECTIVE_COUNT} file(s)? (y/n):@${BIN_PATH}/brain-promote-confirm {input} {path}" \
--input "instant:QuitConfirm[Status]:Quit? (y/n):@${BIN_PATH}/brain-quit {input}" \
```

### --statusbar

statusbar exists mainly for internal state of engine and external variable of injection

 --statusbar "Name:FormatTemplate"
 e.g. --statusbar "Status: Marked: {stree_var_MARKED_COUNT} | ...}"

 it is the only one which does totally not focused, no prefixes.

 and it always as the target of injection by --input view

```
 --statusbar "Status:[{stree_idx}/{stree_visible}] ({stree_var_MARKED_COUNT} marked) Search:'{stree_search}' | {stree_display}" \
 ```

 it use {variable}, the FormatTemplate


## injection [Target(named at --layout)]

sometimes i need --input inject the --statusbar, make it like 'vim', so i:

--input "NameYouGivetoIt[WhatNameLayoutDeclared]:xxxx"
--input "Input[Status]:Inputyour..."

notice: name[name], there is no colon between them.

ok, now we know how to declare it, so, how to use it?

--on "key=__ACTIVE_INPUT__ Input"

which trigger the injection, let input inject the statusbar

this seems works for each view, but goot at the input inject statusbar

```
--view "nohover:nofocus:keymap:float:HelpMenu:cat ${BIN_PATH}/HELP.md" \
--view "nohover:CompiledView:${BIN_PATH}/brain-compile-selected {path}" \
--input "search:SearchInput[Status]:/" \
--input "TagSearchInput[Status]:Tag #:@${BIN_PATH}/brain-grep-tags {input}" \
```

the view component: [window features] [kemap inherit] [window name] [data source of command/script]
the input component: [New window name for hijeck [Status](defined in --layout)] [prefix for prompt] [data source of command/script through IPC unblock way to pass] (why need @ for background IPC? because input need to interact with you, so it has put script behind and stree ahead.

the both component's define grammar didn't as same as enough for handle, may cause confuse, especially ':' to partition different part


## --on

it was --bind, and I changed its name

--on "where:what=do"

the 'where' is the scope, and it is the only one, for example, --on "AAA:BBB:CCC:What=Do", there are no AAA,BBB,and CCC independent scopes, it will find the last colon, and regard all content in front of the last colon as the whole as a scope's name, so that means, it going to find a scope which named 'AAA:BBB:CCC', and that is weird, but that makes sure 'one declaration, one motion'

the 'what' is what makes execution, like kays,and signals

wherein:

1. Keys (Keyboard Events)
These are physical keyboard inputs. The engine uses a zero-allocator parser to normalize these descriptions into internal key events.

- Single Characters: a, 1, /, ?, space, quote (for ').
- Modified Characters: ctrl-h, ctrl-l, alt-enter, shift-a (which the engine normalizes to A).
- Navigation Keys: up, down, left, right, home, end, pageup, pagedown.
- Action Keys: enter, esc, tab, backspace, delete.
Function Keys: f1 through f12.

Note: If the What contains spaces or doesn't match these patterns, the engine ignores the binding entirely.
(it seems no remind!)

2. Signals (Engine Lifecycle & Interaction Events)
These are internal events emitted by the Rust engine. They allow external scripts to react to UI state changes without polling.

Here is the complete Signal Pool (7 signals):

select
When fired: When the highlighted cursor moves in a Tree.
Built-in protection: Debounced to 200ms. If you scroll down 10 items quickly, it only fires once after you stop, preventing your preview script from being executed 10 times and thrashing the CPU.

click
When fired: On a single mouse left-click on a node. (Requires the Tree to have the click: prefix).

confirm
When fired: On a double mouse click, OR when the __ENTER__ internal command is triggered (usually by pressing the Enter key).

right_click
When fired: On a single mouse right-click on a node.

focus
When fired: When a component gains keyboard focus. (Requires the Tree to have the focus: prefix).

burl(focus loss)
When fired: When a component loses keyboard focus (user Tabbed away or clicked elsewhere). Useful for saving transient state.

load
When fired: Right after the engine starts, and right after an IPC stree update successfully refreshes a Tree's data.

quit_request
When fired: When the user presses Esc and the engine is in its cleanest state (no search active, no floating windows, no input boxes). The engine refuses to exit on its own; it emits this signal so external scripts can ask "Are you sure?" or save drafts.

warnning: the load may cause the loop, be careful

### DO

we just say 'What' could be key or signal, now if 'Do' start with '__' like '__UP__', then, the engine execute the internal command.

#### 内部指令全集 (零延迟同步执行)
绑定以下指令时，引擎在 Rust 内存中直接完成状态变更，不产生任何进程开销。

| 内部指令 | 参数 | 行为 |
| :--- | :--- | :--- |
| `__EXIT__` | 无 | 请求引擎退出主循环。 |
| `__ESC__` | 无 | 退出输入 / 取消搜索 / 隐藏浮动层 / 请求退出。 |
| `__TAB__` | 无 | 在当前可见图层的主要组件间循环切换焦点。 |
| `__CYCLE_LAYER__` | 无 | Z 轴跨图层循环切换焦点。 |
| `__UP__` / `__DOWN__` | 无 | 向上/向下移动选中项（Tree）或滚动。 |
| `__TOP__` / `__BOTTOM__` | 无 | 跳转到顶/底部。 |
| `__EXPAND__` | 无 | 切换当前节点的展开/折叠状态。 |
| `__ENTER__` | 无 | 切换展开 + 触发 `confirm` 信号。 |
| `__SCROLL_LEFT__` / `__SCROLL_RIGHT__` | 无 | 水平左/右滚 5 字符。 |
| `__FOCUS_LEFT__` / `__FOCUS_RIGHT__` / `__FOCUS_UP__` / `__FOCUS_DOWN__` | 无 | 焦点方向切换（空间距离排序）。 |
| `__ACTIVATE_INPUT__` | Name | 激活指定 Input 组件，接管 StatusBar。 |
| `__TOGGLE_LAYOUT__` / `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__` | Name | 切换/显示/隐藏指定图层。 |
| `__CLOSE_OVERLAY__` | Name | 关闭指定的 Input 覆盖层。 |
| `__CLOSE_TOP_OVERLAY__` | 无 | 关闭栈顶的 Input 覆盖层。 |
| `__NOOP__` | 无 | 吞噬按键，什么都不做。作为精准防火墙，用于屏蔽特定组件中会引起冲突的全局穿透按键。 |

usage:

--on "q=__EXIT__"
--on "z=__TOGGLE_LAYOUT__ HelpMenu"
--on "quit_request=__ACTIVATE_INPUT__ QuitConfirm" (so that the statusbar can be typing as input)

and you also can execute external command/script in 'Do', like:
--on "e=vim {path}"
--on "d=delete.sh {id}"

so there are 3 different way for use --on

based on above, there are two executions mode

- blocking mode
    no '@' prefix, it for 'vim', give the TTY for the 'Do',and wait it quit, so it is good for 'vim', or any script act like that, but, becareful, do not use 'stree update' in blocking mode script, stree update will wiating stree to fallback 'OK'(why it has to need stree's fallback? well, if you didn't got the stree fallback, you don't know the stree's state, may lose the order of message, so make sure the data won't mess up, it need fallback to keep the order. but which cause the blocking in this case)

- silence mode(non-blocking)
    it bring '@' prefix,which let engine execute in async,it not meet 'vim'-like program, because it not put the stree backend, it put the script or command backend, so all the time the stree is on your screem, every script or command can recive the stree's fallback 'Ok'


## --relations

this works on tree view, if you don't use --relations, your --tree is just a flat list of items. --relations turns that flat list into a nested, collapsible tree structure.

#### what it needs?

it need 2-column TSV file

ParentID\tChildID

#### how it works?

1. root node: every node which isn't be ChildID in relation file are root nodes (means if you didn't give the ChildId column, that will be flat list)

2. the Child will record and inherit 'depth' for intentation

3. flat list fallback: when you forget to give --relations or the relation list no relation with some items, they will fallback to be flat list

#### loop detect

--relation is key of Tree view, and that is a tree, it not allow loop in it. when the engine parse relation list,it maintain a 'foot step'(visited hash set), so each step it will detect if already exist , it will cut off and record the warnning log

anyway, --relations is for render, make the list like a tree, that is all.


## IPC mechanism(bidirectional communication protocal)

engine creates Socket when it starts, and expose the variable '$STREE_SOCK' for every subprocess it own maded

- frame structure(big-endia):
[4B target_len][8B data_len][target (UTF-8)][data (UTF-8)]

target_len ≤ 128, data_len ≤ 512KB

- defensive mechanism: To prevent malicious or stuck clients blocking the main redering loop, the engine enforces a 2-second read/write timeout on IPC connection


### how to use the mechanism ?

We use 'stree update <target>' in extrenal script, and the <target> is view component name, like 'MainTree' or 'Preview'... , which means you fresh the specific view with new data


wait, the <target> also could be stree internal command (stree state control), like @layout-show

list:
@exit
@layout-reset
@layout-show (for specified floating window)
@layout-hide (uh, easy to guess)
@select <TreeName> <ID> (let Specified Tree view select(hightlighing) the specified <ID>, usually for auto jump)
@title <TreeName> <Text> (it for modify view's title (but only for Tree view?, idk)
@set-var <Key> <Value> (transfer the custom variable and data from externation to intenal stree, and use {stree_var_<Key>} in stree, usually use it in StatusBar for custom variable)

ohh, you must warp the entire Target in double quotes, like this:

stree update "@select MainTree file_001"
stree update "@title LeftTree /etc/config"
stree update "@set-var MARKED_COUNT 5"

supplement:
the system signal 'SIGUSR1'
kill -USR1 <stree_pid>

it reset the whole


### --status-col

this works on Tree view, it recive the 4st Tags infomation, and parse it, sparate it by comma ','

--status-col "live=white,bold,archived=gray"

you have tags 'live','archived', and you can set its style, like live=xxx,

wherein:
color:black,red,green,yellow,blue,magenta,cyan,white
dark:gray,grey,darkgray,darkgrey

only support 'bold' not support italic/underline, for better render in terminal

and also, you can use TrueColor in it, there are six standard code #RRGGBB and three shorthand code #RGB

notice:
each tags separation is a hacky way, engine find the '=' and find the last one comma, rfind(','), then it will eliminate the space and make the last one as a new tag. (good for compact, but not for instinct)

### --ui-color

--ui-colors "border_focused=#a9b5d5,border_unfocused=#565d7e,view_focused=#a9b5d5,view_unfocused=#565d7e,statusbar_fg=#d4dcf2,input_prefix=#c93b3b,input_buffer=#a9b5d5,selected_bg=#242838,error_fg=#d4dcf2,error_bg=#c93b3b,empty_data_fg=#565d7e"

it for color the border or something else what stree look like.

format: key=value, separate by comma

only support TrueColor #RRGGBB and #RGB, not support 'red','blue'

only 11 item for setting color, and no overlay and supplementation , just key=value,key=value,...

where keys:

border_focused
border_unfocused
view_focused
view_unfocused
statusbar_fg
input_prefix
input_buffer
selected_bg
error_fg: see below, but it for fg
error_bg: when occur a mistake, show the color of background of hint text in statusbar.
empty_date_fg: render the color of 'No data available' when a Tree view doesn't get data(empty list)

### Appendix: Other CLI Flags
--select <ID>:beforehand specify Tree item ID when start(derectly select it when start stree, no flickering)

--no-mouse: forbid all mouse event

--scroll-step <N>: one scroll N lines, default by one

--max-lines <N>: How many lines from extenal could be graped by view component, default by  1000, cut off and kill the external process, when lines beyound 1000, guard against stuck.

--border-chars "WindowName:左上 ┌，右上 ┐，左下 └，右下 ┘，竖线 │，横线─"
you can specify what chars you want to as a border(if you give border for window), and it have 6 chars, you must give it 6 chars, and no space or any separation
