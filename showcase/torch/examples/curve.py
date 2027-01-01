# A network fits a curve through noisy points.
import torch
from torch import nn

torch.manual_seed(0)
x = torch.linspace(-1, 1, 120).unsqueeze(1)
y = torch.sin(9 * x) * (1 - x.abs()) + 0.08 * torch.randn_like(x)

net = nn.Sequential(nn.Linear(1, 48), nn.GELU(),
                    nn.Linear(48, 48), nn.GELU(),
                    nn.Linear(48, 1))
opt = torch.optim.AdamW(net.parameters(), lr=0.008)
show(points=torch.cat([x, y], 1))

for step in range(801):
    guess = net(x)
    loss = nn.functional.mse_loss(guess, y)
    opt.zero_grad()
    loss.backward()
    opt.step()
    if step % 5 == 0:
        show(step=step, loss=loss.item(), line=torch.cat([x, guess], 1))

print(f'loss {loss.item():.4f}, {sum(p.numel() for p in net.parameters())} parameters')
