#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>
#include <pthread.h>
#include <string.h>
volatile int n; void h(int s,siginfo_t*i,void*c){n++;if(n==1)printf("sig %d code %d value %d\n",s,i->si_code,i->si_value.sival_int);}
void th(union sigval v){printf("thread got %d\n",v.sival_int);fflush(stdout);n=100;}
int main(){struct sigaction a={.sa_sigaction=h,.sa_flags=SA_SIGINFO};sigaction(SIGUSR1,&a,0);
timer_t t;struct sigevent e={.sigev_notify=SIGEV_SIGNAL,.sigev_signo=SIGUSR1};e.sigev_value.sival_int=42;
printf("create %d\n",timer_create(CLOCK_MONOTONIC,&e,&t));struct itimerspec s={{0,5000000},{0,5000000}},g;
timer_settime(t,0,&s,0);while(n<4)pause();timer_gettime(t,&g);printf("every %ld\n",g.it_interval.tv_nsec);printf("delete %d\n",timer_delete(t));
memset(&e,0,sizeof e);e.sigev_notify=SIGEV_THREAD;e.sigev_notify_function=th;e.sigev_value.sival_int=7;n=0;
printf("create %d\n",timer_create(CLOCK_REALTIME,&e,&t));s.it_interval.tv_nsec=0;timer_settime(t,0,&s,0);while(!n)usleep(1000);puts("end");}
