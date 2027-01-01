# A small network learns to tell two spirals apart.
import math, torch
from torch import nn

torch.manual_seed(1)
n = 150
t = torch.linspace(0.15, 1, n).repeat(2)
label = torch.arange(2).repeat_interleave(n)
angle = t * 3.2 * math.pi + label * math.pi
x = torch.stack([t * angle.cos(), t * angle.sin()], 1) + 0.02 * torch.randn(2 * n, 2)
show(points=x, labels=label)

net = nn.Sequential(nn.Linear(2, 32), nn.Tanh(),
                    nn.Linear(32, 32), nn.Tanh(),
                    nn.Linear(32, 2))
opt = torch.optim.Adam(net.parameters(), lr=0.01)

g = torch.linspace(-1.1, 1.1, 64)
grid = torch.stack(torch.meshgrid(g, g, indexing='xy'), -1).reshape(-1, 2)

for step in range(601):
    loss = nn.functional.cross_entropy(net(x), label)
    opt.zero_grad()
    loss.backward()
    opt.step()
    if step % 5 == 0:
        with torch.no_grad():
            p = net(grid).softmax(1)[:, 1]
        show(step=step, loss=loss.item(), grid=p)

right = (net(x).argmax(1) == label).float().mean().item()
print(f'loss {loss.item():.4f}, {right:.1%} of the points right')
print(net)
