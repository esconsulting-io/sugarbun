/* Native check for libsugarbun.so on Android.
 *
 * Default: a hello-world eval, a promise eval, a default-export run, and
 * one toolkit export, all through the C ABI.
 *
 * --heap: a separate process. Sets an 8 MiB JSC_gcMaxHeapSize and tries to
 * allocate a few hundred thousand objects. Prints the JSON result, or
 * dies if JavaScriptCore aborts. See docs/android.md.
 */
#include "sugarbun.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void die(const char *what, int rc, char *err) {
    const char *msg = err;
    if (msg == NULL) {
        msg = sugarbun_last_error();
    }
    fprintf(stderr, "FAIL %s (%d): %s\n", what, rc, msg != NULL ? msg : "(no message)");
    sugarbun_string_free(err);
    exit(1);
}

static void check(const char *what, int rc, char *err) {
    if (rc != SUGARBUN_OK) {
        die(what, rc, err);
    }
    sugarbun_string_free(err);
}

static char *eval_ok(sugarbun_engine *engine, const char *source) {
    char *json = NULL;
    char *err = NULL;
    int rc = sugarbun_eval(engine, source, &json, &err);
    check("eval", rc, err);
    if (json == NULL) {
        fprintf(stderr, "FAIL eval: json_out is NULL\n");
        exit(1);
    }
    return json;
}

static void expect(const char *what, const char *got, const char *want) {
    if (strcmp(got, want) != 0) {
        fprintf(stderr, "FAIL %s: got %s, want %s\n", what, got, want);
        exit(1);
    }
    printf("ok %s %s\n", what, got);
}

static void write_file(const char *path, const char *body) {
    FILE *f = fopen(path, "w");
    if (f == NULL) {
        perror(path);
        exit(1);
    }
    if (fputs(body, f) < 0) {
        perror(path);
        exit(1);
    }
    fclose(f);
}

static sugarbun_engine *new_engine(uint64_t memory_mb, uint64_t timeout_ms) {
    sugarbun_config cfg;
    sugarbun_limits lim;
    memset(&cfg, 0, sizeof(cfg));
    memset(&lim, 0, sizeof(lim));
    cfg.version = SUGARBUN_ABI_VERSION;
    lim.version = SUGARBUN_ABI_VERSION;
    lim.memory_mb = memory_mb;
    lim.timeout_ms = timeout_ms;
    sugarbun_engine *engine = sugarbun_engine_new(&cfg, &lim);
    if (engine == NULL) {
        fprintf(stderr, "FAIL engine_new: %s\n", sugarbun_last_error());
        exit(1);
    }
    return engine;
}

static int heap_probe(void) {
    sugarbun_engine *engine = new_engine(8, 60000);
    /* Objects, not a typed array: ArrayBuffer storage can sit outside the
     * collector's heap. The result names the length so the array stays live.
     * On jsc-android 2026004.0.1 this still returns allocated 200000: the
     * option is recorded and not enforced. See docs/android.md. */
    const char *src =
        "var a = []; var n = 0;"
        "try {"
        "  while (n < 200000) { a.push({i: n, s: 'abcdefghij'}); n++; }"
        "  globalThis.keep = a;"
        "  'allocated ' + n + ' len ' + a.length;"
        "} catch (e) {"
        "  'stopped at ' + n + ': ' + String(e && e.name || e);"
        "}";
    char *json = eval_ok(engine, src);
    printf("heap %s\n", json);
    sugarbun_string_free(json);
    sugarbun_engine_free(engine);
    return 0;
}

static int hello(void) {
    const char *dir = getenv("SUGARBUN_HARNESS_DIR");
    char tool_path[512];
    char run_path[512];
    sugarbun_engine *engine;
    char *json;
    char *err = NULL;
    sugarbun_config cfg;
    sugarbun_limits lim;
    int rc;

    if (dir == NULL || dir[0] == '\0') {
        dir = ".";
    }
    if (snprintf(tool_path, sizeof(tool_path), "%s/hello-tool.js", dir) >= (int)sizeof(tool_path) ||
        snprintf(run_path, sizeof(run_path), "%s/hello-run.js", dir) >= (int)sizeof(run_path)) {
        fprintf(stderr, "FAIL path too long\n");
        return 1;
    }

    engine = new_engine(64, 15000);
    json = eval_ok(engine, "'hello from sugarbun'");
    expect("eval", json, "\"hello from sugarbun\"");
    sugarbun_string_free(json);

    json = eval_ok(engine, "Promise.resolve('hello from sugarbun')");
    expect("promise", json, "\"hello from sugarbun\"");
    sugarbun_string_free(json);
    sugarbun_engine_free(engine);

    write_file(run_path, "export default function () {\n  return \"hello from sugarbun\";\n}\n");
    write_file(tool_path, "export function hello() {\n  return \"hello from sugarbun\";\n}\n");

    memset(&cfg, 0, sizeof(cfg));
    memset(&lim, 0, sizeof(lim));
    cfg.version = SUGARBUN_ABI_VERSION;
    lim.version = SUGARBUN_ABI_VERSION;
    lim.memory_mb = 64;
    lim.timeout_ms = 20000;

    json = NULL;
    rc = sugarbun_run(run_path, &cfg, &lim, NULL, &json, &err);
    check("run", rc, err);
    if (json == NULL) {
        fprintf(stderr, "FAIL run: json_out is NULL\n");
        return 1;
    }
    expect("run", json, "\"hello from sugarbun\"");
    sugarbun_string_free(json);

    json = NULL;
    err = NULL;
    rc = sugarbun_run_export(tool_path, "hello", &cfg, &lim, NULL, "{}", &json, &err);
    check("run_export", rc, err);
    if (json == NULL) {
        fprintf(stderr, "FAIL run_export: json_out is NULL\n");
        return 1;
    }
    expect("run_export", json, "\"hello from sugarbun\"");
    sugarbun_string_free(json);
    return 0;
}

int main(int argc, char **argv) {
    printf("abi %u\n", sugarbun_abi_version());
    printf("version %s\n", sugarbun_version());
    printf("memory_limit %s\n", sugarbun_memory_limit());
    printf("jsc_heap_symbols %s\n", sugarbun_jsc_heap_symbols());
    if (argc > 1 && strcmp(argv[1], "--heap") == 0) {
        return heap_probe();
    }
    return hello();
}
