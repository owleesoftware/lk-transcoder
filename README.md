# Lightkeeper Transcoder

Lightkeeper Transcoder is a Windows app that makes the smaller copies of a
Lightkeeper library's pictures and videos that the library shows and shares. It takes work from the Lightkeeper server, does it on this PC, and
sends the result back.

Copyright (C) 2026 Owlee Software Ltd

Lightkeeper Transcoder is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option) any
later version. It is distributed in the hope that it will be useful, but
WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or
FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License in
`LICENSE` for more details. `LICENSE-EXCEPTION.md` adds a permission under
its section 7: to link Microsoft's Edge WebView2 Loader, which the Windows
app links.

The installer also carries FFmpeg and libvips, builds made by others that the
app runs as separate programs and does not link. Each, and each library built
into them, is under its own licence. `THIRD-PARTY.md` lists them with their
licences and where the source of each is.

The Lightkeeper server and web client are not part of this repository; they
talk to the app over HTTP only. How to build, test and run the app is in
`AGENTS.md`.
