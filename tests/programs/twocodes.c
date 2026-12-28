// Processes with different code at the same address, taking turns.
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

typedef int (*fn)(void);
static fn make(int n) {
  unsigned char code[] = {0xb8, n, 0, 0, 0, 0xc3}; // mov eax,n; ret
  void *p = mmap((void *)0x30000000, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
  memcpy(p, code, sizeof code);
  mprotect(p, 4096, PROT_READ | PROT_EXEC);
  return (fn)p;
}
int main() {
  int a[2], b[2];
  char c = 0;
  pipe(a), pipe(b);
  fn f = make(1);
  printf("parent %d\n", f());
  fflush(stdout);
  if (!fork()) {
    printf("child, as copied %d\n", f());
    f = make(2);
    for (int i = 0; i < 3; i++) read(a[0], &c, 1), printf("child %d\n", f()), fflush(stdout), write(b[1], &c, 1);
    return 0;
  }
  for (int i = 0; i < 3; i++) write(a[1], &c, 1), read(b[0], &c, 1), printf("parent %d\n", f()), fflush(stdout);
  wait(0);
  if (!fork()) {
    f = make(3);
    printf("another %d\n", f());
    return 0;
  }
  wait(0);
  printf("parent %d\n", f());
}
