# lk-transcoder

Transcoder app for Lightkeeper.

Part of Lightkeeper, built at owleesoftware in the owlee software factory. The
shared conventions, skills and hooks come from the factory's plugin
(`owlee-factory@owlee-software-factory`). The project's decisions, designs
and current state are in its brain, `../lk-cerebrum` when checked out beside
this repo. This file holds only facts about this repository.

## Build

- `bun install` once, `node scripts/fetch-tools.mjs`, then
  `bun run tauri build` on Windows: it builds the front end into `build/` and
  the NSIS installer (the only bundle target), with `src-tauri/tools/` as its
  resources. A release is built by the workflow (below), not by hand.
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
and bun on the path. The image tests run libvips: they take `vips` and
`vipsheader` from `$LK_TRANSCODER_TOOLS` when it is set (`vips/bin/` under
it, as the app bundles them), else from the path (`brew install vips` on a
Mac), and fail, never skip, without them. They make their own pictures; the
kept files are `crates/engine/tests/fixtures/animated.webp` (three frames of
noise, made with `vips` and `img2webp`) and `hevc.heic` (64 by 48 of
Gaussian noise, made with `vips gaussnoise`, `bandjoin`, `cast` and
`copy ...[compression=hevc,strip]`, because the bundled Windows libvips has
no HEVC encoder). Every test is written to run on a Mac and on Windows
(Windows is proven by the `check` workflow, below), and none reaches the
network. Where a test needs the system, it asks in a way of each: the
children of the test process come from `ps` on Unix and from
`Win32_Process` through PowerShell on Windows (`children` in
`crates/engine/tests/support/mod.rs`), and the test of a tool's large output
writes it with `/bin/sh` or PowerShell.

The tests of one binary run at once, and on a Windows runner (four cores)
one test's encodes ate another's time bound. So a test that encodes holds
a lock of the binary for its whole length (`support::heavy` and
`support::alone`, an async `RwLock`): every test of `tests/engine.rs` that
encodes takes it `alone`, so those run one at a time, and so does each
test whose assertion is a tool killed within a second (`cancel_kills_the_tool`,
`cancel_kills_the_encode`, `find_gpu_on_a_machine_without_one`); the other
tests that encode in `tests/image.rs`, `tests/video_encode.rs` and
`tests/video_gpu.rs` take it `heavy`, beside one another but never beside
those. Tests that run no encode take nothing.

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
  `clear_cache`, `disconnect`, `quit`, `keep_working`), the update's two
  (`update_check`, `update_install`, from `src-tauri/src/update.rs`), the
  events `view` and `close-asked`, and the window's close. Each command has
  its own permission (`src-tauri/build.rs`); `capabilities/default.json`
  grants those and the listening to events, nothing else (none of the
  updater plugin's own commands: the update is asked from the back end).
- One copy of the app runs at a time: `tauri-plugin-single-instance` makes a
  second launch bring the first window to the front and end. Behind it,
  `Engine::start` takes an exclusive lock of the system on
  `<data_dir>/lock` before it touches `work/`, held until the engine's loop
  has ended (the system frees it when the process dies); a second engine on
  the same folder is refused with "Another copy of the app is already using
  this data folder."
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
  files taken out, and its `choice` utility, unused here, whose `data:` image
  the window's policy blocks; the policy blocks inline styles too, so
  `src/app.html`'s element for the page is styled by `.page-root` there), and `Button`, `Field`, `Notice` and `Toggle` in
  `src/lib/components/` are its components with their icons left out
  (`Toggle` also takes `describedby`). `static/grain.png` is this repo's own.
  The typefaces are the same `@fontsource-variable` packages, bundled, so no
  request leaves the app for a font.

## The bundled tools

- The installer carries FFmpeg (a GPL build of `GyanD/codexffmpeg`) and
  libvips (the `web` build of `libvips/build-win64-mxe`) for Windows x64.
  `tools.lock.json` pins each archive by address and SHA-256 and names the
  files taken from it and where they go under `src-tauri/tools/` (ignored by
  git): `ffmpeg/ffmpeg.exe`, `ffmpeg/ffprobe.exe`, `vips/bin/` whole (the
  programs need the libraries beside them), and `licences/` with each
  archive's own licence files and `THIRD-PARTY.md`, which says what is
  bundled, under which licence, and where its source is. The FFmpeg
  builder publishes a `.sha256` file for each package, and the lock's hash
  matches it. libvips publishes no checksum for its Windows archives: the
  lock's hash was compared with the digest GitHub shows for the release
  asset. The libvips archive holds no licence file but libvips's own; its
  libraries and their licences are listed in the build's repository (the
  table "libvips-web dependencies" of its `README.md` at the release's tag).
- The installer carries `licences\` beside the app (the resource
  `licences/` of `tauri.conf.json`, the tools being `tools/ffmpeg/` and
  `tools/vips/`): `node scripts/licences.mjs` writes it into
  `src-tauri/licences/` (ignored by git) from the tools' licence files, the
  typefaces' licences (`typefaces/`) and a generated
  `THIRD-PARTY-NOTICES.txt` of every crate linked into the Windows app
  (`cargo metadata --filter-platform x86_64-pc-windows-msvc`, normal
  dependencies, no procedural macros) and every npm package the page
  bundles (the dependencies of `package.json` with theirs, and the packages
  of the client build's modules, which the plugin in `vite.config.ts` writes
  to `target/front-end-packages.json`). It runs in `beforeBuildCommand`,
  after `bun run build`, so `bun run tauri build` and both workflows run it;
  it needs the tools fetched first.
- `node scripts/fetch-tools.mjs` downloads each archive to a temporary
  directory and refuses it, naming it, when its SHA-256 is not the lock's;
  only when all match does it unpack the listed files (an entry with `..`,
  an absolute path, a `:`, a name ending in a dot or a space, or a reserved
  Windows name such as `CON` or `NUL` refuses the archive; a download may
  take 10 minutes) into a directory that then takes the
  place of `src-tauri/tools/`. A stamp of the lock's hash beside them makes a
  later run do nothing. It needs Node 24 and nothing else: it reads `.zip`
  itself with `node:zlib`, so a pinned archive must be a `.zip` (no `.7z`,
  no Zip64). On a Mac it runs too; the files are Windows programs and are not
  run there.
- `node scripts/check-tools.mjs` runs the fetched tools, on Windows only:
  `ffmpeg -encoders` must list `libx264`, `libx265`, `h264_nvenc`,
  `hevc_nvenc`, `h264_qsv`, `hevc_qsv`, `h264_amf` and `hevc_amf`, and
  `ffprobe -version` and `vips --version` must answer. Its parsing is tested on a Mac
  (`scripts/check-tools.test.ts`); the real runs are the workflows'.
- To move to a newer release of a tool: change its entry in
  `tools.lock.json` (version, address, the SHA-256 worked out from the
  downloaded file and compared with the publisher's own where there is one,
  the paths inside the archive, listed with `unzip -l`), update
  `THIRD-PARTY.md`, run `node scripts/fetch-tools.mjs`, and open a pull
  request: the `check` workflow runs `check-tools.mjs` and the tests against
  the bundled libvips on Windows.
- The tools are run with no console window on Windows
  (`CREATE_NO_WINDOW` in `crates/engine/src/tools.rs`).

## Updates and releases

- At startup a release build asks
  `https://github.com/owleesoftware/lk-transcoder/releases/latest/download/latest.json`
  whether a newer version is out (`tauri-plugin-updater`, at most 10
  seconds; any failure is no answer). The page shows only "Checking for
  updates…" meanwhile. A newer version shows only Update required, and the
  engine is never started, so an old version never checks in; nothing newer,
  or no answer, starts the app. Installing is `passive` on Windows: the
  installer ends the app and starts the new version. A debug build skips the
  check (`bun run tauri dev` never asks).
- The updater checks each update against the public key in
  `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`). Until the real key
  is there it holds the placeholder `REPLACE_WITH_THE_UPDATERS_PUBLIC_KEY`:
  the app starts and checks as usual (the key is read only when an update is
  installed, which then fails), and the release workflow refuses to build.
- The key pair is the owner's: made with
  `bun run tauri signer generate -w ~/.tauri/lk-transcoder.key` in the
  owner's own terminal, the private half and its password set as the
  repository secrets `TAURI_SIGNING_PRIVATE_KEY` and
  `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (`gh secret set ... < file`), the
  public half pasted into `tauri.conf.json`. The private key never enters the
  repository, a log or a conversation. Losing it means no installed app can
  update again: a new key pair goes into a new release, and every user
  installs that release by hand once. A forged or broken answer of a
  "newer version" leaves the app on Update required with no way out but a
  fixed release: nothing unsigned is ever installed, and
  `requireSignedVersion` refuses an update whose signature was made for
  another version than the one announced.
- What runs where. On this Mac: the five checks, `scripts/e2e.sh`, and
  `node scripts/fetch-tools.mjs` (download and check only). On GitHub, on
  `windows-latest`: `.github/workflows/check.yml` on every pull request and
  every push to `main` (read-only, no secret), with two jobs. `check`: the
  tools fetched and checked, `cargo fmt --check`, clippy and
  `cargo test --workspace` with `--locked` and `LK_TRANSCODER_TOOLS` set to
  the bundled tools, the image tests once more with that path prefixed with
  `\\?\` (the form Tauri's resource directory takes on Windows, which the
  app simplifies with `dunce`), `bun run check`, `bun run test`.
  `installer`: the NSIS installer built as the release builds it, but with
  `bundle.createUpdaterArtifacts` set to false on the command line (no
  signing key, so the placeholder key does not matter), uploaded as the
  workflow artifact `installer`, kept 7 days. To install a pull request's
  build: `gh run download <run id> --repo owleesoftware/lk-transcoder
  --name installer`, then run the `-setup.exe` it holds. And
  `.github/workflows/release.yml` on a version tag only. A pull request is
  merged only with the `check` workflow green.
- A release: raise the version in `src-tauri/tauri.conf.json`, in the
  workspace's `Cargo.toml` and in `package.json`, merge, then push the tag
  `v<version>`. `.github/workflows/release.yml` runs on that tag only, on
  `windows-latest`: it checks that the tag is `v` and the version, that the
  three places of the version agree, that the tag's commit is on `main` and
  that the key is not the placeholder (`scripts/check-release.mjs`), fetches
  and checks the tools, runs the engine's tests with the bundled libvips
  (`LK_TRANSCODER_TOOLS`), then `tauri-apps/tauri-action` builds the
  installer, signs the update and uploads the installer, its signature and
  `latest.json` to a draft release. The last step makes the draft public
  only once those three are there (`check-release.mjs assets`), so
  "latest" never points at half a release. Every action is pinned to a
  commit, its version in a comment.
- Taking back a bad release: delete it (`gh release delete v<version>
  --repo owleesoftware/lk-transcoder`, and its tag), so that "latest", and
  with it `latest.json`, falls back to the release before; then fix forward
  with a higher version. Never re-release a lower or the same version: the
  updater only goes up, and an app that installed the bad version stays on
  it until a higher one is out.
- The installer is not code-signed: Windows SmartScreen asks once
  ("Run anyway").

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
- A failure's detail is sent to the server and shown in the app with the
  data directory's path replaced by `<data folder>`: a tool's last line
  often quotes a file, and the path holds the name of the system's account.
- A signed address of the storage must be `https`; plain `http` to
  `localhost` or `127.0.0.1` is taken only when the paired server's own
  address is one of those two (`signed_address_allowed` in
  `crates/engine/src/code.rs`).
- `make_image` is bounded: a source of more than 300,000,000 pixels is
  refused before it is decoded (a 69-byte PNG can claim 65535 by 65535),
  each run of an image tool is killed after 10 minutes (`IMAGE_TOOL_LIMIT`,
  a parameter of `tools::run`), the shrink makes at most 12 smaller tries,
  each with the source's proportions (`fit`), and a result outside the
  recipe's limits or larger than its source is an error, never sent.
- libvips 8.18.7 reads a JPEG with an Ultra HDR gain map (as recent phones
  write) with `uhdrload`, ahead of `jpegload`. The app takes it as a JPEG.
  `keep=all` keeps the gain map, scaled, in a JPEG result, which `vipsheader`
  then reads as `uhdrload` too; a WebP or AVIF result does not carry it.
- The facts of an image are read with `vipsheader -f <field>`, one field a
  run, never from the listing of `vipsheader -a`: a metadata value (a PNG text
  chunk, say) may hold newlines and forge a `name: value` line there. Even
  `-f` can be forged by a file in libvips's own `.v` format: it keeps the
  fields of the picture it was saved from, so a `.v` saved from a JPEG
  answers `vips-loader` with `jpegload`. Such a file (it begins with the
  bytes `b6 a6 f2 08`, or the same reversed) is refused as "Not an image the
  app can read" before any tool runs. A field
  the file does not have makes `-f` exit 1 with the last line
  `vips_image_get: field "<name>" not found` (`orientation` on an AVIF,
  `heif-compression` on anything but HEIF); a PNG or JPEG without the tag
  still answers `orientation` 1.
- FFmpeg 9.1 takes every argument of the video encode as the plan wrote it
  (`encode_args` in `crates/engine/src/video.rs`) but one: `-map 0:v:0`
  counts a cover picture as a video stream, and a cover listed first (its
  `udta` box ahead of the tracks) is then mapped and the encode fails, where
  the probe skips covers; the encode maps `0:V:0`, the first video that is
  not a cover. The encode keeps each displayed frame's time relative to the
  first frame, and the step between the video and the audio; the muxer moves
  the start to zero, so the absolute start is not kept, and packets an edit
  list hides are not encoded (the tests compare displayed frames, never
  packets). What it does with the rest:
  `-noautorotate` leaves the pixels as stored and copies the source's display
  matrix to the result by itself, a mirrored one too, through a `scale`
  filter as well; without it the pixels are turned and the matrix is gone.
  `-map_metadata 0` with `-movflags use_metadata_tags` keeps the container's
  tags (`com.apple.quicktime.make` among them, which a plain MP4 drops) and
  the streams' own language, handler name and creation time. But it writes
  the creation time twice, in the movie header and as a key of its own, and
  ffprobe reads it back as `<time>;<time>`; no muxer option writes one
  without the other, and clearing the key loses the time altogether. A
  stream copy without `-map_metadata 0` drops the creation time (the test
  clip `rotated` has none). A colour tag given only as an output option, on
  frames that carry none, is not written: the frame's own tag wins; the
  decoded frames carry the source's tags, so the options change nothing for
  a source that has them.
- An MP4 cut off after its index encodes with exit 0 to a shorter result
  (ffprobe still reads the whole duration from the index), and an encrypted
  one encodes to half its length: only `check_result` catches either.
- A GPU encode (`encode_args` in `crates/engine/src/video.rs`: NVENC
  `-preset p5 -rc vbr -cq <n> -b:v 0`, Quick Sync `-preset medium
  -global_quality <n>`, AMF `-quality quality -rc cqp -qp_i <n> -qp_p <n>`,
  plus `-qp_b <n>` for H.264 only: FFmpeg 9.1's `hevc_amf` has no `qp_b`)
  that fails, whose result fails `check_result`, or that runs past the
  12-hour `ENCODE_LIMIT` (a driver that hangs) is made once more in
  software, with 12 hours of its own. The GPU arguments are checked as lists
  only: no machine of the tests has such a GPU.

## Guardrails

- Never force-push to or delete `main`. A hook blocks it.
- Do not weaken CI, skip tests or lower thresholds to make a change pass.
- Secrets live outside the repo. Reading `.env*` is denied.
- A pull request is merged only with its checks green.

Last updated: 2026-11-29
