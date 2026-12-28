# Writing a SpiceRack extension

An extension is one folder with `extension.toml`, `main.luau` and its pictures. Put it (or a link to it) in
`~/.local/share/spicerack/extensions/`. Saving a file reloads it. See `extensions/cat` for a complete one.

## extension.toml

```toml
name = "Cat"
author = "You"
license = "Apache-2.0"
description = "One sentence."   # optional
api = 1
permissions = ["sound"]         # optional, the person has to say yes: sound, lyrics, cover, translate

[window]
width = 180                     # 16 to 2000
height = 180
fps = 30                        # the most it may draw, 30 is the limit
full = false                    # true: may fill the screen with sr.full_screen
inside = false                  # true: draws in the player's own lyrics area, when the player offers it
clicks = false                  # true: gets clicks. false: clicks go through to the player
anchor = "bottom-right"         # beside-right and beside-left: next to the player, as tall as it, which makes
                                # room when needed. On top of it: top-left, top, top-right, center, bottom-left, bottom, bottom-right
x = 0
y = 0

[[setting]]                     # any number of these
key = "early"
label = "Dance earlier"
kind = "number"                 # number (min, max, step), toggle, choice (options), file
default = 0
min = -500
max = 500
step = 10
```

Every extension also gets spot, size and "stick to the player" settings from SpiceRack.

## main.luau

`on_frame()` draws the whole picture and returns the seconds until it wants to draw again, or nothing to wait
for the next event. SpiceRack compares the drawing with the last one and repaints only what differs.
Nothing is called for drawing while the music is paused or the window is out of sight.

Optional events: `on_song()`, `on_play()`, `on_seek()`, `on_quiet()`, `on_lyrics()`, `on_cover()`, `on_translation()`, `on_setting(key)`, `on_click(x, y)`, `on_resize()`,
`on_key(key)` (space, left, right, f, l, only while filling the screen).
A frame is drawn after each.

| Function | What it does |
|---|---|
| `sr.size()` | width and height of the drawing area, whether it fills a screen, and whether it is inside the player |
| `sr.full_screen(on, main)` | fill the screen the player is on, or the main one. Needs `full = true`. Escape always closes it |
| `sr.song()` | `{id, title, artist, album, length}`, or nil without a player |
| `sr.playing()`, `sr.position()` | true/false, seconds |
| `sr.play_pause()`, `sr.next()`, `sr.previous()`, `sr.seek(seconds)` | control the player |
| `sr.beat()` | `{count, bpm, sure, loudness}`. `count` grows by 1 each beat, with a fraction. Needs `sound` |
| `sr.lyrics()` | state (`searching`, `ready`, `none`, `offline`), then a list of lines `{text, start, stop, words}` with `source` and `instrumental`. `words` is a list of `{text, start, stop}`, empty when only lines have times. Needs `lyrics` |
| `sr.translation(language)` | state (as above, or `nokey`), then one text for each line of `sr.lyrics()`, empty when it needs none. Made by Google Gemini with the person's own key. Needs `lyrics` and `translate` |
| `sr.cover(blurred)` | the song's cover as a picture, or nil until it is there. Needs `cover` |
| `sr.quiet()` | true while Blender or a game runs: 5 frames a second, leave out effects. A person can switch this off per extension |
| `sr.icon(name, x, y, size, color)` | play, pause, next, previous, expand or close |
| `sr.box(x, y, w, h, color, radius)` | filled box. Colors are `#rrggbb` or `#rrggbbaa` |
| `sr.text(text, x, y, {size, width, color, bold, align, fill, fill_color, soft, blur, glow, zoom})` | one line, cut with "…" at `width`. `fill` from 0 to 1 colors that much of it, for karaoke, with an edge `soft` pixels wide. `glow` goes from 0 to 1, `zoom` 1 is normal |
| `sr.text_width(text, size, bold)` | how wide a text will be |
| `sr.load(file, {frames, green})` | a picture from the folder (`frames` side by side), or a video or GIF picked in a `file` setting |
| `sr.picture_size(picture)` | frames, width, height. 0 frames while a video is being prepared |
| `sr.picture(picture, x, y, w, h, {frame, alpha, radius, shade})` | draws one frame, counted from 0. `shade` darkens it |
| `sr.setting(key)` | the current value of a setting |
| `sr.save_value(key, value)`, `sr.load_value(key)` | keeps small values between runs |

## Limits

Each call gets 10 ms of processor time, plus up to 100 ms saved up from calls that needed less (300 ms at start), and each extension 16 MB for its script. Over the limit,
or on any error, the extension is switched off and the reason is shown in the window. The others keep running.
There is no access to the internet, files or programs beyond the permissions above.

## Trying it out

`spicerack try extensions/cat out.png title="Song" artist="Artist" length=200 at=30 seconds=8` runs an extension against a
pretend player without a screen, prints its cost and saves four moments side by side. `full=1920x1080` tries the full-screen view,
`translation=demo` fills in made-up translations. `set.KEY=VALUE` changes a setting.
