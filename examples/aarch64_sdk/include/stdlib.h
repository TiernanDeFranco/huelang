#pragma once
#include <stddef.h>
_Noreturn void abort(void);
void *malloc(size_t);
void *calloc(size_t,size_t);
void *realloc(void*,size_t);
void free(void*);
