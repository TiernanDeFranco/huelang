/* Native test child only. No shell or external files involved. */
#ifdef _WIN32
#include <wchar.h>
#include <windows.h>
int wmain(int argc,wchar_t **argv) {
    if(argc!=7)return 11;
    const wchar_t *expected[]={L"",L"two words",L"literal\"quote",L"trailing\\",L"\\\"",L"\x2603"};
    for(int i=0;i<6;i++) if(wcscmp(argv[i+1],expected[i])) return 20+i;
    Sleep(60); return 37;
}
#else
#define _POSIX_C_SOURCE 200809L
#include <string.h>
#include <time.h>
int main(int argc,char **argv) {
    if(argc!=7)return 11;
    const char *expected[]={"","two words","literal\"quote","trailing\\","\\\"","\xe2\x98\x83"};
    for(int i=0;i<6;i++) if(strcmp(argv[i+1],expected[i])) return 20+i;
    struct timespec delay={0,60000000}; nanosleep(&delay,0); return 37;
}
#endif
