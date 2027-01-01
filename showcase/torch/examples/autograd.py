# Tensors and gradients, in a few lines.
import torch

a = torch.tensor([[2., 1.], [1., 3.]], requires_grad=True)
print(a @ a, a.inverse(), a.det(), sep='\n')

y = (a ** 2).sum().sqrt()
y.backward()
print('gradient', a.grad, sep='\n')

print(torch.linalg.eigvalsh(a.detach()))
print(torch.arange(12).view(3, 4).float().mean(0))

# This one is meant to fail: the shapes don't match, and PyTorch says so.
torch.ones(2, 3) @ torch.ones(2, 3)
