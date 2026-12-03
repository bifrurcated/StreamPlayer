-- Built only with the latency-benchmark Cargo feature. Sample the decoded
-- channel, excluding chat, window borders and everything else on the desktop.
local utils = require("mp.utils")
local directory = os.getenv("TWITCH_DESK_BENCH_DIR")
local function path(name) return utils.join_path(directory, name) end

local anchor = assert(io.open(path("native-clock.txt"), "r"))
local offset = assert(tonumber(anchor:read("*a")))
anchor:close()
local function now_ms() return math.floor((offset + mp.get_time() * 1000000) / 1000) end

local output = assert(io.open(path("native.jsonl"), "a"))
local clocks = assert(io.open(path("native-clock-samples.jsonl"), "a"))
mp.register_event("file-loaded", function() mp.set_property_bool("mute", true) end)
local hex = {}
for value = 0, 255 do hex[value] = string.format("%02x", value) end

local function sample()
    local start = now_ms()
    local frame = mp.command_native({"screenshot-raw", "video", "rgba"})
    local finish = now_ms()
    if not frame or frame.format ~= "rgba" or frame.stride <= 0 then return end
    local rgb = {}
    for row = 0, 13 do
        local y = math.floor((row + 0.5) * frame.h / 14)
        for col = 0, 23 do
            local x = math.floor((col + 0.5) * frame.w / 24)
            local byte = y * frame.stride + x * 4 + 1
            local r, g, b = string.byte(frame.data, byte, byte + 2)
            rgb[#rgb + 1] = hex[r] .. hex[g] .. hex[b]
        end
    end
    local line = utils.format_json({
        t0 = start, t1 = finish, pos = mp.get_property_number("time-pos"),
        w = frame.w, h = frame.h, rgb = table.concat(rgb),
    })
    output:write(line, "\n")
    output:flush()
end

local function sample_clock()
    local start = now_ms()
    local pts = mp.get_property_number("time-pos")
    local width = mp.get_property_number("width")
    if not pts or not width then return end
    local row = {
        t0 = start, pos = pts, w = width, h = mp.get_property_number("height"),
        pausedForCache = mp.get_property_bool("paused-for-cache", false),
        dropped = mp.get_property_number("frame-drop-count"),
        cache = mp.get_property_number("demuxer-cache-duration"),
    }
    row.t1 = now_ms()
    clocks:write(utils.format_json(row), "\n")
    clocks:flush()
end

-- Reading back decoded GPU frames can affect the quantity being measured.
-- Keep timestamps frequent while letting the benchmark sample images sparsely.
local frame_period = tonumber(os.getenv("TWITCH_DESK_BENCH_FRAME_PERIOD")) or 0.25
local frames = mp.add_periodic_timer(math.max(0.25, frame_period), sample)
local positions = mp.add_periodic_timer(0.25, sample_clock)
frames:kill()
positions:kill()
mp.register_event("playback-restart", function()
    if not frames:is_enabled() then frames:resume() end
    if not positions:is_enabled() then positions:resume() end
end)
mp.register_event("end-file", function() frames:kill(); positions:kill() end)
mp.register_event("shutdown", function()
    frames:kill(); positions:kill(); output:close(); clocks:close()
end)
