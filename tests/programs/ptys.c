// Ptys, signalfd, edge triggers, named shared memory, and descriptors sent over sockets.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/signalfd.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

static void show(const char *s, int n) {
  for (int i = 0; i < n; i++) s[i] < 32 ? printf("\\%d", s[i]) : putchar(s[i]);
  puts("");
}
static void until(int fd, const char *mark) {
  char b[4096];
  int n = 0;
  b[0] = 0;
  while (!strstr(b, mark)) {
    int r = read(fd, b + n, sizeof b - 1 - n);
    if (r <= 0) { printf("read: %s\n", r ? strerror(errno) : "end"); return; }
    b[n += r] = 0;
  }
  show(b, n);
}

int main() {
  setvbuf(stdout, 0, _IOLBF, 0);
  int m;
  struct winsize ws = {30, 90, 0, 0};
  pid_t p = forkpty(&m, 0, 0, &ws);
  if (!p) {
    struct winsize w;
    ioctl(0, TIOCGWINSZ, &w);
    printf("tty %d, %dx%d, leader %d, front %d, own %d\n", isatty(0), w.ws_col, w.ws_row, getsid(0) == getpid(), tcgetpgrp(0) == getpgrp(), open("/dev/tty", O_RDWR) >= 0);
    char l[100];
    if (fgets(l, 100, stdin)) printf("got %s", l);
    struct termios t;
    tcgetattr(0, &t);
    cfmakeraw(&t);
    tcsetattr(0, TCSANOW, &t);
    puts("raw!");
    for (int i = 0; i < 3; i++) printf("<%d>", getchar());
    puts(" now");
    t.c_lflag |= ISIG;
    tcsetattr(0, TCSANOW, &t);
    puts("wait");
    fflush(stdout);
    pause();
  }
  until(m, "own 1\r\n");
  write(m, "helLx\177o\n", 8);
  until(m, "raw!\n");
  write(m, "a\r\3", 3);
  until(m, "wait\n");
  write(m, "\3", 1);
  int st;
  waitpid(p, &st, 0);
  printf("ended by %d\n", WTERMSIG(st));
  char c;
  int r = read(m, &c, 1);
  printf("left: %d %s\n", r, r < 0 ? strerror(errno) : "");
  close(m);

  p = forkpty(&m, 0, 0, 0);
  if (!p) { puts("up"); for (;;) pause(); }
  until(m, "up\r\n");
  close(m);
  waitpid(p, &st, 0);
  printf("ended by %d\n", WTERMSIG(st));

  // Signals from a file.
  sigset_t s;
  sigemptyset(&s);
  sigaddset(&s, SIGCHLD);
  sigaddset(&s, SIGUSR1);
  sigprocmask(SIG_BLOCK, &s, 0);
  int f = signalfd(-1, &s, SFD_NONBLOCK | SFD_CLOEXEC);
  struct signalfd_siginfo i;
  r = read(f, &i, sizeof i);
  printf("none: %d %s\n", r, strerror(errno));
  if (!(p = fork())) _exit(7);
  struct pollfd q = {f, POLLIN, 0};
  r = poll(&q, 1, 5000);
  r = read(f, &i, sizeof i);
  printf("signal %d of %d bytes, right child %d\n", i.ssi_signo, r, i.ssi_pid == p);
  waitpid(p, &st, 0);
  raise(SIGUSR1);
  r = read(f, &i, sizeof i);
  printf("signal %d\n", i.ssi_signo);

  int v[2], e = epoll_create1(0);
  socketpair(AF_UNIX, SOCK_STREAM, 0, v);
  struct epoll_event ev = {EPOLLIN | EPOLLET, {0}};
  epoll_ctl(e, EPOLL_CTL_ADD, v[0], &ev);
  write(v[1], "x", 1);
  printf("edges %d", epoll_wait(e, &ev, 1, 1000));
  printf(" %d", epoll_wait(e, &ev, 1, 0));
  write(v[1], "y", 1);
  printf(" %d", epoll_wait(e, &ev, 1, 1000));
  if (!(p = fork())) { usleep(20000); write(v[1], "z", 1); _exit(0); }
  printf(" %d\n", epoll_wait(e, &ev, 1, 5000));
  waitpid(p, &st, 0);

  // A shared file mapping between unrelated processes.
  char name[] = "/tmp/shareXXXXXX";
  int h = mkstemp(name);
  ftruncate(h, 8192);
  volatile int *a;
  if (!(p = fork())) {
    a = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, open(name, O_RDWR), 0);
    a[1024] = 5;
    while (a[0] != 9) usleep(1000);
    a[1024] = 6;
    _exit(0);
  }
  a = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, h, 0);
  while (a[1024] != 5) usleep(1000);
  a[0] = 9;
  waitpid(p, &st, 0);
  printf("shared %d\n", a[1024]);
  unlink(name);

  if (!(p = fork())) {
    for (int i = 0; i < 2; i++) {
      int t[2];
      pipe(t);
      dprintf(t[1], "in pipe %d", i);
      close(t[1]);
      char w[] = "message", ctl[CMSG_SPACE(4)] = {0};
      struct iovec o = {w, 7};
      struct msghdr g = {.msg_iov = &o, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl};
      struct cmsghdr *c = CMSG_FIRSTHDR(&g);
      c->cmsg_level = SOL_SOCKET;
      c->cmsg_type = SCM_RIGHTS;
      c->cmsg_len = CMSG_LEN(4);
      memcpy(CMSG_DATA(c), t, 4);
      sendmsg(v[1], &g, 0);
    }
    _exit(0);
  }
  waitpid(p, &st, 0);
  read(v[0], name, 3);
  for (int i = 0; i < 3; i++) {
    char w[100], ctl[CMSG_SPACE(16)], b[20] = "";
    struct iovec o = {w, 100};
    struct msghdr g = {.msg_iov = &o, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl};
    r = recvmsg(v[0], &g, MSG_DONTWAIT);
    struct cmsghdr *c = r > 0 ? CMSG_FIRSTHDR(&g) : 0;
    if (c) read(*(int *)CMSG_DATA(c), b, sizeof b);
    printf("%.*s (%d bytes, control %d): %s\n", r > 0 ? r : 0, w, r, c ? (int)g.msg_controllen : -1, b);
  }

  // A partial line when a program switches to raw mode.
  if (openpty(&m, &p, 0, 0, 0)) return 1;
  write(m, "one\ntw", 6);
  usleep(20000);
  struct termios u;
  tcgetattr(p, &u);
  u.c_lflag &= ~ICANON;
  tcsetattr(p, TCSADRAIN, &u);
  r = read(p, name, sizeof name);
  printf("typed ahead: %d bytes, %.3s %.2s\n", r, name, name + 4);
}
