# SpiceRack

> **Early version.** The host, the pet, the lyrics and the extension maker work on one Linux Mint PC with Spotify.
> Translation with your own Gemini key is new and has not run against the real service yet.

Light extensions for any Linux music player that supports MPRIS, drawn next to the player and not inside it.
It does not change the player and does not use its login.

Build: `cargo build --release` (Rust 1.92 or newer, GTK 3 and D-Bus development files).
Uses at run time: PipeWire's `pw-record`, `pw-link` and `pw-dump`, and `ffmpeg` for your own videos.

Extensions: [docs/EXTENSIONS.md](docs/EXTENSIONS.md)

To get one made for you, open this folder in Claude Code and type `/make-extension` with your idea or a link to a
Spicetify extension.

Apache 2.0, by Dj vrYT.
