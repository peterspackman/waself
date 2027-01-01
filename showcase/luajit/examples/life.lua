-- Conway's Game of Life. Draw with the mouse.
local ffi = require "ffi"
local now = ffi.new("uint8_t[?]", W * H)
local new = ffi.new("uint8_t[?]", W * H)
for i = 0, W * H - 1 do now[i] = math.random() < 0.3 and 1 or 0 end

-- Indexed by 9 * alive + neighbours.
local rule = ffi.new("uint8_t[18]")
rule[3], rule[9 + 2], rule[9 + 3] = 1, 1, 1
local DEAD, ALIVE = rgb(0.06, 0.07, 0.1), rgb(0.56, 0.75, 0.42)

function frame(px, t)
  if mouse.down then
    for i = 1, 40 do
      local x = (mouse.x + math.random(-6, 6)) % W
      local y = (mouse.y + math.random(-6, 6)) % H
      now[y * W + x] = 1
    end
  end
  for y = 0, H - 1 do
    local up, row, down = (y - 1) % H * W, y * W, (y + 1) % H * W
    for x = 0, W - 1 do
      local l, r = (x - 1) % W, (x + 1) % W
      local n = now[up + l] + now[up + x] + now[up + r]
        + now[row + l] + now[row + r]
        + now[down + l] + now[down + x] + now[down + r]
      local alive = rule[9 * now[row + x] + n]
      new[row + x] = alive
      px[row + x] = alive == 1 and ALIVE or DEAD
    end
  end
  now, new = new, now
end
