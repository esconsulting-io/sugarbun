#include "sugarbun.h"
#include <stdio.h>
int main(void) {
    if (sugarbun_abi_version() != SUGARBUN_ABI_VERSION) return 1;
    sugarbun_config config = {0};
    sugarbun_limits limits = {0};
    config.version = limits.version = SUGARBUN_ABI_VERSION;
    sugarbun_engine *engine = sugarbun_engine_new(&config, &limits);
    if (!engine) { fprintf(stderr, "%s\n", sugarbun_last_error()); return 1; }
    char *value = NULL, *error = NULL;
    int status = sugarbun_eval(engine, "1 + 1", &value, &error);
    if (status == SUGARBUN_OK) puts(value);
    else fprintf(stderr, "%s\n", error ? error : "evaluation failed");
    sugarbun_string_free(value);
    sugarbun_string_free(error);
    sugarbun_engine_free(engine);
    return status == SUGARBUN_OK ? 0 : 1;
}
