#include "hue_typeface_data.h"
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include "hue_coretext.h"
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
int main(int argc,char**argv){
 CHECK(argc==2);FILE*f=fopen(argv[1],"rb");CHECK(f);CHECK(!fseek(f,0,SEEK_END));long n=ftell(f);CHECK(n>0&&n<64*1024*1024);rewind(f);
 uint8_t*bytes=malloc(n);CHECK(bytes&&fread(bytes,1,n,f)==(size_t)n);fclose(f);
 hue_raster_face_t face={0};
 CHECK(hue_raster_open(&face,bytes,5,32)==RHI_ERROR_INVALID_ARGUMENT);hue_raster_close(&face);
 uint8_t bad_directory[28]={0,1,0,0,0,1};bad_directory[20]=255;bad_directory[21]=255;bad_directory[22]=255;bad_directory[23]=255;bad_directory[27]=1;
 CHECK(hue_raster_open(&face,bad_directory,sizeof bad_directory,32)==RHI_ERROR_INVALID_ARGUMENT);hue_raster_close(&face);
 CHECK(hue_raster_open(&face,bytes,n,129)==RHI_ERROR_INVALID_ARGUMENT);hue_raster_close(&face);
 CHECK(hue_raster_open(&face,bytes,n,32)==RHI_OK);
 memset(bytes,0,n);free(bytes);
 CHECK(face.ascent>0&&face.line_height>face.ascent);
 hue_raster_glyph_t g;CHECK(hue_raster_glyph(&face,'L',&g)==RHI_OK&&g.width&&g.height&&g.index);
 CGPathRef path=CTFontCreatePathForGlyph(face.font,g.index,NULL);CHECK(path);
 unsigned matches=0,wrong=0,mirrored=0,ink=0;
 for(uint32_t y=0;y<g.height;y++)for(uint32_t x=0;x<g.width;x++){
    bool in=CGPathContainsPoint(path,NULL,CGPointMake(g.left+x+.5,-g.top-y-.5),false);
    bool in_flip=CGPathContainsPoint(path,NULL,CGPointMake(g.left+x+.5,-g.top-(g.height-1-y)-.5),false);
    bool covered=g.coverage[y*g.width+x]>=128;
    if(covered)ink++;
    if(in==covered)matches++;else wrong++;
    if(in_flip==covered)mirrored++;
 }
 printf("L orientation pixel centers: %u matches, %u misses, vertical flip matches %u, %u covered\n",matches,wrong,mirrored,ink);
 CHECK(matches>mirrored&&wrong<g.width*g.height/10&&ink>0);
 CGPathRelease(path);
 uint16_t indices[2];CHECK(hue_raster_glyph(&face,'A',&g)==RHI_OK&&g.index);indices[0]=g.index;
 CHECK(hue_raster_glyph(&face,'V',&g)==RHI_OK&&g.index);indices[1]=g.index;
 float pairs[4]={0};CHECK(hue_raster_kerning(&face,indices,2,pairs)==RHI_OK);
 printf("native metrics ascent %.3f line %.3f A/V kern %.4f\n",face.ascent,face.line_height,pairs[1]);
 CHECK(pairs[1]<0);
 CHECK(hue_raster_glyph(&face,0xe9,&g)==RHI_OK&&g.index&&g.width&&g.height);
 CHECK(hue_raster_glyph(&face,0x10ffff,&g)==RHI_OK&&!g.index);
 CHECK(hue_raster_glyph(&face,' ',&g)==RHI_OK&&g.advance>0&&!g.width);
 hue_raster_close(&face);
 puts("PASS copied input ownership, native CoreText metrics/UTF8 glyphs, exact top-left grayscale orientation and legacy kerning");return 0;
}
