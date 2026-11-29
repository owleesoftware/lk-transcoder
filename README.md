# Lightkeeper Transcoder

Lightkeeper Transcoder is a Windows app that makes the smaller copies of a
Lightkeeper library's pictures (and, later, videos) that the library shows and
shares. It takes work from the Lightkeeper server, does it on this PC, and
sends the result back.

The app is licensed GPL-3.0-or-later; the text is in `LICENSE`. It bundles
FFmpeg and libvips as separate programs that it runs, and does not link them.
The installer carries their licences and says where their source is.

The Lightkeeper server and web client are not part of this repository; they
talk to the app over HTTP only. How to build, test and run the app is in
`AGENTS.md`.
