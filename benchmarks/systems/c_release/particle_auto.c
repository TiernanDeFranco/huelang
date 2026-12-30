#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
#define N 4096
#define STEPS 16000
typedef struct { float x[N],speed[N],a[N],b[N],c[N],d[N],e[N],f[N]; } Frame;
typedef struct { float x,speed,a,b,c,d,e,f; } Particle;
typedef struct { Particle values[N]; } Rows;
_Static_assert(sizeof(Frame)==sizeof(Rows),"equal bytes");
extern int32_t hue_update(Frame *);
static int32_t c_soa(Frame *p) {
    for(size_t i=0;i<N;i++) p->x[i]+=p->speed[i];
    return 0;
}
static int32_t c_aos(Rows *p) {
    for(size_t i=0;i<N;i++) p->values[i].x+=p->values[i].speed;
    return 0;
}
typedef int32_t (*ColumnStep)(Frame *);
typedef int32_t (*RowStep)(Rows *);
static Frame columns[2];
static Rows rows;
static void setup(void) {
    for(size_t i=0;i<N;i++) {
        Particle p={(float)(i%127),(float)(i%17+1)*0.125f,1,2,3,4,5,6};
        for(int a=0;a<2;a++) {
            columns[a].x[i]=p.x; columns[a].speed[i]=p.speed;
            columns[a].a[i]=p.a; columns[a].b[i]=p.b; columns[a].c[i]=p.c;
            columns[a].d[i]=p.d; columns[a].e[i]=p.e; columns[a].f[i]=p.f;
        }
        rows.values[i]=p;
    }
}
static double column_time(ColumnStep volatile fn, Frame *p, double hz) {
    LARGE_INTEGER a,b; QueryPerformanceCounter(&a);
    for(int i=0;i<STEPS;i++) if(fn(p)) return -1;
    QueryPerformanceCounter(&b); return (b.QuadPart-a.QuadPart)*1e9/(hz*STEPS);
}
static double row_time(RowStep volatile fn, Rows *p, double hz) {
    LARGE_INTEGER a,b; QueryPerformanceCounter(&a);
    for(int i=0;i<STEPS;i++) if(fn(p)) return -1;
    QueryPerformanceCounter(&b); return (b.QuadPart-a.QuadPart)*1e9/(hz*STEPS);
}
static int equal(void) {
    if(memcmp(columns,columns+1,sizeof(Frame))) return 0;
    for(size_t i=0;i<N;i++) {
        const Particle p=rows.values[i];
        if(p.x!=(float)(i%127)+(float)(i%17+1)*0.125f*STEPS ||
           p.x!=columns[0].x[i]||p.speed!=columns[0].speed[i]||
           p.a!=columns[0].a[i]||p.b!=columns[0].b[i]||
           p.c!=columns[0].c[i]||p.d!=columns[0].d[i]||
           p.e!=columns[0].e[i]||p.f!=columns[0].f[i]) return 0;
    }
    return 1;
}
int32_t compare_particles(void) {
    LARGE_INTEGER freq; QueryPerformanceFrequency(&freq);
    puts("sample,hue_soa_ns,c_soa_ns,c_aos_ns");
    for(int s=-1;s<9;s++) {
        setup(); double ns[3];
        for(int k=0;k<3;k++) {
            int arm=(s+1+k)%3;
            if(arm==0) ns[0]=column_time(hue_update,&columns[0],(double)freq.QuadPart);
            else if(arm==1) ns[1]=column_time(c_soa,&columns[1],(double)freq.QuadPart);
            else ns[2]=row_time(c_aos,&rows,(double)freq.QuadPart);
        }
        if(!equal()||ns[0]<=0||ns[1]<=0||ns[2]<=0) return 21;
        if(s>=0) printf("%d,%.3f,%.3f,%.3f\n",s,ns[0],ns[1],ns[2]);
    }
    return 0;
}
