-- Hyprland helpers for rextile: keys that act on Rex when a Rex pane has focus, and as
-- before elsewhere. Load it with dofile and wrap your binds:
--
--   local rex = dofile("<rextile>/share/rextile/binds.lua")
--   hl.bind("SUPER + RETURN", rex.either(rex.split("right"), hl.dsp.exec_cmd("kitty")))
local M = {}

-- The rextile command the helpers run.
M.bin = "rextile"

-- Every Rex pane's window class starts with this.
local CLASS_PREFIX = "dev.rextile.b"

-- Whether a Rex pane has focus.
function M.focused()
    local window = hl.get_active_window()
    return window ~= nil and window.class:sub(1, #CLASS_PREFIX) == CLASS_PREFIX
end

-- A bind that runs `rex` when a Rex pane has focus, and `other` otherwise.
function M.either(rex, other)
    return function()
        hl.dispatch(M.focused() and rex or other)
    end
end

-- A shell beside the focused pane: side is left, right, up or down.
function M.split(side)
    return hl.dsp.exec_cmd(M.bin .. " split " .. side)
end

-- Return the focused pane to its tab, and show the tab.
function M.back()
    return hl.dsp.exec_cmd(M.bin .. " back")
end

-- Pick a tab to send the focused window of another program to, or take it out of one.
function M.send()
    return hl.dsp.exec_cmd(M.bin .. " send")
end

-- Bring back the pane closed last.
function M.undo_close()
    return hl.dsp.exec_cmd(M.bin .. " undo-close")
end

-- Close the focused pane's block. Its program ends 5 minutes later, unless brought back.
function M.close()
    return hl.dsp.exec_cmd(M.bin .. " close")
end

-- Float the focused pane over its tab, or put it back in the layout.
function M.float()
    return hl.dsp.exec_cmd(M.bin .. " float")
end

-- Have the focused pane fill its tab, or put it back.
function M.zoom()
    return hl.dsp.exec_cmd(M.bin .. " zoom")
end

-- Hide the focused floating pane; its program runs on.
function M.minimize()
    return hl.dsp.exec_cmd(M.bin .. " minimize")
end

-- Bring back the pane minimized last.
function M.restore()
    return hl.dsp.exec_cmd(M.bin .. " restore")
end

-- Select and copy text in the focused pane by keyboard, in rextile-term only.
function M.copy_mode()
    return hl.dsp.exec_cmd(M.bin .. " copy-mode")
end

-- Have the next keys do what Rex's config binds them to, in rextile-term only.
function M.rex_key()
    return hl.dsp.exec_cmd(M.bin .. " rex-key")
end

-- Move the focused pane beside its neighbour in Rex: side is l, r, u or d.
function M.move(side)
    return hl.dsp.layout("move " .. side)
end

-- Press and release binds for a mouse button that drags Rex's split borders. Bind both beside
-- your own mouse resize bind: that one resizes floating panes, and these the tiled ones. Bind
-- drag_end beside your mouse move bind too: it tells Rex where a pane was dropped.
function M.drag_start()
    if rextile then rextile.drag_start() end
end

function M.drag_end()
    if rextile then rextile.drag_end() end
end

return M
