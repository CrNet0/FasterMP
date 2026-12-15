-- Does what the server's god script says, and answers whether it could:
-- a game too old for god mode has no `god`.
net.on("god:set", function(want)
	local on, can = want == true, type(god) == "function"
	if can then god(on) end
	net.emit("god:done", on, can)
end)
on("resource_started", function() net.emit("god:hello") end)
