# Changelog

All notable changes to TypeSense are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/), and the project aims to follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- **Correction engine** (`typesense-engine`): French diacritic restoration,
  elision/apostrophe restoration, SymSpell distance-1 typo correction, and
  log-space bigram contextual rescoring. Case preservation and per-user
  personalization (custom replacements, blocklist, learned words). ~microsecond
  latency; 46 unit tests.
- **English guard** for bilingual (FR/EN) typists: common English words that are
  not also valid French (`the`, `use`, `this`, `would`, …) are left untouched, so
  `the` no longer becomes `thé`. Deterministic set membership, zero latency;
  toggle via `[correction].protect_english` (Settings → Correction), default on.
  Excludes French loanwords (`role`, `cafe`, `cote`) so accent restoration still
  works.
- **Orchestration core** (`typesense-core`): shadow keystroke buffer with caret
  invalidation, correct-on-Space and correct-on-Enter, undo = revert + learn,
  per-app ignore, secure-field skip, frequency learner, TOML config, JSON
  personalization store, and rolling latency stats. 35 unit tests.
- **Windows integration** (`typesense-platform`): `WH_KEYBOARD_LL` hook, tagged
  `SendInput` injection, WinEvent focus tracking + active-app detection.
- **Tray app + settings UI** (`typesense-app`): a `typesense` daemon (tray,
  single-instance, logging, config hot-reload, autostart) and a
  `typesense-settings` egui window; stats bridged via a snapshot file.
- **Mode 2 (AI)**: *experimental* asynchronous refinement seam with a
  buffer-generation safety guard; no-op by default (not in the shipped binaries),
  with a local llama.cpp provider behind the `llm` feature. Documented in the
  README as opt-in and not yet verified on-device.
- **Packaging**: WiX MSI template (`cargo wix`), GitHub Actions CI (Linux
  test/lint, Windows build/test, Windows cross-check, tagged MSI build), and an
  optional self-updater behind the `updater` feature.

### Known limitations
- Corrections requiring *forward* context or multi-token grammar
  (`ou est tu → où es-tu`) are not yet implemented (needs a look-back rewrite
  pass; see the architecture doc's roadmap).
- Elevated apps require running the daemon elevated (Windows UIPI); some
  anti-cheat games block synthetic input.
- The `llm` Mode-2 backend is feature-gated and requires the llama.cpp build
  prerequisites; its provider body may need aligning with the pinned
  `llama-cpp-2` version.
