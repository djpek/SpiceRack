# SpiceRack

> **Early version.** The host and the pet extension work on one Linux Mint PC with Spotify. Lyrics, the extension maker
> and translation are not there yet.

Light extensions for any Linux music player that supports MPRIS, drawn next to the player and not inside it.
It does not change the player and does not use its login.

Build: `cargo build --release` (Rust 1.92 or newer, GTK 3 and D-Bus development files).
Uses at run time: PipeWire's `pw-record`, `pw-link` and `pw-dump`, and `ffmpeg` for your own videos.

Extensions: [docs/EXTENSIONS.md](docs/EXTENSIONS.md)

Apache 2.0, by Dj vrYT.
