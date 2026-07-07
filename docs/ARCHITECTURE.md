# TypeSense — Architecture

TypeSense brings a smartphone keyboard's autocorrect experience to a physical
keyboard on Windows: type `ca` + <kbd>Space</kbd> and it becomes `ça`, type
`cest` and it becomes `c'est` — automatically, in every application, with no
popup and no manual interaction.

This document explains the design and the trade-offs behind each decision.

## 1. The core problem and why it constrains the design

There is **no universal Windows API to read the text field of an arbitrary
application.** UI Automation exposes text in Win32/WPF apps and browsers, but not
in terminals, many games, or all Electron apps. So we cannot ask "what is in the
textbox." Every design decision flows from this constraint.

The only mechanism that works *everywhere* is the approach used by IMEs, espanso,
and AutoHotkey:

1. **Observe keystrokes globally** with a low-level keyboard hook.
2. **Reconstruct** what the user typed into a private "shadow buffer" (since we
   can't read the field).
3. On a word delimiter (Space), **analyze the last word** and, if it should
   change, **rewrite it** by injecting backspaces + the corrected text.

```
┌──────────────┐   keystrokes   ┌──────────────┐   word+context   ┌───────────────┐
│  Windows     │ ─────────────▶ │ Shadow buffer │ ───────────────▶ │  Correction   │
│  LL kbd hook │                │  (core)       │                  │  engine       │
└──────────────┘                └──────────────┘                  └──────┬────────┘
       ▲                               │  invalidate on focus/nav                │
       │  SendInput (⌫⌫ + "ça")        │                                         │
       └───────────────────────────────┴─────────────────────────────────────────┘
                          replace word if correction found
```

## 2. Crate layout (workspace)

The project is a Cargo workspace of four crates, split so that the linguistically
interesting, testable logic is **completely decoupled from Windows**:

| Crate | Platform | Responsibility |
|-------|----------|----------------|
| `typesense-engine` | any | French correction: lexicon, diacritics, elision, typos, context. **Fully unit-tested on any OS.** |
| `typesense-core` | any | Shadow buffer + invalidation, config, learning store, orchestration policy. Tested on any OS. |
| `typesense-platform` | Windows | `WH_KEYBOARD_LL` hook, `SendInput` injection, WinEvent focus tracking, active-window/app detection. |
| `typesense-app` | Windows | Tray icon, egui settings window, autostart, logging, single-instance, wiring. |

**Why this split:** the hard part to get right — the French model — has zero OS
dependencies, so it is developed and tested on Linux/CI without a Windows box.
The OS-specific surface is small and isolated behind a trait, so it can be mocked
in `core`'s tests. Only two crates are Windows-only.

## 3. Language/stack choice: Rust

Rust and C# both call the identical Win32 APIs and both meet the latency budget
(the hot path is OS-bound). Rust was chosen for: a single lean native binary with
no runtime, memory safety in a long-running system-wide hook, no GC pauses on the
hook thread, and the ability to cross-compile-check Windows code from a Linux dev
box. The cost — a more hand-rolled GUI (egui) and installer (WiX) — is acceptable
given the small UI surface. Electron was explicitly excluded for footprint and
latency; egui is native immediate-mode with no webview.

## 4. The correction engine (`typesense-engine`)

Given the last typed word and the previous word (context), `Engine::correct`
returns the best replacement or `None`. Pipeline, in priority order:

1. **Custom replacement** — exact user-defined mapping (`stp → s'il te plaît`).
2. **Blocklist** — tokens the user opted out of; never touched.
3. **Diacritic restoration** — the dominant French input problem. A lexicon keyed
   on the *deaccented* form maps `ete → été`, `ca → ça`. Built from a curated
   seed (embedded) plus, optionally at runtime, the open-licensed **Lexique 3.83**
   (~140k forms with frequencies).
4. **Elision** — apostrophe/accent restoration for contracted forms
   (`cest → c'est`, `jai → j'ai`, `lhomme → l'homme`, `jusqua → jusqu'à`). Only
   fires when the token is **not** already a valid word, which eliminates the
   `ma → m'a` / `les → l'es` false-positive class. Tails must be ≥2 chars so
   `ca` never becomes `c'a`.
5. **Typo correction** — a SymSpell deletion index gives distance-1 fuzzy matches
   (`hoome → homme`) in O(word length), not O(lexicon). Gated to tokens ≥4 chars
   and invalid words, to avoid mangling short tokens and abbreviations.
6. **Contextual rescoring** — a bigram model biases candidates by the preceding
   word. Scoring is done in **log space**: `ln(1+freq) + k·ln(bigram_weight)`,
   so well-attested context (`la côte`) can overturn a raw-frequency prior
   (`côté`), while unattested pairs (weight 1 → ln 1 = 0) fall back to frequency.

Each result carries a **confidence** (a logistic over the best-vs-keep log-scores)
and a **`needs_ai`** flag, set when the top two candidates are close, confidence is
low, or we would override a *validly-typed* word without clear contextual support —
exactly the cases worth a second opinion from Mode 2.

**Case is preserved**: the deaccented key is looked up lowercase, then the
original token's capitalization pattern is re-applied (`Ca → Ça`, `CA → ÇA`,
`Cest → C'est`).

### Two correction modes

- **Mode 1 (default, always on):** the pipeline above. Offline, ~microseconds,
  fully synchronous on the Space keypress. This is the daily driver.
- **Mode 2 (optional, AI):** a small local quantized LLM (llama.cpp / GGUF).
  A real LLM is 100 ms–seconds, so **it cannot sit on the synchronous Space
  path** without destroying the native feel. Instead it runs in a background
  worker and is consulted only for `needs_ai` cases; if it produces a better
  answer within a short window and the cursor is still valid, a **second, silent
  re-correction** is applied. This is how "AI-assisted" is delivered without lag.

## 5. Shadow buffer and invalidation (`typesense-core`)

Because we can't read the field, the buffer *is* our model of the current word.
It appends printable characters, handles Backspace, and — critically — **resets
on anything that moves the caret out from under us**:

- arrow keys, Home/End, Page Up/Down, mouse clicks;
- Ctrl/Alt/Win chord keys (treated as commands);
- focus or foreground-window changes (via WinEvents);
- Enter/Tab and other delimiters commit/close the current word.

Getting invalidation wrong corrupts text; getting it right makes TypeSense
invisible. Injected keystrokes are tagged (via `SendInput`'s `dwExtraInfo`
signature) so the hook ignores its own output and never loops.

The buffer also enables the smartphone **"undo = reject"** behavior: if the user
presses Backspace immediately after an auto-correction, the original is restored
*and* the token is added to the blocklist so it is never corrected again.

## 6. Replacement mechanics

On a committed correction from `original` → `corrected`, the platform layer emits
via a single `SendInput` batch:

1. N <kbd>Backspace</kbd> events, where N = grapheme length of `original`;
2. the Unicode `corrected` string as `KEYEVENTF_UNICODE` events;
3. re-emits the delimiter (the Space) that triggered it.

All synthetic events carry the signature so they are skipped by our own hook.

## 7. Application scope and honest limits

Works via injection in the vast majority of apps (browsers, Discord, Slack,
VS Code, Notepad, Word, most terminals). Inherent OS limits, surfaced honestly:

- **Elevated apps** (Task Manager, admin terminals) reject input from a
  non-elevated process (UIPI); TypeSense must run elevated to reach them.
- **Anti-cheat games** may block synthetic input entirely.
- **Password fields** are deliberately skipped.
- Corrections that require *forward* context or multi-token grammar
  (`ou est tu → où es-tu`) are a roadmap item: they need a look-back rewrite
  pass over previous words plus Mode 2, beyond single-token-on-Space.

## 8. Non-functional design

- **Config**: TOML in `%APPDATA%\TypeSense\config.toml`; hot-reloaded.
- **Learning store**: personalization (custom words, blocklist, learned words)
  persisted as JSON alongside config.
- **Logging**: structured `tracing` with a rotating file appender in `%APPDATA%`.
- **Autostart**: registry `Run` key, togg=able from settings.
- **Installer**: WiX/MSI via `cargo-wix`.
- **Updater**: periodic check against a release feed; download + swap on restart.
- **Single instance**: a named mutex prevents two daemons fighting over the hook.

## 9. Latency budget

| Stage | Typical |
|-------|---------|
| Hook callback → buffer update | < 5 µs |
| `Engine::correct` (Mode 1) | ~2–20 µs |
| `SendInput` replacement | OS-queue bound, sub-ms |
| **Total perceived (Mode 1)** | **well under 1 ms** |
| Mode 2 (LLM) | 100 ms–s, async & off the hot path |

The engine's own latency test asserts an average well under the 20 ms budget.
