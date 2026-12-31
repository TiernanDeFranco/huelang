#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <stdio.h>
void *hue_fs_open(const char *,int32_t,int32_t *);
uint64_t hue_fs_read_all_into(void *,uint8_t *,uint64_t,int32_t *);
void hue_fs_close(void *);
int main(void) {
 size_t n=1048577;
 uint8_t *b=malloc(n+2); if(!b)return 1;
 b[0]=91; b[n+1]=92;
 int32_t s=-1; void *f=hue_fs_open("largé.bin",0,&s);
 if(!f||s)return 2;
 uint64_t got=hue_fs_read_all_into(f,b+1,n,&s);hue_fs_close(f);
 if(got!=n||s||b[0]!=91||b[n+1]!=92||b[n]!=123)return 3;
 for(size_t i=0;i<n-1;i++)if(b[i+1]!=(uint8_t)i)return 4;
 f=hue_fs_open("largé.bin",0,&s);if(!f||s)return 5;
 got=hue_fs_read_all_into(f,b+1,n-1,&s);hue_fs_close(f);
 if(got!=n-1||s!=6||b[0]!=91||b[n+1]!=92||b[n]!=123)return 6;
 free(b); return 0;
}
