#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
int32_t verify(const uint8_t*p,uint32_t force,uint32_t direct_only){
 unsigned mismatches=0;
 for(unsigned y=0;y<32;y++)for(unsigned x=0;x<32;x++){
  uint8_t expected[]={0,0,0,255};
  if(x<20&&y<20)expected[0]=255;
  if(x>=8&&x<28&&y>=8&&y<20){expected[0]=0;expected[2]=255;}
  if(x>=12&&x<20&&y>=4&&y<24){expected[0]/=2;expected[1]=128;expected[2]/=2;}
  for(unsigned c=0;c<4;c++)if(abs(p[(y*32+x)*4+c]-expected[c])>1){
   if(mismatches<6)fprintf(stderr,"pixel %u,%u ch%u=%u expected=%u\n",x,y,c,p[(y*32+x)*4+c],expected[c]);mismatches++;}
 }
 printf("Canvas Metal force=%u direct_only=%u 1024 pixels 3 spans alpha/texture/first-vertex mismatches=%u\n",force,direct_only,mismatches);
 return mismatches!=0;
}
