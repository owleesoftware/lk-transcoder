# Third-party software of Lightkeeper Transcoder

The Windows installer carries, besides the app itself:

- three typefaces, embedded in the app's page (below);
- the Rust crates compiled into the app and the npm packages bundled into its
  page, each under its own licence.

This file is installed in the `licences` folder beside the app, copied from
the top of this repository by `scripts/licences.mjs`. The folder also holds:

- `LICENSE`, the app's own licence, and `LICENSE-EXCEPTION.md`, the
  additional permission to link Microsoft's Edge WebView2 Loader;
- the typefaces' licences (`typefaces/`);
- `THIRD-PARTY-NOTICES.txt`: for every crate linked into the Windows app and
  every npm package bundled into its page (not those used only to build or
  test it), its name, version, licence expression and where its source is,
  with the licence and notice files it ships, in full; then the Rust standard
  library.

`scripts/licences.mjs` writes the folder at build time, from `third-party/`
in this repository (the texts the app's packages do not ship themselves) and
from the packages.

## FFmpeg and libvips

The app does not carry FFmpeg or libvips. It needs both, and on first start,
at the user's request (the button on its Tools screen), it downloads the two
builds below from their makers' own releases, at the addresses pinned in
`tools.lock.json`. Each file is checked against the SHA-256 given here before
it is unpacked; a file that differs is deleted and never unpacked. Only the
programs and the licence files named in `tools.lock.json` are unpacked, into
the app's data folder (`%LOCALAPPDATA%\software.owlee.lightkeeper.transcoder`),
under `tools\<id>\`, where `<id>` is the first 12 hexadecimal digits of the
SHA-256 of `tools.lock.json`. Each build's own licence files are unpacked with
it, in `tools\<id>\licences`. The app runs each as a separate program and
does not link it.

A person may use copies of their own instead: in Settings, or on the Tools
screen, a folder for FFmpeg (`ffmpeg.exe` and `ffprobe.exe`) and a folder for
libvips (`vips.exe` and `vipsheader.exe`). The app then downloads nothing for
that tool.

### FFmpeg 9.1

- Build: the "essentials" static build for 64-bit Windows of gyan.dev,
  published as release `9.1` of `GyanD/codexffmpeg`.
- Licence: GNU GPL, version 3 or later (the build is configured with
  `--enable-gpl --enable-version3`). Its text, `LICENSE`, and the build's
  `README.txt`, which lists its configuration and the libraries built into
  it, are unpacked in `tools\<id>\licences\ffmpeg`.
- Address:
  https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip
  (SHA-256 `b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd`,
  the same as the publisher's own `.sha256` file for this package).
- Unpacked: `ffmpeg.exe` and `ffprobe.exe`, unchanged.
- FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.

### libvips 8.18.8

- Build: the "web" build for 64-bit Windows of `libvips/build-win64-mxe`,
  release `v8.18.8`.
- Licence: GNU LGPL, version 2.1 or later, for libvips; the libraries the
  build holds are each under their own licence, listed in the build's own
  repository. libvips's `LICENSE` and the build's `versions.json` are
  unpacked in `tools\<id>\licences\libvips`.
- Address:
  https://github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip
  (SHA-256 `f3e9ea8bd1fe89934055263a3956db8092f535e2dedb0c222968b796291dc588`).
  libvips publishes no checksum for its Windows archives; this hash was
  worked out from the downloaded file and compared with the digest GitHub
  shows for the release asset.
- Unpacked: the archive's `bin` folder (the programs and the libraries beside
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
`THIRD-PARTY-NOTICES.txt` under `webview2-com-sys`. The crates under the
MPL-2.0 among those of the app (cssparser, dtoa-short, option-ext and
selectors): the source of each is the crate's archive on crates.io at its
version, whose address is in `THIRD-PARTY-NOTICES.txt`. The app's source is
https://github.com/owleesoftware/lk-transcoder.
