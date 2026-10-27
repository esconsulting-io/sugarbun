#include <stdio.h>
#include <string.h>

#include "sugarbun.h"

int main(void) {
    printf("abi %u\n", sugarbun_abi_version());
    /* Default grants (none) and limits; the worker is $SUGARBUN_CLI. */
    sugarbun_engine *engine = sugarbun_engine_new(NULL, NULL);
    if (!engine) {
        fprintf(stderr, "engine: %s\n", sugarbun_last_error());
        return 1;
    }
    char *json = NULL, *err = NULL;
    if (sugarbun_eval(engine, "6 * 7", &json, &err) != SUGARBUN_OK) {
        fprintf(stderr, "eval: %s\n", err);
        return 1;
    }
    printf("%s\n", json);
    sugarbun_string_free(json);
    int rc = sugarbun_eval(engine, "throw new Error('x')", &json, &err);
    printf("err %d\n", rc);
    sugarbun_string_free(err);
    sugarbun_engine_free(engine);
    return 0;
}
