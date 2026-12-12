#ifndef HUE_EXAMPLE_WIDGET_H
#define HUE_EXAMPLE_WIDGET_H

#include <stdint.h>

typedef struct Widget Widget;

Widget *widget_create(int32_t value);
Widget *widget_clone(const Widget *widget);
int32_t widget_read(const Widget *widget);
int32_t widget_equal(const Widget *left, const Widget *right);
void widget_close(Widget *widget);

#endif
