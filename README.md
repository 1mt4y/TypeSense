# TypeSense

**Smartphone-style autocorrect for a physical keyboard on Windows — French-first.**

Type the way you would on a phone. Press <kbd>Space</kbd> and TypeSense silently
fixes the last word: restores accents, apostrophes, and common typos — in *every*
application, with no popup, no menu, no red underline, no key combos.

```
ca      → ça
cest    → c'est
ete     → été
jai     → j'ai
alle    → allé        (after "je suis")
lhomme  → l'homme
à cote  → à côté       (context-aware)
```

## Status

All four crates are implemented and the workspace is green:

| Crate | What | Validation |
|-------|------|-----------|
| `typesense-engine` | French correction engine | 39 tests, ~µs latency (Linux/Windows) |
| `typesense-core` | buffer, config, learning, Mode-2 seam | 35 tests (Linux/Windows) |
| `typesense-platform` | Windows hook + injection | type-checked for `x86_64-pc-windows-msvc` |
| `typesense-app` | tray daemon + egui settings | daemon cross-checked; settings builds/runs on Linux |

Packaging (WiX MSI, GitHub Actions CI, optional self-updater) is in place. The
Windows GUI/hook behavior needs on-device testing — development and CI validate
the pure logic on Linux and cross-check the Windows crates. See
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Highlights

- **Automatic** — corrections commit on <kbd>Space</kbd>; nothing to click.
- **Fast** — Mode 1 (dictionary + context) runs in microseconds, far under the
  20 ms budget. Typing feels native.
- **Everywhere** — a global keyboard hook, not per-app plugins.
- **Contextual** — a bigram model disambiguates (`à côté` vs `la côte`).
- **Two modes** — offline dictionary (default) and an optional local LLM (Mode 2)
  that runs *off* the hot path for ambiguous cases only.
- **Learns** — custom replacements, learned words, and "undo = never correct this
  again."
- **Private & offline** — no network required; the local model runs on-device.
- **Rust** — a single lean native binary, no Electron, no runtime, no GC pauses.

## Repository layout

```
crates/
  typesense-engine     French correction engine (platform-independent, tested)
  typesense-core       shadow buffer, config, learning store, orchestration
  typesense-platform   Windows keyboard hook + text injection (Windows-only)
  typesense-app        system-tray daemon + egui settings UI (Windows-only)
data/
  lexicon-seed.tsv     curated seed lexicon (Lexique 3.83 loadable at runtime)
  bigrams-seed.tsv     seed contextual bigrams
docs/
  ARCHITECTURE.md      design & trade-offs
```

## Building

Requires a recent stable Rust toolchain.

```bash
# Test the platform-independent engine + core on any OS (Linux/macOS/Windows):
cargo test -p typesense-engine -p typesense-core

# Type-check the Windows-only crates from any OS:
cargo check -p typesense-platform --target x86_64-pc-windows-msvc

# Build the full app (on Windows):
cargo build --release            # → target/release/typesense.exe + typesense-settings.exe

# Optional features:
cargo build --release --features llm       # local llama.cpp Mode-2 backend (needs a C++ toolchain)
cargo build --release --features updater   # self-update from GitHub Releases

# Build the MSI installer (on Windows):
cargo install cargo-wix
cargo wix                        # → target/wix/TypeSense-<version>-x86_64.msi
```

## Configuration

On first run TypeSense writes `%APPDATA%\TypeSense\config.toml`. You can also
manage everything from the tray → **Settings** window: enable/disable, language,
ignored apps, custom dictionary, learned words, AI on/off, and latency stats.

## License

Dual-licensed under either of [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE)
at your option.

### Data

The seed lexicon and bigrams are hand-curated for this project. The full-coverage
lexicon supported at runtime is **Lexique 3.83** (Creative Commons, New et al.,
<http://www.lexique.org>), which you supply/download separately.
