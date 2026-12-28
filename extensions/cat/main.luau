-- A pet that dances on the beat.
local pet, beats

local function choose()
	local file = sr.setting("file")
	if file == "" then
		pet, beats = sr.load("cat.png", { frames = 24 }), 2
	else
		pet, beats = sr.load(file, { green = sr.setting("green") }), sr.setting("beats")
	end
end
choose()

function on_setting(key)
	if key == "file" or key == "green" then
		choose()
	elseif key == "beats" and sr.setting("file") ~= "" then
		beats = sr.setting("beats")
	end
end

function on_frame()
	local frames, w, h = sr.picture_size(pet)
	if frames == 0 then
		return 0.5 -- the video is still being prepared
	end
	local beat = sr.beat()
	local at = beat.count + sr.setting("early") / 1000 * beat.bpm / 60
	local step = math.floor(at / beats * frames)

	local width, height = sr.size()
	local scale = math.min(width / w, height / h)
	w, h = w * scale, h * scale
	sr.picture(pet, (width - w) / 2, height - h, w, h, { frame = step % frames })

	-- come back exactly when the next picture is due
	return ((step + 1) * beats / frames - at) * 60 / beat.bpm
end
