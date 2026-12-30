#include <stdint.h>
#include <stddef.h>
#include <string.h>
typedef struct {int32_t x,y;} Pair;
typedef struct {uint8_t x;uint64_t y;} Mixed;
typedef struct {Pair pair;Mixed mixed;int32_t counter;Pair other;} State;
extern void swap(State*);
extern void ordered(State*);
extern void padded(State*);
int32_t exercise(void){
 State s;memset(&s,0xa5,sizeof(s));s.pair=(Pair){10,20};s.mixed.x=2;s.mixed.y=77;s.counter=0;
 Pair other=s.other;
 swap(&s);
 if(s.pair.x!=20||s.pair.y!=10||s.counter!=0||memcmp(&other,&s.other,sizeof(other)))return 1;
 ordered(&s);
 if(s.pair.x!=10||s.pair.y!=20||s.counter!=9||memcmp(&other,&s.other,sizeof(other)))return 2;
 padded(&s);
 if(s.mixed.x!=42||s.mixed.y!=1234567||s.counter!=9||memcmp(&other,&s.other,sizeof(other)))return 3;
 return 0;
}
