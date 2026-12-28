-- A thin line that fills up with the song and beats with the music.
local COLORS = { white = "#ffffff", green = "#1ed760", pink = "#ff6ec7", blue = "#5ab0ff", orange = "#ff9f43" }

function on_frame()
	local w, h = sr.size()
	local song = sr.song()
	if not song or song.length <= 0 then
		return nil
	end
	local at = math.clamp(sr.position() / song.length, 0, 1)
	local color = COLORS[sr.setting("color")]
	local room = if sr.setting("time") then w - 52 else w
	local full = math.floor(room * at)

	-- thick right on the beat, thin just before the next one
	local kick = 0
	if sr.playing() and not sr.quiet() then
		local beat = sr.beat()
		if beat.sure > 0.1 then
			kick = math.exp(-(beat.count % 1) * 4)
		end
	end
	local thick = 3 + math.floor(kick * 6) / 2
	local mid = h / 2
	sr.box(0, mid - 1.5, room, 3, color .. "40", 1.5)
	sr.box(0, mid - thick / 2, math.max(full, thick), thick, color, thick / 2)
	local dot = 8 + math.floor(kick * 12) / 2
	sr.box(math.clamp(full - dot / 2, 0, room - dot), mid - dot / 2, dot, dot, color, dot / 2)

	local left = math.max(0, math.ceil(song.length - sr.position()))
	if sr.setting("time") then
		sr.text(string.format("-%d:%02d", left // 60, left % 60), w - 48, mid - 10, { size = 13, width = 48, align = "right", color = color })
	end
	if kick > 0.04 then
		return 0
	end
	-- otherwise wait for the next beat, or the next second
	local wait = sr.position() % 1
	wait = 1 - wait + 0.005
	if sr.playing() and not sr.quiet() then
		local beat = sr.beat()
		if beat.sure > 0.1 then
			wait = math.min(wait, (1 - beat.count % 1) * 60 / beat.bpm)
		end
	end
	return wait
end
