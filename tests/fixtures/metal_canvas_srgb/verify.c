#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <math.h>
static double enc(double v){return v<=0.0031308?12.92*v:1.055*pow(v,1.0/2.4)-0.055;}
static double dec(double v){return v<=0.04045?v/12.92:pow((v+0.055)/1.055,2.4);}
int32_t verify(const uint8_t*p,const uint8_t*linear,uint32_t force,uint32_t direct_only){
 unsigned mismatches=0,sample_mismatches=0;
 for(unsigned y=0;y<32;y++)for(unsigned x=0;x<32;x++){
  double expected[]={0.1,0.2,0.3,0.4};
  /* Prior attachment writes quantize to their sRGB and linear alpha storage
     before the later blend reads them. */
  if(x<20&&y<20){expected[0]=.7;expected[1]=.1;expected[2]=.2;expected[3]=1;}
  if(x>=8&&x<28&&y>=8&&y<20){expected[0]=0;expected[1]=0;expected[2]=1;expected[3]=1;}
  if(x>=12&&x<20&&y>=4&&y<24){
   const double source[]={.2,.8,.3};
   for(unsigned c=0;c<3;c++)expected[c]=(dec(round(255*enc(expected[c]))/255)+source[c])*.5;
   expected[3]=.5+.5*round(expected[3]*255)/255;
  }
  const uint8_t *row=p+(y*32+x)*4,*q=linear+(y*32+x)*4;
  for(unsigned c=0;c<4;c++){
   int value=round(255*(c<3?enc(expected[c]):expected[c]));
   if(abs(row[c]-value)>1){if(mismatches<8)fprintf(stderr,"sRGB %u,%u ch%u=%u expected=%d\n",x,y,c,row[c],value);mismatches++;}
   int sampled=round(255*(c<3?dec(row[c]/255.)*row[3]/255.:row[3]/255.));
   if(abs(q[c]-sampled)>1){if(sample_mismatches<8)fprintf(stderr,"sample %u,%u ch%u=%u expected=%d\n",x,y,c,q[c],sampled);sample_mismatches++;}
  }
 }
 printf("sRGB canvas Metal force=%u direct_only=%u 1024 encoded + 1024 decoded pixels, blend/readback mismatches=%u sample mismatches=%u\n",force,direct_only,mismatches,sample_mismatches);
 return mismatches||sample_mismatches;
}
