net.on("god:set", function(want)
	if type(god) ~= "function" then
		if want == true then ui.notify("Update SixM to use god mode.") end
		return
	end
	god(want == true)
end)
on("resource_started", function() net.emit("god:hello") end)
