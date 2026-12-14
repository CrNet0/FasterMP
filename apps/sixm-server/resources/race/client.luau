-- Draws the race the server runs and tells it when this car reaches its next
-- checkpoint. The server checks every claim, keeps the standings and decides
-- the finish order; nothing here is trusted.
--
-- The checkpoints are the game's own map markers, made by the client host
-- through `race.marks`. A client without it still races, with the distance
-- to the next checkpoint in the HUD panel.
--
-- Out of a race, each saved race's start is on the map; at one, E opens it
-- (or joins it, if it is the one open). In a race, `race.world` holds this
-- game's time, weather and traffic to the race's, `race.seat` puts the
-- player in the race's car (and keeps them in it until they finish),
-- `race.hold` keeps it still until GO, and `race.ghost` lets the racers' cars
-- (all made on the one grid spot) pass through each other until GHOST_FOR
-- seconds after the start and they are apart (a ghost race: the whole way). From GO, `race.respawn` gives
-- the host the last checkpoint passed: a racer who gets out (stuck, missed a
-- checkpoint, crashed) is put back there in the car, repaired, and a ghost
-- for RESET_GHOST seconds. The server can send a racer back the same way.

local PROMPT_REACH = 8     -- metres from a start where E opens the race
local STAND_ASIDE = 3      -- metres beside the grid spot a racer is put, by their car's door
local engine = type(race) == "table" and type(race.marks) == "function"
local locks = type(race) == "table" and type(race.world) == "function"
-- A host with `race.seat` draws only the next checkpoint as a beam, so every
-- checkpoint can be on the map; an older one draws each as a beam.
local seats = type(race) == "table" and type(race.seat) == "function"
local ghosts = type(race) == "table" and type(race.ghost) == "function"
local holds = type(race) == "table" and type(race.hold) == "function"
local respawns = type(race) == "table" and type(race.respawn) == "function" and type(race.resets) == "function"
local RESET_GHOST = 3      -- seconds a racer put back is a ghost to the others
local notices = type(ui) == "table" and type(ui.game_notice) == "function"
-- A host with `race.hud` draws the count to the finish in the look of the
-- game's race HUD (progress, place, clock); the text panel stays for the
-- lobby, and for hosts without it.
local looks = type(race) == "table" and type(race.hud) == "function"

-- Says something with the game's own notice of `kind` (big, toast, tip, card
-- or banner) where the game has them, else as `plain` (or the title) in
-- sixm's own.
local function say(kind, title, line, ms, plain)
    if notices then
        local ok, shown = pcall(ui.game_notice, kind, title, line, ms / 1000)
        if ok and shown then return end
    end
    ui.notify(plain or title, ms)
end
local GHOST_FOR = 10       -- seconds after GO the racers' cars stay ghosts
local current = nil
local shown = ""
local lastHud = -1
local lastCount = nil
local starts = {}          -- saved races' start lines: {name, x, y, z}
local lobby = nil          -- the name of the race open to join, if any
local near = nil           -- the start this player is standing at
local asked = -10          -- when E was last sent
local defining = nil       -- an admin's race being defined: {name, checkpoints, started}
local pointed = -10        -- when E (or D-pad left) last asked for a point

local function mine()
    local m = me()
    local p = m and player(m.id)
    return p and p.pos
end

local function flat(a, b)
    local dx, dy = a.x - b.x, a.y - b.y
    return math.sqrt(dx * dx + dy * dy)
end

local function clock(ms)
    local t = math.max(0, math.floor(ms / 100))
    return string.format("%d:%02d.%d", t // 600, (t // 10) % 60, t % 10)
end

local function ordinal(n)
    local tail = if n % 100 >= 11 and n % 100 <= 13 then "th"
        else ({"st", "nd", "rd"})[n % 10] or "th"
    return tostring(n) .. tail
end

-- What the map should show: before the start, your grid spot and the first
-- checkpoint; while racing, the next checkpoint and the one after it.
local function wanted(r)
    local out = {}
    local pts = r.points
    local function add(i, kind)
        local p = pts[i]
        if p then
            -- The finish stands as a beam only once it is the one to drive to.
            table.insert(out, {x = p.x, y = p.y, z = p.z, kind = if i == #pts and kind == "next" then "finish" else kind,
                label = if i == #pts then "Finish" else string.format("Checkpoint %d", i - 1)})
        end
    end
    if r.finished then return out end
    if r.state ~= "running" then
        if r.grid then table.insert(out, {x = r.grid.x, y = r.grid.y, z = r.grid.z, kind = "grid", label = "Your grid spot"}) end
        if #pts >= 2 then add(2, "next") elseif pts[1] then
            table.insert(out, {x = pts[1].x, y = pts[1].y, z = pts[1].z, kind = "grid", label = "Start line"})
        end
        if seats then for i = 3, #pts do add(i, "after") end end
    else
        add(r.next, "next")
        local last = if seats then #pts else math.min(#pts, r.next + 1)
        for i = r.next + 1, last do add(i, "after") end
    end
    return out
end

local function draw_marks()
    if not engine then return end
    local list = if current then wanted(current) else {}
    if not current then
        for _, s in starts do
            table.insert(list, {x = s.x, y = s.y, z = s.z, kind = "start", label = "Race: " .. s.name})
        end
    end
    local key = ""
    for _, m in list do key ..= string.format("%s %.1f %.1f %.1f;", m.kind, m.x, m.y, m.z) end
    if key == shown then return end
    -- A host from before race starts takes four marks and no "start".
    local ok, done = pcall(race.marks, list)
    if not ok then
        local four = {}
        for _, m in list do
            if #four < 4 and m.kind ~= "start" then table.insert(four, m) end
        end
        ok, done = pcall(race.marks, four)
    end
    if ok and done then shown = key end
end

local function lock_world(settings)
    if not locks then return end
    if type(settings) == "table" then
        pcall(race.world, {hour = settings.hour, minute = settings.minute, weather = settings.weather,
            traffic = settings.traffic == true})
    else
        pcall(race.world, nil)
    end
end

-- How far along the track this racer is, 0 to 1: the checkpoints passed
-- and the way to the next, by the straight lines between them.
local function progress(r)
    if r.finished then return 1 end
    if r.state ~= "running" then return 0 end
    local total, done = 0, 0
    for i = 2, #r.points do
        local leg = flat(r.points[i - 1], r.points[i])
        total += leg
        if i < r.next then done += leg end
    end
    if total <= 0 then return 0 end
    local from, to, pos = r.points[r.next - 1], r.points[r.next], mine()
    if from and to and pos then
        local leg = flat(from, to)
        done += math.clamp(leg - flat(pos, to), 0, leg)
    end
    return math.clamp(done / total, 0, 1)
end

-- This racer's place and how many race, from the server's standings.
local function standing(r)
    if r.finished then return r.finished.place, if r.rows then math.max(#r.rows, r.finished.place) else r.finished.place end
    if not r.rows or #r.rows == 0 then return 1, 1 end
    for _, row in r.rows do
        if row.id == r.me then return row.place, #r.rows end
    end
    return #r.rows, #r.rows
end

-- The count to the finish in the game's look; false where the host has
-- none (or no longer draws it), for the text panel to show instead.
local function look(r)
    if not looks then return false end
    if r.state ~= "countdown" and r.state ~= "running" then
        pcall(race.hud, nil)
        return false
    end
    local place, racers = standing(r)
    local ms, running = 0, false
    if r.finished then
        ms = r.finished.ms
    elseif r.state == "running" and r.goAt then
        ms, running = math.max(0, (now() - r.goAt) * 1000), true
    end
    local ok, shown = pcall(race.hud, {progress = progress(r), place = place, racers = racers, ms = ms, running = running})
    return ok and shown == true
end

local function hud()
    local r = current
    if not r then
        if looks then pcall(race.hud, nil) end
        return ui.hide("hud")
    end
    if look(r) then return ui.hide("hud") end
    local rows = {{band = "title", spans = {{0, "Race", "heading"}, {14, r.state, "dim"}}}}
    local total = math.max(0, #r.points - 1)
    if r.state == "running" and not r.finished then
        table.insert(rows, {spans = {{0, "Time", "dim"}, {14, clock((now() - r.goAt) * 1000), "value"}}})
    end
    if r.finished then
        table.insert(rows, {spans = {{0, "Finished", "good"}, {14, string.format("%s %s", ordinal(r.finished.place), clock(r.finished.ms)), "good"}}})
    else
        table.insert(rows, {spans = {{0, "Checkpoint", "dim"}, {14, string.format("%d/%d", math.max(0, math.min(r.next - 2, total)), total), "value"}}})
        local pos, target = mine(), r.points[if r.state == "running" then r.next else 2]
        if pos and target then
            table.insert(rows, {spans = {{0, "Next", "dim"}, {14, string.format("%d m", math.floor(flat(pos, target))), "value"}}})
        end
    end
    if r.rows then
        table.insert(rows, {band = "rule", spans = {}})
        for i, row in r.rows do
            if i > 8 then break end
            local right = if row.done then clock(row.ms) else string.format("cp %d", row.cp)
            local who = if row.id == r.me then "accent" else "text"
            table.insert(rows, {spans = {{0, string.format("%d %s", row.place, row.name), who}, {22, right, "dim"}}})
        end
    end
    ui.show("hud", 30, rows)
end

local function seat(car)
    if seats then pcall(race.seat, car) end
end

local function ghost(on)
    if ghosts then pcall(race.ghost, on) end
end

local function hold(on)
    if holds then pcall(race.hold, on) end
end

-- Where this racer goes back to with `next` as their next checkpoint: the
-- last one passed, facing the next; before the first, the grid. As the
-- server's `back_point`.
local function back_place(r, next)
    local a, b = r.points[next - 1], r.points[next]
    if next <= 2 or not a then
        a, b = r.grid, r.points[2]
        if not a then return nil end
        local s0 = r.points[1]
        if s0 and b and flat(s0, b) > 0.001 then
            return {x = a.x, y = a.y, z = a.z, heading = math.deg(math.atan2(-(b.x - s0.x), b.y - s0.y)) % 360}
        end
        return {x = a.x, y = a.y, z = a.z, heading = 0}
    end
    local h = 0
    if b and flat(a, b) > 0.001 then h = math.deg(math.atan2(-(b.x - a.x), b.y - a.y)) % 360 end
    return {x = a.x, y = a.y, z = a.z, heading = h}
end

-- The host's reset point, from the next checkpoint the server has agreed;
-- `now` puts the racer there at once.
local function respawn(r, now)
    if not respawns then return end
    if r then
        local at = back_place(r, r.back or 2)
        if at then pcall(race.respawn, at, now == true) end
    else
        pcall(race.respawn, nil)
    end
end

local function clear()
    if current then seat(nil) ghost(false) hold(false) respawn(nil) end
    current, lastCount = nil, nil
    lock_world(nil)
    draw_marks()
    if looks then pcall(race.hud, nil) end
    ui.hide("hud")
end

-- Defining a race (admins): what it has so far, and E (or D-pad left on a
-- pad sixm can read) adds a point where the car is, as /race cp does.
local function define()
    local d = defining
    local rows = {{band = "title", spans = {{0, "Defining", "heading"}, {14, d.name, "value"}}}}
    if d.started then
        table.insert(rows, {spans = {{0, "Checkpoints", "dim"}, {14, tostring(d.checkpoints), "value"}}})
        table.insert(rows, {spans = {{0, "E: add a checkpoint", "accent"}}})
    else
        table.insert(rows, {spans = {{0, "E: set the start line", "accent"}}})
    end
    table.insert(rows, {spans = {{0, "/race save when done", "dim"}}})
    ui.show("hud", 30, rows)
    if now() - pointed > 0.5 and not input.overlay_busy()
        and (input.pressed("e") or type(input.pad_pressed) == "function" and input.pad_pressed("left")) then
        pointed = now()
        net.emit("race:cp")
    end
end

-- At a race's start, out of a race: the prompt to open or join it.
local function prompt()
    local pos = mine()
    local at = nil
    if pos then
        for _, s in starts do
            if flat(pos, s) <= PROMPT_REACH and math.abs(pos.z - s.z) <= 10 then at = s break end
        end
    end
    if not at then
        if near then near = nil ui.hide("hud") end
        return
    end
    near = at
    local verb = if lobby == at.name then "join" elseif lobby then nil else "start"
    local rows = {{band = "title", spans = {{0, "Race", "heading"}, {14, at.name, "value"}}}}
    if verb then
        table.insert(rows, {spans = {{0, "Press E to " .. verb .. " it", "accent"}}})
    else
        table.insert(rows, {spans = {{0, "Another race is on", "dim"}}})
    end
    ui.show("hud", 30, rows)
    if verb and now() - asked > 2 and not input.overlay_busy() and input.pressed("e") then
        asked = now()
        net.emit("race:open", at.name)
    end
end

local function points(list)
    local out = {}
    if type(list) ~= "table" then return out end
    for i, p in list do
        if type(p) ~= "table" then return {} end
        out[i] = {x = p[1], y = p[2], z = p[3]}
    end
    return out
end

net.on("race:starts", function(list, open)
    starts = {}
    if type(list) == "table" then
        for _, s in list do
            if type(s) == "table" and type(s.name) == "string" and type(s.x) == "number"
                and type(s.y) == "number" and type(s.z) == "number" then
                table.insert(starts, {name = s.name, x = s.x, y = s.y, z = s.z})
            end
        end
    end
    lobby = if type(open) == "string" then open else nil
    draw_marks()
end)

net.on("race:draft", function(name, checkpoints, started)
    if type(name) == "string" then
        defining = {name = name, checkpoints = if type(checkpoints) == "number" then checkpoints else 0,
            started = started == true}
    elseif defining then
        defining = nil
        if not current then ui.hide("hud") end
    end
end)

net.on("race:track", function(serial, list, radius, grid, name, settings)
    local m = me()
    if not current or current.serial ~= serial then
        current = {serial = serial, state = "lobby", next = 2, me = m and m.id}
        near = nil
        -- The racers' cars are all made on one spot: ghosts until the start.
        ghost(true)
        local joined = string.format("You joined the %s race.", tostring(name))
        say("tip", joined .. " Get out of the car to go back to your last checkpoint.", nil, 6000, joined)
    end
    current.name = tostring(name)
    current.points = points(list)
    current.radius = if type(radius) == "number" then radius else 12
    current.grid = if type(grid) == "table" then {x = grid[1], y = grid[2], z = grid[3]} else nil
    -- Once, beside the grid spot (the driver's side): the race's car comes
    -- on the spot itself, facing up the track.
    if current.grid and not current.placed and current.state == "lobby" then
        current.placed = true
        local a, b = current.points[1], current.points[2]
        local dx, dy = 0, 1
        if a and b and flat(a, b) > 0.001 then dx, dy = (b.x - a.x) / flat(a, b), (b.y - a.y) / flat(a, b) end
        teleport.to(current.grid.x - dy * STAND_ASIDE, current.grid.y + dx * STAND_ASIDE, current.grid.z)
    end
    -- A ghost race: the cars pass through each other the whole way.
    current.ghostAll = type(settings) == "table" and settings.ghost == true
    lock_world(settings)
    draw_marks()
end)

net.on("race:car", function(serial, car)
    local r = current
    if not r or r.serial ~= serial or type(car) ~= "number" or r.car == car then return end
    r.car, r.awaitingCar = car, nil
    seat(car)
    -- Still until GO: no jumping the start.
    if r.state ~= "running" then hold(true) end
end)

net.on("race:countdown", function(serial, ms)
    local r = current
    if not r or r.serial ~= serial or type(ms) ~= "number" then return end
    -- The server started counting half a round trip before this arrived.
    local session = roster_session()
    local late = if session and type(session.latency) == "number" then session.latency / 2000 else 0
    r.state, r.goAt, r.next = "countdown", now() + ms / 1000 - late, 2
    draw_marks()
end)

net.on("race:progress", function(serial, n, ok)
    local r = current
    if not r or r.serial ~= serial or type(n) ~= "number" then return end
    -- What the server has agreed is where a reset goes back to.
    if ok and n > (r.back or 2) then
        r.back = n
        if r.going then respawn(r) end
    end
    -- An accepted hit only ever moves us on; a refused one puts us back.
    if ok and n <= r.next then return end
    r.next = n
    draw_marks()
end)

-- The server sent us back (a teleport, or out of the race's car).
net.on("race:back", function(serial, n)
    local r = current
    if not r or r.serial ~= serial or type(n) ~= "number" or r.finished then return end
    r.next, r.back = n, n
    respawn(r, true)
    draw_marks()
end)

net.on("race:standings", function(serial, state, rows)
    local r = current
    if not r or r.serial ~= serial then return end
    if type(rows) == "table" then r.rows = rows end
    if state == "running" and r.state ~= "running" then
        r.state = "running"
        r.goAt = r.goAt or now()
        draw_marks()
    end
end)

net.on("race:finish", function(serial, id, name, place, ms)
    local r = current
    if not r or r.serial ~= serial then return end
    if id == r.me then
        r.finished = {place = place, ms = ms}
        -- Done: free to get out.
        seat(nil)
        draw_marks()
        say("big", ordinal(place), clock(ms), 8000, string.format("You finished %s in %s!", ordinal(place), clock(ms)))
    else
        say("toast", string.format("%s finished %s.", tostring(name), ordinal(place)), nil, 3000)
    end
end)

net.on("race:end", function(serial, reason)
    if not current or current.serial ~= serial then return end
    clear()
    if type(reason) == "string" and reason ~= "" then say("toast", reason, nil, 5000) end
end)

on("tick", function()
    local r = current
    if not r then
        if defining then return define() end
        return prompt()
    end
    local t = now()
    if r.state == "countdown" and r.goAt then
        local left = math.ceil(r.goAt - t)
        if left <= 0 then
            r.state = "running"
            say("big", "GO!", r.name, 1500)
            draw_marks()
        elseif left ~= lastCount and left <= 10 then
            lastCount = left
            say("big", tostring(left), nil, 900)
        end
    end
    if r.state == "running" and not r.going then
        r.going = true
        hold(false)
        -- From now a racer who gets out is put back, repaired.
        respawn(r)
    end
    if r.going and respawns and not r.finished then
        local ok, done, wrecked = pcall(race.resets)
        if ok and type(done) == "number" then
            if r.resets and done > r.resets then
                -- Put back: a ghost a moment, so it can't land in another car.
                r.ghostUntil = t + RESET_GHOST
                ghost(true)
                say("toast", "Back at your last checkpoint.", nil, 2000)
            end
            if r.wrecks and type(wrecked) == "number" and wrecked > r.wrecks
                and not (r.awaitingCar and t - r.awaitingCar < 10) then
                r.awaitingCar = t
                net.emit("race:wrecked", r.serial)
                say("toast", "Your car is wrecked: a new one is coming.", nil, 3000)
            end
            r.resets, r.wrecks = done, wrecked
        end
    end
    if r.state == "running" and r.goAt and not r.solid and not r.ghostAll and t >= r.goAt + GHOST_FOR then
        -- Each car turns solid once it is out of the others.
        r.solid = true
        if not r.ghostUntil then ghost(false) end
    end
    if r.ghostUntil and t >= r.ghostUntil then
        r.ghostUntil = nil
        if r.solid then ghost(false) end
    end
    if r.state == "running" and not r.finished then
        local target = r.points[r.next]
        local pos = target and mine()
        if pos and flat(pos, target) <= r.radius and math.abs(pos.z - target.z) <= 15 then
            net.emit("race:hit", r.serial, r.next)
            -- Through a checkpoint: the game's tip, for its sound (the
            -- finish has its own notice). Nothing where there are none.
            if notices and r.next < #r.points then
                pcall(ui.game_notice, "tip", string.format("Checkpoint %d / %d", r.next - 1, #r.points - 2), nil, 2)
            end
            r.next += 1
            draw_marks()
        end
    end
    if t - lastHud >= 0.2 then
        lastHud = t
        hud()
    end
end)

on("resource_stopping", clear)

-- The starts were sent to everyone when races started; this script may
-- have started after that.
net.emit("race:ask")
