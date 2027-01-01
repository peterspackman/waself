# A GPT that has read Shakespeare writes more, one character at a
# time. It is the model of "GPT, from scratch", but larger, and was
# trained beforehand on a desktop computer.
import torch
from torch import nn
import torch.nn.functional as F

prompt = 'ROMEO:\n'
length = 600
temperature = 0.8   # lower is more careful, higher is wilder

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

saved = torch.load('shakespeare.pt')
chars = saved['chars']
net = GPT(len(chars), **saved['shape'])
net.load_state_dict(saved['weights'])
print(f'{sum(p.numel() for p in net.parameters()):,} parameters')

torch.manual_seed(1)   # change this for another text
i = torch.tensor([[chars.index(c) for c in prompt]])
text = prompt
with torch.no_grad():
    for _ in range(length):
        p = (net(i[:, -net.context:])[0, -1] / temperature).softmax(0)
        i = torch.cat([i, torch.multinomial(p, 1)[None]], 1)
        text += chars[i[0, -1]]
        show(text=text)
