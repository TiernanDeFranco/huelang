/* Independent C boundary oracle using the production provider's exact PID.
 * This private test includes the implementation; no PID escapes to Hue. */
#include "native.c"
#include <stdio.h>
#include <signal.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"process line %d: %s\n",__LINE__,#x);return 1;}}while(0)
int main(void){
    int32_t status=99;ExitStatus exit={99,99};int result=0;
    const uint8_t slow[]="slow",signaled[]="signal";
    for(unsigned i=0;i<20;++i){
        Child*c=hue_process_spawn("./capture-helper.exe",slow,sizeof(slow),&status);CHECK(c&&status==OK);
        pid_t pid=c->pid;
        if(i%2){CHECK(hue_process_wait(c,&exit)==OK&&exit.kind==EXITED&&exit.code==37);CHECK(hue_process_poll(c,&exit)==OK&&exit.code==37);}
        hue_process_close(c);errno=0;CHECK(waitpid(pid,&result,WNOHANG)==-1&&errno==ECHILD);
        c=hue_process_spawn("./capture-helper.exe",signaled,sizeof(signaled),&status);CHECK(c&&status==OK);pid=c->pid;
        CHECK(hue_process_wait(c,&exit)==OK&&exit.kind==SIGNALED&&exit.code==SIGTERM);
        hue_process_close(c);errno=0;CHECK(waitpid(pid,&result,WNOHANG)==-1&&errno==ECHILD);
    }
    // Capture with descriptors 0,1,2 closed forces high_fd relocation. Copy
    // exact bytes to live data and restore stderr only for diagnostics.
    int report=dup(STDERR_FILENO);CHECK(report>=3);close(0);close(1);close(2);
    uint8_t output[8]={99,99,99,99,99,99,99,99};const uint8_t large[]="large";
    uint64_t n=hue_process_capture("./capture-helper.exe",large,sizeof(large),output,3,&exit,&status);
    int restored=dup2(report,STDERR_FILENO);close(report);if(restored!=STDERR_FILENO)return 2;
    CHECK(n==3&&status==OUTPUT_LIMIT&&exit.kind==EXITED&&exit.code==37&&output[0]==65&&output[1]==0&&output[2]==255&&output[3]==99&&output[7]==99);
    fprintf(stderr,"PASS 40 native children reaped, normal/signaled cached status, closed standard descriptors and exact truncated capture\n");return 0;
}
