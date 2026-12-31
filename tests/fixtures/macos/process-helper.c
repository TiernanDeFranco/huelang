#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#include <signal.h>
#include <string.h>
#include <time.h>

int main(int argc,char**argv){
    if(argc==2&&!strcmp(argv[1],"signal")){
        // Only this controlled child receives a signal, never its parent.
        raise(SIGTERM);return 85;
    }
    if(argc==2&&!strcmp(argv[1],"slow")){
        struct timespec delay={0,40000000};nanosleep(&delay,0);return 37;
    }
    if(getchar()!=EOF)return 81;
    if(argc==1)return 37;
    unsigned char first[]={65,0,255};
    if(fwrite(first,1,3,stdout)!=3||fflush(stdout))return 82;
    if(fwrite("BC",1,2,stderr)!=2||fflush(stderr))return 83;
    if(!strcmp(argv[1],"large")){
        unsigned char block[4096]={0};
        for(int i=0;i<256;i++)if(fwrite(block,1,sizeof(block),stdout)!=sizeof(block))return 84;
    }
    return 37;
}
