-- Karaoke lyrics over the blurred cover.
local PAD = 26
local SUNG, NEXT, PAST, DIM = "#ffffff", "#ffffff70", "#ffffff48", "#ffffffb0"
local GLIDE = 0.35 -- seconds a line takes to move up

local state, lyrics = "off", nil
local shown, from, since = 0, 0, -10 -- current line, where the glide began, when

-- Splits one line into rows that fit. Done once per line, when it first comes into view.
local function layout(line)
	if line.rows then
		return
	end
	local size, room = sr.setting("size"), sr.width - 2 * PAD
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
			local letters, n = {}, utf8.len(w.text) or 1
			for _, code in utf8.codes(w.text) do
				table.insert(letters, utf8.char(code))
			end
			for i, l in letters do
				local a, b = w.start, w.stop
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

function on_setting(key)
	if key == "size" and lyrics then
		for _, l in ipairs(lyrics) do
			l.rows = nil
		end
	end
end

function on_seek()
	since = -10
end

local function note(text)
	sr.text(text, PAD, sr.height * 0.42, { size = 20, width = sr.width - 2 * PAD, align = "center", color = DIM })
end

function on_frame()
	local w, h = sr.width, sr.height
	local back = sr.cover(true)
	if back then
		sr.picture(back, 0, 0, w, h, { radius = 10 })
		sr.box(0, 0, w, h, "#00000078", 10)
	else
		sr.box(0, 0, w, h, "#1c1c20", 10)
	end

	local top = 20
	local song = sr.song()
	if sr.setting("header") and song then
		local cover = sr.cover()
		local x = PAD
		if cover then
			sr.picture(cover, PAD, 22, 64, 64, { radius = 6 })
			x += 80
		end
		sr.text(song.title, x, 26, { size = 20, bold = true, width = w - x - PAD })
		sr.text(song.artist, x, 54, { size = 15, width = w - x - PAD, color = DIM })
		top = 108
	end

	if state ~= "ready" or not lyrics then
		note(({ searching = "Looking for lyrics…", none = "No lyrics found for this song", offline = "LRCLIB can't be reached" })[state] or "")
		return nil
	end
	if lyrics.instrumental then
		note("Instrumental")
		return nil
	end

	local t = now()
	local at = line_at(t)
	if at ~= shown then
		-- glide for the next line or two, jump for anything further
		from, since = shown, if at > shown and at - shown <= 2 and shown > 0 then t else -10
		shown = at
	end

	local size = sr.setting("size")
	local focus = top + (h - top) * 0.3
	local moving = sr.playing() and not sr.quiet() and t - since < GLIDE and t >= since
	local shift = 0
	if moving then
		for i = from, at - 1 do
			layout(lyrics[i])
			shift += lyrics[i].tall
		end
		shift *= (1 - (t - since) / GLIDE) ^ 3
	end

	local busy = false
	local function draw(i, y)
		local line = lyrics[i]
		for r, row in line.rows do
			local ry = y + (r - 1) * size * 1.32
			if ry >= top and ry + size * 1.5 <= h - 6 then
				for _, p in row do
					local color, fill = if i < at then PAST else NEXT, nil
					if i == at then
						if not line.timed or t >= p.stop then
							color = SUNG
						elseif t > p.start then
							fill = math.floor((t - p.start) / math.max(p.stop - p.start, 0.01) * p.wide) / p.wide
							busy = true
						end
					end
					sr.text(p.text, PAD + p.x, ry, { size = size, bold = true, width = p.wide + size, color = color, fill = fill, fill_color = SUNG })
				end
			end
		end
	end

	-- outward from the current line, so only what is on show gets laid out
	local y, i = focus + shift, math.max(at, 1)
	while i <= #lyrics and y < h do
		layout(lyrics[i])
		draw(i, y)
		y += lyrics[i].tall
		i += 1
	end
	if i > #lyrics and y + 30 < h then
		sr.text("Lyrics from " .. lyrics.source, PAD, y + 8, { size = 13, width = w - 2 * PAD, color = DIM })
	end
	y, i = focus + shift, at - 1
	while i >= 1 and y > top do
		layout(lyrics[i])
		y -= lyrics[i].tall
		draw(i, y)
		i -= 1
	end

	if moving or busy then
		return 0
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
