-- Players' levels for the list, from the `online` game mode (its `level`).
-- Nothing without it: a server not running `online` sends no levels, and the
-- list shows none. Levels go to everyone only when one changes, and to a game
-- that asks when its list starts.
local EVERY = 5000
-- The highest level shown; past it a number is taken as a mistake.
local TOP = 9999

local levels = {} -- id -> level, as last sent
local asked = {}  -- id -> when that game last asked

local function list()
    local out = {}
    for id, level in levels do table.insert(out, {id=id, level=level}) end
    return out
end

local function read()
    local now_levels, changed = {}, false
    for _, p in players() do
        local level = call("online", "level", p.id)
        if type(level) == "number" and level >= 1 and level <= TOP and level % 1 == 0 then
            now_levels[p.id] = level
            if levels[p.id] ~= level then changed = true end
        end
    end
    for id in levels do
        if now_levels[id] == nil then changed = true end
    end
    levels = now_levels
    return changed
end

local function tick()
    if read() then net.emit(-1, "roster:levels", list()) end
    set_timeout(EVERY, tick)
end
set_timeout(EVERY, tick)

-- A game's list starting (it joined, or the resource restarted): the levels
-- as they are, at most once a second each.
net.on("roster:hello", function(from)
    local t = now()
    if asked[from] and t - asked[from] < 1 then return end
    asked[from] = t
    net.emit(from, "roster:levels", list())
end)
on("player_left", function(p) asked[p.id] = nil end)
