# Suite Development Guide: Scripts for Daemon & Multi-Sink Mode (V5.1)

> A **suite** is an application built on `stree`: a set of declarative launch options (trees, views, status bars, bindings) plus the scripts those bindings invoke. This guide is for suite developers. `ARCHITECTURE.md` explains *how the engine works*, `CLI.md` defines *the strict contract*, and `MECHANISMS.md` teaches *the declaration language* — none of them tells you how to write scripts that **behave correctly when more than one terminal is attached**. That is this document's job.
>
> **Version note:** written against V5.1 (three-tier attach identity, §2; atomic update frames, §3). On older binaries §2, §3 and §5 will not match — upgrade first.

The single biggest trap in suite development is the **global vs. per-sink** fallacy: assuming that "what I see is what everyone else sees." In single-user mode that assumption is harmless. In daemon mode it silently corrupts other users' state. Every section below is a consequence of avoiding it.

---

## 1. The core mental model

In single-user mode there is one truth. In daemon mode there is **one global truth** (the engine's data plane) and **many local truths** (one per attached terminal — each terminal is a *projection*, internally a *sink*).

| Concern | Single-user mode | Daemon mode (multi-sink) |
| :--- | :--- | :--- |
| Focus | Global ledger | Per-sink overlay ‖ global ledger (three-tier composition) |
| Selection, scroll, view content | Global | Per-sink |
| Tree data | Global | Global **plus per-sink data partitions** (§3) |
| Tree title | Global | Global (last writer wins — per-sink titles do not exist) |
| Script identity | None | `$STREE_CLIENT_KEY` (§2) |
| Non-silent binding runs | On the engine's terminal | On the **attach client's local terminal** (§4) |

**Golden rule:** never assume your changes are everyone's changes. Every state mutation your scripts perform must answer one question first — *whose* state is this? Global, the triggering terminal's, or keyed external state?

## 2. Identity: `$STREE_CLIENT_KEY`

Every attach client opens its connection by registering an identity string — the **client key** — with the daemon (a HELLO frame before anything else). The engine exposes the acting terminal's identity to every script it launches:

```bash
echo "$STREE_CLIENT_KEY"
# e.g. c-0193f4a2b7c81d0e-1a2b   (default format: c-<16-hex>-<pid-hex>)
```

It is a *namespace key*, not a credential — it decides which data partition your writes land in and which state files belong to whom. Since V5.1 the key is resolved by a **three-tier priority**:

| Priority | Source | Behavior |
| :--- | :--- | :--- |
| 1 | `stree attach <key> --session <name>` | Explicit session: all attaches with the same name share one partition (tmux-style restore/share) |
| 2 | `STREE_CLIENT_KEY` env at attach time | Wrapper-script control; the same value is what your scripts will see |
| 3 | *(default)* | **A fresh random key per attach — fully independent terminals** |

Two consequences you must internalize:

- **The default key does not survive a reconnect.** Each attach mints a new random key; there is no hidden cache file anymore (V5.0's implicit persistence is gone — that is what fixed multi-terminal state pollution). If your suite wants "detach today, resume CWD tomorrow", the *user* attaches with `--session work` or exports the variable in their wrapper. Your scripts don't choose this — they just honor whatever identity they are given.
- **Identity is end-to-end.** The engine injects the same `$STREE_CLIENT_KEY` into silent scripts (daemon-side) and into RUN-frame scripts (client-side, §4). One variable, one meaning: *who triggered this*.

Validate nothing about the key's meaning; treat it as an opaque string (in practice `a-zA-Z0-9_-`, ≤ 64 bytes). Never parse its structure.

## 3. Writing correct IPC: global vs. `--sink`

The data-plane command is `stree update <target> [--key <key>] [--sink <client_key>]`, data on stdin.

### ❌ Global write — right for shared data, wrong for personal state

```bash
./generate-data.sh | stree update MainTree
```

This replaces the **global** tree. Every attached terminal sees the change immediately. Correct for genuinely shared content (a global log, a shared dataset); wrong for navigation state like CWD or personal filters — it stomps on every other terminal.

### ✅ Targeted write — the daemon-safe default for personal state

```bash
./scan.sh | stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree
```

This lands in the **data partition** of the triggering identity only. Other terminals are untouched.

The partition contract (worth knowing, because it explains the engine's behavior):

- **First keyed write seeds the partition from the global state** (dataset + expansion set cloned); every later keyed write replaces the partition's data plane wholesale.
- A sink with no partition sees the global tree — byte-identical to pre-partition behavior.
- Partition writes **never touch the global plane** and **never trigger a reload**. The engine owns the global data plane and reloads; partitions are *suite-maintained private caches* (§7).
- On each keyed write, every active sink sharing that key gets its selection re-validated against the new partition data: an id that still exists keeps the cursor on it; a vanished id makes the cursor **hold its row** (clamped to the new data) rather than jump to the top. An explicit `--after-select` on the same frame is applied *after* this revalidation and overrides its result for every such sink (§3, atomic updates).

### 🔀 Hybrid — one script, both modes

```bash
# ${VAR:-default} does in one line what if/fi does in five
./generate-data.sh | stree update $KEY_ARGS MainTree
# where, early in the script:
KEY_ARGS=""
[ -n "$STREE_CLIENT_KEY" ] && KEY_ARGS="--sink $STREE_CLIENT_KEY"
```

### ✅ Atomic updates: data + selection + title (Recommended)

When changing directories or regenerating data, you often want to update the tree *and* move the cursor to a specific item. Doing this with two separate `stree update` commands causes an intermediate frame flicker (the cursor jumps to a safe fallback position, then to the target) — and in daemon mode the gap between the frames is a window where another terminal's interleaved write can win.

Use the atomic flags to apply data, selection, and title in a single IPC frame:

```bash
# Example: cd up, push new data, and select the directory we just left
SELECT_TARGET="$(basename "$PWD")_${PANE}"   # id format is whatever your scan emits as TSV column 1
NEW_CWD="$(dirname "$PWD")"

# $KEY_ARGS is "--sink $STREE_CLIENT_KEY" in daemon mode, or empty in single-user mode
./scan.sh "$NEW_CWD" | stree update $KEY_ARGS MainTree \
    --after-select "$SELECT_TARGET" \
    --after-title "$(basename "$NEW_CWD")"
```

Empty/unset `$STREE_CLIENT_KEY` (front-end mode, legacy clients) degrades to the global plane — the same script is correct in both modes. Build the argument list positionally and **omit a flag entirely rather than passing an empty value**: an empty `--after-select ""` is a request to select nothing, not a no-op.

**How the frame is applied** (the contract your scripts may rely on):

- **One frame, one render.** Data lands, then selection, then title, then a single repaint. There is no intermediate frame in which the cursor sits at a fallback position — that is the whole point.
- **`--after-select` is script intent, and it wins.** It is applied after the data lands and after the per-sink selection revalidation described above, and it overrides whatever cursor position any affected terminal had — including the triggering terminal's own local cursor moves. This is what makes a cd-up land the cursor on the directory just left even if the user had moved the cursor inside it beforehand.
- **Scope follows the frame.** A keyed frame moves the cursor on every active terminal sharing that key; a global frame moves it on every terminal rendering the tree. To move only your own terminal's cursor without shipping data, use the standalone command instead: `stree update "@select MainTree <id>" $KEY_ARGS` (and `@title MainTree <text>` for a title-only change).
- **An invalid id is never silent.** The frame still applies — data and title are unaffected — and the cursor holds its row (clamped to the new data) on every affected terminal, with a debug line logged engine-side. It never jumps to row 0.
- **Transactional.** If the data payload fails to parse, selection and title are not applied at all. There is no half-applied frame.
- **The title plane is global.** `--after-title` (like `@title`) sets the tree's title for every terminal; the last writer wins. Per-sink titles do not exist yet — do not build a suite on them.

**When *not* to pass `--after-select`:** only pass it when the script genuinely knows where the cursor belongs (cd-up, bookmark jump, search-open). A plain refresh must omit it — without it the engine preserves each terminal's selection across the data change. Stamped onto every refresh, it pins the cursor to the script's idea of the world and fights the user's arrow keys.

### Socket resolution — the flags that actually exist

| Context | How to reach the daemon |
| :--- | :--- |
| Script launched **by the engine** (silent/RUN) | Nothing needed: it inherits `$STREE_SOCK` from the daemon process, so a bare `stree update MainTree` already lands on the right daemon |
| Script run **from an external shell** | `stree update --key <daemon-name> ...` (resolved through the instance registry) |
| Standalone/single-user scripts | `$STREE_SOCK` is inherited from the engine process |

There is no `--sock` flag. If a script hardcodes a socket path it will break the moment the daemon restarts (paths embed the pid); always go through `--key` or `$STREE_SOCK`.

## 4. Interactive vs. silent scripts

| | Non-silent binding | Silent binding (`@` prefix) |
| :--- | :--- | :--- |
| Execution | Foreground; user watches | Background thread on the **daemon host** |
| Engine during run | Single-user: blocked waiting for the child. Daemon: keeps running | Fully responsive |
| stdin/stdout/stderr | The user's terminal | Redirected to `/dev/null` |
| Where it runs in daemon mode | **The attach client's local terminal** — shipped to the client as a RUN frame (P10/E); it runs on the user's machine, not the daemon host | On the daemon host |
| After exit | `ExecDone` receipt → engine refreshes the triggering sink's effective-focus tree | Success → refresh scoped to the triggering sink; failure → report via IPC, never crash the TUI |

Three hard rules:

1. **Never call `stree update` from a non-silent script in single-user mode.** The engine's main loop is blocked waiting for the child; your `stree update` will connect and wait for an acknowledgment that never comes — a deadlock. In daemon mode the RUN-frame script *can* technically reach the daemon with `--key`, but it is pointless: the post-exit refresh resyncs the tree anyway. Let file changes be picked up by that refresh.
2. **Silent mode cuts the fd inheritance chain on purpose.** If a background child kept the engine's pipe write-end open, the engine would wait for EOF forever — the classic fd-inheritance deadlock. That is why `@` redirects all three std streams to `/dev/null` and reaps via `.status()`. The mirror obligation is yours: if your silent script spawns its own long-lived daemon, detach its std streams too (`nohup ... >/dev/null 2>&1 &` or `setsid`).
3. **Silent failures are silent by design.** A non-zero exit does not surface in the UI. Push your own errors: `echo "[ERR] scan failed" | stree update Status` (the Status channel expires after 3 s).

## 5. External state files (CWD, history, marks)

In daemon mode, terminals sit in different directories. One `cwd` file is a bug. Key your state files by identity:

```bash
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/mysuite"
mkdir -p "$STATE_DIR"

# save — one file per identity, "global" as the fallback bucket
echo "$PWD" > "$STATE_DIR/cwd_${STREE_CLIENT_KEY:-global}"

# restore
cd "$(cat "$STATE_DIR/cwd_${STREE_CLIENT_KEY:-global}")" 2>/dev/null || true
```

Two V5.1-specific caveats:

- **Random keys churn state files.** Under the default (tier 3) every attach mints a new key, so per-key files accumulate and are rarely revisited — that is *correct* for ephemeral state (a scroll offset) and wasteful for durable state (a bookmark). Durable per-user state belongs under a **stable key** (`--session work` / wrapper-exported variable); treat random-key files as disposable.
- **Garbage-collect on your own schedule.** The engine will not sweep your suite's files. A nightly `find "$STATE_DIR" -name 'cwd_c-*' -mtime +30 -delete` matches the key format and bounds the clutter.

Marks deserve their own note: since V4.0 the engine has no mark state at all. The mark pool lives in your files; render marking by emitting `__marked__` tags in the TSV you generate. In daemon mode, decide whether the pool is global (shared marks — one file) or per-identity (keyed file, same pattern as above).

## 6. Signals: what arrives, what is deduplicated

The engine broadcasts eight signals to your bindings: `select`, `click`, `confirm`, `right_click`, `focus`, `blur`, `init`, 'reload' `quit_request`.

- **`select` is payload-level deduplicated with a 200 ms throttle and a tail-edge guarantee.** During fast navigation intermediate selections are *not* delivered individually, but the final selection is guaranteed to arrive within ~200 ms. Design consumers to tolerate bursts and to treat the last event as authoritative. The dedup key is bucketed **per sink**, so two attached terminals selecting different rows never swallow each other's events.
- **`quit_request` means "the user pressed Esc at the cleanest base state."** The engine cascades first (close input box → close floating layer → clear search) and *never* exits on its own. Your `--on "quit_request=..."` hook decides: confirm dialog, save drafts, or `@exit`. In daemon mode, remember the semantics shift one level down: `q` detaches the projection and leaves the session running; `quit_request` is about *your* suite's exit logic.

- **init** — fired once after engine initialization. **Carries no selection payload** (`selected_entity` is `None`), purely notifying the script that the engine is ready. Ideal for restoring CWD or loading initial state. Scripts needing selection info should bind to `select`.
- **reload** — fired after an IPC `stree update` successfully refreshes a Tree's data or partition. Carries the full selection payload so scripts can refresh dependent previews or states.

## 7. Reload (`SIGUSR1`) and partition freshness

`SIGUSR1` re-executes every tree's `SourceCmd` and re-reads the relations file — **on the global data plane only**. Partitions are suite-maintained caches; the engine never refreshes them, so after a reload each attached sink keeps hydrating its (now stale) partition.

If your suite needs per-sink data to survive a reload, re-push after the reload completes:

```bash
# e.g. a watcher script, after triggering reload:
kill -USR1 "$(cat /run/mysuite/daemon.pid)"
for key in "$@"; do
  ./generate-data.sh "$key" | stree update --key fm --sink "$key" MainTree
done
```

Cheaper alternative: keep per-sink partitions for *derived* views only, and let identity-scoped *state* live in your own keyed files (§5), which no reload can touch.

## 7.5 Streaming pushes: animations, logs, real-time metrics (Phase 1-2)

`stree update` is one-shot by default: stdin is read to EOF as one frame, the engine replies `OK`, and the connection closes. Streaming scenarios (animations, log tailing, live metrics) need the connection to stay open and keep pushing frames.

### Text streams

```bash
# Line-delimited: one line = one frame (single-line status, log tailing)
tail -f /var/log/syslog | stree update LogView --follow

# NUL-delimited: one \0-separated block = one frame (multi-line text blocks, ASCII animations)
while :; do render_wave; printf '\0'; sleep 0.033; done | stree update Wave --follow --nul
```

### Pixel streams (animations, graphics)

```bash
# Producer emits raw RGBA bytes (W*H*4 per frame), engine resamples to the pane
./triangle 40 40 | stree update Tri --follow --pixels 40x40
```

**`--pixels WxH` design intent**: the producer emits raw pixel bytes, the engine resamples to the local pane size as half-block cells (`▀`, fg=top pixel, bg=bottom pixel). The producer does not need to know terminal size, cursor, or escape sequences — **rasterization belongs to the compositor**. When the pane is resized, the image automatically scales; the producer is completely unaware.

### Streaming contract

- All streaming frames automatically carry `stream=1` in meta. The engine **does not reset scroll** on each push (otherwise 30fps would pin the view at the top).
- Multiple frames for the same target arriving within a 16ms tick are **coalesced latest-wins** (only the last frame is applied), preventing delay buildup when the producer is faster than the render loop.
- The connection stays open until the producer EOFs or the socket errors.

### Pixel stream constraints

- Single frame limit: `W*H*4 ≤ MAX_DATA_SIZE/2` (about 256KB raw → about 256×256 pixels).
- Base64 encoding overhead is 33% (6.4KB → 8.5KB), negligible for 40×40 RGBA.
- Pixels views **must use fixed/percent layout**, not `auto` (content lines report 1, auto collapses to one row).
- Alpha channel is ignored (RGB only, no transparency compositing).

### `--nul` vs `--pixels`

These are two mutually exclusive frame-delimiting strategies. If both are passed, `--pixels` takes precedence (length-based read), and `--nul` is ignored.

### Best practices

1. **Guard against loops**: a `load` binding that pushes another `stree update --follow` to the same view can loop. Guard it in your script (e.g., check if the producer is already running).
2. **EOF semantics**: when the producer EOFs, the connection closes cleanly. If you want the animation to stop, just exit the producer process.
3. **Frame rate**: the engine coalesces frames within a 16ms tick, so you can push at 60fps without worrying about overwhelming the render loop. The engine will sample at its render rate.
4. **Pixel producer**: keep it simple — just write RGBA bytes and `fflush`. No escape sequences, no cursor control, no terminal knowledge. The engine handles everything else.


## 8. Testing a daemon-ready suite

A suite is not daemon-ready until this five-minute procedure passes on one machine:

```bash
# Terminal A — daemon + first projection
stree --daemon fm --layout ... --tree "MainTree:cat t.tsv" --on ...
stree attach fm --session work

# Terminal B
stree attach fm --session work   # same identity: shares the "work" partition live
stree attach fm                  # fresh random identity: fully independent
```

Verify each line:

1. Move selection in B(random): A must not move. Move selection in the `work` terminal: the other `work` terminal follows (live shared state — last writer per field wins).
2. Trigger a silent script from B: its `--sink` feedback appears on B only.
3. Detach A (`q`), re-attach with `--session work`: CWD/selection restored. Re-attach without `--session`: clean slate — this is the contract, not a bug.
4. Run an interactive binding from an attach terminal: it appears on that terminal (client-local), and the tree refreshes after exit.
5. Trigger a cd-up style atomic frame (data + `--after-select`) after moving the cursor locally: the cursor must land on the scripted target in **one frame** — no fallback flicker — and (for a keyed frame) in the triggering terminal's partition only.
6. `stree ls`, `stree kill fm`: clean shutdown, no leftover sockets.

## 9. Common pitfalls

**Pitfall 1 — assuming global focus.** *"I pressed Enter on file A, so everyone sees A's preview."* No: your terminal updates; others keep theirs. Preview child processes are per-sink too.

**Pitfall 2 — hardcoding socket paths.** `stree update --sock /tmp/stree.sock` is doubly wrong: the flag does not exist, and daemon sockets are per-pid. Use `--key <name>` (registry) or the inherited `$STREE_SOCK`.

**Pitfall 3 — fighting the exit model.** Building custom quit logic that ignores `quit_request`, or assuming `q` kills the daemon. `q` detaches one projection; the daemon and other screens continue; `stree kill <key>` is the only full shutdown.

**Pitfall 4 — relying on reconnect persistence without `--session`.** Pre-V5.1, the same terminal magically recovered its CWD after reconnecting (implicit key cache). That cache is gone by design. If a user reports "my CWD reset after reconnect", the answer is `--session`, not a bug report.

**Pitfall 5 — stale partitions after `SIGUSR1`.** A reload refreshes global data; per-sink partitions keep serving old data until your suite re-pushes them (§7). Symptom: "other terminals show old rows after a data regeneration" — they are showing their partitions.

**Pitfall 6 — shipping one logical change as several frames.** `stree update MainTree < data` followed by `stree update "@select MainTree <id>"` is two renders with a fallback-position frame in between — the classic flicker — and in daemon mode the gap is a window where another terminal's interleaved write wins. Data that changes what the cursor means must travel with `--after-select` in the same frame (§3).

**Pitfall 7 — stamping `--after-select` on every refresh.** The flag is *intent* ("the cursor belongs here"), not decoration. A refresh that does not know the intended cursor must omit it, and the engine will preserve each terminal's selection. Stamped on every tick, it yanks the cursor back after every local arrow-key move.

## 10. Daemon-ready checklist

1. [ ] Every personal-state `stree update` goes through `--sink "$STREE_CLIENT_KEY"`; only genuinely shared data writes globally.
2. [ ] External state files are keyed (`${STREE_CLIENT_KEY:-global}`), with a retention/GC story for random-key churn.
3. [ ] Non-silent scripts never call `stree update` (deadlock in single-user mode; redundant in daemon mode).
4. [ ] Long-lived children spawned by silent scripts have their std streams detached (no fd-inheritance deadlock).
5. [ ] The suite degrades correctly when `$STREE_CLIENT_KEY` is empty (global fallback path).
6. [ ] Select-event consumers tolerate bursts, dedup windows, and the 200 ms tail edge.
7. [ ] Per-sink data is re-pushed after `SIGUSR1`, or nothing depends on partition freshness across reloads.
8. [ ] Data + selection + title changes that belong together travel in one atomic frame (`--after-select` / `--after-title`); no `update` → `@select`/`@title` chains.
9. [ ] `--after-select` appears only on frames where the script knows the intended cursor; plain refreshes omit it.
10. [ ] Tested with the §8 procedure: two `--session` terminals, one random terminal, detach/reattach, interactive binding, atomic cd-up frame, clean kill.

---

**Where this file sits in the doc set:** `README.md` — start here; `CLI.md` — the strict contract (§8 covers CLI flags and env vars); `MECHANISMS.md` — how to *declare* things; `ARCHITECTURE.md` — why the engine is built this way; `SUITE_DEV.md` (this file) — how to *behave correctly* on top of it.
