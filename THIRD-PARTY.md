# Third-party software bundled with Lightkeeper Transcoder

The Windows installer carries, besides the app itself:

- two programs that this repository does not build, FFmpeg and libvips. They
  are fetched at build time by `scripts/fetch-tools.mjs` from the addresses
  below, each checked against the SHA-256 in `tools.lock.json`, and run as
  separate programs;
- three typefaces, embedded in the app's page (below);
- the Rust crates compiled into the app and the npm packages bundled into its
  page, each under its own licence.

This file is installed in the `licences` folder beside the app, with each
archive's own licence files, the typefaces' licences (`typefaces/`) and
`THIRD-PARTY-NOTICES.txt`. That last file is written at build time by
`scripts/licences.mjs`: for every crate linked into the Windows app and every
npm package bundled into its page (not those used only to build or test it),
its name, version, licence expression and where its source is, with the
licence and notice files it ships, in full.

## FFmpeg 9.1

- Build: the "essentials" static build for 64-bit Windows published as
  release `9.1` of `GyanD/codexffmpeg` (its `README.txt` gives the version
  `9.1-essentials_build`).
- Licence: GPL version 3, as the build's `README.txt` says. Its text is
  `ffmpeg/LICENSE`.
- The build:
  https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip
  (SHA-256 `b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd`,
  the same as the publisher's own `.sha256` file for this package).
- Its source: FFmpeg at commit `74e4393595cf2b5857f0da925c4e0dd74ea306e5`,
  the tag `n9.1`:
  https://github.com/FFmpeg/FFmpeg/commit/74e4393595cf2b5857f0da925c4e0dd74ea306e5
- The build's configuration and the external libraries in it (x264 and x265
  among them) are listed in its `README.txt`, copied here as
  `ffmpeg/README.txt`.
- Bundled: `ffmpeg.exe` and `ffprobe.exe`, unchanged.

## libvips 8.18.8

- Build: the "web" build for 64-bit Windows of `libvips/build-win64-mxe`,
  release `v8.18.8`.
- Licence: libvips is under LGPL-2.1-or-later. Its text is
  `libvips/LICENSE`. The build also holds the libraries it was made with
  (aom, cairo, glib, librsvg, libheif, mozjpeg, libwebp and others), each
  under its own licence; their names and versions are in
  `libvips/versions.json`, copied from the archive. The archive holds no
  licence file but libvips's own `LICENSE`; the build's repository lists each
  library, its version and the licence it is used under in the table
  "libvips-web dependencies" of
  https://github.com/libvips/build-win64-mxe/blob/v8.18.8/README.md
- The build:
  https://github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip
  (SHA-256 `f3e9ea8bd1fe89934055263a3956db8092f535e2dedb0c222968b796291dc588`).
  libvips publishes no checksum for its Windows archives; this hash was
  worked out from the downloaded file and compared with the digest GitHub
  shows for the release asset.
- Its source: libvips at the tag `v8.18.8`,
  https://github.com/libvips/libvips/tree/v8.18.8, built by the scripts of
  https://github.com/libvips/build-win64-mxe/tree/v8.18.8, which name the
  source of each library in the build.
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

Lightkeeper Transcoder itself is free software under the GNU General Public
License, version 3 or later. Its source is
https://github.com/owleesoftware/lk-transcoder.
