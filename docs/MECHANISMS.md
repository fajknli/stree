# stree Declaration Mechanisms (Tutorial Notes)

> This is the hands-on companion to `CLI.md` (the strict contract) and `ARCHITECTURE.md` (the design philosophy). This file explains *how to declare things* and *why the declaration language looks the way it does*.

stree declares layout via `--layout`, and every window in a layout gets a **name**. You mount view components onto those windows by declaring them with the same name: `--tree "..."`, `--view "..."`, `--statusbar "..."`, `--input "..."`.

---

## 0. Declaration grammar at a glance

Each flag is its own mini-grammar, and **the engine uses a different colon-splitting strategy per flag**:

| Flag | Grammar | Colon rule |
| :--- | :--- | :--- |
| `--tree` | `[prefixes]* Name:SourceCmd` | prefixes stripped in a loop; **name = everything before the first remaining colon**; source may contain colons |
| `--view` | `[prefixes]* Name:CmdTemplate` | same as `--tree` |
| `--input` | `[instant:][search:] Name[Target]:Prompt:[@]Template` | exactly 2 splits; **Prompt must not contain `:`**; template may contain colons |
| `--statusbar` | `Name:FormatTemplate` | same as `--tree` |
| `--on` | `Where:What=Do` | left side splits at the **last** colon (so `Where` may contain colons) |
| `--layout` | `[@(x,y)][|] area(size)[border,drag]:Name` | name before the colon |
| `--border-chars` | `Name:6 border chars` | split at the first colon |

**Universal constraints** (violations do not error out — they silently garble the declaration):

1. Component names / window names / keymap names **must not contain `:`**. Stick to `a-zA-Z0-9_-` and you will never think about this again.
2. The value of `keymap:`, `search-scope:` and `tabwidth:` must not contain `:` either (the engine eats up to the next colon).
3. The **last** segment (command, template, format string) is colon-safe — splitting is done with a fixed number of cuts.

### Worked example: `--view`

```bash
--view "shell:nohover:nofocus:keymap:none:tabwidth:4:dragscroll:Preview:$VIEW_BIN/fm-preview.sh {path} {width} {height}"
```

```text
shell:              → prefix (executes the entire command via sh -c; enables pipes, $VAR, redirections)
nohover:            → prefix (hover does not steal focus)
nofocus:            → prefix (completely unfocusable)
keymap:none         → prefix (keymap chain named "none", eaten up to next colon)
dragscroll:         → prefix (enables mouse drag-to-scroll for text content)
tabwidth:4          → prefix (Tab expands to next tab stop every 4 cols; View-only)
Preview             → component name (mounted onto the "Preview" window from --layout)
$VIEW_BIN/fm-...    → data source command (colons here are safe)
```

### Worked example: `--input`

```bash
--input "TagSearchInput[Status]:Tag #:@${BIN_PATH}/brain-grep-tags {input}"
```

```text
TagSearchInput      → component name
[Status]            → hijack target, written DIRECTLY after the name, no colon
Tag #               → prompt text (must not contain ':')
@.../brain-grep...  → submit template, @ = silent/async (colons here are safe)
```

### Why `--view` and `--input` look different (and why that is OK)

- **View**: `[features] [keymap] Name : Source` — one data field, so one colon split.
- **Input**: `[instant:][search:] Name[Target] : Prompt : [@]Template` — three data fields (hijack target, prompt text, submit template), so two colon splits plus the `[Target]` bracket convention.

This inconsistency is **declaration-grammar debt, not a program bug**: the engine's parse is deterministic (fixed cut points + special-case prefixes), but a human has to memorize the rules. The engine is thin on purpose — the fix is documentation and naming discipline, not a grammar rewrite (that would be a breaking change).

Note: `--input` currently supports **only** `instant:` and `search:` prefixes, and `instant:` must be written **before** `search:` (the engine strips them in a fixed order; reversed order leaks the prefix into the component name). `nohover:`/`nofocus:`/`keymap:` are **not** wired for Input yet — writing them makes the engine treat them as part of the component name.

---

## --layout

The `--layout` uses Flexbox.

```bash
--layout "horizontal(area(50%)[line,drag]:A,area(50%):B)"
--layout "|@(10%,10%) area(90%,90%)[box,drag]:Float1"
--layout "@(10%,10%) area(90%,90%)[box,drag]:Float2"
```

`--layout` only provides windows: **basic windows** and **floating windows**.

Floating windows have 2 start states:
- no `|` → visible at startup
- with `|` → hidden at startup (you have to bind a key to show it)

`area()` supports 3 size types: percent, absolute, auto.
- `30%`, `30`, `auto:3` (3 rows by default, fallback when content is unknown).
- Wrong: `area(30%,10)` — cannot mix. Wrong: `area(30%,auto:3)` — cannot mix.

Basic windows and float windows read `area()` differently:
- **Basic window**: `area(size)` is its share of the flexbox axis.
- **Float window**: `area(w,h)` is its **width × height**, and `@(x,y)` is the **screen position of its top-left corner**.

Window names: the engine puts **no restrictions** on names — it takes the raw string after `:`. But the `{window}` placeholder passes the name to your scripts, so spaces or special characters may break script argument parsing. Recommendation: `a-zA-Z0-9_-` is enough, don't be a hero.

---

## View components

There are 4 component types: **Tree, View, Statusbar, Input**.

You must define `--layout` **and** at least one `--tree` for a usable UI — the engine anchors initial focus and search on a Tree, so layout-only starts are not useful.

### Prefix pool

There are 10 prefixes, and each component type only accepts its own:

| Prefix | Applies To | Purpose |
| :--- | :--- | :--- |
| `shell:` | Tree, View | Executes the command via `sh -c`, enabling pipes, redirections, and shell variables. Must precede the component name. |
| `nohover:` | Tree, View | Mouse hover does not steal keyboard focus. Wheel still scrolls the component. |
| `nofocus:` | Tree, View | Completely unfocusable (Tab / arrow / hover / click all skip it). Pure display. |
|`dragscroll:` | View | Enables mouse drag-to-scroll (vertical & horizontal) for text content. Ignored for Sixel/Pixels to prevent visual tearing. |
| `click:` | Tree | Emit `click` signal on single mouse click. |
| `focus:` | Tree | Emit `focus` signal when gaining keyboard focus. |
| `nomark:` | Tree | Disable the engine's built-in `__marked__` tag rendering. |
| `keymap:` | Tree, View | Assign a keymap inheritance chain (e.g. `keymap:default+bookmarks`). Input has a keymap field internally but the declaration prefix is not wired yet. |
| `tabwidth:` | View | Tab-stop width when expanding `\t` to spaces (default `8`, POSIX terminal standard). Set to `4` to align previewed source with common editor indent. Tree accepts it via the shared parser but ignores it (its indent is space-padded, never a `\t`). |
| `instant:` | Input | Instant mode: submits immediately on any keypress, no Enter needed. Must precede `search:`. |
| `search:` | Input | Marks as a real-time search input box. |
| `search-scope:` | Tree | Defines which TSV columns the engine searches (`all` default, `id`, `display`, `path`, comma-combinable). Tags are strictly excluded to prevent ghost matches. (The shared prefix parser accepts it on View too, but ignores it.) |

Details:

- **shell:** passes the entire command string to `sh -c` instead of splitting it into argv. This enables pipes (`|`), redirections (`>`), and shell variables (`$VAR`). Placeholders like `{path}` are substituted and safely quoted *before* shell execution to prevent injection. Must precede the component name (e.g., `shell:ProcTree:ps aux | grep stree`).
- **nohover:** if you want focus on that window, you must use the keyboard. It exists to prevent accidental focus theft when the mouse passes over a pane.
- **nofocus:** the component can never take focus, so it is display-only. Wheel scrolling still works.
- **click:** only meaningful on Tree — designed for "one click on an item executes something" (like a confirm button inside a popup tree).
- **focus:** only on Tree — fires when the tree gains keyboard focus.
- **nomark:** items are markable by default; this prefix turns the engine-side mark rendering off.
- **keymap:** gives bindings a named scope so the same key can mean different things in different components without colliding. Bindings are assigned to a keymap via `--on "KeymapName:key=Do"`. See `--on` below.
- **tabwidth:** View renders `\t` by expanding to the next tab stop (width from this prefix, default 8). `\t` has `unicode_width == None`, so older builds treated it as zero-width and indentation vanished; now fixed. Only View consumes it — Tree indent is built from spaces, so a `tabwidth:` on a Tree is parsed and dropped.
- **instant:** for input boxes that need an immediate y/n style answer.
- **search:** turns an input box into a live search bar using the engine's native input injection.
- **Drag-to-scroll**: If the `dragscroll:` prefix is declared, clicking and dragging the mouse within the text content area (excluding borders) will smoothly scroll the view. This provides a touch-like interaction without stealing keyboard focus.

### --tree

Tree needs TSV to draw. Lines with fewer than 4 columns are ignored. Fields are separated by `\t`, lines by `\n`:

```text
id\tdisplay\tpath\ttags\n
```

```bash
--tree "[prefixes]* Name:SourceCmd"
```

The name binds the component to a window declared in `--layout`. Everything after the **first colon that is not eaten by a prefix** is the data source: a command or script whose stdout must be the TSV stream. Example: `--tree "main:cat /path/to/test.tsv"`.

The source command runs at startup and again on SIGUSR1 reload.

### --view

View is for content display (preview panes, help pages, compiled output...).

```bash
--view "[nohover:][nofocus:][keymap:chain][tabwidth:N] Name:CmdTemplate"
```

Prefixes: `nohover`, `nofocus`, `keymap`, `tabwidth`.

Placeholders: `{id}`, `{path}`, `{display}`, `{tags}`, `{ids}`, `{paths}`, `{window}`, `{width}`, `{height}`, `{stree_var_X}`.

`\t` in the rendered text expands to the next tab stop; width is `tabwidth:N` (default 8). Use `tabwidth:4` when previewing Tab-indented sources (C/Go) to match your editor.

The command runs **asynchronously** when the Tree selection changes (debounced by cache; race-protected; oversized output truncated by `--max-lines`).

### Shell Execution Note (`shell:` prefix)

When `shell:` is used, the entire command string is passed to `sh -c`.

- **Placeholder safety**: stree replaces placeholders (e.g., `{path}`, `{id}`) *before* shell execution and wraps values containing shell metacharacters (spaces, `$`, `|`, etc.) in single quotes to prevent injection.
- **Outer quoting**: To prevent your *outer* shell from interpreting escape sequences (like `\$1` or `\t`) before stree sees them, wrap the entire `--tree` or `--view` value in **single quotes**, and use double quotes inside for tools like `awk`:

```bash
# Correct: Outer single quotes protect \$1 and \t for the inner sh -c
--tree 'shell:ProcTree:ps -eo pid,args | awk "{pid=\$1; \$1=\"\"; print pid \"\t\" \$0}"'
```

### Why `tabwidth:` lives in the shared prefix loop

`tabwidth:` looks View-only, so the first implementation parsed it in a **second pass** after the shared `nohover/nofocus/keymap/search-scope` loop — a dedicated `parse_view_tabwidth` that stripped it once. That made prefix **order significant**: `tabwidth:` had to sit immediately before the component name, after every other prefix, or the shared loop's "first unrecognized token → break" would stop early and the name would swallow `nohover:` etc., mounting the View under a bogus name (symptom: the pane silently disappears).

Folding `tabwidth:` into the shared loop makes it order-independent like every other prefix. The cost: Tree's parser now also *accepts* `tabwidth:` and drops it (`TreeState` has no such field, and Tree indent is space-padded, never a `\t`). That "accepted-but-ignored" behavior is consistent with the existing rule that each component only honors its own prefixes (e.g. `search-scope:` on a View is likewise parsed and ignored), so it is documented, not a latent bug.

### --input

Receives what you type when you confirm.

```bash
--input "[instant:][search:] Name[Target]:Prompt:[@]OnSubmitTemplate"
```

Prefixes: `instant`, `search` (in that order). Placeholders: `{id}`, `{path}`, `{display}`, `{tags}`, `{ids}`, `{paths}`, `{window}`, `{input}`, `{stree_var_X}`.

The prompt segment also supports these placeholders (substituted at activation time): `{stree_targets}` (1 if a node is selected, else 0), `{stree_marked}` (always 0 — the engine knows nothing about marks), `{stree_idx}`, `{stree_total}`, `{stree_visible}`, `{stree_var_X}`.

Remember: the **prompt text must not contain `:`**, and `instant:` must come before `search:`.

Examples:

```bash
--input "instant:DeleteInput[Status]:Delete {stree_var_EFFECTIVE_COUNT} file(s)? (y/n):@${BIN_PATH}/brain-delete-confirm {input} {path}" \
--input "instant:PromoteInput[Status]:Promote {stree_var_EFFECTIVE_COUNT} file(s)? (y/n):@${BIN_PATH}/brain-promote-confirm {input} {path}" \
--input "instant:QuitConfirm[Status]:Quit? (y/n):@${BIN_PATH}/brain-quit {input}" \
```

### --statusbar

Statusbar exists mainly to surface the engine's internal state and externally injected variables.

```bash
--statusbar "Name:FormatTemplate"
--statusbar "Status: Marked: {stree_var_MARKED_COUNT} | ..."
```

It is the only component that can never take focus, and it has no prefixes.

It is also the usual hijack target of `--input` components.

```bash
--statusbar "Status:[{stree_idx}/{stree_visible}] ({stree_var_MARKED_COUNT} marked) Search:'{stree_search}' | {stree_display}"
```

The full placeholder pool (`{stree_*}`) is documented in `CLI.md` §5.1 — tree state, view state, layout metrics, focus, system info, and `{stree_var_X}` for `@set-var` injections.

---

## Injection [Target(named at --layout)]

Sometimes an input box should visually hijack the statusbar, vim-style:

```bash
--input "Input[Status]:Input your..."
```

Note: `Name[Target]` — **no colon** between the name and the bracket.

How to trigger the injection: bind a key to the activate command:

```bash
--on "ctrl-a=__ACTIVATE_INPUT__ SearchInput"
```

The mechanism works for hijacking any window, but it shines for Input → Statusbar.

---

## --on

It was `--bind`, and I renamed it.

```bash
--on "Where:What=Do"
```

`Where` is the scope, and it is **one single scope**. For example `--on "AAA:BBB:CCC:What=Do"` does NOT mean three nested scopes AAA, BBB, CCC — the engine finds the **last colon** and treats everything in front of it as one scope name, so it looks for a scope literally named `AAA:BBB:CCC`. That is weird, but it guarantees "one declaration, one motion" with no ambiguity.

`What` is what triggers the execution: a key, or a signal.

### 1. Keys (keyboard events)

Physical keyboard input, normalized by a zero-allocator parser:

- Single characters: `a`, `1`, `/`, `?`, `space`, `quote` (for `'`).
- Modified characters: `ctrl-h`, `ctrl-l`, `alt-enter`, `shift-a` (normalized to `A`).
- Navigation keys: `up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`.
- Action keys: `enter`, `esc`, `tab`, `backspace`, `delete`.
- Function keys: `f1` through `f12`.

Note: if `What` contains spaces or does not match these patterns, the binding is **silently ignored** (no warning is printed — keep this in mind when a binding "doesn't work").

### 2. Signals (engine lifecycle & interaction events)

Internal events emitted by the engine, so scripts can react to UI state changes without polling. The signal pool (8 signals):

- **select** — fired when the highlighted cursor moves in a Tree. Payload-level dedup plus a 200ms throttle with tail-edge resend: scrolling through 10 items quickly fires it once after you stop, and the final selection is guaranteed to arrive within 200ms (older engines dropped the in-window tail silently, so the last selection could be lost forever). Multi-terminal note: dedup keys are bucketed per projection, so two attached terminals never swallow each other's selections.
- **click** — single mouse left-click on a node (requires the Tree to have the `click:` prefix).
- **confirm** — double mouse click, OR the `__ENTER__` internal command (usually the Enter key).
- **right_click** — single mouse right-click on a node. Bind it via `--on` for box-select marking and similar business.
- **focus** — a component gains keyboard focus (requires the `focus:` prefix on the Tree).
- **blur** — a component loses keyboard focus (user Tabbed away or clicked elsewhere). Useful for saving transient state.
- **init** — fired once after the engine initializes. **Carries no selection payload** (`selected_entity` is `None`), purely notifying the script that the engine is ready. Ideal for restoring CWD or loading initial state. Scripts needing selection info should bind to `select`.
- **reload** — fired after an IPC `stree update` successfully refreshes a Tree's data or partition. Carries the full selection payload so scripts can refresh dependent previews or states.
- **quit_request** — the user pressed `Esc` and the engine is in its cleanest state (no search, no floating windows, no input boxes). The engine refuses to exit on its own; it emits this signal so external scripts can ask "Are you sure?" or save drafts.

Warning: a `load` binding that pushes another `stree update` to the same Tree can loop. Guard it in your script.

### 3. DO

If `Do` starts with `__` (like `__UP__`), the engine executes it as an **internal command** — zero process overhead, pure in-memory state change.

| Internal command | Arg | Behavior |
| :--- | :--- | :--- |
| `__EXIT__` | none | Ask the engine to exit the main loop. |
| `__ESC__` | none | Exit input / cancel search / hide float layer / request exit. |
| `__TAB__` | none | Cycle focus among main components of visible layers. |
| `__CYCLE_LAYER__` | none | Cycle focus across Z layers. |
| `__UP__` / `__DOWN__` | none | Move selection (Tree) or scroll. |
| `__SCROLL_HALF_UP__` / `__SCROLL_HALF_DOWN__` | none | Half-page scroll (vim style). Tree: selection jumps half a page with viewport follow; View: viewport scrolls half a page. Step = half the visible rows (min 1). |
| `__TOP__` / `__BOTTOM__` | none | Jump to top / bottom. |
| `__EXPAND__` | none | Toggle expand/collapse of the current node. |
| `__ENTER__` | none | Toggle expand + fire `confirm`. |
| `__SCROLL_LEFT__` / `__SCROLL_RIGHT__` | none | Horizontal scroll 5 chars. |
| `__FOCUS_LEFT__` / `__FOCUS_RIGHT__` / `__FOCUS_UP__` / `__FOCUS_DOWN__` | none | Directional focus switch (nearest by screen distance). |
| `__ACTIVATE_INPUT__` | Name | Activate an Input component (hijacks its target, usually the statusbar). |
| `__TOGGLE_LAYOUT__` / `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__` | Name | Toggle / show / hide a layer. |
| `__CLOSE_OVERLAY__` | Name | Close a specific Input overlay. |
| `__CLOSE_TOP_OVERLAY__` | none | Close the top Input overlay. |
| `__NOOP__` | none | Swallow the key. A precision firewall against global bindings leaking into a specific component. |

Usage:

```bash
--on "q=__EXIT__"
--on "z=__TOGGLE_LAYOUT__ HelpMenu"
--on "quit_request=__ACTIVATE_INPUT__ QuitConfirm"   # statusbar becomes a y/n prompt
```

You can also execute external commands/scripts in `Do`:

```bash
--on "e=vim {path}"
--on "d=delete.sh {id}"
```

So there are 3 ways to use `--on`: global scope, named scope, and key/signal — each `Do` either runs an internal command or an external command.

### Execution modes

There are two execution modes for external `Do`:

- **Blocking mode** (no `@` prefix): the engine hands the TTY to the command and waits for it to quit. Good for `vim`-like programs. **Never call `stree update` from a blocking script** — the engine's main thread is waiting for the script to exit, and the script is waiting for stree's IPC fallback "OK" (why does it need the fallback? without it you don't know stree's state and may lose the ordering of messages — it needs the fallback to keep data in order, which is exactly what blocks here). Deadlock.
- **Silent mode** (`@` prefix): the engine executes asynchronously in a background thread and keeps rendering. It is not for `vim`-like programs — the script is put in the background, stree stays on screen, and every script can receive stree's IPC fallback "OK".

### What actually happens when a blocking script calls `stree update`

The doc says "never call `stree update` from a blocking script" — deadlock
is the *synchronous* case. In practice:

- **Synchronous call** (`stree update ...` without `&`) → real deadlock:
  the engine's main thread waits for the script to exit, while the script
  waits for the engine's IPC fallback "OK". Mutual wait.

- **Asynchronous call** (background `&`, which is what `ipc_*` does via
  `_ipc_push`) → no deadlock, but **flicker**:
  the main script does not wait for the background IPC and exits (`exit 0`)
  immediately; the engine unblocks and starts restoring/redrawing the TUI;
  the background `stree update Status` arrives at almost the same moment and
  interleaves with that redraw → the status bar flickers.

  Adding `sleep` inside the blocking script makes the flicker **more
  obvious** (the queued IPC and the restore-redraw interleave over a wider
  window). Use this as a diagnostic signal, not a fix.

Conclusion: in a blocking script (no `@` prefix), do **not** call `ipc_*`.
Either exit silently (`exit 0`), or change the binding to `@` silent mode
(not suitable for editor-like programs that need a blocking TTY).

---

## --relations

This works on Tree. Without `--relations`, your `--tree` is a flat list. `--relations` turns that flat list into a nested, collapsible tree.

**What it needs**: a 2-column TSV file:

```text
ParentID\tChildID
```

**How it works**:

1. **Root nodes**: every ID that never appears as a ChildID is a root node (and if you pass no relation file, everything stays a flat list).
2. **Depth**: children record and inherit `depth` for indentation.
3. **Flat fallback**: items the relation list never mentions fall back to flat list rendering.

**Loop detection**: relations form a tree, loops are forbidden. While parsing, the engine maintains a "footstep" (visited set); when a step is already visited it cuts the branch off and logs a warning.

In short: `--relations` is for rendering, it makes the list look like a tree. That is all.

---

## IPC mechanism (bidirectional communication protocol)

The engine creates a Unix socket at startup and exposes the path as `$STREE_SOCK` to every subprocess it spawns.

- Frame structure (big-endian, P13 single format): `[4B target_len u32][8B data_len u64][4B meta_len u32][target (UTF-8)][data (UTF-8)][meta (UTF-8)]`
- Limits: `target_len ∈ 1..=128`, `data_len ≤ 512KB`, `meta_len ≤ 1024`.
- Response: engine writes `OK` after processing; header validation failure writes `ERROR: Invalid header`.
- No version field, no negotiation, no downgrade — CLI and engine are compiled from the same repo, so there is no mixed-version window.

**meta segment (P13 atomic commit)**: minimal key-value string `"k=v|k=v"`, carried with the data frame for atomic in-frame application:

| Key | CLI injection | Semantics |
|---|---|---|
| `sink` | `--sink <client_key>` | Partition routing (P12b); default = global |
| `select` | `--after-select <id>` | Selection id applied immediately after data lands (contract see CLI.md §6.1) |
| `title` | `--after-title <text>` | Tree title applied in the same frame (global title plane, see CLI.md §6.2) |
| `stream` | (implicit with `--follow`) | `"1"` = streaming mode: engine keeps connection open, does not reset scroll, coalesces frames latest-wins |
| `pixels` | (implicit with `--pixels WxH`) | `"WxH"` = pixel frame: data is base64(RGBA), engine decodes and rasterizes |

meta parsing rules: unknown keys ignored; duplicate keys → last wins; values may contain `=` (split on first `=`); **values must not contain `|`** — the sole producer `encode_meta` rejects at the exit, CLI errors out and does not send a malformed frame.

**Streaming frames (Phase 1-2)**:

- `--follow`: text stream, line-delimited (one line = one frame).
- `--follow --nul`: text stream, NUL-delimited (one `\0`-separated block = one frame, may contain newlines).
- `--follow --pixels WxH`: pixel stream, length-based (each frame = exactly W×H×4 bytes of raw RGBA).

All streaming frames automatically carry `stream=1` in meta. The engine keeps the connection open, does not reset scroll on each push (otherwise 30fps would pin the view at the top), and coalesces multiple frames arriving within a 16ms tick per target (latest-wins, preventing delay buildup when producer is faster than render).

**Pixel frames (Phase 1)**:

- Producer emits raw RGBA bytes (W×H×4 per frame).
- CLI base64-encodes the bytes (33% overhead, negligible for small frames) and sets `meta.pixels=WxH`.
- Engine decodes base64, constructs `ViewContent::Pixels { w, h, rgba }`.
- `WindowRenderer::draw_pixels` resamples to the pane's content area using nearest-neighbor, writes half-block cells (`▀`, fg=top pixel, bg=bottom pixel) directly to `buffer.set_cell` (bypassing `print()` to avoid redundant background fills).
- Decode failure falls back to plain text (no silent black frame).

**Rendering cache (Phase 3)**:

- Per-sink view cache: `BasicSink.view_cache: HashMap<String, ViewCacheEntry>`.
- Key = FNV-1a hash of (content, content width/height, v/h scroll, tab width, focus, floating).
- Only caches `Text` content (static previews are the hot spot; streaming content changes every frame, cache never hits).
- Hit → `blit_cells` (memcpy cells into `curr_buffer`, zero parsing).
- Miss → normal render + `read_cells` to store in cache.
- Safety valve: `STREE_DISABLE_VIEW_CACHE=1` disables the cache for regression debugging.

### How to use it

External scripts call `stree update <target>`. The `<target>` is a component name (like `MainTree` or `Preview`), which refreshes that specific component with the piped data.

But `<target>` can also be a system command (state control):

```bash
@exit                                          # ask the engine to exit gracefully
@layout-reset                                  # rebuild the AST from the blueprint snapshot
@layout-show <Layer>                           # show a floating layer
@layout-hide <Layer>                           # hide a floating layer
@select <TreeName> <ID>                        # force a Tree to select/highlight an ID (auto-jump, spatial memory)
@title <TreeName> <Text>                       # change a Tree's border title (Tree only)
@set-var <Key> <Value>                         # inject a custom variable, rendered via {stree_var_<Key>}
```

You **must** wrap the entire target in double quotes:

```bash
stree update "@select MainTree file_001"
stree update "@title LeftTree /etc/config"
stree update "@set-var MARKED_COUNT 5"
```

Supplement — the system signal `SIGUSR1`:

```bash
kill -USR1 <stree_pid>
```

It triggers a full reload: every Tree's source command is re-executed (and relations re-read).

---

## Daemon & projections (multi-terminal, V5.0)

One engine does not have to own just one terminal anymore. The same binary can run **headless** and let several terminals project onto it:

```bash
# 1. start a headless daemon (registered under a key; the launcher exits once it is ready)
stree --daemon fm --layout ... --tree "MainTree:cat t.tsv" --on ...

# 2. from any other terminal: turn it into a screen of the daemon
stree attach fm

# 3. housekeeping
stree ls                 # list registered instances (ping-checked)
stree kill fm            # SIGTERM, unified shutdown (socket + registry cleaned)

# 4. drive the daemon from any shell / script
./generate.sh | stree update --key fm MainTree
```

What each terminal sees is **its own slice of the state**: TAB, hover and clicks write to the per-projection focus overlay; selection, scroll offsets, preview buffers and even the preview child processes are per-projection. Operator-level actions (`@focus`, showing/hiding layers, popup focus restore) write the global ledger and are shared.

Binding matching reads the **effective focus of the acting terminal** (its overlay, or the global ledger when it has none) — so window-scoped bindings like `--on "LeftTree:focus=..."` fire for the window the user is actually on, not the one they left. Same for `{window}`.

Per-terminal data partitions: a silent script can write feedback to **only the terminal that triggered it** — the engine exposes the caller's identity as `$STREE_CLIENT_KEY`, and the script passes it back:

```bash
./batch.sh | stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree
```

Sinks without a partition read the global one (byte-identical to the old behavior). `q` in a projection just detaches that terminal; the session and the other screens keep running.


Suite Developer Checklist for Daemon Mode:
Does every stree update that changes navigation state use --sink "$STREE_CLIENT_KEY"?
Are state files (like cwd) named with the client key to prevent collision?
Do interactive scripts avoid calling stree update?

---

## --status-col

Works on Tree; consumes the 4th column (Tags), split by comma.

```bash
--status-col "live=white,bold,archived=gray"
```

You have tags `live`, `archived`, and you assign styles like `live=white,bold`.

Colors: `black,red,green,yellow,blue,magenta,cyan,white`, plus dim gray variants `gray,grey,darkgray,darkgrey`.

Only `bold` is supported — no italic/underline, for cleaner terminal rendering.

TrueColor works too: six-digit `#RRGGBB` and three-digit `#RGB` shorthand.

Regex: patterns containing `^`, `*`, `.`, `+`, `?`, `[` are compiled as regexes (fallback to exact match on failure).

Notice: the tag-vs-style separation is a bit hacky — the engine finds `=` and the **last** comma (`rfind(',')`), trims spaces, and treats the tail as one tag. Good for compact one-liners, not for instinct.

---

## --ui-colors

```bash
--ui-colors "border_focused=#a9b5d5,border_unfocused=#565d7e,view_focused=#a9b5d5,view_unfocused=#565d7e,statusbar_fg=#d4dcf2,input_prefix=#c93b3b,input_buffer=#a9b5d5,selected_bg=#242838,error_fg=#d4dcf2,error_bg=#c93b3b,empty_data_fg=#565d7e"
```

It colors the frame: borders, statusbar, input box, error overlay.

Format: `key=value`, comma separated. Only TrueColor `#RRGGBB` and `#RGB` — no named colors like `red`, `blue`.

Exactly 11 keys, no overlaying or partial themes:

- `border_focused` / `border_unfocused` — window border colors
- `view_focused` / `view_unfocused` — view content colors
- `statusbar_fg` — statusbar text
- `input_prefix` / `input_buffer` — hijacked prompt text / typed buffer
- `selected_bg` — highlighted row background
- `error_fg` / `error_bg` — error hint text / its background in the statusbar
- `empty_data_fg` — the "No data available" color when a Tree gets no data (empty list)

---

## Appendix: Other CLI flags

- `--select <ID>` — preselect a Tree item at startup (selected immediately, no flicker).
- `--no-mouse` — disable all mouse events.
- `--scroll-step <N>` — wheel scrolls N lines at a time, default 1.
- `--max-lines <N>` — how many lines from an external source a View may capture, default 1000. Beyond that, output is cut off and the external process is killed (guards against stalls).
- `--border-chars "WindowName:┌┐└┘│─"` — custom border characters for windows that declare a border. Exactly **6 chars** in the order: top-left `┌`, top-right `┐`, bottom-left `└`, bottom-right `┘`, vertical `│`, horizontal `─`. No spaces or separators between them. Repeatable, scoped per window name.

