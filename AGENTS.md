# lk-transcoder

Transcoder app for Lightkeeper.

Part of Lightkeeper, built at owleesoftware in the owlee software factory. The
shared conventions, skills and hooks come from the factory's plugin
(`owlee-factory@owlee-software-factory`). The project's decisions, designs
and current state are in its brain, `../lk-cerebrum` when checked out beside
this repo. This file holds only facts about this repository.

## Build

- `bun install` once, then `bun run tauri build` on Windows: it builds the
  front end into `build/` and the NSIS installer (the only bundle target).
- The Rust toolchain is pinned in `rust-toolchain.toml`, the packages in
  `package.json` (exact versions); `Cargo.lock` and `bun.lock` are committed.
- The workspace has two crates: `crates/engine` (package
  `lk-transcoder-engine`, library `engine`: no Tauri, nothing Windows-only)
  and `src-tauri` (package `lk-transcoder`: the window and what only the
  desktop has). The front end is SvelteKit with the static adapter.

## Test

All five before every commit:

- `cargo fmt --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `bun run check`
- `bun run test`

They need Rust (the version in `rust-toolchain.toml`, installed by `rustup`)
and bun on the path. Tests that run libvips will need `vips` and `vipsheader`
on the path (`brew install vips` on a Mac). Every test runs on a Mac and none
reaches the network.

## Run

`bun run tauri dev` opens the window on the Vite server at
`http://localhost:1420`. The port is fixed: the run fails if it is taken.

## Local gotchas

- The app embeds the front end's `build/` directory at compile time, so
  `src-tauri/build.rs` creates it empty when it is missing and `cargo test`
  works on a fresh clone. `bun run build` fills it.
- The front end follows the web client's major versions (SvelteKit 2,
  Svelte 5, TypeScript 6, Vite 8, Vitest 5), so that one moves with the
  other. Do not move one to SvelteKit 3 or TypeScript 7 alone.
- The icons in `src-tauri/icons/` are placeholders (a flat colour); the real
  icon is still to come.

## Guardrails

- Never force-push to or delete `main`. A hook blocks it.
- Do not weaken CI, skip tests or lower thresholds to make a change pass.
- Secrets live outside the repo. Reading `.env*` is denied.
- A pull request is merged only with its checks green.

Last updated: 2026-11-29
