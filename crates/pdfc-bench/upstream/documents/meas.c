// meas RUNS OUTFILE CMD... : runs CMD RUNS times (stdout to OUTFILE, stderr to OUTFILE.err), prints "ns maxrss_kb status cpu_us" per run
#define _GNU_SOURCE
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <unistd.h>
#include <fcntl.h>
#include <time.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/resource.h>
int main(int c,char**v){int n=atoi(v[1]);char e[4096];snprintf(e,4096,"%s.err",v[2]);
 for(int i=0;i<n;i++){struct timespec a,b;struct rusage u;int s;
  clock_gettime(CLOCK_MONOTONIC,&a);pid_t p=vfork();
  if(!p){int o=open(v[2],O_WRONLY|O_CREAT|O_TRUNC,0644);dup2(o,1);o=open(strcmp(v[2],"/dev/null")?e:"/dev/null",O_WRONLY|O_CREAT|O_TRUNC,0644);dup2(o,2);execv(v[3],v+3);_exit(127);}
  wait4(p,&s,0,&u);clock_gettime(CLOCK_MONOTONIC,&b);
  printf("%lld %ld %d %ld\n",(b.tv_sec-a.tv_sec)*1000000000LL+b.tv_nsec-a.tv_nsec,u.ru_maxrss,WIFEXITED(s)?WEXITSTATUS(s):-WTERMSIG(s),(u.ru_utime.tv_sec+u.ru_stime.tv_sec)*1000000L+u.ru_utime.tv_usec+u.ru_stime.tv_usec);}
 return 0;}
