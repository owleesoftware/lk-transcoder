# Third-party software bundled with Lightkeeper Transcoder

The Windows installer carries, besides the app itself:

- two programs that this repository does not build, FFmpeg and libvips, each
  a build made by others that holds many other libraries. They are fetched at
  build time by `scripts/fetch-tools.mjs` from the addresses below, each
  checked against the SHA-256 in `tools.lock.json`, and run as separate
  programs: the app does not link them;
- three typefaces, embedded in the app's page (below);
- the Rust crates compiled into the app and the npm packages bundled into its
  page, each under its own licence.

This file is installed in the `licences` folder beside the app, copied from
the top of this repository by `scripts/licences.mjs`. The folder also holds:

- `LICENSE`, the app's own licence, and `LICENSE-EXCEPTION.md`, the
  additional permission to link Microsoft's Edge WebView2 Loader;
- for each of the two builds, `ffmpeg/` and `libvips/`: the archive's own
  licence files, `LIBRARIES.txt`, and `libraries/` with the licence texts of
  every library built into it. `LIBRARIES.txt` lists each library with its
  version, its licence, how it is linked, the address of its source at that
  version, a note, and the names of its texts in `libraries/`;
- the typefaces' licences (`typefaces/`);
- `THIRD-PARTY-NOTICES.txt`: for every crate linked into the Windows app and
  every npm package bundled into its page (not those used only to build or
  test it), its name, version, licence expression and where its source is,
  with the licence and notice files it ships, in full; then the Rust standard
  library.

`scripts/licences.mjs` writes the folder at build time, from the archives,
from `third-party/` in this repository (the lists and texts of the two builds'
libraries, and the texts the app's packages do not ship themselves), and from
the packages.

## FFmpeg 9.1

- Build: the "essentials" static build for 64-bit Windows of gyan.dev,
  published as release `9.1` of `GyanD/codexffmpeg` (its `README.txt` gives
  the version `9.1-essentials_build`).
- Licence: the build, as a whole, is under the GNU General Public License,
  version 3 or later: it is configured with `--enable-gpl --enable-version3`,
  and FFmpeg's sources allow any later version. The text is `ffmpeg/LICENSE`.
  FFmpeg is Copyright (c) the FFmpeg developers; its `CREDITS` is
  `ffmpeg/libraries/ffmpeg/CREDITS`.
- FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.
- The build:
  https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip
  (SHA-256 `b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd`,
  the same as the publisher's own `.sha256` file for this package).
- FFmpeg's source: commit `74e4393595cf2b5857f0da925c4e0dd74ea306e5`, the tag
  `n9.1`:
  https://github.com/FFmpeg/FFmpeg/commit/74e4393595cf2b5857f0da925c4e0dd74ea306e5
- The other libraries: 61 more are compiled into `ffmpeg.exe` and
  `ffprobe.exe` (x264 and x265 among them). `ffmpeg/LIBRARIES.txt` lists
  each with its licence and the address of its source at its version; their
  texts are in `ffmpeg/libraries/`. The build's configuration is in its
  `README.txt`, copied here as `ffmpeg/README.txt`.
- What is not known: the build does not record the versions of ten of those
  libraries, so for them `LIBRARIES.txt` gives the texts of a named release
  and says VERSION NOT PINNED. The scripts its builder ran to make the build
  are not published. libpng and zstd may be in the build and are not
  listed: the programs do not show either way.
- Bundled: `ffmpeg.exe` and `ffprobe.exe`, unchanged.

## libvips 8.18.8

- Build: the "web" build for 64-bit Windows of `libvips/build-win64-mxe`,
  release `v8.18.8`.
- Licence: libvips is under LGPL-2.1-or-later. Its text is
  `libvips/LICENSE`. The build holds 31 other libraries (aom, cairo, glib,
  librsvg, libheif, mozjpeg, libwebp and others), each under its own licence,
  and 127 Rust crates built into `librsvg-2-2.dll`. `libvips/LIBRARIES.txt`
  lists each with its licence and the address of its source at its version;
  their texts are in `libvips/libraries/` (the crates' in
  `libvips/libraries/crates/`).
- `libvips/versions.json`, copied from the archive, names most of the
  libraries and their versions, but not all: it leaves out the LLVM runtime
  (`libc++.dll` and `libunwind.dll`), the mingw-w64 runtime, the Rust
  standard library and the crates. `LIBRARIES.txt` lists those too.
- cairo is offered under the LGPL-2.1 or the MPL-1.1, at the recipient's
  choice; this installer passes it on under its LGPL-2.1 option (the build's
  own table uses it under the MPL-1.1). Its source is
  https://cairographics.org/releases/cairo-1.18.6.tar.xz, and the builder's
  two patches to it (`cairo-1-fixes.patch` and
  `cairo-1-nanoserver-compat.patch`) are in
  https://github.com/libvips/build-win64-mxe/tree/v8.18.8/build/patches
  with the patches to the other libraries.
- What is not known: the list of the crates inside `librsvg-2-2.dll` was
  worked out from librsvg's own `Cargo.lock` at this version, not read from
  the build, so a crate may be wrongly in or out. The crates and libraries
  the Rust standard library itself depends on have no texts here. The
  build's base, MXE (`kleisauke/mxe`), is pinned by a branch,
  `llvm-mingw-20261105`; the commit named,
  `ed10e008aa5926ab4aa9fb1226aee9e889f1aa1f`, is that branch's head on the
  day it was read (2026-11-29).
- Credits these libraries ask for:
  - Portions of this software are copyright © 1996-2026 The FreeType
    Project (https://freetype.org). All rights reserved. This software is
    based in part on the work of the FreeType Team. (FreeType 2.15.0, under
    the FreeType License.)
  - This software is based in part on the work of the Independent JPEG
    Group. (mozjpeg.)
- The crates under the MPL-2.0 (cssparser, cssparser-color, dtoa-short and
  selectors in `librsvg-2-2.dll`; cssparser, dtoa-short, option-ext and
  selectors in the app): the source of each is the crate's archive on
  crates.io at its version, whose address is in `libvips/LIBRARIES.txt` and
  in `THIRD-PARTY-NOTICES.txt`.
- The build:
  https://github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip
  (SHA-256 `f3e9ea8bd1fe89934055263a3956db8092f535e2dedb0c222968b796291dc588`).
  libvips publishes no checksum for its Windows archives; this hash was
  worked out from the downloaded file and compared with the digest GitHub
  shows for the release asset.
- Its source: libvips at the tag `v8.18.8`,
  https://github.com/libvips/libvips/tree/v8.18.8, built by the scripts of
  https://github.com/libvips/build-win64-mxe/tree/v8.18.8, which name the
  source archive of each library with its SHA-256, and hold the patches the
  builder applies.
- Bundled: the archive's `bin` folder (the programs and the libraries beside
  them), unchanged.

## The typefaces

The page embeds three typefaces, bundled from the `@fontsource-variable`
npm packages at version 5.3.0 (source: https://github.com/fontsource/font-files),
so that no request leaves the app for a font. Each is under the SIL Open Font
License, version 1.1; its licence text, with its copyright line, is
`typefaces/<name>.txt`.

- Nunito (`nunito.txt`), from https://github.com/googlefonts/nunito
- Playfair Display (`playfair-display.txt`), from
  https://github.com/clauseggers/Playfair-Display, with the Reserved Font
  Name "Playfair Display"
- Lexend (`lexend.txt`), from https://github.com/googlefonts/lexend

## This app

Lightkeeper Transcoder is Copyright (C) 2026 Owlee Software Ltd. It is free
software under the GNU General Public License, version 3 or later; the text
is `LICENSE`. It links Microsoft's Edge WebView2 Loader (through the crate
`webview2-com-sys`), whose source code Microsoft does not publish and which
is not part of Windows; `LICENSE-EXCEPTION.md` is the additional permission,
under section 7 of the licence, that allows it. The loader is Microsoft's,
from its package `Microsoft.Web.WebView2` 1.0.3800.47, under a BSD-style
licence whose text, with the package's notices, is in
`THIRD-PARTY-NOTICES.txt` under `webview2-com-sys`. The app's source is
https://github.com/owleesoftware/lk-transcoder.
