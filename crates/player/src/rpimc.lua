local mp = require "mp"
local assdraw = require "mp.assdraw"
local options = {accent = "#9db2e8"}
require("mp.options").read_options(options, "rpimc")

local overlay = mp.create_osd_overlay("ass-events")
local options_overlay = mp.create_osd_overlay("ass-events")
local clear_timer

local function accent_colour()
    local r, g, b = options.accent:match("^#(%x%x)(%x%x)(%x%x)$")
    return r and (b .. g .. r) or "E8B29D"
end

local function escaped(text)
    return mp.command_native({"escape-ass", text})
end

local function display(heading, value, seconds)
    local ass = assdraw.ass_new()
    ass:append("{\\an8\\pos(640,32)\\fs34\\bord2\\shad1\\1c&H" .. accent_colour() .. "&}")
    ass:append(escaped(heading))
    ass:append("\\N{\\fs26\\1c&HFFFFFF&}" .. escaped(value))
    overlay.res_x = 1280
    overlay.res_y = 720
    overlay.data = ass.text
    overlay:update()
    if clear_timer then clear_timer:kill() end
    clear_timer = mp.add_timeout(seconds or 3, function() overlay:remove() end)
end

local function track_name(property, kind)
    local selected = mp.get_property_number(property)
    for _, track in ipairs(mp.get_property_native("track-list", {})) do
        if track.type == kind and track.id == selected then
            local name = track.title or track.lang or ("Track " .. track.id)
            if track.title and track.lang then name = name .. " · " .. track.lang end
            return name
        end
    end
    return "Off"
end

local function tracks(property, kind, heading, direction, quiet)
    mp.commandv("cycle", property, direction and direction < 0 and "down" or "up")
    if not quiet then display(heading, track_name(property, kind)) end
end

local function chapter(delta, quiet)
    local chapters = mp.get_property_native("chapter-list", {})
    if #chapters == 0 then
        if not quiet then display("Chapters", "No chapters") end
        return
    end
    local index = math.max(0, math.min(#chapters - 1, mp.get_property_number("chapter", -1) + delta))
    mp.set_property_number("chapter", index)
    if not quiet then display("Chapter " .. (index + 1), chapters[index + 1].title or tostring(index + 1)) end
end

local function delay(seconds, quiet)
    local value = mp.get_property_number("sub-delay", 0) + seconds
    mp.set_property_number("sub-delay", value)
    if not quiet then display("Subtitle delay", string.format("%+.2f s", value)) end
end

local focus
local rows = {
    {label = "Audio track", text = function() return track_name("aid", "audio") end,
     act = function(direction) tracks("aid", "audio", "Audio", direction, true) end},
    {label = "Subtitles", text = function() return track_name("sid", "sub") end,
     act = function(direction) tracks("sid", "sub", "Subtitles", direction, true) end},
    {label = "Subtitle delay", text = function() return string.format("%+.2f s", mp.get_property_number("sub-delay", 0)) end,
     act = function(direction) delay(direction * 0.1, true) end},
    {label = "Chapter", text = function()
        local index = mp.get_property_number("chapter", -1)
        local chapters = mp.get_property_native("chapter-list", {})
        return chapters[index + 1] and (chapters[index + 1].title or tostring(index + 1)) or "No chapters"
     end, act = function(direction) chapter(direction, true) end},
    {label = "Return to library", text = function() return "" end},
}

local function draw_menu()
    local ass = assdraw.ass_new()
    ass:append("{\\an7\\pos(48,70)\\fs34\\bord2\\shad1\\1c&HFFFFFF&}Playback")
    for i, row in ipairs(rows) do
        local text = row.text()
        local line = row.label .. (text ~= "" and "  ·  " .. text or "")
        local style = i == focus and ("{\\1c&H" .. accent_colour() .. "&}▶ ") or "{\\1c&HFFFFFF&}   "
        ass:append("\\N" .. style .. escaped(line))
    end
    local hint = rows[focus].act and "Left / Right or OK to change   ·   Back to close"
        or "OK to return to library   ·   Back to close"
    ass:append("\\N{\\fs22\\1c&HFFFFFF&}" .. escaped(hint))
    options_overlay.res_x = 1280
    options_overlay.res_y = 720
    options_overlay.data = ass.text
    options_overlay:update()
end

local function toggle_menu()
    if focus then
        focus = nil
        options_overlay:remove()
    else
        focus = 1
        draw_menu()
    end
end

local function change(direction)
    local act = rows[focus].act
    if act then act(direction) end
    draw_menu()
end

mp.register_script_message("rpimc-audio", function() tracks("aid", "audio", "Audio") end)
mp.register_script_message("rpimc-subtitles", function() tracks("sid", "sub", "Subtitles") end)
mp.register_script_message("rpimc-next-chapter", function() chapter(1) end)
mp.register_script_message("rpimc-previous-chapter", function() chapter(-1) end)
mp.register_script_message("rpimc-subtitle-earlier", function() delay(-0.1) end)
mp.register_script_message("rpimc-subtitle-later", function() delay(0.1) end)
mp.register_script_message("rpimc-controls", toggle_menu)
mp.register_script_message("rpimc-back", function() if focus then toggle_menu() else mp.commandv("quit") end end)
mp.register_script_message("rpimc-select", function()
    if not focus then mp.commandv("cycle", "pause")
    elseif rows[focus].act then change(1)
    else mp.commandv("quit") end
end)
mp.register_script_message("rpimc-left", function() if focus then change(-1) else mp.commandv("seek", -10) end end)
mp.register_script_message("rpimc-right", function() if focus then change(1) else mp.commandv("seek", 30) end end)
mp.register_script_message("rpimc-up", function()
    if focus then focus = (focus - 2) % #rows + 1; draw_menu() else mp.commandv("seek", 300) end
end)
mp.register_script_message("rpimc-down", function()
    if focus then focus = focus % #rows + 1; draw_menu() else toggle_menu() end
end)
mp.register_script_message("rpimc-next-episode", function(title, seconds)
    display("Next episode in " .. seconds .. " s", title, 1.2)
end)
mp.register_event("file-loaded", function()
    if not focus then display("Playback", "OK to pause   ·   ↓ for controls   ·   Back to library") end
end)
