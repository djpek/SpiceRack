-- A pet that dances on the beat.
local pet, beats
local fast: boolean? = nil

local function choose()
	local file = sr.setting("file")
	if file == "" then
		-- the Cat-Jam loop when somebody has put it here, otherwise the drawn cat
		local ok, jam = pcall(sr.load, "catjam.png", { frames = 48 })
		if ok then
			pet, beats = jam, 4
		else
			pet, beats = sr.load("cat.png", { frames = 24 }), 2
		end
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
	-- on quick songs it nods on every second beat
	local pace = ({ slower = 0.5, normal = 1, faster = 2 })[sr.setting("speed")]
	if fast == nil or beat.bpm > 125 or beat.bpm < 110 then
		fast = beat.bpm > 118
	end
	if fast then
		pace /= 2
	end
	local at = (beat.count + sr.setting("early") / 1000 * beat.bpm / 60) * pace
	local step = math.floor(at / beats * frames)

	local width, height = sr.size()
	local scale = math.min(width / w, height / h)
	w, h = w * scale, h * scale
	sr.picture(pet, (width - w) / 2, height - h, w, h, { frame = step % frames })

	-- come back exactly when the next picture is due
	return ((step + 1) * beats / frames - at) * 60 / beat.bpm / pace
end
