#define _GNU_SOURCE
#include <stdio.h>
#include <setjmp.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>
#include <sys/mman.h>
#include <ucontext.h>
#include <pthread.h>
#include <math.h>
#include <errno.h>
#include <sys/time.h>
static jmp_buf jb;static sigjmp_buf sj;static volatile int alarms;
static void onalarm(int s){alarms++;}
static void onsegv(int s){siglongjmp(sj,s);}
static ucontext_t a,b;static void co(void){for(int i=0;i<3;i++){printf("co %d\n",i);swapcontext(&b,&a);}}
static __thread int tl=5;static void*th(void*p){tl+=*(int*)p;return (void*)(long)tl;}
static int cmp(const void*x,const void*y){return *(int*)x-*(int*)y;}
int main(int c,char**v){
 int r=setjmp(jb);if(r<3){printf("jmp %d\n",r);longjmp(jb,r+1);}
 signal(SIGFPE,onsegv);if(!(r=sigsetjmp(sj,1))){volatile int z=0;printf("%d\n",1/z);}else printf("sig %d\n",r);
 static char st[65536];getcontext(&b);b.uc_stack.ss_sp=st;b.uc_stack.ss_size=sizeof st;b.uc_link=&a;makecontext(&b,co,0);for(int i=0;i<3;i++)swapcontext(&a,&b);
 pthread_t t;int k=7;void*ret;pthread_create(&t,0,th,&k);pthread_join(t,&ret);printf("tls %ld %d\n",(long)ret,tl);
 struct sigaction sa={.sa_handler=onalarm};sigaction(SIGALRM,&sa,0);struct itimerval it={{0,10000},{0,10000}};setitimer(ITIMER_REAL,&it,0);while(alarms<3);it=(struct itimerval){0};setitimer(ITIMER_REAL,&it,0);printf("alarms ok\n");
 int p[2];pipe(p);if(!fork()){dup2(p[1],1);execlp("/bin/echo","echo","from","child",NULL);_exit(9);}close(p[1]);char buf[99];int n=read(p[0],buf,99);buf[n]=0;int s;wait(&s);printf("%s%d\n",buf,WEXITSTATUS(s));
 pid_t q=fork();if(!q)abort();waitpid(q,&s,0);printf("signaled %d %d\n",WIFSIGNALED(s),WTERMSIG(s));
 int ar[]={5,3,9,1};qsort(ar,4,4,cmp);printf("%d %d %d %d\n",ar[0],ar[1],ar[2],ar[3]);
 printf("%.17g %.17g %Lg %a\n",sin(1),pow(2,.5),expl(1),1.1);
 int*m=mmap(0,1<<20,3,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);m[1000]=4;m=mremap(m,1<<20,1<<22,MREMAP_MAYMOVE);printf("%d\n",m[1000]);printf("%d\n",munmap(m,1<<22));
 errno=0;fopen("/nope","r");perror("x");printf("%s\n",strerror(errno));return 7;}
