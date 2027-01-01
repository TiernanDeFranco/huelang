#include <stdint.h>
#include <stdio.h>
#include <math.h>
#include <string.h>
struct Metrics{float width,height;};
static uint8_t previous[4096];
int32_t verify(const uint8_t*p,const struct Metrics*m,uint32_t force,uint32_t clip){
 if(clip){
  unsigned ink=0,hidden=0,mismatch=0;
  for(unsigned y=0;y<32;y++)for(unsigned x=0;x<32;x++){
   unsigned k=(y*32+x)*4;uint8_t blank[]={0,0,0,255};
   const uint8_t*expected=x>=9&&x<18&&y>=4&&y<24?previous+k:blank;
   if(p[k])ink++;
   if(previous[k]&&!p[k])hidden++;
   for(unsigned c=0;c<4;c++)if(p[k+c]!=expected[c])mismatch++;
  }
  printf("native font clip force=%u ink=%u hidden=%u mismatches=%u\n",force,ink,hidden,mismatch);
  return !ink||!hidden||mismatch;
 }
 if(force==0)memcpy(previous,p,sizeof previous);
 else if(memcmp(previous,p,sizeof previous))return 1;
 unsigned ink=0,partial=0,other=0,lo_x=32,hi_x=0,lo_y=32,hi_y=0;
 for(unsigned y=0;y<32;y++)for(unsigned x=0;x<32;x++){
  const uint8_t*c=p+(y*32+x)*4;
  if(c[1]||c[2]||c[3]!=255)other++;
  if(!c[0])continue;
  ink++;if(c[0]<255)partial++;if(x<lo_x)lo_x=x;if(x>hi_x)hi_x=x;if(y<lo_y)lo_y=y;if(y>hi_y)hi_y=y;
 }
 printf("native font force=%u %s %.3fx%.3f ink=%u antialias=%u bounding=%u,%u..%u,%u bad=%u\n",force,"Lé",m->width,m->height,ink,partial,lo_x,lo_y,hi_x,hi_y,other);
 if(ink<40||partial<20||other||lo_x<4||hi_x>4+m->width+2||lo_y<4||hi_y>4+m->height+2||m->width<12||m->height<15)return 1;
 return 0;
}
