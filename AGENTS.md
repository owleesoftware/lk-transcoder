# lk-transcoder

Transcoder app for Lightkeeper.

Part of Lightkeeper, built at owleesoftware in the owlee software factory. The
shared conventions, skills and hooks come from the factory's plugin
(`owlee-factory@owlee-software-factory`). The project's decisions, designs
and current state are in its brain, `../lk-cerebrum` when checked out beside
this repo. This file holds only facts about this repository.

## Build

- `bun install` once, then `bun run tauri build` on Windows: it builds the
  front end into `build/` and the NSIS installer (the only bundle target),
  whose one resource is the licences folder (below). The installer carries no
  FFmpeg or libvips: the app downloads them (see "The tools"). A release is
  built by the workflow (below), not by hand.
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
it, as the toolbox lays them out), else from the path (`brew install vips` on a
Mac), and fail, never skip, without them. They make their own pictures; the
kept files are `crates/engine/tests/fixtures/animated.webp` (three frames of
noise, made with `vips` and `img2webp`), `hevc.heic` (64 by 48 of
Gaussian noise, made with `vips gaussnoise`, `bandjoin`, `cast` and
`copy ...[compression=hevc,strip]`, because the pinned Windows libvips has
no HEVC encoder) and `tiled.heic` (7773 bytes: 320 by 240 of grey noise, a
red block at the top left and a green one at the top right, in 128 px tiles,
turned and mirrored so that it reads upright as 240 by 320, red at the top
left and green at the bottom left), made with `heif-enc` 1.23.7:

```sh
vips gaussnoise n.v 320 240 --mean 128 --sigma 2 && vips cast n.v n8.v uchar
vips bandjoin "n8.v n8.v n8.v" q.v
vips draw_rect q.v "255 0 0" 0 0 80 60 --fill && vips draw_rect q.v "0 255 0" 240 0 80 60 --fill
vips copy q.v q.png
heif-enc --cut-tiles 128 --rotate-cw 90 --flip-h -q 50 -o crates/engine/tests/fixtures/tiled.heic q.png
```

`heif-info` shows a grid of 2 by 3 tiles of 128 px, `angle (ccw): 270` and
`mirror: horizontal`. A HEIC is decoded by FFmpeg (see "Picture jobs"), so the
tests that decode one (`odd_images` in `tests/image.rs`, the HEIC tests of
`tests/picture.rs`, `an_ordinary_image_job_of_a_heic_is_done` in
`tests/job.rs`, `a_heic_over_the_pixel_limit_is_refused_before_it_is_decoded`
in `tests/image.rs`) need `ffmpeg` and `ffprobe` too, which Homebrew's own has
with HEIC; `odd_images` also makes an animated GIF with `ffmpeg` alone
(`Pictures::animated_gif`, five frames of `testsrc2`, 40 by 30), never through
`Clips`, so the image tests need no `zscale`. Every test is written to run on
a Mac and on Windows
(Windows is proven by the `check` workflow, below). None reaches the
network but two ignored ones, which the `check` workflow runs on Windows:
`fetches_the_pinned_tools_for_real` (`crates/engine/tests/toolbox.rs`), the
toolbox's real download of the pinned tools, and
`the_app_downloads_the_pinned_tools_for_real` (`src-tauri/tests/app.rs`), the
same through the app's gate (the real toolbox and the system's host, from
`missing` to `ready`, with no key: Connect is next). The toolbox's tests
that count requests give a download 30 seconds without a byte (`pacing`),
which also bounds the wait for an answer's headers, so that a loaded runner
never makes a slow answer another try; only those about a stall take 300
milliseconds (`stalls`). Where a test needs the system, it asks in a way of each: the
children of the test process come from `ps` on Unix and from
`Win32_Process` through PowerShell on Windows (`children` in
`crates/engine/tests/support/mod.rs`), and the test of a tool's large output
writes it with `/bin/sh` or PowerShell.

The video tests need `ffmpeg` and `ffprobe` built with x264, x265 and
libzimg (the filters `zscale` and `tonemap`, for the tone map of HDR), from
`$LK_TRANSCODER_TOOLS` (`ffmpeg/` under it) when it is set, else from the
path, and fail with that sentence without them (`Clips::new` asks
`ffmpeg -filters`). Homebrew's own `ffmpeg` 9.1 has no `zscale`: on a Mac it
is `brew install homebrew-ffmpeg/ffmpeg/ffmpeg --with-zimg` (the tap's
formula, 9.1 with x264 and x265). With Homebrew's own, every test that
makes a clip with `Clips::new` fails there; the pinned Windows build has both
filters, so the `check` workflow runs them all. The tests of a video's
pictures (`tests/frames.rs`) make theirs with `Clips::plain` (x264 and x265
only), so they run with Homebrew's own, but
`thumb_is_the_middle_frame_turned_and_tone_mapped`, whose HDR clips are
tone-mapped, takes `Clips::new`. `Clips::ramp_clip` is 640 by 360 at
25 frames a second, every pixel grey 25 × t (drawn in RGB with `geq`),
`Clips::one_frame` a single frame of grey;
`Clips::long` stands in for a large video on R2, 20 minutes and 240 MB
(160 by 90, a key frame each second, a constant 1.6 Mb/s padded by x264's
`nal-hrd=cbr` filler, made in about 5 seconds), served by `Counted`
(`crates/engine/tests/support/ranges.rs`), a stand-in bucket on a socket of
its own that counts the bytes of body it managed to send (wiremock writes
every body whole, whether the reader stays or not). They
make their own clips, two seconds of `testsrc2` and a tone, 640 by 360 unless
a test says otherwise (`crates/engine/tests/support/clips.rs`); no video file
is kept, only the small probe answers under `crates/engine/tests/fixtures/`.

The tests of one binary run at once, and on a Windows runner (four cores)
one test's encodes ate another's time bound. So a test that encodes holds
a lock of the binary for its whole length (`support::heavy` and
`support::alone`, an async `RwLock`), in five test files: every test of
`tests/engine.rs` that encodes takes it `alone`, so those run one at a time,
and so does each test whose assertion is a time bound of two seconds or
less on a child process (`cancel_kills_the_tool` in `tests/image.rs`,
`cancel_kills_the_encode` in `tests/video_encode.rs`,
`find_gpu_on_a_machine_without_one` and `a_tool_that_goes_quiet_is_ended`
in `tests/video_gpu.rs`, `a_done_whose_answer_was_lost_is_not_reported` in
`tests/job.rs`, under a client limit of 300 milliseconds,
`a_zero_length_or_unreadable_video_fails_without_hanging` in
`tests/frames.rs`); the other tests that encode in `tests/image.rs`,
`tests/job.rs` (the picture jobs' that encode among them),
`tests/video_encode.rs`, `tests/video_gpu.rs` and `tests/frames.rs` take it
`heavy`, beside one another but never beside those. The picture jobs' tests in
`tests/job.rs` make their clips with `Clips::plain`, so they run with
Homebrew's own FFmpeg; its other video job tests take `Clips::new`. The other
files rely on being alone in their binary: each
test file is a binary of its own, and `cargo test` runs one binary after
another, so no lock is needed across them. `tests/video_probe.rs` makes
clips in one test (`refusals_name_what_was_found`), which asserts no time;
`tests/e2e.rs` is one ignored test that `scripts/e2e.sh` runs by itself;
`tests/api.rs`, `cache.rs`, `download.rs`, `ranged.rs`, `raw.rs` and
`upload.rs` encode nothing; `tests/picture.rs` runs FFmpeg only in its HEIC
tests, which take `heavy`.
Tests that run no encode take nothing, but for
`a_cancel_during_a_ranged_read_stops_it` in `tests/ranged.rs`,
`a_cancel_during_a_ranged_read_stops_the_job` in `tests/job.rs` and
`a_loop_or_an_offset_past_the_end_ends_the_walk` in `tests/raw.rs`, whose
bound is one second: they take `alone`. `tests/raw.rs` builds its RAW
containers in memory (`crates/engine/tests/support/raws.rs`: a RAF, the
eight TIFF families laid out as their makers do, with stub JPEGs that
parse and are never decoded, a 160 by 120 thumb and an 8000 by 5000
lossless decoy, and a CR3 laid out byte for byte as `lk-web`'s `cr3`
builder) and keeps no RAW file; its one ignored test reads real ones from
the folder `LK_RAW_SAMPLES` names (see "Picture jobs").

## The key and the app layer

- The API key is kept only in the system's credential store (the Credential
  Manager on Windows, the Keychain on a Mac), through the `keyring` crate:
  service `Lightkeeper Transcoder`, account `transcoder`, the secret the JSON
  `{"server", "key", "account"}` (`src-tauri/src/store.rs`). It is never
  written to a file, a log, the view, an event or an error's text.
- `src-tauri/src/app.rs` (`App`) does everything the commands do and has no
  Tauri type in it, so `src-tauri/tests/app.rs` tests it as plain Rust with
  the `Memory` store, a fake `Host` and `wiremock`. `src-tauri/src/lib.rs` is
  the thin layer: twenty commands (`view`, `connect`, `set_paused`,
  `set_force_software`, `set_limits`, `fetch_tools`, `cancel_fetch_tools`,
  `set_tools_dirs`, `set_scratch_dir`, `retry_scratch` (see "The scratch
  disk"), `choose_folder` (the system's folder picker, through
  `tauri-plugin-dialog` from Rust; the page gives no path),
  `search_drives` and `set_drive_folder` (see "Drives"), `show_licences`,
  `open_lightkeeper`, `clear_cache`, `check_in_again` (one check-in more
  after `update_required`),
  `disconnect`, `quit`, `keep_working`), the update's two
  (`update_check`, which takes `again`, and `update_install`, from
  `src-tauri/src/update.rs`),
  twenty-two in all, the events `view` and `close-asked`, and the window's
  close.
  Each command has its own permission (`src-tauri/build.rs`);
  `capabilities/default.json` grants those and the listening to events,
  nothing else (none of the updater plugin's own commands: the update is
  asked from the back end).
- `show_licences` (`src-tauri/src/licences.rs`) opens the installed
  `licences` folder in the file manager: the resource directory's
  `licences`, simplified with `dunce` (Windows gives it as `\\?\C:\...`),
  never a path from the page (the command takes no argument, so its permission
  `allow-show-licences` reaches that folder only). It starts
  `%SystemRoot%\explorer.exe` with the folder as its one argument through
  `std::process::Command` (no crate or plugin added; `open` on a Mac and
  `xdg-open` elsewhere, for development), behind the `Opener` trait that
  its tests replace; Explorer answers 1 even when it opened the folder, so
  only a failure to start it counts. A folder that is not there, or a file
  manager that cannot be started, is the error `licences`, and Settings
  then says "the folder could not be opened." under the button.
- `open_lightkeeper` (`src-tauri/src/lightkeeper.rs`) opens the person's default browser at
  `https://app.lkpr.site/queue?add=transcoder`, where the web client opens
  its "add transcoder" form: Connect's quieter button "get a code in
  lightkeeper", under Connect. The address is the product's public site, a
  constant in the Rust code, and the only one the app opens; the command
  takes no argument, so its permission `allow-open-lightkeeper` reaches
  nothing else. It goes through the same `Opener` seam as the licences: on
  Windows the Shell's `ShellExecuteW` with the verb `open` (through
  `windows-sys`, which Tauri already links), the handler Windows has for
  `https`, with no shell and no program looked for on the path
  (`explorer.exe` with an address that has a query string is not reliable),
  on a short-lived thread of its own that initialises COM for itself
  (`CoInitializeEx`, apartment-threaded, OLE1 DDE off) and uninitialises it
  before it ends, as the Shell asks, since the handler may be a Shell
  extension (a worker of the async runtime has no apartment);
  `open` on a Mac and `xdg-open` elsewhere, for development. No opener
  plugin is used, so none of its permissions exists to grant. A browser that
  cannot be opened is the error `browser`, and Connect then says "the
  browser could not be opened. go to app.lkpr.site and open queue." under
  the button, in a live region that is always in the page. `scripts/smoke.ps1`
  presses it on the runner (below).
- One copy of the app runs at a time: `tauri-plugin-single-instance` makes a
  second launch bring the first window to the front and end. Behind it,
  `Engine::start` takes an exclusive lock of the system on
  `<data_dir>/lock` before it touches `originals/` or `work/` (in the
  scratch root, see "The scratch disk"), held until the engine's loop
  has ended (the system frees it when the process dies); a second engine on
  the same folder is refused with "Another copy of the app is already using
  this data folder." A scratch root other than the data folder has a lock of
  its own, `<root>/lock`, taken the same way and held as long: another copy
  of the app, with another data folder, may have chosen the same folder, and
  is refused it (`StartError::ScratchInUse`).
- Closing with a job in hand raises a question; a second close within 3
  seconds of an unanswered question does nothing, a later one quits
  (`on_close` in `lib.rs`), so a broken page never traps the user.
- `App::quit` cancels before it waits: the download and the probe of the
  tools (`closing`) and the engine (`Handle::ask_to_stop`); then it takes
  `lifecycle` and stops the engine and waits for it, as in the ordinary case.
  The last resort is `QUIT_LIMIT`, 10 seconds: after it the quit returns and
  the app ends whatever still holds `lifecycle`, so no wait can trap the
  window (`quit_returns_while_something_never_lets_go`).
- Two tests use the real credential store, each under a service name of its
  own (never the app's), and remove their entry however they end. They are
  ignored; a person runs them by hand:
  `cargo test -p lk-transcoder --lib keyring_round_trip -- --ignored` and
  `cargo test -p lk-transcoder --test app keyring_through_the_app -- --ignored`
  (the second connects, starts again without a code and disconnects through
  `App`). They pass on a Mac; the `check` workflow runs both on Windows, each
  a step of its own, against the runner's Credential Manager.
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

- Connect, Work, Settings and the scratch screen (`src/lib/screens/`) only draw the `View` the
  back end sends and call it through `src/lib/app.svelte.ts`, which takes
  the back end as an argument so that tests pass a fake.
  `src/lib/backend.ts` is the only module that imports `@tauri-apps/api`.
- Every word and sentence is in `src/lib/text.ts`; sizes are in decimal
  units.
- Everything the app shows is in lowercase, sentence starts and the product's
  own name included ("lkpr transcoder", the window's title and the
  program's name in Windows too; "lightkeeper transcoder" up to 0.6.0): a capital is rare and deliberate (Seb,
  2026-11-29). The few kept are units and abbreviations (MB, GPU, PC), other
  makers' names as they write them (FFmpeg, NVENC, Dolby Vision) and the
  names in the legal line. `text.test.ts` fails on any other capital in
  `text.ts`. The sentences the engine gives a failed job (`detail`) start in
  lowercase too. Not lowered: what a tool said in its own words, the
  licence files, and the name of the entry in the credential store
  (`SERVICE` in `src-tauri/src/store.rs` stays "Lightkeeper Transcoder", or
  an installed app would lose its key).
- Work shows, top to bottom: the header, the switch "enabled", the job in
  hand, "processed" (two cards side by side, "images" and "videos", from
  the status's `stats`, see "What was processed": the name with a small
  picture of the kind, the count large and grouped in thousands, then
  "originals" and "variants" with their sizes from `bytes()`; zeros shown
  as zeros; lines of words joined by dots until 0.2.1, which Seb threw out
  on 2026-11-30), "last results" (when there are any), "scratch disk" (a
  card too, see "The scratch disk"), then the version and "check for
  updates".
- The window starts at a share of its screen (`first_size` and `place` in
  `src-tauri/src/lib.rs`; Seb, 2026-11-30, who drew it to that size on a 4K
  screen scaled to 175%): six tenths of the width and 78 hundredths of the
  height of the screen's work area, in the pixels the system scales, never
  under 720 by 560 where the screen has the room, never over 1440 by 1000,
  never over the work area, and centred. `tauri.conf.json` makes the window
  hidden at 720 by 560 (`visible` false), and the first thing `setup` does
  is size it and show it, so it is never seen at another size first; a
  screen that answers nothing leaves it at 720 by 560, shown. The size is
  not remembered: every start is sized anew. Only a Windows PC proves
  `place` (the test is of `first_size` and of the configuration).
- Work says how the connection stands with a light before the words
  (`lights` in `Work.svelte`): the main green, glowing, for online (the
  `glow` animation of `src/app.css`, still when the system asks for less
  motion), grey while connecting, orange when the server cannot be reached.
  The words say it all; the light is hidden from a screen reader.
- Work's switch is "enabled": on while the app takes new work (the status's
  `paused` false), off while it is paused; turning it off is
  `set_paused(true)`, on `set_paused(false)`. The back end keeps `paused`;
  only the page says it the other way round. The hint under it says what
  the state shown means: "takes new work as it comes." when on, "finishes
  the job in hand and takes no new one." when off.
- The view's `tools` is the gate (`ToolsView` in `src-tauri/src/app.rs`,
  `src/lib/app.svelte.ts`): `state` (`checking`, `missing`, `downloading`,
  `failed`, `ready`; anything but `ready` shows the Tools screen before
  Connect or Work), `pins`, `ffmpegDir`, `vipsDir` and `downloadFailed` (a
  download asked for with working tools in place failed, and those are still
  used). Two things differ from the plan's type: `missing.reason` is a word
  (`file`, `tool`, `encoder`, `removed`, or `null` when the download is
  simply not there) with `name` beside it (the file's name, the tool or the
  encoder), and `failed.reason` may also be `busy` (another copy of the app
  holds the data folder) or `refused` (with `name`, the pin whose address
  the server refused). `removed` is a file of the download gone at the look
  right after a download that went well: "<file> was removed after the
  download, perhaps by an antivirus program. allow it there, or use a copy
  of your own." (a start that finds a file gone says only that the download
  is not there). `refused` is "<name> could not be downloaded from its
  maker's address. use a copy of your own, or look for a newer version of
  this app." With both tools set to folders of one's own the Tools screen
  says nothing of a download and has no download button; while it is
  `checking` with a folder of one's own set, the folder fields are shown
  (a change cancels the probe). A folder that is not a whole path is refused with the word
  `folder`, which the page says as "enter the whole path of a folder, or
  leave it empty." While a job is in hand, `fetch_tools` and
  `set_tools_dirs` answer `job` and change nothing, and Settings disables
  them. Neither stops the engine while a check-in is out: the engine's
  `stop_if_idle` waits for its answer (sending none meanwhile), and when it
  brings a job, the job goes on and the command answers `job` too. Every way
  out of the engine's loop answers a `stop_if_idle` that waits: a check-in
  refused its key ends the loop (`true`, the status `unauthorized`), and the
  command then forgets the key and shows Connect with the notice
  `unauthorized`, which stays when the gate goes on with no key. A check-in
  answered 426 `update_required` (`ApiError::is_update_required`: that
  status with that code only; any other refusal is still a server away)
  ends the loop the same way, the status `update_required`
  (`Connection::UpdateRequired`): the job in hand is cancelled and reports
  nothing (the server has put it back, and its routes answer 404), its work
  directory goes, no check-in follows by itself, and the screens' commands
  are still served. One check-in is sent when the page asks for it
  (`check_in_again`, `Handle::check_in_again`, answering `CheckedAgain`):
  taken, the work starts again from its answer and the connection is
  `online`; refused `update_required` again, or not answered, nothing
  changes; refused its key, the status is `unauthorized` and Connect
  follows. At work it sends nothing and answers `working`. Like every
  check-in of the work, it first asks whether the tools are there: without
  them it sends nothing, answers `tools_missing` and sets the status's
  `toolsMissing`, so the app stops the engine and shows the Tools screen
  rather than take work without its tools; and, with a scratch folder of
  one's own, whether it is still there (see "The scratch disk"): without
  it, nothing is sent, the answer is `scratch_missing` and the status's
  `scratchMissing` is set, so the app shows the scratch screen. `App` holds
  `lifecycle` while that check-in is out, as `clear_cache` does, so a stop
  of the engine (a disconnect, tools gone, a key refused) waits for its
  answer and then owns the handle alone: no loop goes on after a
  disconnect, and the data folder's lock is free for a reconnect at once
  (`a_disconnect_during_a_check_in_asked_again_leaves_nothing_running`). A
  quit asks the loop to stop first, which ends the check-in. The key is kept, and the view stays
  on Work with that connection, which the page shows as Update required. A command of
  the page that fails as a command (a refused permission, a broken bridge)
  is never swallowed: `fetch_tools` then shows "the
  download failed. check the connection and try again." on the Tools screen
  and "the download failed. the copies already here are still used." in
  Settings, and the folder picker "the setting could not be saved. try
  again.". That failure of `fetch_tools` is cleared by a download that shows
  its progress and by a change of folders, and a file, tool or encoder
  missing is said over it. A `cancel_fetch_tools` that fails as a command
  says nothing: the download goes on and shows its progress (saying it
  failed would be untrue), and cancel can be pressed again.
  `downloadFailed` is cleared by any look that finds the tools passing
  (the fallback after a failed download sets it again) and by a change of
  folders.
- Settings ends with the version and the app's notices: the copyright line
  ("copyright (C) 2026 Owlee Software Ltd."), that it is free software under
  the GPL, version 3 or later, with no warranty, and where the licences are,
  with the button "show licences" (`show_licences`, above).
- Vitest runs two projects (`vite.config.ts`): `node`, where the screens are
  rendered to text with `svelte/server`, and `dom`, the `*.dom.test.ts`
  files, where a screen is mounted in `jsdom` with Svelte's browser build
  and typed into a character at a time (`Settings.dom.test.ts`, the fields
  of Limits; `Work.dom.test.ts`, the scratch disk's "change folder…" and the
  switch "enabled" pressed).
- The theme is copied from the web client by hand, to keep in step by hand:
  `src/app.css` is its `src/app.css` (comments about the web client's own
  files taken out, and its `choice` utility, unused here, whose `data:` image
  the window's policy blocks; the policy blocks inline styles too, so
  `src/app.html`'s element for the page is styled by `.page-root` there), and `Button`, `Field`, `Notice` and `Toggle` in
  `src/lib/components/` are its components with their icons left out
  (`Toggle` also takes `describedby`, and, having no icon, tells its knob
  from its track by colour alone: grey on the field's ground when off, dark
  on the main colour when on, each held to 3 to 1 in both themes by
  `Toggle.test.ts`). The fills are the web client's too (Seb, 2026-11-30):
  `Button` carries `lit` (the grain and a faint yellow light at its two
  ends), with solid black words on the main colour and white words on the
  red, and notification, neutral, warning and error are the web client's
  slightly darker ones; `src/theme.test.ts` and `Button.test.ts` hold it.
  `static/grain.png` is this repo's own.
  Three things are this app's own and not the web client's (Seb,
  2026-11-30). The `field` utility is smaller: 40 pixels tall (`py-1.5`, an
  edge of two pixels) with the corner of a button (`rounded-xl`), where the
  web client's is 58 with a larger corner, drawn for a sign-in form and far
  too large beside this app's text and buttons; `src/theme.test.ts` holds
  it. `Button` takes `on` (`page` or `card`): a `secondary` button takes the
  ground it is not on, `surface` on the page and `page` on a card, so that
  it stands off a card. And `Icon.svelte` draws the app's three small
  pictures itself (`images`, `videos`, `folder`: line drawings in a square
  of 24, hidden from a screen reader), with no icon package added.
  The typefaces are the same `@fontsource-variable` packages, bundled, so no
  request leaves the app for a font.
- The app's icon is the emblem of the Lightkeeper logo (the L and the sun)
  on a tile of the dark theme with round corners: `src-tauri/icons/icon.svg`,
  its shapes and colours copied by hand from the web client
  (`src/lib/assets/icons/logo.svg`, `src/lib/icons/logo.mjs` and the tokens
  `page`, `ink`, `sun-hot`, `accent` and `sun-glow` of its `src/app.css`).
  The emblem is two thirds of the tile's side, a little more than on the web
  client's own tile, so that it reads at 16 pixels in a taskbar. Every other
  file in `src-tauri/icons/` is made from it by `bun run icons` (`tauri icon`,
  which also writes folders for phones that the script removes): run it after
  the drawing changes and commit what it writes. Windows takes `icon.ico`
  (16 to 256 pixels) for the program, its window, its shortcuts and the
  installer.
- The taskbar draws a running program's icon from the Windows shell's own
  copy of it, not from the file: the window gives Windows a small icon only
  (Tauri sets no large one). An update that brings a new icon therefore
  showed the old one in the taskbar until the user signed out (seen with
  0.1.2 on 2026-11-29: the title bar had the new icon, the taskbar the old).
  So the installer tells the shell that icons may have changed after every
  install and update: `src-tauri/windows/hooks.nsh`, the post-install hook
  that `bundle.windows.nsis.installerHooks` names (`SHChangeNotify` with
  `SHCNE_ASSOCCHANGED`).
- The product's name was "lightkeeper transcoder" up to 0.6.0 and is "lkpr
  transcoder" from 0.6.1. The identifier (`software.owlee.lightkeeper.transcoder`,
  the data folder and the app's ID in Windows) and the program's file name
  (`mainBinaryName` `lk-transcoder`, checked by `builder_builds_its_context`)
  did not change. Tauri's installer finds an earlier install by the product's
  name, so `src-tauri/windows/hooks.nsh` carries the move: before any file is
  copied, while the old name has an uninstall entry and the new name none, the
  install goes into the old entry's folder (`InstallLocation`), over the old
  program, and the empty folder the installer had made for the new name goes;
  after the install the old uninstall entry and the old key under the
  publisher are removed (unless another copy of the old name is still in
  another folder), the old Start menu and desktop shortcuts that start this
  program are renamed to the new name (removed when one of the new name is
  there: an update makes no shortcut), and Windows Search's cached picture of
  the app (`AppIconCache\<scale>\software_owlee_lightkeeper_transcoder` under
  `Microsoft.Windows.Search_cw5n1h2txyewy\LocalState`, a 96 by 96 picture
  kept from the very first build's blue square) is deleted from every scale,
  before the `SHChangeNotify`. Names that are data keep the old name on
  purpose: the credential store's `SERVICE`, the scratch folder
  `lightkeeper-transcoder` and the scratch proof's bytes.

## The scratch disk

- The originals downloaded (`originals/`, the cache, `crates/engine/src/cache.rs`)
  and the work folder (`work/`, one folder per job, emptied at each start)
  live in the scratch root; the lock, `settings.json`, `tools/` and the GPU
  trial's files stay in the data folder always. `settings.json`'s
  `scratchDir` (an absolute path, read like `ffmpegDir`) is the folder the
  person chose; absent, the scratch root is the data folder itself (where
  every install kept them before), set, it is
  `<scratchDir>\lightkeeper-transcoder`: the app never works directly in the
  chosen folder, which may be `D:\` or hold a `work` of the person's own.
  The engine's `Config::scratch_dir` is that root, resolved by the app
  (`scratch_root` in `src-tauri/src/app.rs`). No limit is added: the
  download's check of free space asks the cache's folder, so the scratch
  drive. The status carries `scratchFreeBytes`, the free space of the scratch
  root's drive (`null` when the system cannot be asked), beside `cacheBytes`.
- Before an engine starts with `scratchDir` set, the app makes the scratch
  root and proves it can write there (`prove_writable` in `engine.rs`: a
  small file made and removed; the folders on the way are made one
  `create_dir` at a time and recorded, and when the proof fails only those
  are removed again, deepest first and only when empty: a link or a
  junction already there, its target unplugged, is never removed). The engine then takes the
  root's lock, makes `originals/`, empties `work/` and writes there; what
  fails in a scratch root other than the data folder is
  `StartError::ScratchUnusable` (or `ScratchInUse`), never the data
  folder's error. When any of it fails, no engine starts, the key is kept,
  and the view says `scratch.unusable`: the page shows the scratch screen in place of Work
  (after the tools gate, never over Connect or Update required), "the folder
  <path> cannot be used: it cannot be made or written to, or another copy of
  the app is using it. if its drive is unplugged, plug it back in and try
  again, or choose another folder.", with "try again" (`retry_scratch`,
  the error `unusable` while it still fails), "choose another folder" and
  "use the app's own folder" (`set_scratch_dir`). The app never falls back
  to the data folder by itself: a silent fallback would fill the drive the
  person meant to spare. Without `scratchDir`, a data folder that cannot be
  used is Connect with `data_dir`, as before. `scratch.unusable` is set only
  while the scratch folder is what fails: Connect for another reason, the
  tools gate taking over and an engine started each clear it, and
  `retry_scratch` answers `unusable` only then.
- A scratch drive that goes away while the engine runs: before each
  check-in with no job in hand, the engine looks that the root still holds
  `originals/` and `work/` as folders (a look only: nothing is written, so
  an idle external disk may spin down, and a full drive is no reason to
  stop: a job then fails for space, as before), as it asks for the tools;
  when not, it sends no check-in, so it takes no job and
  fails none, and the status says `scratchMissing`. The app then stops the
  engine (`stop_if_idle`, as for tools that vanish) and the gate's usual
  path shows the scratch screen; "try again" brings it back once the drive
  is there. A job already in hand when the drive goes fails as it would
  have.
- `set_scratch_dir(dir)` (empty or `null` is the app's own folder) is ruled
  as `set_tools_dirs` is: `folder` for a path that is not whole, nothing for
  the same folder with the engine running, `job` while a job is in hand
  (also when the check-in out brings one), then the engine stops, the new
  root is made and proved (`unusable`: nothing saved, the engine started
  again as it was), `scratchDir` saved (`settings`: nothing changed), and
  the engine started there through the gate. When the engine refuses the
  new place (a file in its way, another copy holding it), the setting goes
  back, the engine starts again in the old place, and the answer is
  `unusable`: nothing was deleted. Only once the engine works in the new
  place is the old one cleared: the cache's own files in its `originals/`
  (and the folder when then empty) and its `work/`, then the old root's lock
  and the root itself when it was a `lightkeeper-transcoder` of the app's
  making and is then empty. The two places are compared as the system
  resolves them (`canonicalize`): the same folder under another spelling is
  not cleared, and the spelling the person gave is kept. Nothing is copied
  across drives; nothing else is removed, never the data folder, never a
  folder that holds the new root, and a place that cannot be reached is
  left alone.
- Work's "scratch disk" (`src/lib/components/ScratchDisk.svelte`; in
  Settings until 0.1.5, and there no more: one home for a setting; once
  "downloaded originals") is a card that shows the folder in use and little
  else (Seb, 2026-11-30: "that's all that matters here, the current scratch
  disk"): the view's `scratch.root`, whole, which is the scratch root as
  the app resolved it (the data folder, with "the app's own folder" under
  it, or `<scratchDir>\lightkeeper-transcoder`); "used by this app" (the
  cache's bytes) and "free on this disk" (left out when the system cannot
  be asked); and the buttons "change folder…" (the system's picker; the
  folder chosen is saved at once), "use the app's own folder" (only while
  another is chosen) and "clear cache". The first two are disabled while a
  job is in hand. Nothing is typed there and nothing is explained: until
  0.2.1 it had a field for the folder, empty for the app's own, and four
  sentences (what is kept and for how long, that empty is the app's own
  folder, that a change removes the originals kept before), all taken out.
  The card still has a sentence for each of `folder` ("that is not the
  whole path of a folder.", which a picker never gives), `unusable`, `job`
  and `settings` (the `job` sentence goes when the job in hand ends).

## Drives

- A store kept on a drive (a folder on this PC, a disk plugged in, or a
  network share) has no path on the server: nobody types one (Seb,
  2026-12-06). The web client claims the folder and writes its marker,
  `.lightkeeper-store`, `{"store": "<location id>", "proof": "<secret>",
  "claimedAt": "<time>"}`; each transcoder finds the folder itself and tells
  the server where, so a job's `source` carries this PC's own path (see "Local
  gotchas"). The finder is `crates/engine/src/drives.rs`; the places it looks
  from are the system's (`Host::drive_roots`, `src-tauri/src/roots.rs`).
- The check-in's answer names the drives wanted (`drives`: `locationId` and
  `name`, the library's claimed drives; an answer without it, or `null`, wants
  none). The folders found are kept in `settings.json` as `drives`, the
  location id to the path, and are read again before every check-in: only a
  folder whose marker is there and names its store is sent, with the
  marker's proof, as `drives` (`locationId`, `path`, `proof`), always, an
  empty list when none is found (the server then keeps exactly those); a path
  the server would refuse (not 3 to 260 characters, a control character, or
  not `\\host...`, `X:\...` or `/...`) is never sent, since the server
  refuses the whole check-in for it. The reads run on threads that may wait
  (`spawn_blocking`): the check-in waits only for the drives found at the
  last look (at the start, every drive kept); a drive missing then is read on
  a thread no check-in waits for, and its answer counts at the next check-in
  after it comes, so a share whose computer is off (the system's timeout is
  tens of seconds) never holds the work.
- The search, for the drives wanted and not found: at the first answer that
  names one, at once when an answer names one not named before, on "search
  again" (`search_drives`; once more after the search under way, when one
  is), and otherwise every 10 minutes while one is missing; none while every
  drive is found. It runs on a thread of its own, beside any job. From each
  root: the marker at the root, then one and two levels down, the shallower
  first; names that start with `.` or `$`, `System Volume Information`,
  `Windows`, `Program Files`, `Program Files (x86)`, `ProgramData`,
  `AppData` and `node_modules` (in any case) are not entered, nor is any
  store's folder; a folder that cannot be listed is passed over; the first
  folder found for a store is its own. A marker is read only as a JSON object
  (at most 64 KB) with a UUID `store` and a `proof` of 1 to 128 characters;
  any other is no marker. Paths are kept and sent without the `\\?\` prefix
  (`dunce`). What a search finds is kept and sent from the next check-in on.
- The roots, asked at each search: on Windows the drive letters there are
  (`GetLogicalDrives`, mapped network drives among them), the disk shares
  Windows is connected to and remembers (`WNetOpenEnumW` with
  `RESOURCE_CONNECTED` and `RESOURCE_REMEMBERED`), and every disk share
  (`NetShareEnum`, level 1, names ending `$` left out) of the hosts of those
  and of the hosts that announce `_smb._tcp.local` within 3 seconds (`mdns-sd`,
  without its default features: no async runtime, no logging; the host's
  name as announced, `nas.local`), each as `\\host\share`, each once whatever
  its case; on a Mac each folder in `/Volumes` but those starting with `.`.
  The Windows half is proven only on Windows (the `check` workflow builds
  and lints it; no test lists a real share).
- Work's "drives" (`src/lib/components/Drives.svelte`, after "scratch disk",
  only while a drive is wanted): one line for each, "<name> · found ·
  <path>" or "<name> · not found" with "choose folder" (the system's picker,
  then `set_drive_folder`), and "search again" under them while one is not
  found ("searching…" while a search runs, the status's `searchingDrives`).
  A folder whose marker is missing or names another store is refused with
  the word `other`, said under the drive as "that folder is not <name>."; a
  folder kept is given to the engine at once (`Handle::drive_chosen`).
  Nothing is explained there.
- `settings.json` is changed by the app's commands and by the engine's
  finder from different tasks, so every change goes through
  `settings::update` (load, change, save, one at a time in the process).

## What was processed

- A job that ends done (the moment "last results" gets its "done" entry)
  adds to the counters of its kind, images or videos: one more, the bytes
  of its original (the asset's size, which the download checks) and the
  bytes of its variant (the result sent, `Outcome::Done { variant_bytes }`).
  A failed or cancelled job adds nothing, and a job of a kind the app does
  not know never ends done. Sums saturate.
- They are kept only in the app, in `stats.json` in the data folder (never
  the scratch root, never sent to the server): `{"images": {"count",
  "originalBytes", "variantBytes"}, "videos": {...}}`, the same shape as the
  status's `stats` (`crates/engine/src/stats.rs`, in the pattern of
  `settings.rs`: a missing file, one that cannot be read or one that is not
  a JSON object is all zeros, each number is read on its own and one that is
  not a whole number of at least 0 is 0; a save writes `stats.json.new` and
  renames it over). The engine loads them at its start and saves them after
  each job done; a save that fails fails nothing and is not shown, and the
  next job's save tries again. They go through updates with the data
  folder; an uninstall that removes the data folder removes them. No limit,
  no reset, no "since" date.

## Video jobs

A `VIDEO` job goes through the queue as an image does (`run_job` in
`crates/engine/src/job.rs`): the original fetched (0 to 10 percent),
`make_video` (10 to 90), the result sent (90 to 100, in parts when the
server plans parts: the server signs each part's address for an hour, so
`upload.rs` asks them ten at a time, as they are needed, and a part whose
`PUT` is answered 403 has its address asked again once, one more `parts`
call for that number, the try made again on the new one before its three
tries count); settings that do not read as `VideoSettings` are
`encoder_error` "settings the app cannot read", a refusal is
`unsupported_input` with its sentence as the detail, and the work directory
goes however the job ends. A job of a kind the app does not know is still
`unsupported_input`.

- **What is taken.** `probe` (`crates/engine/src/video.rs`) runs
  `ffprobe -v error -print_format json -show_entries <ENTRIES>`, asking only
  for the fields it reads (`format=format_name,duration`, the streams'
  `codec_type,codec_name,width,height,pix_fmt,sample_aspect_ratio,field_order,duration`
  and their four colour fields, `stream_disposition=attached_pic`,
  `stream_tags=rotate`, `stream_side_data=side_data_type,rotation,dv_profile`), so that
  no tag of the file, which may be megabytes, makes the answer longer than
  `run` keeps. A cover picture (`attached_pic`) is never the video. Taken:
  an MP4 or MOV with one video stream in H.264 or HEVC, turned by a quarter,
  Dolby Vision only of profile 7 or 8, in standard range or HDR (PQ or HLG:
  `VideoFacts::hdr`), 8 bits in `yuv420p` or `yuvj420p` or 10 bits in
  `yuv420p10le`, with square pixels, progressive (a `field_order` of `progressive`,
  `unknown` or none), and no audio or one AAC stream. The detail names the
  first rule broken, in this order:
  1. no answer, no format or no video stream: "not a video the app can read";
  2. the container, named first: "not an MP4 or MOV file (matroska,webm)"
     (after it, a side outside 2 to 65535, no duration, a rotation that is
     not a number, a video stream without a codec name or a pixel format,
     and an audio stream without a codec name are "not a video the app can
     read" too, each where its rule is read);
  3. "2 video streams";
  4. "video codec vp9";
  5. a turn that is not a quarter: "rotation 45 degrees";
  6. a `DOVI configuration record` whose `dv_profile` is not 7 or 8:
     "Dolby Vision profile 5 video", and without a profile "Dolby Vision
     video" (profiles 7, a disc's with its enhancement layer in the same
     track, and 8, a phone's, are taken when their base layer is a plain PQ
     or HLG stream, read as such, `VideoFacts::dolby_vision`; over any other
     picture, a BT.709 one (profile 8.2) or one with no transfer, they are
     refused as "Dolby Vision profile 8 video, its picture not PQ or HLG
     (bt709)", the transfer found named, or `unknown`);
  7. HDR is no longer refused: `smpte2084` is `Hdr::Pq`, `arib-std-b67`
     `Hdr::Hlg`, in 8 bits too;
  8. more than 10 bits: "12-bit video";
  9. a pixel format other than `yuv420p`, `yuvj420p` and `yuv420p10le`:
     "pixel format yuv422p" (`p010le` and `yuv422p10le` too);
  10. pixels that are not square: "pixels that are not square (4:3)";
  11. a `field_order` of `tt`, `bb`, `tb` or `bt`: "interlaced video";
  12. "2 audio streams";
  13. "audio codec opus".

  The file's own text in a detail keeps only `[A-Za-z0-9_,.-]`, at most 40
  characters. Rows 2, 5, 10 and 11 came after the plan. The tests' interlaced
  clip is x264 with `-vf setfield=tff -flags +ilme+ildct`, which FFmpeg 9.1
  probes as `field_order` `tt`; 9.1 takes no `-top` as an output option
  ("Codec AVOption top ... is not a encoding option").
- **The size.** The recipe's limits apply to the picture as displayed, after
  its rotation; each side is rounded down to an even number, at least 2
  (`video_target`). The constant rate factor is `round(51 − 0.4 × quality)`,
  plus 4 for HEVC, held between 0 and 51; a GPU takes the same number as its
  constant quality, held between 1 and 51.
- **The arguments** (`encode_args`), each for a reason: `-noautorotate`
  leaves the pixels as stored and copies the source's display matrix to the
  result by itself, a mirrored one too, through a `scale` filter as well
  (without it the pixels are turned and the matrix is gone); `-map 0:V:0`
  takes the first video that is not a cover (`0:v:0`, as the plan wrote it,
  counts a cover, and a cover listed first, its `udta` box ahead of the
  tracks, is then mapped and the encode fails); `-map 0:a:0?` the audio when
  there is some, copied (`-c:a copy`); `-dn -sn -map_chapters -1` drop data
  streams, subtitles and chapters, and `-write_tmcd 0` writes no timecode;
  `-vf` from `video_filter`: `scale=W:H:flags=lanczos` only when the size
  changes, first (on the source's picture, so the tone map runs at the
  target's size), then the tone map of an HDR source (below); software is
  `-c:v libx264` or `libx265 -preset medium -crf <n>` (for a Dolby Vision
  source `libx265 -dolbyvision 0 -preset ...`, so that x265 writes none of
  it; only then, since an FFmpeg of one's own older than 7.1 has no such
  option, and an ordinary HEVC encode keeps exactly its arguments of
  before), with `-pix_fmt
  yuvj420p` for a full-range source and `yuv420p` for every other (an HDR
  source too, even a full-range one: the tone map writes standard range),
  so a 10-bit source becomes 8 bits; the colour tags the source has
  (`-color_range`, `-color_primaries`, `-color_trc`, `-colorspace`), or for
  an HDR source `tv` and `bt709` in all three; `-fps_mode passthrough
  -enc_time_base demux` keep every frame and its time; `-movflags
  +faststart+use_metadata_tags` put the index first, so the variant plays
  before it has fully arrived, and keep the container's tags;
  `-map_metadata 0` copies them (a recipe whose `metadata` is `STRIP` writes
  `-map_metadata -1` and `-movflags +faststart` in their place, and nothing
  else differs); `-progress pipe:1 -nostats` give the
  percent; `-v error` leaves only errors on the error output (FFmpeg 9.1
  still writes `-progress` to its pipe at `-v error`, tried). HEVC is tagged `hvc1`, as Apple's players want it. Only numbers
  and fixed words of the recipe are used, never its text.
- **What a variant keeps.** The phone's own tags, as the original has them
  (`com.apple.quicktime.make`, and the place of filming,
  `com.apple.quicktime.location.ISO6709`, among them: a plain MP4 drops
  them), the streams' language, handler name and creation time. FFmpeg
  writes the creation time twice, in the movie header and as a key of its
  own, and ffprobe reads it back from a variant as `<time>;<time>`; no muxer
  option writes one without the other, and clearing the key loses the time
  altogether. A stream copy without `-map_metadata 0` drops the creation
  time (the test clip `rotated` has none). Each displayed frame keeps its
  time relative to the first frame, and the step between the video and the
  audio stays; the muxer moves the start to zero, so the absolute start time
  is not kept, and packets an edit list hides are not encoded (the tests
  compare displayed frames, never packets). Stripped (`STRIP`), a variant
  keeps its rotation and nothing else of the source's: its format tags are
  only `major_brand`, `minor_version`, `compatible_brands` and `encoder`,
  its streams `language` `und` and the handlers `VideoHandler` and
  `SoundHandler`, and the display matrix (stream side data, not metadata)
  is carried by `-noautorotate` as for `KEEP`, through a `scale` too and a
  mirrored one too (`Clips::from_a_phone` is the tests' phone MOV). Nothing is
  written for an older `rotate` tag: FFmpeg 9.1 reads the turn of an MP4 or
  MOV only as a display matrix, and `-metadata:s:v:0 rotate=90` writes
  neither a tag nor a matrix (tried), so `-noautorotate` with
  `-map_metadata -1` keeps every turn the probe reads; a turn lost by an
  older FFmpeg of one's own fails `check_result` ("turned 0 degrees, not
  90"). The four colour options are
  the tags the probe read. When the stream's own colour tags disagree with
  the container's (its `colr` box), the options make FFmpeg convert the
  pixels, not only tag them. Such files are rare; this is recorded as
  known, not fixed.
- **The tone map** (`tone_map_filter`), of a PQ or HLG source (`<T>` its
  transfer, `<R>` `pc` when the probe says `pc`, else `tv`; only fixed
  words reach the filter):
  `zscale=tin=<T>:pin=bt2020:min=bt2020nc:rin=<R>:t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=mobius:desat=0:peak=4.926,zscale=t=bt709:m=bt709:r=tv,format=yuv420p,`
  then `sidedata=mode=delete:type=` each of `MASTERING_DISPLAY_METADATA`,
  `CONTENT_LIGHT_LEVEL`, `DOVI_RPU_BUFFER` and `DOVI_METADATA`. Linear 1.0
  is HDR's reference white of BT.2408, 203 nits, and the peak is fixed at
  1000 nits for PQ and HLG alike (4.926 times it; the file's mastering
  display and light levels are not read); `mobius` keeps what is under the
  reference nearly as it is and bends only the highlights (a flat grey at
  reference white comes out at Y 202 of 255; `hable` gave 164 to 181).
  Without the deletes an H.264 or HEVC result carries the mastering
  display and light level as stream side data and on its frames, even
  tagged BT.709. It runs in software, before any encoder: a GPU found still
  encodes an HDR or 10-bit source (`encoder_for`), and its retry in software
  uses the same chain. At each HDR job, right after the probe,
  `toolbox::missing_filter` is asked; an FFmpeg without `zscale` or
  `tonemap` fails the job before any encode, `encoder_error` "FFmpeg has no
  zscale filter, which HDR video needs" (the tool lacks it, not the file).
  The tests' clips: `pq()` mastered as HDR10, `hlg()`, `rotated_hlg(90)`,
  `reference_white(hdr)` and `ten_bit()`, with the mean Y of each frame
  read by `luma_means` (`signalstats`). FFmpeg 9.1 keeps a frame's own
  transfer and primaries over `-color_trc` and `-color_primaries` when no
  filter changes them, so the tests' `keeps_mastering()` relabels its
  frames with `setparams` to make a BT.709 result that keeps the mastering
  display. The look of a phone's own HLG or Dolby Vision clip beside the
  phone's own SDR export is still to be judged by eye.
- **The check of the result** (`check_result`), before anything is sent:
  an MP4 (not a MOV, told by its brand) with one video stream in the codec
  asked for, in 8 bits (`yuv420p` or `yuvj420p`, else "yuv420p10le, not 8
  bits"), for an HDR source with the transfer `bt709` ("it keeps HDR
  (<transfer>)"), carrying no stream side data `Mastering display
  metadata`, `Content light level metadata` or `DOVI configuration record`
  ("it carries <type>"), of the target size and the source's rotation, inside the
  recipe's limits and no larger than the source, lasting the source's video
  stream's own duration (else the container's) within one second, or a
  tenth of it when that is less, never under a tenth of a second, and with
  audio when the source had it (checked in that order). The plan said one second; it is tighter
  because an encrypted MP4 probes as plain H.264 and encodes to half its
  length, which on a 2-second clip is within a second. An MP4 cut off after
  its index encodes with exit 0 to a shorter result too (ffprobe still
  reads the whole duration from the index): only the check catches either.
  Otherwise `encoder_error`, naming the first thing that differs.
- **The GPU.** At its start the engine tries, in order, NVENC, Quick Sync and
  AMF, each with ten frames of FFmpeg's `testsrc2` at 256 by 256 in H.264
  thrown away (`find_gpu`), and takes the first whose run ends with 0 within
  20 seconds (`TRIAL_LIMIT`); a stop ends the search at once. The one found
  is shown in Settings and said in each check-in. The switch "always encode
  in software" (`settings.json` in the data directory) is the app's, never
  the recipe's, and a job reads it once, as it starts. The trial's 20
  seconds are the only built-in limit on a run of a tool: the trial runs
  once and holds no job (see "Limits" below). Its arguments: NVENC
  `-preset p5 -rc vbr -cq <n> -b:v 0` with `yuv420p`, Quick Sync `-preset
  medium -global_quality <n>` with `nv12`, AMF `-quality quality -rc cqp
  -qp_i <n> -qp_p <n>`, plus `-qp_b <n>` for H.264 only (FFmpeg 9.1's
  `hevc_amf` has no `qp_b`), with `nv12`, an HDR source after the
  software tone map and a 10-bit one converted by FFmpeg to that format. A
  full-range source (`yuvj420p`) is always encoded in software, which keeps
  its range.
- **Why a GPU encoder is not used.** For each kind tried and not taken
  because its trial failed, `find_gpu` keeps a reason (`GpuFound::skipped`):
  the trial's error output under `-v error` with FFmpeg's `[name @ address] `
  prefixes taken off, its first line and after it any line that names a
  "minimum required" driver, joined by a space, cut to 300 characters, the
  data folder's path taken out as in a failure's detail; a trial ended by its
  limit says "the trial did not finish in 20 seconds". Kinds after the one
  taken are not tried and have no reason. The status (and so the view)
  carries them as `gpuSkipped`, a list of `{ name, reason }` in the order
  tried (`name` is "NVENC", "Quick Sync" or "AMF"), empty when nothing failed
  before the choice and while the search runs; the switch "always encode in
  software" changes nothing of it (it is about the PC). Settings shows one
  line for each under the encoder line, "<name> is not used: <reason>", in
  the muted style, wrapped; "no GPU encoder found. videos are encoded in
  software." stays when none works, and the reasons follow it. The reason is
  the tool's own English, shown as it is.
- **Found on real hardware** (2026-11-29, a PC with an NVIDIA RTX 4080 SUPER
  on driver 581.15 and an AMD Radeon integrated GPU, v0.1.0): the pinned
  FFmpeg 9.1 build is compiled against NVENC API 13.1 and needs NVIDIA
  driver 610.00 or newer for NVENC ("Driver does not support the required
  nvenc API version. Required: 13.1 Found: 13.0"); on an older driver every
  NVENC run fails, and v0.1.0 passed over it without a word and took AMF.
  AMF's rows were proven on the Radeon integrated GPU that day, for H.264
  and HEVC, with the app's exact arguments (every result passed
  `check_result`); NVENC's and Quick Sync's are still proven only as lists.
  AMF at a fixed QP makes files 1.7 to 4.7 times the size of the software
  encode at the same number (some larger than their source); recorded, not
  changed here, nor the order of the encoders.
- **A failed encode.** FFmpeg 9.1's last line of a failed encode is always
  "Conversion failed!", so the detail is the tool's first error line (cut to
  200 characters), at `-v error` the cause: x265 refusing a 2 by 2 HEVC
  target prints first `[libx265 @ 0x...] Image size is too small (2x2).`; a
  full disk, `[vost#0:0/libx264 @ 0x...] Error submitting a packet to the
  muxer: No space left on device`. A line that says "No space left on
  device" (or "Error number -28 occurred", FFmpeg's fallback for `ENOSPC`)
  makes the failure `no_space` with that line, never tried again in
  software. The sentence is the same on Windows: FFmpeg's `av_strerror`
  (`libavutil/error.c`) has its own table, `ENOSPC` "No space left on
  device" among it, for a build without `strerror_r`, as the MinGW-built
  Windows packages are; on a Mac it comes from the C library's `strerror`.
  Before a video's encode the volume of the work directory must have the
  original's size free, else `no_space` "needs <n> bytes free, has <m>"
  and no tool runs (`room_to_encode` in `job.rs`: the download's check
  leaves that much only when it ran, and a cached original skips it).
- **The retry.** A GPU encode whose tool fails, whose result fails the check,
  that runs past the device's `videoHours`, or whose progress does not move
  for its `quietMinutes` (a driver that hangs), when those are set, has its
  file removed and is made once more in software, under the same limits;
  its progress starts from 0 again (the job's percent, which only rises, holds until the
  second run passes it). A second failure is the software run's: the tool's
  first error line, or what the check found. A cancel is never tried again,
  nor a full disk. Only `work/out.mp4` is written, and left only on success.
- **The watchdog.** An encode, on the GPU or in software, whose `-progress`
  shows no `out_time_us` past the last one for the device's `quietMinutes`,
  when it is set, is ended as
  `encoder_error` "the tool stopped answering" (`run_lines` in `tools.rs`,
  given what counts as a moving line). FFmpeg 9.1 writes a block of
  progress every half second even while it is stuck (`out_time_us=N/A`, or
  the same time again; tried by feeding it frames through a pipe and then
  none), so a line alone is not progress.
- **Which encoder made it, and a GPU that keeps failing.** A video's `Made`
  names its encoder, and a job done says it (`Outcome::Done { encoder }`):
  the status's `recent` entry carries `encoder` ("NVENC", "QSV", "AMF" or
  "software"; absent for an image), and Work's "last results" shows "done
  (NVENC)" or "done (software)". Each GPU run is counted
  (`Encoders::gpu_ended`): when the device's `gpuFailures` is set, after
  that many GPU encodes in a row that each had to be made again in software,
  no job uses the GPU until the app is started again (or the count is
  raised); a GPU encode that succeeds starts the count again. Without it the
  GPU is never given up. The status says so (`gpuGivenUp`, beside `gpu`),
  and Settings' encoder line becomes "<name> found on this PC, but it failed
  <n> times in a row. videos are encoded in software until the app is
  started again." (only with the count there to say; without it the line
  stays "<name> found on this PC"); `gpuEncoder` in the check-in still
  names what was found.
- **Limits.** No picture is refused for its size and no run of a tool is
  ended for its time by anything built into the app, but the GPU trial's 20
  seconds. The network's limits are built in and are not settings: 15
  seconds for an answer of the server (`REQUEST_LIMIT` in `api.rs`), 60
  seconds without a byte for a download (`Pacing::idle_limit` in
  `download.rs`) and the same for an upload that stalls (`upload.rs`), and
  10 seconds for the update check (`CHECK_LIMIT` in `src-tauri/src/update.rs`).
  Five limits are settings of the device, in `settings.json` beside
  `forceSoftware`, each a whole number from 1 to 1,000,000 or absent for no
  limit, which is what a fresh install has: `maxMegapixels` (a picture of
  more megapixels, as stored, is refused before it is decoded, "the picture
  is too large (<width> by <height>)", `unsupported_input`: a 69-byte PNG can
  claim 65535 by 65535), `imageMinutes` (each run of an image tool, the
  header reads too: "the tool took too long", `encoder_error`),
  `videoHours` (each video encode, the GPU's and the software's, and each
  probe), `quietMinutes` (the watchdog) and `gpuFailures` (above). Reading
  the file takes each key on its own: 0, a negative number, a fraction,
  more than 1,000,000 or anything that is not a number is no limit, and the
  file is left as it is; saving writes the whole file to
  `settings.json.new` and renames it over. A save writes the file anew from
  what the app understood, so a value outside 1 to 1,000,000, or a key the
  app does not know, written there by hand, is gone after the next save of
  either setting. Settings shows them under
  "limits" (one command, `set_limits`, takes all five; a value is saved when
  its field loses focus or on Enter). Each field is `type="text"` with
  `inputmode="numeric"` and `autocomplete="off"`, so what was typed is what
  is read: a number input empties itself on a minus sign, a point or an
  exponent typed part-way, and the digits after it would be saved. Spaces
  around a whole number are trimmed; anything else that is not a whole
  number from 1 to 1,000,000 puts the field back, saves nothing and says
  "enter a whole number, or leave it empty." The status carries them
  (`limits`, a key absent for no limit). A job reads them once, as it
  starts (`JobContext::limits`, a `JobLimits` of `Option<Duration>`s and
  the pixel count, beside `Encoders::for_a_job()`), so a change applies
  from the next job; a limit that is unset adds no timer at all.
  `make_image` and `make_video` take a `JobLimits`, so tests set fractions
  of a second; `JobLimits::NONE` is no limit.
- The GPU arguments were checked against FFmpeg's source and as lists in the
  tests; no machine of the tests has such a GPU (the Mac's FFmpeg has none
  of the three encoders, the Windows runner's has them and no hardware), so
  only a PC with such a GPU proves them (AMF's were, above). The tests of
  the reasons run a stand-in FFmpeg of their own (`stand_in_answering` in
  `crates/engine/tests/support/mod.rs`, built with `rustc`), which answers
  each trial by its encoder.

## Picture jobs

A picture job (`THUMB`, `PREVIEW` or `SCRUB`, the system's recipes
`SYSTEM000006` to `SYSTEM000008`) is an `IMAGE` job whose settings carry
`sources`: they read as `PictureSettings` (`api.rs`), an image's settings
with `sources` (`IMAGE`, `RAW`, `VIDEO`), `frame` (`MIDDLE`) or `frames` (at
least 1), and a user's recipe cannot send `sources`, so its presence is what
tells one apart. The original's kind comes from `source_of`
(`crates/engine/src/picture.rs`), which follows the contract's rule: a name
whose extension (after its last `.`, in any case; a name whose only `.` is
its first character, `.nef`, has none) is one of the 22 RAW extensions of
`RAW_EXTENSIONS` is `RAW` whatever its type, else a `video/` type is
`VIDEO`, an `image/` type `IMAGE`, and anything else no kind. A HEIC is an
`IMAGE`, told apart only by its `ftyp` brands (`is_hevc_heif`, on the file's
first 64 bytes: the major brand or a compatible one is `heic`, `heix`,
`heim`, `heis`, `hevc` or `hevx`).

A picture job reads only the bytes it needs of its original, through
`Reader` (`crates/engine/src/ranged.rs`): `read(offset, len)` gives those
bytes, and a read past the size the server knows is `unsupported_input`
"the file ends before what it points to" (`PAST_END`). An original on a
drive is read in place (`Reader::file`: a seek and a read on a thread that
may wait, nothing kept). One on R2 is read by `Range` requests on its
signed address (`Reader::address`), through the storage's plain client as
a download is: a read of at most 64 KiB (`BLOCK`) comes from the one or two
64 KiB blocks it covers, each fetched once and kept for the job (the last
cut at the file's end), and a larger read is one request of exactly its
range. Only a 206 of exactly the bytes asked is taken; each request is tried
three times, waits as a download waits and stops at a cancel, and its
details are the download's sentences, never the address. A storage that
answers a range with a 200 (every byte) fails the job at once as a download,
"the storage does not answer ranges", rather than download the whole
original. Nothing a `Reader` reads goes into the download cache; the
tests' stand-in bucket that answers ranges is `Ranges`
(`crates/engine/tests/support/ranges.rs`). `Reader::reads` counts the
calls of `read`, so a test can bound a walk's work.

RAW. For a RAW original the picture is the JPEG the camera embedded, found by
`embedded_jpeg` (`crates/engine/src/raw.rs`) through the `Reader`, which reads
only what leads to it, and written to a file by `extract_to` a `CHUNK` (8
MiB) at a time, never held whole, so a file claiming a JPEG of gigabytes
costs one chunk of memory (`a_preview_is_written_a_chunk_at_a_time`; one
said to run past the file is `PAST_END` before a byte is read); no RAW data
is ever decoded.
The container is told by its first bytes, never by its name: `FUJIFILMCCD-RAW
` is a RAF, whose JPEG starts at the big-endian u32 at byte 84, its length at
88; `II*\0`, `MM\0*`, `IIRO`, `IIRS`, `MMOR` (ORF) and `IIU\0` (RW2) are the
TIFF family; `ftypcrx ` at byte 4 is a CR3; anything else is
`unsupported_input` "not a RAW file the app can read" (`NOT_RAW`). The TIFF
walk goes depth first from IFD0, each IFD once, and its work is bounded: every
IFD whose entry count is read counts toward 64 (one of more than 1000 entries,
passed over, too; one past the end is passed over unread), each pointer tag is
acted on once per IFD, its first entry, and no IFD is queued once those read
and those queued make 64. Within each IFD its SubIFDs (`0x014A`), then the
Exif IFD (`0x8769`), then the maker note (`0x927C`) of two makes only, ORF's
(`OLYMPUS\0`, offsets from the note's start, `0x2020` then `0x0101`/`0x0102`)
and PEF's (`AOC\0`, `0x0004`/`0x0003`), then the next IFD of the chain. A main
IFD's candidates are `0x0201`/`0x0202`, the single strip of a `Compression` 6
or 7 IFD and RW2's `0x002E`. A CR3 is read by its boxes (at most 256 a level;
a size of 1 is a u64, one of 0 runs to the parent's end): its candidates are
the first track's full-size JPEG, the first sample of `moov` → `trak` → `mdia`
→ `minf` → `stbl` (`stsz`'s sample size, else its first entry, at `co64`'s
first offset, else `stco`'s), and the `PRVW` box in the top-level `uuid`
`eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16` (the box at its payload + 16 + 8, the
JPEG's length at the box's + 20, the JPEG at + 24), whichever is larger. A box
the file cuts off gives no candidate. A candidate is a JPEG (SOI first, inside
the file) whose first SOF, within 64 markers, is SOF0, SOF1 or SOF2: the
largest baseline JPEG wins, by width by height, then by length; a lossless
JPEG (SOF3, a CR2's or DNG's raw data) never counts. A damaged candidate (a
segment that runs past its end or the file's) is passed over, never fails the
job. None is `unsupported_input` "the RAW file holds no picture of its own"
(`NO_PREVIEW`), and one under 160 px on its long side (`SMALLEST_SIDE`) "the
RAW file's own picture is too small (<width> by <height>)". The orientation is
the container's, IFD0's `0x0112` (1 to 8), or a CR3's `CMT1` (in Canon's
`uuid` `85c0b687-820f-11e0-8111-f4ce462b6a48` in `moov`: a TIFF at its
payload, its offsets from there, IFD0's first `0x0112`): `extract_to` writes it
into the JPEG's head, up to SOS in its first chunk (`with_orientation`: its own EXIF APP1s dropped, one APP1 with
only the orientation right after SOI); a RAF, or a TIFF or `CMT1` whose IFD0
states none, leaves the JPEG's own EXIF as it is. `lk-web`'s
`embedded-jpeg.ts` follows the same rules, so both pick the same picture. Real
files are checked by the ignored test
`real_raws_give_a_preview_of_at_least_1600_px` in `tests/raw.rs`:
`LK_RAW_SAMPLES=<folder> cargo test -p lk-transcoder-engine --test raw --
--ignored real_raws --nocapture` reads every file of the folder (one per
container, from raw.pixls.us, kept outside the repository), wants 1600 px or
more on the long side and a JPEG `vipsheader` reads at that width, and prints
each one's size. Checked on 2026-12-09 with CR2 (EOS 5D Mark IV, 6720 by
4480), CR3 (EOS R6 5472 by 3648, EOS M50 6000 by 4000, EOS R5 crop 5088 by
3392), NEF (D850, 8256 by 5504), ARW (ILCE-7M3, 1616 by 1080), DNG (PENTAX
K-1, 7360 by 4912; GR III, 6000 by 4000), ORF (E-M1 Mark II, 3200 by 2400),
PEF (K-3 II, 6016 by 4000), SRW (NX1, 6480 by 4320), RW2 (DC-G9, 1920 by 1440)
and RAF (X-T3, 4416 by 2944); `lk-web`'s search chose the same JPEG in each.

HEIC and GIF. Every image job, a picture job's or an ordinary recipe's,
decodes a phone's HEIC through FFmpeg first, in one place both go through: the
start of `make_image` (`crates/engine/src/image.rs`), keyed on `is_hevc_heif`
of the file's first 64 bytes; libvips never reads one. `decode_heic`
(`crates/engine/src/picture.rs`) runs `ffmpeg -hide_banner -nostdin -v error
-i <file> -frames:v 1 -c:v png -f image2 -update 1 -y <work>/heic.png` under
the device's image tool limit, and, when the device sets a pixel limit, only
after `heic_sides` has asked `ffprobe` (`-show_entries
stream=width,height:stream_group_component=width,height`) for the largest
picture the file holds (a tile grid's joined sides, or a stream's, before any
crop) and found it within the limit; over it, the job is "the picture is too
large (<width> by <height>)" before FFmpeg decodes a pixel, as libvips refuses
any other format from its header. Without a pixel limit no probe runs. A probe
that fails is `NOT_HEIC`. libvips reads only the PNG, which the job removes
however it ends. With no `-map`, FFmpeg takes the tile grid's stream group (an
iPhone photo is a grid of 512 px tiles) and joins it; its `autorotate` applies
the `irot` rotation and the `imir` mirror, so the PNG is upright and carries
no orientation; a gain map or a depth map is an auxiliary item and is never
chosen. The colour profile goes into the PNG (an iPhone's Display P3); the
EXIF does not, so a recipe that keeps metadata keeps none of a HEIC's. A run
that fails or writes no file is `unsupported_input` "not a HEIC image the app
can read" (`NOT_HEIC`); a cancel or the time limit ends the job as they end
any. In a picture job, any `unsupported_input` of an original read in place
on a drive (a HEIC, a video, a RAW) is `download_failed` instead when the
file is no longer there with its size or cannot be opened
(`lost_on_the_drive`, `still_in_place`): a share that drops mid-read fails
FFmpeg as a bad file would, and settlement 6 never puts that back. That
look, as `in_place`'s, runs under `spawn_blocking`: a dropped share can
hold it for tens of seconds, and no runtime worker waits with it. A GIF is accepted by every image job (`gifload`), as its first frame:
`vips thumbnail` reads page 0. Any other loader is refused as "not a JPEG,
PNG, WebP, TIFF, GIF or AVIF image (<loader>)". Real photos are checked by the
ignored test `real_iphone_photos_are_decoded_whole` in `tests/picture.rs`:
`LK_HEIC_SAMPLES=<folder> cargo test -p lk-transcoder-engine --test picture --
--ignored real_iphone --nocapture` decodes every file of the folder (kept
outside the repository), whose name ends in the sides `heif-info` gives its
primary image after its transformations (`IMG_1_3024x4032.HEIC`), and wants
those sides. Checked on 2026-12-10 with FFmpeg 9.1 on one iPhone photo, 3024
by 4032: a grid of 6 by 8 tiles, turned 270, with a depth map and a gain map
(`tmap`).

Video. A video's `THUMB` and `PREVIEW` are its middle frame and its `SCRUB` a
strip of its frames side by side, `make_video_picture`
(`crates/engine/src/frames.rs`). FFmpeg reads the video where it is (`Input`):
the path on a drive, or the signed address on R2, never downloaded; the
address stands on the command line (the contract allows it), so no failure
ever quotes FFmpeg's output. The probe is lenient: `ffprobe -v error [<address
options>] -print_format json -show_entries
format=format_name,duration:stream=codec_type,duration,color_range,color_transfer:stream_disposition=attached_pic`,
under the device's `videoHours`; `read_frame_probe` takes the first video
stream that is not a cover, and no container, codec or pixel format rule
applies (any video FFmpeg decodes makes a picture). Its length is the stream's
own duration, else the container's, a finite number above 0, else
`unsupported_input` "the video's length cannot be read" (`NO_LENGTH`; a live
Matroska); no such stream, a run that fails or an answer that cannot be read
is "not a video the app can read" (`NOT_VIDEO`; an empty file fails so at
once). Its HDR is read as the video job reads it, and an HDR source asks
`missing_filter` as `make_video` does, with the same sentence. Frame `i` of
`n` is at `(i + 0.5) / n` of the length (`frame_times`; one frame is the
middle), each one run, under `videoHours`: `ffmpeg -hide_banner -nostdin -v
error [<address options>] [-nofind_stream_info] -ss <t, 3 decimals> -i <input>
-map 0:V:0 -frames:v 1 -vf <frame_filter> -c:v png -f image2 -update 1 -y
work/frame-<ii>.png`. `frame_filter` fits the frame inside the recipe's sides
(`scale=w='min(iw,W)':h='min(ih,H)':force_original_aspect_ratio=decrease:force_divisible_by=2`)
and then, for HDR, appends the tone map exactly as the video recipes use it
(`tone_map_filter`); FFmpeg's `autorotate` turns the frame before it. A run
that ends with 0 but writes no file (the time is after the last frame: a clip
shorter than 20 frames' worth, a one-frame video, a last frame held long, a
Matroska whose audio outlasts its picture) is run once more with
`-noaccurate_seek`, which writes the key frame at or before the time. A run of
a file that fails, or a second run that still writes nothing, is
`unsupported_input` "no frame at <t, 2 decimals> s", but at an address a
second run that writes nothing and said an error line itself (FFmpeg turns a
demuxer's I/O error into the end of the file and exits 0; a seek past the
end says nothing at `-v error`; the first run's lines are not read, since a
decoder's complaint there is the file's) is `download_failed`, as `failed_run`
words it (`no_frame`). A storage's 416 ("Server returned 416", a truncated
file's index pointing past its end) is the file's fault either way, never
`download_failed`. One frame goes to
`make_image` with the recipe's image settings. A strip is joined by libvips,
`vips arrayjoin "frame-00.png … frame-19.png" strip.png --across 20`, run in
the work directory (`tools::run_in`: libvips splits the list at spaces, so it
never holds a path), and encoded by `make_image`'s encode with 20 times the
width; when that is over the bytes at the lowest quality it never shrinks the
strip whole: each frame is made smaller (`vips thumbnail ... --size force`,
each try at most 0.95 of the last on each side, a whole pixel at a time) and
the strip joined and encoded again, until it fits or a frame is 1 by 1, so the
strip is always 20 equal frames and its width a multiple of 20. The device's
pixel limit does not apply to the frames, which are the app's own and inside
the recipe's sides. The frames take the progress to 0.8, the encode the rest;
the frames, `small-<ii>.png` and `strip.png` go however the job ends.

At an address the reads are bounded. The address options are `-rw_timeout
<idle µs>` and `-request_size 262144 -initial_request_size 16384`
(`ADDRESS_REQUESTS`): each request a range of at most 256 KiB, 16 KiB while
the header is read; with them `-reconnect 1 -reconnect_on_network_error 1
-reconnect_on_http_error 5xx -reconnect_max_retries 3 -reconnect_delay_max 4`
ask again for a lost connection or a 5xx. At an address FFmpeg fails alike for
a storage it cannot reach and for bytes that are no video, and a failure there
must not be `unsupported_input`, which "make missing" never puts back: a run
(the probe's or a frame's) in which a storage answered an error (`Server
returned`) is `download_failed` whatever came after it, "the store refused
the video's address" for a 4xx, else "the video could not be read from its
store" (a probe whose request for the index at the end is refused also ends
in "Invalid data"); otherwise one whose last line ends in FFmpeg's "Invalid
data found when processing input" is the file's fault as above, and any other
is "the video could not be read from its store" (`failed_run`; a refusal in the middle of a frame's read is
the second: FFmpeg then says only "partial file"). The error output is read
only to tell them apart, never quoted, since it holds the address
(`a_store_that_fails_is_a_download_failure`). A strip's progress only rises,
though each encode of its shrink counts again from nothing. Without a bound
FFmpeg asks `bytes=<n>-` and hangs up when it seeks, after the storage has
sent what the connection would take: a strip's 21 runs fetched 110 % of a 105
MB clip on the Mac. With them, and with `-nofind_stream_info` for an MP4 or
MOV (its header names every stream, so no run reads the file's first packets
to learn it; other containers, an MPEG-TS among them, list their streams only
in their packets and keep the read), a strip of a 240 MB, 20-minute clip
fetches 3.5 % of it in 84 requests and a `THUMB` 0.3 % in 8: each run reads 16
KiB of header, the index, and one or two requests from the key frame before
its time (`the_frames_of_a_large_video_on_r2_are_read_by_range`, the Review
Focus test). `toolbox::reads_https` says whether the FFmpeg in use can do
this: `ffmpeg -hide_banner -protocols` lists `https` among its inputs and
`ffmpeg -hide_banner -h protocol=http` every one of the address options (an
older FFmpeg lacks the bounds); it is asked once for each FFmpeg in a run of
the app and kept (a run that fails is not kept). When it cannot, the job
downloads the video whole and hands `make_video_picture` the file (below).
`the_ffmpeg_in_use_reads_https` proves it of the pinned Windows build in the
`check` workflow.

The job. `produce` (`crates/engine/src/job.rs`) routes an `IMAGE` job
whose settings hold `sources` to `make_picture`
(`crates/engine/src/picture.rs`), in place of the download and
`make_image`, and sends its result as any job's. Settings that do not read
as `PictureSettings` (`frames` 0, say) are `encoder_error` "settings the app
cannot read". The original's kind (`source_of`) must be among the
recipe's `sources`, else the job is `unsupported_input` "the recipe does not
apply to this original" (`NOT_APPLICABLE`) before `source` is asked (a
`SCRUB` of a JPEG, any picture of a PDF). `locate_original`
(`download.rs`) then finds the original without a byte of it: the
download cache when it holds it (an earlier ordinary job's; `source` is
then not asked), else `source`, asked patiently, whose object and size must
be the job's: a drive's file is checked as `in_place` checks it (three
tries, with the waits of a download's), and an address must pass
`signed_address_allowed` ("the storage's address is not secure"), before any `Reader` is made. A RAW is read through a `Reader`
(the file, or the address by ranges), its JPEG streamed to
`work/preview.jpg` (room for its length checked first, `no_space`) and made by `make_image`, which never enlarges. A video
is `Input::File` from the cache or a drive; at an address, one byte is first
read through a `Reader`, so that a storage that fails is `download_failed`
said as a download says it, then FFmpeg reads the address; an FFmpeg
without `https` (`reads_https` false) has the video downloaded whole
into `work/original` instead, and given the file (`download_into`: the
download's tries, waits and sentences, its chunk loop shared with the
cache's download, `receive`; each try after the first asks `source` again,
`ask_source`, as the cache's download does, so an expired address is never
tried twice: `each_try_of_a_whole_picture_download_asks_the_source_again`).
A picture job's source address lives an hour on the server (contract
settlement 10), the probe and every frame run reading through the one
address. An empty object at an address is
`NOT_VIDEO` with no request. An image is used where it is in the cache or
on a drive, else downloaded whole into `work/original`; `make_image`
decodes a HEIC first, as for every image job. A whole download needs the
original's size free in the work directory (`no_space` otherwise). A cancel
ends a read in place, which runs on a thread that may wait, without waiting
for it, and ends every FFmpeg run and download. The cache is used when it
already holds the original and never filled: a picture job writes only in
its work directory, which goes however it ends. The content hash is sent
only after a whole download from R2 (an image, or a video for an FFmpeg
without `https`) whose `source` said `hashWanted`, made as the bytes came:
a RAW, a video read by ranges, or anything on a drive or in the cache is
never read whole for it. The progress is `Downloading` until the original
is found or downloaded, then `Encoding`. A server below the picture
recipes answers 426 at `source` for those jobs alone (`minPictureAppVersion`
0.6.0), as it does for a drive's job below 0.4.0. The tests are in
`tests/job.rs` (`a_raf_whose_own_picture_is_1600_px_makes_a_preview_of_1600_px`
and the ones after it), with an FFmpeg that reads no `https` stood in by
`passing_on` (`crates/engine/tests/support/mod.rs`): a program built with
`rustc` that answers `-protocols` without `https` and hands every other call
to the real FFmpeg.

## The tools

- The installer carries no FFmpeg or libvips. The app downloads them, at the
  user's request, from their makers' own releases: FFmpeg (a GPL build of
  `GyanD/codexffmpeg`) and libvips (the `web` build of
  `libvips/build-win64-mxe`), for Windows x64. Why: decision 0005 in the
  brain ("The app downloads FFmpeg and libvips; it does not carry them").
  `tools.lock.json` pins each archive and nothing else does: its address
  (`https` only), `sha256`, `size` (bytes of the archive), `unpacked` (bytes
  of the files taken from it), `licence` (the words the Tools screen shows)
  and `files`, the files taken and where they go: `ffmpeg/ffmpeg.exe`,
  `ffmpeg/ffprobe.exe`, `vips/bin/` whole (the programs need the libraries
  beside them), and `licences/<tool>/` with each archive's own licence files.
  The engine reads it with `include_str!` (`crates/engine/src/toolbox.rs`),
  and `scripts/fetch-tools.mjs` reads the same file.
- The toolbox (`toolbox.rs`): the tools live in
  `<data_dir>/tools/<lock id>/` (the data folder is
  `%LOCALAPPDATA%\software.owlee.lightkeeper.transcoder`; the lock id is the
  first 12 hex digits of the SHA-256 of `tools.lock.json` as compiled in, so
  new pins are a new folder), with `ready.json` written last. A download
  sends no credential and its `User-Agent` is `lk-transcoder/<version>`; it
  is given up when no byte arrives for 60 seconds and tried three times; a
  refusal by the server (a 4xx) is `FetchError::Refused`, naming the pin,
  and a 404 or a 410 is asked once, while a 403 or a 429 (a limit, not an
  address that is gone), a 5xx, a stall and a refused connection are
  `Unreachable` after three tries. An
  archive whose SHA-256 differs is deleted and never unpacked; unpacking
  writes only the files the lock names (a path that leaves the folder, is
  absolute or has a name Windows reserves refuses the archive), into
  `<lock id>.part/`, which becomes the folder by one rename. A folder in
  place is first moved aside to `<lock id>.earlier` (outside the part
  folder); when the new folder cannot be renamed in and the earlier one
  cannot be put back either, it stays aside, and the next fetch puts it
  back before anything else (or removes it, when a folder is in place by
  then). Once a new folder is ready, the folders of earlier pins are
  removed. A fetch with nothing to download (both tools are folders of
  one's own) answers at once. "Works" means
  `ffmpeg -version`, `ffprobe -version`, `vips --version` and
  `vipsheader --version` each exit 0 and `ffmpeg -hide_banner -encoders`
  lists `libx264` and `libx265` (each the whole second field of a line,
  `first_missing` in `toolbox.rs`). The filters an HDR video's tone map
  needs, `zscale` and `tonemap` (`TONE_MAPPING`), are not part of it: a
  folder of one's own without them passes the gate, pictures and standard
  video still work, and `missing_filter` (`ffmpeg -hide_banner -filters`,
  read the same way; a run that fails answers `zscale`) is asked at each
  HDR job, which fails saying which filter is missing.
- The gate (`App` in `src-tauri/src/app.rs`): after the update check and
  before pairing, the app looks for its tools; until they are ready the
  engine is not started (no check-in, no job), and the page shows the Tools
  screen (`src/lib/screens/Tools.svelte`), "two tools to download": what will
  be downloaded, from whom, under which licence, how large, and one button
  (download, cancel, try again), with "use my own copies" for folders of
  one's own. A tool that vanishes later stops the asking for work before the
  next check-in and brings the screen back; the job in hand ends as it would
  have. A release build is always behind the gate (`ToolSource::Toolbox`,
  `tools()` in `src-tauri/src/lib.rs`); a debug build and the tests take
  fixed tools (`ToolSource::Fixed`, see "Run").
- A copy of one's own: Settings and the Tools screen have a folder for
  FFmpeg (`ffmpeg.exe` and `ffprobe.exe`) and one for libvips (`vips.exe`
  and `vipsheader.exe`), the settings `ffmpegDir` and `vipsDir` (empty or
  missing is the app's download). A folder that is set is probed like a
  download and is never downloaded into; while it does not pass, the screen
  says which file or encoder is missing and looks again every 5 seconds.
- `node scripts/fetch-tools.mjs` fetches the same archives for the tests and
  the workflows, into `target/tools/` (no resource of the installer, so a
  stale copy is never bundled; `--out` chooses another folder). It
  downloads each archive to a temporary directory and refuses it, naming
  it, when its SHA-256 or its size is not the lock's, or the files it
  unpacks are not `unpacked` bytes; only when all match does it unpack them
  (the same refusals of a path as the toolbox's; a download may take 10
  minutes) into a directory that then takes the place of `target/tools/`. A
  stamp of the lock's hash beside them makes a later run do nothing. It
  needs Node 24 and nothing else: it reads `.zip` itself with `node:zlib`, so
  a pinned archive must be a `.zip` (no `.7z`, no Zip64). On a Mac it runs
  too; the files are Windows programs and are not run there. The tests take
  them through `LK_TRANSCODER_TOOLS` (see "Test").
- `node scripts/check-tools.mjs` runs the fetched tools, on Windows only:
  `ffmpeg -encoders` must list `libx264`, `libx265`, `h264_nvenc`,
  `hevc_nvenc`, `h264_qsv`, `hevc_qsv`, `h264_amf` and `hevc_amf`, and
  `ffprobe -version` and `vips --version` must answer. Its parsing is tested
  on a Mac (`scripts/check-tools.test.ts`); the real runs are the workflows'.
- To move to a newer release of a tool: change its entry in
  `tools.lock.json`: `version`, `url`, `sha256` (worked out from the
  downloaded file and compared with the publisher's own where there is one:
  the FFmpeg builder publishes a `.sha256` file for each package; libvips
  publishes none for its Windows archives, so the hash is compared with the
  digest GitHub shows for the release asset), `size` (the archive's bytes),
  `unpacked` (the sum of the bytes of the files `files` names, which
  `fetch-tools.mjs` reports when it differs) and the paths inside the
  archive (listed with `unzip -l`). Update `THIRD-PARTY.md` (a test checks
  that it names each pin's address, SHA-256, version and licence). Run
  `node scripts/fetch-tools.mjs`, and open a pull request: the `check`
  workflow runs `check-tools.mjs`, the tests against the new tools and the
  app's own real download of them. New pins are a new lock id, so an
  installed app that updates downloads them once, and removes the earlier
  copies when the new ones are ready.
- The tools are run with no console window on Windows
  (`CREATE_NO_WINDOW` in `crates/engine/src/tools.rs`).

## The licences folder

- The installer carries `licences\` beside the app (the one resource,
  `licences/`, of `tauri.conf.json`): `node scripts/licences.mjs` writes it
  into `src-tauri/licences/` (ignored by git). It holds the app's `LICENSE`
  and `LICENSE-EXCEPTION.md` (the additional permission, under the GPL's
  section 7, to link Microsoft's Edge WebView2 Loader, which
  `webview2-com-sys` links into the Windows app, whose source code Microsoft
  does not publish and which is not part of Windows; Owlee Software Ltd
  grants it as the copyright holder, and the README names it beside the
  licence) and `THIRD-PARTY.md` (what the installer carries, and the two
  builds the app downloads: each one's version, licence, address and
  SHA-256, and that their licence files are unpacked with them in
  `tools\<id>\licences` under the data folder), all three copied from the
  top of the repository so that a build never installs a stale one; the
  typefaces' licences (`typefaces/`); and a generated
  `THIRD-PARTY-NOTICES.txt` (whose header names the copyright holder, the
  licence, the exception, `THIRD-PARTY.md`, `typefaces/` and that the
  installer does not carry FFmpeg or libvips) of every crate linked into the
  Windows app (`cargo metadata --filter-platform x86_64-pc-windows-msvc`,
  normal dependencies, no procedural macros), every npm package the page
  bundles (the dependencies of `package.json` with theirs, and the packages
  of the client build's modules, which the plugin in `vite.config.ts` writes
  to `target/front-end-packages.json`) and the Rust standard library. It
  runs in `beforeBuildCommand`, after `bun run build`, so
  `bun run tauri build` and both workflows run it; it needs no tools. The
  same input gives the same bytes (sorted, no dates). Nothing of FFmpeg or
  libvips is in it.
- The texts the app's packages do not ship are kept in `third-party/app/`,
  byte for byte (`.gitattributes`: `-text`): `extra.json` with `texts/`:
  licence files in a crate's subfolders, the texts of crates that ship none
  (with `webview2-com-sys`, Microsoft's `LICENSE.txt` and `NOTICE.txt` of
  `Microsoft.Web.WebView2` 1.0.3800.47, whose `WebView2LoaderStatic.lib` is,
  byte for byte, the crate's; a new `webview2-com-sys` needs the SDK version
  its `update-bindings` names, checked the same way), tailwindcss (its CSS
  is in the page; the plugin records only JavaScript) and the Rust standard
  library of `rust-toolchain.toml`. Each `texts` entry names its file under
  `texts/`, where it was taken from and its SHA-256; a text, its `sha256`
  and its `from` are never edited, and the `note` and `licence` fields are
  written for the person who reads the notices: impersonal, a fact or a
  plain "not known". A test checks every text against its SHA-256 (and that
  no text is kept that no entry names), and the script checks them again as
  it reads them. The script stops, naming it, at a crate or npm package with
  no licence expression or no licence text from any of these, and at an
  entry of `extra.json` for a crate or package the app does not have at
  that version, or a standard library of another toolchain (a new Rust
  toolchain or a moved crate changes `extra.json`).

## Updates and releases

- At startup a release build asks
  `https://github.com/owleesoftware/lk-transcoder/releases/latest/download/latest.json`
  whether a newer version is out (`tauri-plugin-updater`, at most 10
  seconds; any failure is no answer). The page shows only "checking for
  updates…" meanwhile. A newer version shows only Update required, and the
  engine is never started, so an old version never checks in; nothing newer,
  or no answer, starts the app. That first answer is kept (`Latest` in
  `update.rs`, whose lock is held across a look, so two callers share one).
  When a check-in is answered `update_required` (below "The screens"), the
  page shows Update required too, before the tools: it looks once by itself
  (`update_check` with `again`, whose answer replaces the kept one, and
  which `update_install` then installs). A version found shows "version
  <n> is needed to go on." and "update and restart"; none yet, "the server
  asks for a newer version of this app.", and after a look that found
  nothing "no newer version of this app is out yet. check again to ask the
  server once more." Its button, "check again" (`checkAgain` in
  `app.svelte.ts`), looks for the update again and, when none is out,
  checks in once more (`check_in_again`): a server that takes it (one that
  asked by mistake, or was put right) lets the work go on and the screen
  goes away, with no restart; refused again, the screen says "the server
  still asks for a newer version, and none is out yet. try again later.",
  and not answered, "the server could not be reached. try again later."
  The engine never checks in by itself after `update_required`. Installing is `passive` on Windows: the
  installer ends the app and starts the new version. A debug build skips the
  check (`bun run tauri dev` never asks). An app below the server's minimum
  version (`0.2.0` from sites stage 3) stops at Update required too, once
  its check-in is answered `update_required`, and looks for the update
  again (below "The screens" and above).
- Work ends with the version and "check for updates": `update_check` with
  `again` true (the startup's is `false`), which looks anew and keeps its
  answer for `update_install` (`Latest` in `src-tauri/src/update.rs`, the
  same kept answer the look of Update required replaces). The button says
  "looking for updates…" while it looks (at most the same 10 seconds), then
  "no newer version was found." (also when GitHub was not reached: the
  check cannot tell the two apart) or "version X is out." with "update and
  restart" (the install of Update required, its busy word and failure
  sentence), and, while a job is in hand, that the job is started again
  after the update. A version found there never shows Update required and
  never stops the engine: the app works on until the person installs it (or
  starts the app again, where the startup check holds). Nothing looks by
  itself while the app works; a later look takes away the sentence of a
  failed install. The two ways meet only in that kept answer and the state
  of the page (`newer`, `lookingForUpdates` for Work's button; `required`,
  `looking`, `lookedAgain`, `checkedAgain` for Update required, in
  `app.svelte.ts`): a version offered on Work is required only once the
  server answers `update_required`, which then looks again by itself.
- `update_install` (in `lib.rs`) stops the engine before the installer is
  launched (`App::stop_for_update`): the job in hand is cancelled and the
  engine stopped as `App::quit` does it, within the same `QUIT_LIMIT`, so
  that no tool is left running (an encoder left writing in `work/` would
  keep the new version's engine from emptying it). Work stays shown, the
  job ended. When the download or the install fails, the engine that ran
  starts again through the gate (`App::go_on_after_update`) and the failure
  sentence is shown; from Update required no engine is started: at startup
  none runs, and an engine the server answered `update_required` is left
  as it is (its job has already ended and no tool runs; started again, it
  would check in by itself), so `check_in_again` still reaches it
  (`an_update_installed_from_update_required_leaves_the_engine_as_it_is`).
- The updater checks each update against the public key in
  `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`). The release
  workflow refuses to build while that value is missing or is the placeholder
  `REPLACE_WITH_THE_UPDATERS_PUBLIC_KEY`, which stood there until the key
  pair was made on 2026-11-29.
- The key pair is the owner's: made with
  `bun run tauri signer generate -w ~/.tauri/lk-transcoder.key` on the
  owner's machine, where the private half stays (its password is in that
  machine's keychain). Both are the repository secrets
  `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
  (`gh secret set ... < file`); the public half is in `tauri.conf.json`. The
  private key never enters the repository, a log or a conversation. Losing it means no installed app can
  update again: a new key pair goes into a new release, and every user
  installs that release by hand once. A forged or broken answer of a
  "newer version" leaves the app on Update required with no way out but a
  fixed release: nothing unsigned is ever installed, and
  `requireSignedVersion` refuses an update whose signature was made for
  another version than the one announced.
- What runs where. On this Mac: the five checks, `scripts/e2e.sh`, and
  `node scripts/fetch-tools.mjs` (download and check only). Only Windows
  runs the tools the app downloads, the Credential Manager tests and the
  installed app (the `check` workflow). On GitHub, on
  `windows-latest`: `.github/workflows/check.yml` on every pull request and
  every push to `main` (read-only, no secret), with two jobs. `check`: the
  tools fetched into `target/tools` and checked, `cargo fmt --check`, clippy
  and `cargo test --workspace` with `--locked` and `LK_TRANSCODER_TOOLS` set
  to `target\tools`, the image tests once more with that path prefixed with
  `\\?\`, then the tests ignored elsewhere, each a step of its own that
  fails unless exactly that one test ran and passed
  (`scripts/exactly-one.sh`, which reads cargo's `test result:` lines): the
  toolbox's real download of the pinned tools
  (`cargo test -p lk-transcoder-engine --test toolbox -- --ignored
  --exact fetches_the_pinned_tools_for_real`: downloaded from the makers, checked,
  unpacked and run), the same through the app
  (`cargo test -p lk-transcoder --test app -- --ignored --exact
  the_app_downloads_the_pinned_tools_for_real`) and the two of the
  Credential Manager (above); then
  `bun run check`, `bun run test` (all of these run even when a step before
  them failed, so one run shows them all). `installer`: the NSIS installer
  built as the release builds it, but with `bundle.createUpdaterArtifacts`
  set to false on the command line (no signing key, so the placeholder key
  does not matter), uploaded as the workflow artifact `installer`, kept 7
  days; then the smoke test, `scripts/smoke.ps1` (PowerShell): it installs
  the installer silently (`/S`) and finds where it went from the registry's
  uninstall key, lists the install folder and the `licences` folder's top
  two levels and fails when `LICENSE`, `LICENSE-EXCEPTION.md`,
  `THIRD-PARTY.md` or `THIRD-PARTY-NOTICES.txt` is missing there or a
  `tools` folder (or any of the four programs) is installed; starts the app
  and waits up to 60 seconds for a window titled "lkpr transcoder",
  12 more for the page, and saves a picture of the app's window (its
  rectangle on the screen, frame and title bar included) as
  `screens/first-start.png` (a first start shows the Tools screen, "two
  tools to download"; a picture of one colour fails, as a runner with no
  desktop would give); presses download through UI Automation
  (`System.Windows.Automation`: the window's element from its handle, the
  button found in the WebView2's accessibility tree by its name and control
  type, and invoked by its Invoke pattern, never at a place on the screen or
  by keys), waits up to 5 minutes for the pairing screen's heading
  "connect this transcoder", saves `screens/after-download.png`, and checks
  that the data folder holds `tools\<id>\ffmpeg\ffmpeg.exe` (so the
  `installer` job reaches the makers' addresses too; a button or heading
  not found prints the accessibility tree); presses "get a code in
  lightkeeper" the same way and, within 15 seconds, requires that the
  window does not say "the browser could not be opened…" and that a browser
  process not running before the press has started (`msedge`, `chrome`,
  `firefox` and the like, or the program the handler of `https` names; it
  prints what started and that handler), then ends the processes the press
  started and only those (the browser's and those under it); starts the app
  again and sees
  that second process end, with exit code 0, while the first stays; closes
  the window, which ends the app; and uninstalls silently. Each step that
  fails ends it with a sentence that names it; however it ends, nothing of
  the app is left running and its data folder (about 245 MB once the tools
  are in it) is removed. The installed app is a release
  build, so it makes its real update check against the public
  `latest.json` before the Tools screen: while no release exists the
  answer is a 404, which is no answer, and the app goes on. Once a release
  exists with a higher version than the pull request's, the installed
  build stops at Update required instead: the smoke test then fails at
  "Press download" (there is no such button), its first picture showing
  Update required, not the Tools screen. A pull request that
  should show the Tools screen then needs its version raised above the
  latest release's. `screens/` is uploaded as the artifact `screens`
  (kept 7 days) even when the smoke test failed. The script is for a
  runner, not a person's PC: it uninstalls the app and deletes its data
  folder. To install a pull request's build: `gh run download <run id>
  --repo owleesoftware/lk-transcoder --name installer`, then run the
  `-setup.exe` it holds; `--name screens` gives the pictures. And
  `.github/workflows/release.yml` on a version tag only. A pull request is
  merged only with the `check` workflow green.
- A release: raise the version in `src-tauri/tauri.conf.json`, in the
  workspace's `Cargo.toml` and in `package.json`, merge, then push the tag
  `v<version>`. `.github/workflows/release.yml` runs on that tag only, on
  `windows-latest`: it checks that the tag is `v` and the version, that the
  three places of the version agree, that the tag's commit is on `main` and
  that the key is not the placeholder (`scripts/check-release.mjs`), fetches
  and checks the tools into `target/tools`, runs the engine's tests (every
  file under `crates/engine/tests`) with those (`LK_TRANSCODER_TOOLS`),
  then `tauri-apps/tauri-action` builds the installer (no tools in it), signs the update and uploads the installer, its signature and
  `latest.json` to a draft release, whose body says that on first start the
  app downloads FFmpeg and libvips from their makers (about 130 MB). The last step makes the draft public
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
- The installer's metadata (`bundle` in `tauri.conf.json`): `publisher` "Owlee
  Software Ltd" (NSIS's manufacturer: the uninstall entry's publisher and the
  registry key `Software\Owlee Software Ltd\lkpr transcoder`, which
  keeps the install folder for the next installer), `copyright` (the
  installer's branding text and its file's `LegalCopyright`) and `license`.
  There is no `licenseFile`, so the installer shows no licence page: that
  page's words ask the user to accept the licence, which the GPL does not ask;
  the licence is installed in `licences\` and Settings says where. The context
  compiled into the app keeps neither `publisher` nor `copyright` (tauri-utils
  writes `None` for them), so `builder_builds_its_context` reads the three
  from the file and checks that `licenseFile` is absent. The workspace's
  `Cargo.toml` (`authors`, inherited by both crates) and `package.json`
  (`author`) name Owlee Software Ltd too.

## End-to-end test

`scripts/e2e.sh` runs the engine against the real server: it starts
`../lk-services/scripts/e2e-server.sh` (API on port 8349, stand-in bucket on
8350, the web origin `http://localhost:5349` that nothing listens on), waits
for `/readyz`, runs the ignored test `crates/engine/tests/e2e.rs`
(`cargo test -p lk-transcoder-engine --test e2e -- --ignored --nocapture`) and
stops the server with one `SIGTERM`. It needs `../lk-services` checked out
beside this repository (its seed `scripts/e2e-seeds/transcoder.sql` and
`transcoder.env` hold what the server's database and stand-in bucket need),
Go, the `lk-postgres` container, and `vips` and `ffmpeg` (with x264 and
x265) and libzimg on the path (the HDR clip is tone-mapped: Homebrew's
own `ffmpeg` lacks `zscale`, see "Test"). The server refuses uploads (409
`stores_not_set`) until both default stores are set, so the test sets its one
R2 location as both (`Server::default_stores`, `PUT
/library/default-locations`) as soon as it has made it. The picture recipes
are attached to every root, so each press queues them too: an image's `THUMB`
and `PREVIEW`, a video's and its `SCRUB`, handed out before any other job; the
test checks their sides. That needs an app of 0.6.0 or later (a lower one is
never handed a picture job) and a stand-in bucket that answers `Range` (FFmpeg
reads a video's frames by ranges; one that answers 200 fails the job "the
storage does not answer ranges"). What it covers, on the real wire: pairing,
an image variant and its pictures, a video variant of a recipe that strips (a
2-second clip made 320 by 180 in H.264, probed after its download, with no
`creation_time` left), an HDR clip made by the same recipe (`yuv420p`,
`color_transfer` `bt709`), a Matroska file refused as "not an MP4 or MOV
file (matroska,webm)" and counted as not supported, a file failed with
`fail`, a job cancelled by a person, and, last, an engine on the same key
that says it is `0.1.3`: its check-in is answered `update_required`, its
status says so within 15 seconds, and the server lists the transcoder with
`appVersion` `0.1.3` and `updateRequired` true. Before the HDR part, in a
root of its own, it makes the pictures of a RAF (its own JPEG read by
ranges), a tiled HEIC (`tests/fixtures/tiled.heic`, through FFmpeg) and an
SDR clip (`THUMB`, `PREVIEW` and `SCRUB`, frames read by ranges) with
`Clips::plain`, so that part runs with Homebrew's own FFmpeg; `Clips::new`
(`zscale`) is asked for only after it. On the Mac (2026-12-10, Homebrew's
FFmpeg without `zscale`) everything up to there passed in about 15
seconds: pairing, the JPEG's `WEB`, `THUMB` and `PREVIEW` (a noisy photo's
`PREVIEW` is made smaller to fit its bytes: 1252 by 939 of 1600 by 1200),
and the RAW's, HEIC's and SDR clip's pictures; the HDR part and the rest
have not been run, for want of an FFmpeg with libzimg.
The server makes a
database of its own and drops it, so the local `lk` database is never touched.
The server's log, which holds sign-in keys, is `target/e2e/api.log`: never
print it. Plain `cargo test` skips the test.

## Run

`bun run tauri dev` opens the window on the Vite server at
`http://localhost:1420`. The port is fixed: the run fails if it is taken.
A debug build passes the tools gate (its tools are those of
`LK_TRANSCODER_TOOLS` or the path); `LK_TRANSCODER_TOOLS_GATE=1 bun run tauri
dev` puts it behind the gate as a person meets it, so the Tools screen shows
(on a Mac it never passes: the downloaded programs are Windows's, and a folder
of one's own is looked into for `ffmpeg.exe` and the like).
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
- libvips (8.18.7) reads options from square brackets at the end of a file
  name, and splits them off twice, so a file whose name ends in `]` cannot be
  named to `vips` or `vipsheader` at all (not even with `[]` added).
  `make_image` hard-links such a source into `work` as `source` (a copy when
  the link fails) and removes it at the end. A `[` elsewhere in a path is fine.
- `make_image` writes each encode to `work/next.<ext>` and renames the one it
  keeps to `work/out.<ext>`, so the quality search keeps its best file while it
  tries others; only `out.<ext>` is left.
- A failure's detail is sent to the server and shown in the app with the
  data directory's path replaced by `<data folder>` and the scratch root's
  by `<scratch folder>` (`without_folders` in `job.rs`; a scratch root that
  is the data folder is `<data folder>`): a tool's line often quotes a
  file, and the path holds the name of the system's account.
- An original kept on a drive, local or network, comes from `source` as
  `drive.path` (`\\nas\share\folder\<object id>`, `D:\photos\<object id>` or
  `/Volumes/photos/<object id>`) with no `url`: the app reads it in place
  (`in_place` in `download.rs`), never copies it into the cache and needs no
  room for it, and never deletes or writes it. It must be a file of the
  asset's size; otherwise, or when Windows refuses it, the try fails with what
  Windows said, three tries, then `download_failed`. A network drive's share
  is read with the login of the desktop session the app runs in: a session
  that has not reached the share (Explorer asks for a password once) fails
  "the user name or password is incorrect". The path is the one this app found
  for the drive (see "Drives"). The server hands such a job's source only to
  `0.4.0` or later; an older app is answered 426 for that job alone, and an
  app that has not found the drive is answered `drive_not_found` (the job then
  fails as a download that was refused, with that code as its detail, as
  `update_required` does).
- When `source` answers `hashWanted: true` (the asset has no content hash
  yet; a server before it leaves the field out, which is false), the app
  sends the original's content hash to `jobs/<id>/source-hash` as
  `{"hash": "<64 hex>"}`. The hash is the browser's (`hash.rs`, Dropbox's
  kind): SHA-256 of each 4 MiB block, then SHA-256 of those digests, in
  lowercase hex. A downloaded original is hashed as its bytes are written
  (each try writes the part from its first byte, so each starts a hash; no
  download is resumed); one on a drive is read once more for it, a
  mebibyte at a time. An original from the cache is used without asking
  `source`, so it is never hashed: the job that downloaded it sent it. The
  hash is sent once, beside the encode and before `done` or `fail` (after
  them the route answers 404), and a cancel stops it. No answer, a refusal
  or a 404 (a server without the route) is let go: it never fails or holds
  the job.
- A signed address of the storage must be `https`; plain `http` to
  `localhost` or `127.0.0.1` is taken only when the paired server's own
  address is one of those two (`signed_address_allowed` in
  `crates/engine/src/code.rs`).
- A store on a tailnet is known by its signed address alone: `https` and a
  host ending in `.ts.net` (`on_tailnet` in `crates/engine/src/code.rs`). A
  failure to connect to one is worded "the store is not reachable from this
  network." (`OUT_OF_REACH` in `download.rs`) in the job's detail, so on the
  server and in the window, for a download, a range and an upload. Any other
  failure there, and any other address, keeps the storage's sentences.
- `make_image` is bounded by the device's limits only (see "Limits"
  under Video jobs). The shrink has no cap of its own: each try is at most
  0.95 of the last on each side, with the source's proportions (`fit`),
  until the picture fits or is 1 by 1 ("cannot fit <n> bytes, even at 1
  pixel a side"). A result outside the recipe's limits or larger than its
  source is an error, never sent.
- libvips 8.18.7 reads a JPEG with an Ultra HDR gain map (as recent phones
  write) with `uhdrload`, ahead of `jpegload`. The app takes it as a JPEG.
  `keep=all` keeps the gain map, scaled, in a JPEG result, which `vipsheader`
  then reads as `uhdrload` too; a WebP or AVIF result does not carry it.
- What a picture keeps follows the job's `metadata` setting (`Metadata` in
  `api.rs`; settings without it are `KEEP`; any other value, a string or
  not, fails the job before anything is fetched, `encoder_error` "a metadata
  setting the app does not know (<value>)", the value quoted as the probe
  quotes a file's text). `KEEP` writes `keep=all` and `--no-rotate`: the
  result has every field of the source, its orientation tag and its pixels
  as stored. `STRIP` writes `keep=icc` and no `--no-rotate`, and gives
  `vips thumbnail` the sides as displayed: it turns the picture upright
  before it sizes it, and the result has its colour profile and nothing
  else (no `exif-` field, no XMP or IPTC, no orientation, and no gain map:
  a stripped Ultra HDR JPEG reads back as `jpegload`). The tests' camera
  file (`Pictures::from_a_camera`) has a model, an orientation, a date and
  a GPS latitude.
- The facts of an image are read with `vipsheader -f <field>`, one field a
  run, never from the listing of `vipsheader -a`: a metadata value (a PNG text
  chunk, say) may hold newlines and forge a `name: value` line there. Even
  `-f` can be forged by a file in libvips's own `.v` format: it keeps the
  fields of the picture it was saved from, so a `.v` saved from a JPEG
  answers `vips-loader` with `jpegload`. Such a file (it begins with the
  bytes `b6 a6 f2 08`, or the same reversed) is refused as "not an image the
  app can read" before any tool runs. A field
  the file does not have makes `-f` exit 1 with the last line
  `vips_image_get: field "<name>" not found` (`orientation` on an AVIF,
  `heif-compression` on anything but HEIF); a PNG or JPEG without the tag
  still answers `orientation` 1.

## Guardrails

- Never force-push to or delete `main`. A hook blocks it.
- Do not weaken CI, skip tests or lower thresholds to make a change pass.
- Secrets live outside the repo. Reading `.env*` is denied.
- A pull request is merged only with its checks green.

Last updated: 2026-12-30
