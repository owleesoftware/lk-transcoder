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
and bun on the path. The image tests run libvips: they need `vips` and
`vipsheader` on the path (`brew install vips` on a Mac) and fail, never skip,
without them. They make their own pictures; the one kept file is
`crates/engine/tests/fixtures/animated.webp` (three frames of noise, made with
`vips` and `img2webp`). Every test runs on a Mac and none reaches the
network.

## The key and the app layer

- The API key is kept only in the system's credential store (the Credential
  Manager on Windows, the Keychain on a Mac), through the `keyring` crate:
  service `Lightkeeper Transcoder`, account `transcoder`, the secret the JSON
  `{"server", "key", "account"}` (`src-tauri/src/store.rs`). It is never
  written to a file, a log, the view, an event or an error's text.
- `src-tauri/src/app.rs` (`App`) does everything the commands do and has no
  Tauri type in it, so `src-tauri/tests/app.rs` tests it as plain Rust with
  the `Memory` store, a fake `Host` and `wiremock`. `src-tauri/src/lib.rs` is
  the thin layer: seven commands (`view`, `connect`, `set_paused`,
  `clear_cache`, `disconnect`, `quit`, `keep_working`), the events `view`
  and `close-asked`, and the window's close. Each command has its own
  permission (`src-tauri/build.rs`); `capabilities/default.json` grants
  those and the listening to events, nothing else.
- Closing with a job in hand raises a question; a second close within 3
  seconds of an unanswered question does nothing, a later one quits
  (`on_close` in `lib.rs`), so a broken page never traps the user.
- Two tests use the real credential store, each under a service name of its
  own (never the app's), and remove their entry however they end. They are
  ignored; a person runs them by hand:
  `cargo test -p lk-transcoder --lib keyring_round_trip -- --ignored` and
  `cargo test -p lk-transcoder --test app keyring_through_the_app -- --ignored`
  (the second connects, starts again without a code and disconnects through
  `App`). They pass on a Mac; the Windows Credential Manager is proven only by
  running them on Windows.
- On a Mac, the Keychain ties an entry to the signature of the program that
  wrote it. Another program reading it (the `security` tool's entries, even
  with `-A`, or a rebuilt debug build reading what an earlier build wrote:
  to the Keychain that is another program) makes it ask the person first,
  and the app waits for the answer. A build reads its own entries without a
  question. None of this applies to Windows.
- The real `Host` (`src-tauri/src/host.rs`) keeps the system from idle sleep
  while a job runs (never the display) with a `keepawake` guard made and
  dropped on a thread of its own: on Windows the guard belongs to the thread
  that made it.

## The screens

- Connect, Work and Settings (`src/lib/screens/`) only draw the `View` the
  back end sends and call it through `src/lib/app.svelte.ts`, which takes
  the back end as an argument so that tests pass a fake.
  `src/lib/backend.ts` is the only module that imports `@tauri-apps/api`.
- Every word and sentence is in `src/lib/text.ts`; sizes are in decimal
  units.
- The theme is copied from the web client by hand, to keep in step by hand:
  `src/app.css` is its `src/app.css` (comments about the web client's own
  files taken out), and `Button`, `Field`, `Notice` and `Toggle` in
  `src/lib/components/` are its components with their icons left out
  (`Toggle` also takes `describedby`). `static/grain.png` is this repo's own.
  The typefaces are the same `@fontsource-variable` packages, bundled, so no
  request leaves the app for a font.

## End-to-end test

`scripts/e2e.sh` runs the engine against the real server: it starts
`../lk-services/scripts/e2e-server.sh` (API on port 8349, stand-in bucket on
8350, the web origin `http://localhost:5349` that nothing listens on), waits
for `/readyz`, runs the ignored test `crates/engine/tests/e2e.rs`
(`cargo test -p lk-transcoder-engine --test e2e -- --ignored --nocapture`) and
stops the server with one `SIGTERM`. It needs `../lk-services` checked out
beside this repository (its seed `scripts/e2e-seeds/transcoder.sql` and
`transcoder.env` hold what the server's database and stand-in bucket need),
Go, the `lk-postgres` container and `vips` on the path. The server makes a
database of its own and drops it, so the local `lk` database is never touched.
The server's log, which holds sign-in keys, is `target/e2e/api.log`: never
print it. Plain `cargo test` skips the test.

## Run

`bun run tauri dev` opens the window on the Vite server at
`http://localhost:1420`. The port is fixed: the run fails if it is taken.
Vite and SvelteKit read env files only from `env/` (absent), never from the
root: this repository is public and its build must never read a workspace's
`.env`.

## Local gotchas

- The app embeds the front end's `build/` directory at compile time, so
  `src-tauri/build.rs` creates it empty when it is missing and `cargo test`
  works on a fresh clone. `bun run build` fills it.
- The front end follows the web client's major versions (SvelteKit 2,
  Svelte 5, TypeScript 6, Vite 8, Vitest 5), so that one moves with the
  other. Do not move one to SvelteKit 3 or TypeScript 7 alone.
- The icons in `src-tauri/icons/` are placeholders (a flat colour); the real
  icon is still to come.
- libvips (8.18.7) reads options from square brackets at the end of a file
  name, and splits them off twice, so a file whose name ends in `]` cannot be
  named to `vips` or `vipsheader` at all (not even with `[]` added).
  `make_image` hard-links such a source into `work` as `source` (a copy when
  the link fails) and removes it at the end. A `[` elsewhere in a path is fine.
- `make_image` writes each encode to `work/next.<ext>` and renames the one it
  keeps to `work/out.<ext>`, so the quality search keeps its best file while it
  tries others; only `out.<ext>` is left.
- libvips 8.18.7 reads a JPEG with an Ultra HDR gain map (as recent phones
  write) with `uhdrload`, ahead of `jpegload`. The app takes it as a JPEG.
  `keep=all` keeps the gain map, scaled, in a JPEG result, which `vipsheader`
  then reads as `uhdrload` too; a WebP or AVIF result does not carry it.
- The facts of an image are read with `vipsheader -f <field>`, one field a
  run, never from the listing of `vipsheader -a`: a metadata value (a PNG text
  chunk, say) may hold newlines and forge a `name: value` line there. A field
  the file does not have makes `-f` exit 1 with the last line
  `vips_image_get: field "<name>" not found` (`orientation` on an AVIF,
  `heif-compression` on anything but HEIF); a PNG or JPEG without the tag
  still answers `orientation` 1.

## Guardrails

- Never force-push to or delete `main`. A hook blocks it.
- Do not weaken CI, skip tests or lower thresholds to make a change pass.
- Secrets live outside the repo. Reading `.env*` is denied.
- A pull request is merged only with its checks green.

Last updated: 2026-11-29
