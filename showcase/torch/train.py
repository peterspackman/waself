"""train.py TEXT OUT [STEPS WIDTH LAYERS DROPOUT]: trains the model of examples/write.py. Uses a GPU if there is one."""
import math, os, sys, time, torch
import torch.nn.functional as F
here = os.path.dirname(os.path.abspath(__file__))
exec(open(here + '/examples/write.py').read().split('\nsaved = ')[0])
if torch.cuda.is_available(): torch.set_default_device('cuda')
text = open(sys.argv[1]).read()
steps, width, layers, dropout = [type(d)(a) for a, d in zip(sys.argv[3:] or [5000, 128, 4, 0.05], (5000, 128, 4, 0.05))]
chars = ''.join(sorted(set(text)))
data = torch.tensor([chars.index(c) for c in text])
data, unseen = data[:len(data) * 9 // 10], data[len(data) * 9 // 10:]
shape = dict(context=128, width=width, heads=4, layers=layers)
torch.manual_seed(0)
net = GPT(len(chars), **shape)
for n, p in net.named_parameters():
    if p.dim() == 2: torch.nn.init.normal_(p, std=0.02 / (math.sqrt(2 * layers) if n.endswith(('out.weight', 'mlp.2.weight')) else 1))
# Dropout, without having it in the code that people read.
def drop(m, x, y): return F.dropout(y, dropout) if torch.is_grad_enabled() else y
for b in net.blocks: b.out.register_forward_hook(drop), b.mlp.register_forward_hook(drop)
opt = torch.optim.AdamW(net.parameters(), betas=(0.9, 0.98), weight_decay=0.1)
def batch(d, n):
    w = d[torch.randint(len(d) - 128, (n, 1)) + torch.arange(129)]
    return w[:, :-1], w[:, 1:]
def loss(d, n):
    x, y = batch(d, n)
    return F.cross_entropy(net(x).flatten(0, 1), y.flatten())
@torch.no_grad()
def test():
    w = unseen[torch.arange(0, len(unseen) - 128, 128)[:, None] + torch.arange(129)]
    return sum(F.cross_entropy(net(b[:, :-1]).flatten(0, 1), b[:, 1:].flatten(), reduction='sum').item() for b in w.split(64)) / (len(w) * 128)
def save():
    torch.save({'chars': chars, 'shape': shape, 'weights': {k: v.half().cpu() for k, v in net.state_dict().items()}}, sys.argv[2])
best, began = 9, time.time()
for step in range(steps + 1):
    for g in opt.param_groups: g['lr'] = 2e-3 * min(1, step / 100) * (0.05 + 0.95 * (1 + math.cos(math.pi * step / steps)) / 2)
    if step % 250 == 0:
        v = test()
        print(f'{step}: {v:.3f} on unseen text, {time.time() - began:.0f} s', flush=True)
        if v < best: best = v; save()
    l = loss(data, 64)
    opt.zero_grad(); l.backward()
    torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
    opt.step()
