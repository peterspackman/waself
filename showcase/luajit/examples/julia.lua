-- A Julia set that follows the mouse.
local N = 90
local color = {}
for i = 0, N do
  local s = i / N
  color[i] = rgb(s * 2.2, s ^ 1.5 * 1.8, 0.16 + s ^ 0.4 * 0.5)
end

function frame(px, t)
  local cr = -0.75 + (mouse.x / W - 0.5) * 0.6 + 0.02 * math.sin(t)
  local ci = 0.15 + (mouse.y / H - 0.5) * 0.6 + 0.02 * math.cos(t)
  for y = 0, H - 1 do
    for x = 0, W - 1 do
      local zr, zi = (x - W / 2) * 0.01, (y - H / 2) * 0.01
      local n = 0
      while n < N and zr * zr + zi * zi < 4 do
        zr, zi = zr * zr - zi * zi + cr, 2 * zr * zi + ci
        n = n + 1
      end
      px[y * W + x] = color[n]
    end
  end
end
