// Goose's compiler can also run a program, by way of TinyCC, and compile shaders. gosling does
// neither, so that code is left out and this is in its place.
#include "libtcc.h"
#include "../goose/src/jit_runtime.h"
#include "../goose/src/shaderc.h"
#include <stdio.h>
#include <stdlib.h>
#ifdef __linux__
#include <sys/resource.h>
#endif

[[noreturn]] static void none() {
    fputs("this goose is gosling's own, which only compiles to C\n", stderr);
    exit(1);
}

extern "C" {
TCCState *tcc_new(void) { none(); }
void tcc_delete(TCCState *) {}
void tcc_set_lib_path(TCCState *, const char *) {}
void tcc_set_error_func(TCCState *, void *, TCCErrorFunc *) {}
int tcc_set_options(TCCState *, const char *) { return -1; }
int tcc_add_sysinclude_path(TCCState *, const char *) { return -1; }
int tcc_compile_string(TCCState *, const char *) { return -1; }
int tcc_set_output_type(TCCState *, int) { return -1; }
int tcc_add_file(TCCState *, const char *) { return -1; }
int tcc_add_symbol(TCCState *, const char *, const void *) { return -1; }
int tcc_relocate(TCCState *) { return -1; }
void *tcc_get_symbol(TCCState *, const char *) { return nullptr; }
void tcc_set_backtrace_func(TCCState *, void *, TCCBtFunc *) {}
const GooseJitSymbol *goose_jit_symbols(void) {
    static const GooseJitSymbol end = {nullptr, nullptr};
    return &end;
}
int goose_jit_run(int (*)(int, char **), void (*)(void), int, char **, const char *, void *) { none(); }
// The compiler recurses over what it reads, unoptimised as it is built here.
void gs_raise_main_stack(void) {
#ifdef __linux__
    struct rlimit r;
    const rlim_t want = (rlim_t)64 << 20;
    if (getrlimit(RLIMIT_STACK, &r) || r.rlim_cur == RLIM_INFINITY || r.rlim_cur >= want) return;
    r.rlim_cur = r.rlim_max == RLIM_INFINITY || r.rlim_max > want ? want : r.rlim_max;
    (void)setrlimit(RLIMIT_STACK, &r);
#endif
}
gs_shaderc_result gs_shaderc_compile(const char *, const char *, int) { none(); }
void gs_shaderc_free(gs_shaderc_result *) {}
}
