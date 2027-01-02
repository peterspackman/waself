# Not an example: what else people may try, so that the page has it from the start. See build.sh.
import torch
from torch import nn
import torch.nn.functional as F
torch.manual_seed(0)
net = nn.Sequential(nn.Conv2d(1, 4, 3, padding=1), nn.BatchNorm2d(4), nn.ReLU(), nn.MaxPool2d(2), nn.Dropout(0.1), nn.Flatten(), nn.Linear(64, 10), nn.LogSoftmax(1))
x, y = torch.randn(6, 1, 8, 8), torch.randint(0, 10, (6,))
for make in (lambda p: torch.optim.SGD(p, lr=.01, momentum=.9), torch.optim.Adam, torch.optim.RMSprop):
    o = make(net.parameters())
    for _ in range(2):
        o.zero_grad(); l = F.nll_loss(net(x), y); l.backward(); o.step()
print(l)
a = torch.randn(5, 4, requires_grad=True)
for f in (torch.sigmoid, torch.exp, torch.sin, torch.cos, torch.abs, F.softplus, F.silu, F.leaky_relu, F.elu, lambda v: v.log_softmax(0), lambda v: v.std(0), lambda v: v.max(1).values, lambda v: v.clamp(-1, 1), lambda v: v.cumsum(0), lambda v: v / (1 + v ** 2), lambda v: (v * v + 1).log(), lambda v: v.norm(dim=1), lambda v: torch.where(v > 0, v, v * 2), lambda v: v.sort(0).values, lambda v: torch.einsum('ij,kj->ik', v, v)):
    f(a).sum().backward()
print(a.grad.mean(), a.detach().var(), a[a > 0].numel(), a.argmin(), a.T.shape, a.dtype)
g = nn.LSTM(4, 6, batch_first=True); h, _ = g(torch.randn(2, 5, 4)); h.sum().backward(); print(h.shape)
g = nn.GRU(4, 6); print(g(torch.randn(5, 2, 4))[0].shape)
m = torch.randn(4, 4); s = m @ m.T + torch.eye(4)
print(torch.linalg.solve(s, m).shape, torch.linalg.cholesky(s).shape, torch.linalg.qr(m)[0].shape, torch.linalg.svd(m).S, torch.linalg.eigh(s)[0])
print(torch.fft.fft(torch.ones(4)), torch.rand(3).double(), torch.tensor([1, 2]).int() // 2, torch.randperm(5), torch.zeros(2), torch.full((2,), 3))
print(torch.cat([m, m]).chunk(2)[0].unsqueeze(0).expand(2, 4, 4).sum((1, 2)), torch.allclose(m, m), torch.func.grad(lambda v: (v ** 3).sum())(torch.ones(2)))
print(torch.jacobian if hasattr(torch, 'jacobian') else torch.autograd.functional.hessian(lambda v: (v ** 3).sum(), torch.ones(2)))
print(F.mse_loss(m, s), F.l1_loss(m, s), F.huber_loss(m, s), F.binary_cross_entropy_with_logits(m, (s > 0).float()), F.one_hot(torch.arange(3)))
sch = torch.optim.lr_scheduler.CosineAnnealingLR(o, 10); sch.step(); print(round(sch.get_last_lr()[0], 5))
d = torch.utils.data.DataLoader(torch.utils.data.TensorDataset(x, y), batch_size=3, shuffle=True); print([b[1].shape for b in d])
import numpy as np; print(torch.from_numpy(np.arange(3.)), m.numpy().shape, np.linalg.norm(np.eye(3)))
for c, v in ((nn.Conv2d(1, 2, 3), torch.randn(1, 1, 8, 8)), (nn.Conv2d(3, 8, 3, stride=2), torch.randn(1, 3, 16, 16)), (nn.Conv1d(2, 4, 3), torch.randn(1, 2, 9)), (nn.ConvTranspose2d(2, 1, 2), torch.randn(1, 2, 4, 4)), (nn.AvgPool2d(2), torch.randn(1, 2, 4, 4)), (nn.MultiheadAttention(8, 2), None), (nn.TransformerEncoderLayer(8, 2, 16), torch.randn(3, 1, 8))):
    if v is not None: v.requires_grad_()
    r = c(*[torch.randn(3, 1, 8)] * 3)[0] if v is None else c(v)
    r.sum().backward(); print(type(c).__name__, r.shape)
