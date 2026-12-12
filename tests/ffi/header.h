struct Sample { char kind; long ticks; double score; };
int score(const int *items, unsigned long long count);
typedef int (*Callback)(int value);
