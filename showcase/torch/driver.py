# Imports everything, then runs the programs that come on standard input; the page starts from the state
# in which this waits for the first. A program is a line with its length in bytes, then its text. Lines
# that start with \x1f are for the page: what `show` gets, as JSON.
import sys, os, gc, ctypes, json, traceback, torch
from torch import nn

def show(**what):
    plain = lambda v: [round(x, 4) for x in v.detach().flatten().tolist()] if isinstance(v, torch.Tensor) else v
    print('\x1f' + json.dumps({k: plain(v) for k, v in what.items()}), flush=True)

def run(text):
    try:
        exec(compile(text, 'program', 'exec'), {'__name__': '__main__', 'show': show})
    except SystemExit:
        pass
    except BaseException as e:
        traceback.print_exception(e.with_traceback(e.__traceback__ and e.__traceback__.tb_next), file=sys.stdout)
    sys.stdout.flush()

# Once before the snapshot, for what is set up on first use.
def warm():
    # It doesn't know this processor, and says so at the first convolution.
    torch.backends.nnpack.set_flags(False)
    torch.manual_seed(0)
    m = nn.Sequential(nn.Linear(2, 4), nn.Tanh(), nn.Linear(4, 2))
    o = torch.optim.Adam(m.parameters())
    nn.functional.cross_entropy(m(torch.ones(3, 2)), torch.tensor([0, 1, 0])).backward()
    o.step()
    repr(torch.randn(2, 2)), repr(m)
    try:
        torch.ones(2, 3) @ torch.ones(2, 3)
    except RuntimeError:
        traceback.format_exc()
warm()
# What is loaded needs no files any more, and then the page doesn't either.
for m in list(sys.modules.values()):
    for f in (getattr(m, '__file__', None), getattr(m, '__cached__', None)):
        if isinstance(f, str) and f.startswith(sys.prefix + '/') and f.endswith(('.py', '.pyc')) and os.path.exists(f) and os.environ.get('FREEZE'):
            os.unlink(f)
gc.collect()
c = ctypes.CDLL(None)
c.malloc_trim(0)
# MALLOC_PERTURB_ cleared what is free, so that it packs well. Not needed from here on.
c.mallopt(-6, 0)
inp = sys.stdin.buffer
while line := inp.readline():
    run(inp.read(int(line)).decode())
    print('\x1e', flush=True)
