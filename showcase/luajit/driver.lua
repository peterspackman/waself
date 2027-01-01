-- Runs in LuaJIT, behind the page. Takes one command per line:
--   run            loads program.lua
--   jit on|off
--   frame T X Y B  calls its frame(px, t), with the mouse at X, Y and B = 1 while pressed
-- Pixels go to /dev/display. Everything else goes to stdout: what the program prints as it is, and
-- messages as \1, a letter, the length, a newline and the text. F: milliseconds of a frame, T: what
-- jit.dump wrote, E: an error, R: loaded.
jit.off(true, true)
local ffi, dump = require "ffi", require "jit.dump"
ffi.cdef [[
typedef struct { long s, ns; } waself_time;
int clock_gettime(int, waself_time *);
int open(const char *, int, ...);
long write(int, const void *, size_t);
]]
local W, H = 320, 200
local buf = ffi.new("uint32_t[?]", 6 + W * H)
buf[0], buf[1], buf[4], buf[5] = W, H, W, H
local px = ffi.cast("uint32_t *", buf + 6)
local display = ffi.C.open("/dev/display", 1)
local time = ffi.new "waself_time"
local function now()
  ffi.C.clock_gettime(1, time)
  return tonumber(time.s) * 1e3 + tonumber(time.ns) / 1e6
end

local function say(kind, text)
  io.stdout:write("\1", kind, #text, "\n", text)
end

-- jit.dump writes to what io.open gives it.
local said, size = {}, 0
local sink = {}
function sink:write(...)
  for i = 1, select("#", ...) do
    local s = tostring((select(i, ...)))
    size = size + #s
    if size < 1e6 then said[#said + 1] = s end
  end
end
function sink:flush() end
function sink:close() end
local open = io.open
io.open = function() return sink end
dump.on("timT", "page")
io.open = open

local function rgb(r, g, b)
  local function byte(x) return math.floor(math.max(0, math.min(1, x)) * 255 + .5) end
  return 0xff000000 + byte(b) * 65536 + byte(g) * 256 + byte(r)
end
jit.off(rgb, true)

local env
local function failed(e)
  env = nil
  say("E", tostring(e))
end

io.stdout:setvbuf("full")
say("R", jit.version)
io.stdout:flush()
for line in io.lines() do
  local what, rest = line:match("^(%S+) ?(.*)$")
  if what == "run" then
    jit.flush()
    ffi.fill(px, W * H * 4)
    local new = setmetatable({ W = W, H = H, rgb = rgb, mouse = { x = W / 2, y = H / 2, down = false } }, { __index = _G })
    local f, e = loadfile("program.lua")
    if f then
      local ok
      ok, e = pcall(setfenv(f, new))
      if ok and type(new.frame) ~= "function" then ok, e = false, "program.lua: there is no function frame(px, t)" end
      f = ok
    end
    if f then env = new; say("R", jit.version) else failed(e) end
  elseif what == "jit" then
    if rest == "on" then jit.on() else jit.off() end
    jit.flush()
  elseif what == "frame" and env then
    local t, x, y, b = rest:match("(%S+) (%S+) (%S+) (%S+)")
    env.mouse.x, env.mouse.y, env.mouse.down = tonumber(x), tonumber(y), b == "1"
    local began = now()
    local ok, e = pcall(env.frame, px, tonumber(t))
    local took = now() - began
    if ok then
      ffi.C.write(display, buf, 24 + W * H * 4)
      say("F", ("%.3f"):format(took))
    else
      failed(e)
    end
  end
  if said[1] then
    say("T", table.concat(said))
    said, size = {}, 0
  end
  io.stdout:flush()
end
