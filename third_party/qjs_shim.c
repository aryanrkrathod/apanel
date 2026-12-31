/* apanel glue between Rust (src/runtime.rs) and the vendored QuickJS engine.
 * This file is apanel code; everything inside third_party/quickjs/ is upstream. */
#include "quickjs.h"
#include <stdlib.h>
#include <string.h>

typedef char *(*apanel_host_fn)(void *userdata, const char *op, const char *arg_json);

typedef struct {
    JSRuntime *rt;
    JSContext *ctx;
    apanel_host_fn host_fn;
    void *userdata;
} QjsVm;

static char *dup_str(const char *s) {
    if (!s) return NULL;
    size_t n = strlen(s);
    char *out = (char *)malloc(n + 1);
    if (out) memcpy(out, s, n + 1);
    return out;
}

static char *extract_exception(JSContext *ctx) {
    JSValue exc = JS_GetException(ctx);
    const char *msg = JS_ToCString(ctx, exc);
    JSValue stack = JS_GetPropertyStr(ctx, exc, "stack");
    const char *st = JS_IsUndefined(stack) ? NULL : JS_ToCString(ctx, stack);
    size_t mlen = msg ? strlen(msg) : 0;
    size_t slen = st ? strlen(st) : 0;
    char *out = (char *)malloc(mlen + slen + 4);
    if (out) {
        if (msg) memcpy(out, msg, mlen);
        if (st && slen > 0) {
            out[mlen] = '\n';
            memcpy(out + mlen + 1, st, slen);
            out[mlen + 1 + slen] = '\0';
        } else {
            out[mlen] = '\0';
        }
    }
    if (msg) JS_FreeCString(ctx, msg);
    if (st) JS_FreeCString(ctx, st);
    JS_FreeValue(ctx, stack);
    JS_FreeValue(ctx, exc);
    return out ? out : dup_str("JS exception");
}

static JSValue js_host_bridge(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    (void)this_val;
    QjsVm *vm = (QjsVm *)JS_GetContextOpaque(ctx);
    if (!vm || !vm->host_fn || argc < 1) return JS_NULL;
    const char *op = JS_ToCString(ctx, argv[0]);
    const char *arg = (argc >= 2 && !JS_IsUndefined(argv[1]) && !JS_IsNull(argv[1]))
        ? JS_ToCString(ctx, argv[1])
        : NULL;
    char *res = vm->host_fn(vm->userdata, op ? op : "", arg ? arg : "null");
    if (op) JS_FreeCString(ctx, op);
    if (arg) JS_FreeCString(ctx, arg);
    if (!res) return JS_NULL;
    JSValue val = JS_ParseJSON(ctx, res, strlen(res), "<host>");
    free(res);
    if (JS_IsException(val)) {
        JS_FreeValue(ctx, val);
        return JS_NULL;
    }
    return val;
}

QjsVm *qjs_vm_new(apanel_host_fn host_fn, void *userdata) {
    JSRuntime *rt = JS_NewRuntime();
    if (!rt) return NULL;
    JS_SetMemoryLimit(rt, 32 * 1024 * 1024);
    JS_SetMaxStackSize(rt, 1024 * 1024);
    JSContext *ctx = JS_NewContext(rt);
    if (!ctx) {
        JS_FreeRuntime(rt);
        return NULL;
    }
    QjsVm *vm = (QjsVm *)calloc(1, sizeof(QjsVm));
    vm->rt = rt;
    vm->ctx = ctx;
    vm->host_fn = host_fn;
    vm->userdata = userdata;
    JS_SetContextOpaque(ctx, vm);

    JSValue global = JS_GetGlobalObject(ctx);
    JSValue fn = JS_NewCFunction(ctx, js_host_bridge, "__host", 2);
    JS_SetPropertyStr(ctx, global, "__host", fn);
    JS_FreeValue(ctx, global);
    return vm;
}

void qjs_vm_free(QjsVm *vm) {
    if (!vm) return;
    JS_FreeContext(vm->ctx);
    JS_FreeRuntime(vm->rt);
    free(vm);
}

static void drain_jobs(QjsVm *vm) {
    JSContext *ctx1 = NULL;
    while (JS_IsJobPending(vm->rt)) {
        int r = JS_ExecutePendingJob(vm->rt, &ctx1);
        if (r < 0) break;
    }
}

int qjs_eval(QjsVm *vm, const char *code, size_t len, const char *filename, char **out_err) {
    JSValue val = JS_Eval(vm->ctx, code, len, filename, JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException(val)) {
        if (out_err) *out_err = extract_exception(vm->ctx);
        JS_FreeValue(vm->ctx, val);
        return -1;
    }
    JS_FreeValue(vm->ctx, val);
    drain_jobs(vm);
    return 0;
}

int qjs_call_json(QjsVm *vm, const char *fn_name, const char *arg1_json, const char *arg2_json, char **out_str) {
    JSValue global = JS_GetGlobalObject(vm->ctx);
    JSValue fn = JS_GetPropertyStr(vm->ctx, global, fn_name);
    if (!JS_IsFunction(vm->ctx, fn)) {
        JS_FreeValue(vm->ctx, fn);
        JS_FreeValue(vm->ctx, global);
        if (out_str) *out_str = dup_str("global entry function missing");
        return -1;
    }

    JSValue args[2];
    int argc = 0;
    if (arg1_json) {
        args[argc++] = JS_ParseJSON(vm->ctx, arg1_json, strlen(arg1_json), "<arg1>");
    }
    if (arg2_json) {
        args[argc++] = JS_ParseJSON(vm->ctx, arg2_json, strlen(arg2_json), "<arg2>");
    }

    JSValue ret = JS_Call(vm->ctx, fn, global, argc, args);
    for (int i = 0; i < argc; i++) JS_FreeValue(vm->ctx, args[i]);
    JS_FreeValue(vm->ctx, fn);
    JS_FreeValue(vm->ctx, global);

    if (JS_IsException(ret)) {
        if (out_str) *out_str = extract_exception(vm->ctx);
        JS_FreeValue(vm->ctx, ret);
        return -1;
    }
    drain_jobs(vm);

    if (out_str) {
        if (JS_IsString(ret)) {
            const char *s = JS_ToCString(vm->ctx, ret);
            *out_str = dup_str(s ? s : "");
            if (s) JS_FreeCString(vm->ctx, s);
        } else if (JS_IsUndefined(ret) || JS_IsNull(ret)) {
            *out_str = dup_str("null");
        } else {
            JSValue js = JS_JSONStringify(vm->ctx, ret, JS_UNDEFINED, JS_UNDEFINED);
            const char *s = JS_ToCString(vm->ctx, js);
            *out_str = dup_str(s ? s : "null");
            if (s) JS_FreeCString(vm->ctx, s);
            JS_FreeValue(vm->ctx, js);
        }
    }
    JS_FreeValue(vm->ctx, ret);
    return 0;
}

void qjs_free_str(char *s) {
    free(s);
}

void qjs_free_bytes(uint8_t *buf) {
    free(buf);
}

int qjs_compile_bytecode(
    const char *code,
    size_t len,
    const char *filename,
    uint8_t **out_buf,
    size_t *out_len,
    char **out_err
) {
    JSRuntime *rt = JS_NewRuntime();
    if (!rt) {
        if (out_err) *out_err = dup_str("failed to create QuickJS runtime");
        return -1;
    }
    JSContext *ctx = JS_NewContext(rt);
    if (!ctx) {
        JS_FreeRuntime(rt);
        if (out_err) *out_err = dup_str("failed to create QuickJS context");
        return -1;
    }

    JSValue val = JS_Eval(ctx, code, len, filename, JS_EVAL_TYPE_GLOBAL | JS_EVAL_FLAG_COMPILE_ONLY);
    if (JS_IsException(val)) {
        if (out_err) *out_err = extract_exception(ctx);
        JS_FreeValue(ctx, val);
        JS_FreeContext(ctx);
        JS_FreeRuntime(rt);
        return -1;
    }

    size_t sz = 0;
    uint8_t *bc = JS_WriteObject(
        ctx,
        &sz,
        val,
        JS_WRITE_OBJ_BYTECODE | JS_WRITE_OBJ_STRIP_SOURCE
    );
    JS_FreeValue(ctx, val);
    if (!bc) {
        if (out_err) *out_err = extract_exception(ctx);
        JS_FreeContext(ctx);
        JS_FreeRuntime(rt);
        return -1;
    }

    uint8_t *copy = (uint8_t *)malloc(sz);
    if (!copy) {
        js_free(ctx, bc);
        JS_FreeContext(ctx);
        JS_FreeRuntime(rt);
        if (out_err) *out_err = dup_str("out of memory copying QuickJS bytecode");
        return -1;
    }
    memcpy(copy, bc, sz);
    js_free(ctx, bc);
    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);

    *out_buf = copy;
    *out_len = sz;
    return 0;
}

int qjs_eval_bytecode(QjsVm *vm, const uint8_t *buf, size_t len, char **out_err) {
    JSValue obj = JS_ReadObject(vm->ctx, buf, len, JS_READ_OBJ_BYTECODE);
    if (JS_IsException(obj)) {
        if (out_err) *out_err = extract_exception(vm->ctx);
        JS_FreeValue(vm->ctx, obj);
        return -1;
    }
    JSValue val = JS_EvalFunction(vm->ctx, obj);
    if (JS_IsException(val)) {
        if (out_err) *out_err = extract_exception(vm->ctx);
        JS_FreeValue(vm->ctx, val);
        return -1;
    }
    JS_FreeValue(vm->ctx, val);
    drain_jobs(vm);
    return 0;
}
