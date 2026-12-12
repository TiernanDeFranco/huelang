#include "widget.h"

#include <stdlib.h>

struct Widget {
    int32_t value;
};

Widget *widget_create(int32_t value) {
    if (value < 0) {
        return NULL;
    }
    Widget *widget = malloc(sizeof(*widget));
    if (widget != NULL) {
        widget->value = value;
    }
    return widget;
}

Widget *widget_clone(const Widget *widget) {
    return widget_create(widget->value);
}

int32_t widget_read(const Widget *widget) {
    return widget->value;
}

int32_t widget_equal(const Widget *left, const Widget *right) {
    return left->value == right->value;
}

void widget_close(Widget *widget) {
    free(widget);
}
