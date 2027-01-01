-- Molecular dynamics: Lennard-Jones particles in a periodic
-- box, with velocity Verlet. The mouse pushes them.
local ffi = require "ffi"
local N, SCALE, DT = 400, 8, 0.004
local LX, LY = W / SCALE, H / SCALE
local new = function() return ffi.new("double[?]", N) end
local x, y, vx, vy, fx, fy = new(), new(), new(), new(), new(), new()
for i = 0, N - 1 do
  x[i] = (i % 25 + 0.5) * LX / 25
  y[i] = (math.floor(i / 25) + 0.5) * LY / 16
  vx[i], vy[i] = math.random() - 0.5, math.random() - 0.5
end

local function forces()
  local floor = math.floor
  for i = 0, N - 1 do fx[i], fy[i] = 0, 0 end
  for i = 0, N - 2 do
    for j = i + 1, N - 1 do
      local dx, dy = x[i] - x[j], y[i] - y[j]
      dx = dx - LX * floor(dx / LX + 0.5)
      dy = dy - LY * floor(dy / LY + 0.5)
      local r2 = dx * dx + dy * dy
      if r2 < 6.25 then
        local s2 = 1 / r2
        local s6 = s2 * s2 * s2
        local f = 24 * s6 * (2 * s6 - 1) * s2
        fx[i], fy[i] = fx[i] + f * dx, fy[i] + f * dy
        fx[j], fy[j] = fx[j] - f * dx, fy[j] - f * dy
      end
    end
  end
  local mx, my = mouse.x / SCALE, mouse.y / SCALE
  for i = 0, N - 1 do
    local dx, dy = x[i] - mx, y[i] - my
    local push = 60 * math.exp(-(dx * dx + dy * dy) / 2)
    fx[i], fy[i] = fx[i] + push * dx, fy[i] + push * dy
  end
end
forces()

local function kick()
  for i = 0, N - 1 do
    vx[i], vy[i] = vx[i] + fx[i] * DT / 2, vy[i] + fy[i] * DT / 2
  end
end

local color = {}
for i = 0, 63 do
  local s = i / 63
  color[i] = rgb(0.3 + 1.4 * s, 0.55 + 0.3 * s, 1 - 0.8 * s)
end
local BACK = rgb(0.06, 0.07, 0.1)

function frame(px, t)
  for step = 1, 4 do
    kick()
    for i = 0, N - 1 do
      x[i] = (x[i] + vx[i] * DT) % LX
      y[i] = (y[i] + vy[i] * DT) % LY
    end
    forces()
    kick()
  end
  -- A thermostat, as the mouse heats.
  local e = 0
  for i = 0, N - 1 do e = e + vx[i] ^ 2 + vy[i] ^ 2 end
  local cool = math.sqrt(1 + 0.02 * (2 * N * 0.45 / e - 1))
  for i = 0, N - 1 do vx[i], vy[i] = vx[i] * cool, vy[i] * cool end

  for i = 0, W * H - 1 do px[i] = BACK end
  for i = 0, N - 1 do
    local v = math.sqrt(vx[i] ^ 2 + vy[i] ^ 2)
    local c = color[math.min(63, math.floor(v * 24))]
    local cx, cy = math.floor(x[i] * SCALE), math.floor(y[i] * SCALE)
    for dy = -3, 3 do
      for dx = -3, 3 do
        if dx * dx + dy * dy < 12 then
          px[(cy + dy) % H * W + (cx + dx) % W] = c
        end
      end
    end
  end
end
