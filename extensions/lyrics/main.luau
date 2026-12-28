-- Karaoke lyrics over the blurred cover, as a panel on the player or filling the screen.
local PAD = 26
local WHITE, DIM = "#ffffff", "#ffffffb0"
local GLIDE = 0.35 -- seconds a line takes to move up

local state, lyrics = "off", nil
local shown, from, since = 0, 0, -10 -- current line, where the glide began, when
local spots = {} -- what can be clicked in the last drawing

local function spot(x, y, w, h, act)
	table.insert(spots, { x = x, y = y, w = w, h = h, act = act })
end

local function open_or_close()
	local _, _, is_full = sr.size()
	sr.full_screen(not is_full, sr.setting("screen") == "the main screen")
end

-- Splits one line into rows that fit. Done once per line and size, when it first comes into view.
local function layout(line, size, room)
	if line.size == size and line.room == room then
		return
	end
	line.size, line.room = size, room
	local words = line.words
	if #words < 2 then
		words = {}
		for w in string.gmatch(line.text, "%S+%s*") do
			table.insert(words, { text = w })
		end
	end
	-- a language without spaces arrives as one long word, cut it between letters
	local parts = {}
	for _, w in words do
		if sr.text_width(w.text, size, true) <= room then
			table.insert(parts, w)
		else
			local letters = {}
			for _, code in utf8.codes(w.text) do
				table.insert(letters, utf8.char(code))
			end
			for i, l in letters do
				local a, b, n = w.start, w.stop, #letters
				table.insert(parts, { text = l, start = a and a + (b - a) * (i - 1) / n, stop = a and a + (b - a) * i / n })
			end
		end
	end
	line.rows = { {} }
	local x = 0
	for _, w in parts do
		local wide = sr.text_width(w.text, size, true)
		local tight = sr.text_width((string.gsub(w.text, "%s+$", "")), size, true)
		if x > 0 and x + tight > room then
			table.insert(line.rows, {})
			x = 0
		end
		table.insert(line.rows[#line.rows], { text = w.text, x = x, wide = wide, start = w.start, stop = w.stop })
		x += wide
	end
	line.timed = parts[1] ~= nil and parts[1].start ~= nil
	line.tall = #line.rows * size * 1.32 + size * 0.75
end

local function now()
	return sr.position() + sr.setting("offset") / 1000
end

local function line_at(t)
	local at = 0
	for i, l in ipairs(lyrics) do
		if l.start > t then
			break
		end
		at = i
	end
	return at
end

function on_lyrics()
	state, lyrics = sr.lyrics()
	shown = if lyrics then line_at(now()) else 0
	since = -10
end
on_lyrics()

function on_seek()
	since = -10
end
on_resize = on_seek

function on_click(x, y)
	for i = #spots, 1, -1 do
		local s = spots[i]
		if x >= s.x and x <= s.x + s.w and y >= s.y and y <= s.y + s.h then
			s.act(x - s.x)
			return
		end
	end
end

function on_key(key)
	local song = sr.song()
	if key == "f" then
		open_or_close()
	elseif key == "space" then
		sr.play_pause()
	elseif song and key == "left" then
		sr.seek(math.max(0, sr.position() - 5))
	elseif song and key == "right" then
		sr.seek(math.min(song.length, sr.position() + 5))
	end
end

-- The words in the area x, top, w, bottom. Gives the seconds until they change, or nothing.
local function draw_lyrics(x, top, w, bottom, size, focus)
	if state ~= "ready" or not lyrics or lyrics.instrumental then
		local text = ({ searching = "Looking for lyrics…", ready = "Instrumental", none = "No lyrics found for this song", offline = "LRCLIB can't be reached" })[state]
		sr.text(text or "", x, top + (bottom - top) * 0.42, { size = size * 0.7, width = w, align = "center", color = DIM })
		return nil
	end

	local t = now()
	local at = line_at(t)
	if at ~= shown then
		-- glide for the next line or two, jump for anything further
		from, since = shown, if at > shown and at - shown <= 2 and shown > 0 then t else -10
		shown = at
	end
	local moving = sr.playing() and not sr.quiet() and t - since < GLIDE and t >= since
	local shift = 0
	if moving then
		for i = from, at - 1 do
			layout(lyrics[i], size, w)
			shift += lyrics[i].tall
		end
		shift *= (1 - (t - since) / GLIDE) ^ 3
	end

	local busy = false
	local function draw(i, y)
		local line = lyrics[i]
		-- further away is fainter
		local far = string.format("#ffffff%02x", math.max(28, (if i < at then 90 else 125) * 0.84 ^ (math.abs(i - at) - 1)))
		for r, row in line.rows do
			local ry = y + (r - 1) * size * 1.32
			if ry >= top and ry + size * 1.5 <= bottom then
				for _, p in row do
					local color, fill = far, nil
					if i == at then
						if not line.timed or t >= p.stop then
							color = WHITE
						elseif t > p.start then
							fill = math.floor((t - p.start) / math.max(p.stop - p.start, 0.01) * p.wide) / p.wide
							busy = true
						end
					end
					sr.text(p.text, x + p.x, ry, { size = size, bold = true, width = p.wide + size, color = color, fill = fill, fill_color = WHITE })
				end
			end
		end
		spot(x, y, w, line.tall - size * 0.5, function()
			sr.seek(math.max(0, line.start - sr.setting("offset") / 1000))
		end)
	end

	-- outward from the current line, so only what is on show gets laid out
	local y, i = focus + shift, math.max(at, 1)
	while i <= #lyrics and y < bottom do
		layout(lyrics[i], size, w)
		draw(i, y)
		y += lyrics[i].tall
		i += 1
	end
	if i > #lyrics and y + size < bottom then
		sr.text("Lyrics from " .. lyrics.source, x, y + 8, { size = math.max(13, size * 0.4), width = w, color = DIM })
	end
	y, i = focus + shift, at - 1
	while i >= 1 and y > top do
		layout(lyrics[i], size, w)
		y -= lyrics[i].tall
		draw(i, y)
		i -= 1
	end

	if moving then
		return 0
	elseif busy then
		return 0.05 -- the fill looks smooth at 20 a second
	end
	-- sleep until the next word or line
	local due = if lyrics[at + 1] then lyrics[at + 1].start else math.huge
	if at > 0 and lyrics[at].timed then
		for _, row in lyrics[at].rows do
			for _, p in row do
				if p.start > t then
					due = math.min(due, p.start)
				end
			end
		end
	end
	return if due < math.huge then due - t else nil
end

local function clock(s)
	return string.format("%d:%02d", s // 60, math.floor(s) % 60)
end

local function button(name, x, y, size, act)
	sr.icon(name, x, y, size, WHITE)
	spot(x - size * 0.3, y - size * 0.3, size * 1.6, size * 1.6, act)
end

local function panel(song, w, h)
	local top = 20
	if sr.setting("header") and song then
		local cover, x = sr.cover(), PAD
		if cover then
			sr.picture(cover, PAD, 22, 64, 64, { radius = 6 })
			x += 80
		end
		sr.text(song.title, x, 26, { size = 20, bold = true, width = w - x - PAD - 34 })
		sr.text(song.artist, x, 54, { size = 15, width = w - x - PAD - 34, color = DIM })
		top = 108
	end
	local wait = draw_lyrics(PAD, top, w - 2 * PAD, h - 6, sr.setting("size"), top + (h - top) * 0.3)
	button("expand", w - PAD - 20, 32, 20, open_or_close)
	return wait
end

local function full(song, w, h)
	local u = h / 1080
	local side = math.floor(math.min(w * 0.28, h * 0.5))
	local words = state == "searching" or (lyrics ~= nil and not lyrics.instrumental)
	local x = math.floor(if words then w * 0.07 else (w - side) / 2)
	local y = math.floor((h - side - 250 * u) / 2)

	local cover = sr.cover()
	if cover then
		sr.picture(cover, x, y, side, side, { radius = 14 * u })
	else
		sr.box(x, y, side, side, "#ffffff18", 14 * u)
	end
	y += side + 26 * u
	local wait = nil
	if song then
		sr.text(song.title, x, y, { size = 36 * u, bold = true, width = side })
		sr.text(song.artist, x, y + 52 * u, { size = 24 * u, width = side, color = DIM })
		y += 112 * u

		local at, thick = math.min(sr.position(), song.length), 6 * u
		sr.box(x, y, side, thick, "#ffffff40", thick / 2)
		sr.box(x, y, math.max(thick, math.floor(side * at / math.max(song.length, 1))), thick, WHITE, thick / 2)
		spot(x, y - 12 * u, side, 30 * u, function(dx)
			sr.seek(song.length * dx / side)
		end)
		sr.text(clock(at), x, y + 14 * u, { size = 17 * u, width = side / 2, color = DIM })
		sr.text(clock(song.length), x + side / 2, y + 14 * u, { size = 17 * u, width = side / 2, align = "right", color = DIM })
		wait = 1 - at % 1 + 0.01

		local b, mid = 44 * u, x + side / 2
		y += 50 * u
		button("previous", mid - b * 2.4, y + b * 0.1, b * 0.8, sr.previous)
		button(if sr.playing() then "pause" else "play", mid - b / 2, y, b, sr.play_pause)
		button("next", mid + b * 1.6, y + b * 0.1, b * 0.8, sr.next)
	end
	if words then
		local lx = x + side + w * 0.06
		local due = draw_lyrics(lx, 0, w - lx - w * 0.05, h, h * 0.05, h * 0.36)
		wait = if due and wait then math.min(due, wait) else due or wait
	elseif state ~= "off" then
		sr.text(if lyrics then "Instrumental" elseif state == "offline" then "LRCLIB can't be reached" else "No lyrics found for this song", 0, h - 70 * u, { size = 20 * u, width = w, align = "center", color = DIM })
	end
	button("close", w - 60 * u, 32 * u, 26 * u, open_or_close)
	return wait
end

function on_frame()
	spots = {}
	local w, h, is_full = sr.size()
	local round = if is_full then 0 else 10
	local back = sr.cover(true)
	if back then
		sr.picture(back, 0, 0, w, h, { radius = round })
		sr.box(0, 0, w, h, if is_full then "#00000090" else "#00000078", round)
	else
		sr.box(0, 0, w, h, "#1c1c20", round)
	end
	return (if is_full then full else panel)(sr.song(), w, h)
end
