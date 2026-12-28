#include <stdio.h>
#include <immintrin.h>
int main(){printf("avx2 %d\n",__builtin_cpu_supports("avx2"));if(__builtin_cpu_supports("avx2")){__attribute__((target("avx2,fma"))) void f(){__m256d a=_mm256_set1_pd(3);double d[4];_mm256_storeu_pd(d,_mm256_fmadd_pd(a,a,a));printf("%g\n",d[3]);}f();}}
