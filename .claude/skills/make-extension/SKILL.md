---
name: make-extension
description: Make a SpiceRack extension from an idea in plain words, or from a link to (or the name of) a Spicetify extension. Use for "make an extension that...", "can we get <Spicetify extension> on SpiceRack", or changes to an extension in extensions/.
---

# Make a SpiceRack extension

The person asking may not code. Explain in plain words, do every step yourself, and never ask them to edit a file.
Read `docs/EXTENSIONS.md` first: it is the full list of what an extension can do. `extensions/cat` and
`extensions/lyrics` are complete examples.

## 1. Find out what is wanted

**An idea:** say back in one or two sentences what it will show, where, and what it reacts to. Ask only when two
readings would lead to clearly different extensions.

**A Spicetify extension:** they run inside Spotify's own app, so none runs here as it is. What it does gets rewritten.
1. Find its repository. Read its README, its pictures and its license (`https://api.github.com/repos/OWNER/NAME`).
   A repository without a license means all rights reserved.
2. Tell the person, before writing anything, in a short table:
   - what carries over, what changes, and what can't be done and why
   - its license, and that the code is written new
3. Do not copy code, pictures or sounds from it, whatever the license. If it is GPL, AGPL, LGPL or has no license,
   work from its README and what it visibly does, and do not open its source.
4. Do not use a service that belongs to that extension, unless its terms allow other apps. Quote the term that says so.

Usually possible: lyrics, visualizers, pets, now-playing displays, cover effects, play/pause/skip/seek buttons,
acting on the song's title, artist, length or position.

Not possible, say so and leave it out: changing the player's own pages, menus or colors; the queue, playlists, library
or shuffle order; anything that needs the person's login; explicit marks, play counts, popularity or the player's own
BPM; removing ads or unlocking paid features; saving music.

If the idea needs a function `docs/EXTENSIONS.md` does not have, say so. Offer the nearest thing that works now, or
adding the function to SpiceRack itself as a separate step. Never fake it.

## 2. Write it

Make `extensions/<short-name>/extension.toml` and `main.luau`. Author "Dj vrYT" and license "Apache-2.0" unless told otherwise.

- Ask for the fewest permissions that do the job.
- Draw everything in `on_frame` and return the seconds until something really changes, or nothing. Never return 0
  unless something moves right now.
- `on_frame` does not run while the music is paused or the window is out of sight. Nothing may depend on it then.
- `sr.*` functions, not values: ask for `sr.size()`, `sr.position()` and the rest each time.
- `sr.song()` is nil without a player. Titles can be empty, very long, or in any script.
- Round moving positions to whole pixels where it does not show, so unchanged parts are not drawn again.
- When `sr.quiet()` is true, leave out effects.
- Pictures have to be drawn new, picked by the person in a `file` setting, or under a license that allows it. Note
  where each came from in `NOTICE`.
- Give settings only for what somebody will want to change.

## 3. Try it out, without touching the person's screen

Build once if `target/release/spicerack` is missing (`cargo build --release`). Then:

```
target/release/spicerack try extensions/<name> OUT.png title="A Song" artist="Somebody" length=200 at=30 seconds=20
```

It uses a pretend player, prints the cost and saves four moments side by side. **Look at the picture.** Also try:

- `paused=true` and `quiet=true`
- a very long title, and one such as `title="ゆめ (feat. 重音テト)"`
- `at=` near 0 and near the end
- every setting that changes the look, with `set.KEY=VALUE`

Fix what looks wrong: cut or overlapping text, unreadable contrast, things outside the edges, jumps. Aim for under 2%
of one core. If it costs more, find out what is redrawn needlessly before giving up quality.

## 4. Show it before installing

Show the picture and say: what it does, what it is allowed to do, what it costs, what was left out and why. Then ask
whether to install it. Do not install before they say yes.

## 5. Install

```
ln -sfn "$PWD/extensions/<name>" ~/.local/share/spicerack/extensions/<name>
```

SpiceRack sees it within a second, switched off. The person switches it on in the SpiceRack window (tray icon), which
shows what it wants to do and asks. If they asked for it to be switched on for them, listing the permissions in the
question of step 4 counts as asking:

```
gdbus call --session --dest com.djvryt.SpiceRack --object-path / --method com.djvryt.SpiceRack.Set <name> on true
```

Check `~/.cache/spicerack/log.txt` or the `State` method for "switched off", then take a screenshot of it on the real
player and look at whether it covers any of the player's buttons. If it does, move it (`x`, `y`, `anchor`).
