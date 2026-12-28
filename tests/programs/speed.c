#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <stdint.h>
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec*1e-9;}
__attribute__((noinline)) static int fib(int n){return n<2?n:fib(n-1)+fib(n-2);}
__attribute__((noinline)) static int leaf(int a,int b){return a*3+b;}
static int cmp(const void*a,const void*b){int x=*(int*)a,y=*(int*)b;return (x>y)-(x<y);}
typedef struct N{struct N*l,*r;}N;
__attribute__((noinline)) static N*mk(int d){N*n=malloc(sizeof*n);if(d){n->l=mk(d-1);n->r=mk(d-1);}else n->l=n->r=0;return n;}
__attribute__((noinline)) static int ck(N*n){int r=1;if(n->l)r+=ck(n->l)+ck(n->r);free(n);return r;}
int main(){double t;long s=0;
 t=now();s+=fib(40);printf("fib %.3f\n",now()-t);
 t=now();for(int i=0;i<500000000;i++)s=leaf(s,i);printf("leaf %.3f\n",now()-t);
 t=now();{char*c=malloc(5000000);for(int k=0;k<60;k++){memset(c,1,5000000);for(long i=2;i*i<5000000;i++)if(c[i])for(long j=i*i;j<5000000;j+=i)c[j]=0;}for(int i=0;i<5000000;i++)s+=c[i];}printf("sieve %.3f\n",now()-t);
 t=now();{static double a[200][200],b[200][200],c[200][200];for(int i=0;i<200;i++)for(int j=0;j<200;j++)a[i][j]=i+j,b[i][j]=i-j;for(int q=0;q<100;q++)for(int i=0;i<200;i++)for(int j=0;j<200;j++){double x=0;for(int k=0;k<200;k++)x+=a[i][k]*b[k][j];c[i][j]=x;}s+=c[3][4];}printf("matmul %.3f\n",now()-t);
 t=now();{int n=1000000;int*v=malloc(4*n);unsigned x=1;for(int i=0;i<n;i++)v[i]=x=x*1103515245+12345;qsort(v,n,4,cmp);s+=v[5];}printf("qsort %.3f\n",now()-t);
 t=now();for(int i=0;i<150;i++)s+=ck(mk(16));printf("trees %.3f\n",now()-t);
 t=now();{uint64_t h=1469598103934665603ull;for(long i=0;i<600000000;i++){h^=i&255;h*=1099511628211ull;}s+=h;}printf("hash %.3f\n",now()-t);
 fprintf(stderr,"%ld\n",s);return 0;}
