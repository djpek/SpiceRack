-- Karaoke lyrics over the blurred cover, as a panel on the player or filling the screen.
local PAD = 26
local WHITE, DIM = "#ffffff", "#ffffffb0"
local FLOW = 0.9 -- seconds until every line has settled after a move
local REST = 0.93 -- size of the lines not being sung

local state, lyrics = "off", nil
local meaning, meant = "off", nil -- state of the translation, and its lines
local flow = {} -- the lines, with a pause between where nobody sings for a while
local shown, from, since = 0, 0, -10 -- current line, where the glide began, when
local spots = {} -- what can be clicked in the last drawing

local function spot(x, y, w, h, act)
	table.insert(spots, { x = x, y = y, w = w, h = h, act = act })
end

local function open_or_close()
	local _, _, is_full = sr.size()
	sr.full_screen(not is_full, sr.setting("screen") == "the main screen")
end

-- The letters of a long note, to move one by one. Not for scripts whose letters join up.
local function split(text, size)
	local out, before = {}, ""
	for _, code in utf8.codes(text) do
		if code > 0x058f and code < 0x3000 then
			return nil
		end
		local l = utf8.char(code)
		local x = sr.text_width(before, size, true)
		before ..= l
		if l ~= " " then
			table.insert(out, { text = l, x = x, wide = sr.text_width(before, size, true) - x })
		end
	end
	return if #out >= 2 and #out <= 14 then out else nil
end

-- Splits one line into rows that fit. Done once per line and size, when it first comes into view.
local function layout(line, size, room)
	if line.size == size and line.room == room then
		return
	end
	line.size, line.room = size, room
	if line.pause then
		line.tall = size * 1.7
		return
	end
	local words = line.words
	if #words == 0 or (#words < 2 and not words[1].guess) then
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
		local part = { text = w.text, x = x, wide = wide, start = w.start, stop = w.stop }
		if w.start and not w.guess and w.stop - w.start > 0.9 then
			part.letters = split(w.text, size)
		end
		table.insert(line.rows[#line.rows], part)
		x += wide
	end
	-- the translation below it, smaller, wrapped the same way
	line.below = {}
	local small, text = size * 0.58, meant and meant[line.index] or ""
	if text ~= "" and string.lower((string.gsub(text, "[%p%s]", ""))) ~= string.lower((string.gsub(line.text, "[%p%s]", ""))) then
		local row = ""
		-- languages without spaces are cut between letters
		local bits = {}
		for word in string.gmatch(text, "%S+%s*") do
			if sr.text_width(word, small, true) <= room then
				table.insert(bits, word)
			else
				for _, code in utf8.codes(word) do
					table.insert(bits, utf8.char(code))
				end
			end
		end
		for _, word in bits do
			if row ~= "" and sr.text_width(row .. (string.gsub(word, "%s+$", "")), small, true) > room then
				table.insert(line.below, row)
				row = ""
			end
			row ..= word
		end
		table.insert(line.below, row)
	end
	line.timed = parts[1] ~= nil and parts[1].start ~= nil
	line.tall = (#line.rows * 1.32 + #line.below * 0.8 + 0.75) * size
end

local function now()
	return sr.position() + sr.setting("offset") / 1000
end

local function line_at(t)
	local at = 0
	for i, l in flow do
		if l.start > t then
			break
		end
		at = i
	end
	return at
end

-- About how long a word takes to sing, in syllables.
local function weight(word)
	local n, inside, last = 0, false, 0
	for _, c in utf8.codes(string.lower(word)) do
		local vowel = c == 97 or c == 101 or c == 105 or c == 111 or c == 117 or c == 121 or (c >= 0xe0 and c <= 0xff and c ~= 0xe7 and c ~= 0xf1) or (c >= 0x430 and c <= 0x44f and string.find("аеиоуыэюя", utf8.char(c), 1, true) ~= nil)
		if c >= 0x4e00 and c <= 0x9fff then
			n += 1.8
		elseif (c >= 0x3040 and c <= 0x30ff) or (c >= 0xac00 and c <= 0xd7af) then
			n += 1
		elseif vowel and not inside then
			n += 1
		end
		inside = vowel
		if c > 96 then
			last = c
		end
	end
	if last == 101 and n > 1 then
		n -= 1 -- the silent e of "time"
	end
	return math.max(n, 1) + 0.4
end

-- Guesses word times for lines that only have a start. Next to real ones it is typically a quarter of a second off.
local function guess(lines)
	local paces = {}
	for _, l in ipairs(lines) do
		if #l.words < 2 then
			local parts, sum = {}, 0
			for w in string.gmatch(l.text, "%S+%s*") do
				local much = weight(w)
				table.insert(parts, { text = w, much = much })
				sum += much
			end
			if #parts > 0 then
				-- the last word is held longer, the others share the rest of the line
				l.parts, l.sum = parts, sum
				table.insert(paces, (l.stop - l.start) / sum)
			end
		end
	end
	table.sort(paces)
	local pace = paces[math.ceil(#paces / 2)]
	for _, l in ipairs(lines) do
		if l.parts then
			local long = math.min((l.stop - l.start) * 0.95, l.sum * pace)
			local tail = l.parts[#l.parts]
			local all, at = l.sum + tail.much * 0.6, l.start
			for i, w in l.parts do
				local take = long * w.much * (if i == #l.parts then 1.6 else 1) / all
				w.start, w.stop, w.guess = at, at + take, true
				at += take
			end
			l.words, l.parts = l.parts, nil
		end
	end
end

function on_lyrics()
	state, lyrics = sr.lyrics()
	if lyrics and sr.setting("guess") then
		guess(lyrics)
	end
	flow = {}
	local quiet_since = 0
	for i, l in ipairs(lyrics or {}) do
		l.index = i
		if l.start - quiet_since > 4.5 then
			table.insert(flow, { pause = true, start = quiet_since, stop = l.start })
		end
		table.insert(flow, l)
		quiet_since = l.stop
	end
	shown, since = line_at(now()), -10
	on_translation()
end

function on_translation()
	local to = sr.setting("translate")
	meaning, meant = sr.translation(if to == "off" then nil else to)
	for _, l in flow do
		l.size = nil -- lay out again
	end
end

function on_setting(key)
	if key == "guess" then
		on_lyrics()
	elseif key == "translate" then
		on_translation()
	end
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
		-- flow for the next line or two, jump for anything further
		from, since = shown, if at > shown and at - shown <= 2 and shown > 0 then t else -10
		shown = at
	end
	local calm = sr.quiet() or not sr.playing() or sr.setting("motion") == "calm"
	local moving = not calm and t - since < FLOW and t >= since

	-- a pause only takes room while it is on
	local function tall(i, current)
		local l = flow[i]
		layout(l, size, w)
		return if l.pause and i ~= current then 0 else l.tall
	end
	local shift = 0
	if moving then
		for i = from, at - 1 do
			shift += tall(i, from)
		end
	end
	-- how far a move has come, soft at both ends, later for lines further down
	local function come(late)
		if not moving then
			return 1
		end
		local s = math.max(0, t - since - late) * 9
		return 1 - (1 + s) * math.exp(-s)
	end
	local here = come(0)

	local busy = false
	local function put(p, px, py, z, alpha, o)
		o.size, o.bold, o.width, o.zoom = size, true, p.wide + size, (o.zoom or 1) * z
		if o.small then -- resting lines are written at their size, not resized each time
			o.size, o.zoom, py = size * REST, 1, py + size * (1 - REST) * 0.75
		end
		o.color = string.format("#ffffff%02x", math.clamp(math.floor(alpha * 255), 0, 255))
		o.fill_color = o.fill_color or WHITE
		sr.text(p.text, px, py, o)
	end

	-- one word of the line being sung, or of the one before while it calms down
	local function sing(p, px, py, z, alpha)
		if t < p.start then
			return put(p, px, py, z, alpha, {})
		end
		local long = math.max(p.stop - p.start, 0.05)
		local fill = math.min((t - p.start) / long, 1)
		local up = math.min((t - p.start) / math.min(0.22, long), 1)
		local down = math.clamp((t - p.stop) / 0.7, 0, 1)
		local life = up * up * (3 - 2 * up) * (1 - down * down * (3 - 2 * down))
		busy = busy or (if calm then fill < 1 else down < 1)
		if calm then
			life = 0
		end
		local strong = math.clamp(long / 0.7, 0.35, 1)
		if p.letters and life > 0 then
			for _, l in p.letters do
				-- a wave that follows the voice through the word
				local far = (fill - (l.x + l.wide / 2) / p.wide) / 0.24
				local wave = life * math.exp(-far * far)
				local done = math.clamp((fill * p.wide - l.x) / l.wide, 0, 1)
				put(l, px + l.x * z, py - size * (0.05 * life + 0.09 * wave), z, alpha, { fill = done, soft = size * 0.2, glow = 0.75 * wave, zoom = 1 + 0.09 * wave })
			end
			return
		end
		put(p, px, py - size * 0.06 * life, z, alpha, { fill = fill, soft = size * 0.3, glow = 0.6 * life * strong, zoom = 1 + 0.035 * life * strong })
	end

	local function draw(i, y)
		local line = flow[i]
		if line.pause then
			if i ~= at then
				return
			end
			-- three dots that fill up and breathe until the singing starts again
			local part = math.clamp((t - line.start) / (line.stop - line.start), 0, 1)
			local breath = if calm then 0 else math.sin(t * 2.2)
			local leave = math.clamp((line.stop - t) / 0.4, 0, 1) * here
			for d = 0, 2 do
				local on = math.clamp(part * 3 - d, 0, 1)
				local r = size * (0.27 + 0.03 * breath + 0.05 * on) * leave
				sr.box(x + size * (0.35 + d * 0.8) - r / 2, y + size * 0.65 - r / 2, r, r, string.format("#ffffff%02x", 70 + math.floor(185 * on)), r / 2)
			end
			busy = busy or not calm
			return
		end

		local away = math.abs(i - at)
		local far = math.max(0.1, (if i < at then 0.34 else 0.46) * 0.8 ^ (away - 1))
		local z, alpha, blur = REST, far, if calm then 0 else size * 0.028 * math.min(away, 4)
		if i == at then
			z = REST + (1 - REST) * here
			alpha = far + (0.5 - far) * here
			blur = 0
		elseif i == from and moving then
			z = 1 - (1 - REST) * here
			alpha = far + (1 - far) * (1 - here)
			blur *= here
		end
		for r, row in line.rows do
			local ry = y + (r - 1) * size * 1.32
			-- fade out towards the ends of the area
			local seen = math.clamp((ry - top + size * 0.6) / (size * 0.9), 0, 1) * math.clamp((bottom - ry - size * 0.7) / size, 0, 1)
			if seen > 0 then
				for _, p in row do
					local px = x + p.x * z
					if i == at and line.timed then
						sing(p, px, ry, z, alpha * seen)
					elseif i == at then
						-- only the line has a time: it lights up as a whole
						local glow = if calm then 0 else 0.5 * here * math.exp(-math.max(0, t - line.start) * 1.6)
						put(p, px, ry, z, (far + (1 - far) * here) * seen, { glow = if glow > 0.03 then glow else 0 })
					elseif i == at - 1 and line.timed and t - p.stop < 0.7 and not calm then
						sing(p, px, ry, z, 1 * seen)
					else
						local o = { blur = blur, small = z == REST }
						put(p, px, ry, z, alpha * seen, o)
					end
				end
			end
		end
		local ly = y + #line.rows * size * 1.32
		for _, text in line.below do
			local seen = math.clamp((ly - top + size * 0.6) / (size * 0.9), 0, 1) * math.clamp((bottom - ly - size * 0.7) / size, 0, 1)
			if seen > 0 then
				local shine = if i == at then far + (0.8 - far) * here else alpha * 0.85
				sr.text(text, x, ly, { size = size * 0.58 * (if i == at then 1 else REST), bold = true, width = w, blur = if blur > 0 then blur * 0.7 else 0, color = string.format("#ffffff%02x", math.clamp(math.floor(shine * seen * 255), 0, 255)) })
			end
			ly += size * 0.8
		end
		spot(x, y, w, line.tall - size * 0.5, function()
			sr.seek(math.max(0, line.start - sr.setting("offset") / 1000))
		end)
	end

	-- outward from the current line, so only what is on show gets laid out
	local y, i = focus, math.max(at, 1)
	while i <= #flow and y < bottom do
		local high = tall(i, at)
		draw(i, y + shift * (1 - come(0.045 * (i - at))))
		y += high
		i += 1
	end
	if i > #flow and y + size < bottom then
		sr.text("Lyrics from " .. lyrics.source, x, y + 8, { size = math.max(13, size * 0.4), width = w, color = DIM })
	end
	y, i = focus, at - 1
	while i >= 1 and y + shift > top do
		y -= tall(i, if moving then from else at)
		draw(i, y + shift * (1 - here))
		i -= 1
	end

	if moving or busy then
		return 0
	end
	-- sleep until the next word or line
	local due = if flow[at + 1] then flow[at + 1].start else math.huge
	if at > 0 and flow[at].timed then
		for _, row in flow[at].rows do
			for _, p in row do
				if p.start > t then
					due = math.min(due, p.start)
				end
			end
		end
	elseif at > 0 and not calm and t - flow[at].start < 2 then
		due = math.min(due, t + 0.05) -- the glow of a whole line fades
	end
	return if due < math.huge then math.max(0, due - t) else nil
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

local WHY = {
	searching = "Translating…",
	nokey = "To translate, add your Gemini key in the SpiceRack window",
	offline = "Gemini can't be reached, or its free limit is used up",
}

function on_frame()
	spots = {}
	local w, h, is_full, inside = sr.size()
	if inside then
		-- on the player's own background, in the place of its lyrics
		local size = math.clamp(w * 0.066, 20, 60) * sr.setting("size") / 30
		return draw_lyrics(8, 0, w - 16, h, size, h * 0.34)
	end
	local round = if is_full then 0 else 10
	local back = sr.cover(true)
	if back then
		sr.picture(back, 0, 0, w, h, { radius = round, shade = if is_full then 0.56 else 0.47 })
	else
		sr.box(0, 0, w, h, "#1c1c20", round)
	end
	local wait = (if is_full then full else panel)(sr.song(), w, h)
	if WHY[meaning] and state == "ready" and lyrics and not lyrics.instrumental then
		local wide = math.min(w - 40, 520)
		sr.box((w - wide) / 2, h - 44, wide, 30, "#000000a0", 15)
		sr.text(WHY[meaning], (w - wide) / 2 + 10, h - 41, { size = 14, width = wide - 20, align = "center" })
	end
	return wait
end
