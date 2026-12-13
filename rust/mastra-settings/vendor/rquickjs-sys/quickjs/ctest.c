#include "quickjs.h"

int main(void)
{
    JSRuntime *rt = JS_NewRuntime();
    JSContext *ctx = JS_NewContext(rt);
    JS_FreeValue(ctx, JS_NAN);
    JS_FreeValue(ctx, JS_UNDEFINED);
    JS_FreeValue(ctx, JS_NewFloat64(ctx, 42));
    JS_FreeValue(ctx, JS_MKPTR(JS_TAG_UNINITIALIZED, 0));
    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);
    return 0;
}
