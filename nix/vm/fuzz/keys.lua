-- Rex's key bindings, for the leader key.
local function put(ctx, text)
  rex.block(ctx.block_id):input({ parts = { { text = text } } })
end
rex.action({ name = "note", title = "Note", run = function(ctx) put(ctx, "note ") end })
rex.bind("n", "note")
rex.bind("ctrl+b>u", "note")
rex.bind("ctrl+k", function(ctx) put(ctx, "function ") return true end)
rex.bind("z", "pane.zoom")
rex.bind("f", "pane.float")
rex.bind("/", "pane.copy_mode.enter")
rex.bind("s>h", "pane.split", { direction = "left" })
rex.bind("s>k", "pane.split", { direction = "up" })
