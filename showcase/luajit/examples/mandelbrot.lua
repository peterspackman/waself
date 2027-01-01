-- frame() draws one frame. px is a C array of W * H
-- pixels, t is in seconds. Edit, and it runs again.
local N = 120
local color = {}
for i = 0, N do
  local s = (i / N) ^ 0.5
  color[i] = rgb(3 * s - 1.4, 1.6 * s - 0.3, 0.25 + math.sin(4 * s) * 0.6)
end
color[N] = rgb(0, 0, 0)

function frame(px, t)
  local zoom = 0.011 * math.exp(-2.5 * (1 - math.cos(t * 0.3)))
  local x0 = -0.7436 - W / 2 * zoom
  local y0 = 0.1318 - H / 2 * zoom
  for y = 0, H - 1 do
    for x = 0, W - 1 do
      local cr, ci = x0 + x * zoom, y0 + y * zoom
      local zr, zi, n = 0, 0, 0
      while n < N and zr * zr + zi * zi < 4 do
        zr, zi = zr * zr - zi * zi + cr, 2 * zr * zi + ci
        n = n + 1
      end
      px[y * W + x] = color[n]
    end
  end
end
