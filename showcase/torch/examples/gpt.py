# A small GPT learns to write like Shakespeare, one character at a
# time, from 1.1 MB of his plays. It starts with noise; then come
# lines, names and some words. This takes about a minute.
# "GPT, trained" is a larger one after much more of this.
import torch
from torch import nn
import torch.nn.functional as F

steps = 700
batch, context, width, heads, layers = 24, 32, 64, 4, 2

class Block(nn.Module):
    def __init__(self, width, heads):
        super().__init__()
        self.heads = heads
        self.norm1, self.norm2 = nn.LayerNorm(width), nn.LayerNorm(width)
        self.qkv, self.out = nn.Linear(width, 3 * width), nn.Linear(width, width)
        self.mlp = nn.Sequential(nn.Linear(width, 4 * width), nn.GELU(), nn.Linear(4 * width, width))

    def forward(self, x):
        n, t, width = x.shape
        q, k, v = self.qkv(self.norm1(x)).view(n, t, 3, self.heads, -1).permute(2, 0, 3, 1, 4)
        y = F.scaled_dot_product_attention(q, k, v, is_causal=True)
        x = x + self.out(y.transpose(1, 2).reshape(n, t, width))
        return x + self.mlp(self.norm2(x))

class GPT(nn.Module):
    def __init__(self, chars, context, width, heads, layers):
        super().__init__()
        self.context = context
        self.token, self.place = nn.Embedding(chars, width), nn.Embedding(context, width)
        self.blocks = nn.Sequential(*[Block(width, heads) for _ in range(layers)])
        self.norm, self.head = nn.LayerNorm(width), nn.Linear(width, chars)

    def forward(self, i):
        x = self.token(i) + self.place(torch.arange(i.shape[1]))
        return self.head(self.norm(self.blocks(x)))

text = open('shakespeare.txt').read()
chars = sorted(set(text))
number = {c: i for i, c in enumerate(chars)}
data = torch.tensor([number[c] for c in text])

torch.manual_seed(0)
net = GPT(len(chars), context, width, heads, layers)
for p in net.parameters():
    if p.dim() == 2:
        nn.init.normal_(p, std=0.02)
print(f'{len(text):,} characters of text, {sum(p.numel() for p in net.parameters()):,} parameters')
opt = torch.optim.AdamW(net.parameters())
plan = torch.optim.lr_scheduler.OneCycleLR(opt, 8e-3, steps + 1, pct_start=0.1)

@torch.no_grad()
def write(n):
    i = torch.tensor([[number['\n']]])
    for _ in range(n):
        p = (net(i[:, -context:])[:, -1] / 0.8).softmax(1)
        i = torch.cat([i, torch.multinomial(p, 1)], 1)
    return ''.join(chars[c] for c in i[0]).strip()

for step in range(steps + 1):
    at = torch.randint(len(data) - context, (batch, 1)) + torch.arange(context + 1)
    x, y = data[at][:, :-1], data[at][:, 1:]
    loss = F.cross_entropy(net(x).flatten(0, 1), y.flatten())
    opt.zero_grad()
    loss.backward()
    opt.step()
    plan.step()
    if step % 5 == 0:
        show(step=step, loss=loss.item())
    if step % 50 == 0:
        show(text=f'After {step} steps:\n\n{write(200)}')
