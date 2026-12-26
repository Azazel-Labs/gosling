/* What Goose's compiler asks of TinyCC, which it runs programs with. gosling only has it write C. */
#pragma once
#ifdef __cplusplus
extern "C" {
#endif
typedef struct TCCState TCCState;
typedef struct TCCBt TCCBt;
typedef void TCCErrorFunc(void *opaque, const char *msg);
typedef int TCCBtFunc(void *udata, void *pc, const char *file, int line, const char *func, const char *msg);
#define TCC_OUTPUT_MEMORY 1
TCCState *tcc_new(void);
void tcc_delete(TCCState *s);
void tcc_set_lib_path(TCCState *s, const char *path);
void tcc_set_error_func(TCCState *s, void *opaque, TCCErrorFunc *f);
int tcc_set_options(TCCState *s, const char *str);
int tcc_add_sysinclude_path(TCCState *s, const char *path);
int tcc_compile_string(TCCState *s, const char *buf);
int tcc_set_output_type(TCCState *s, int type);
int tcc_add_file(TCCState *s, const char *name);
int tcc_add_symbol(TCCState *s, const char *name, const void *val);
int tcc_relocate(TCCState *s);
void *tcc_get_symbol(TCCState *s, const char *name);
void tcc_set_backtrace_func(TCCState *s, void *userdata, TCCBtFunc *f);
#ifdef __cplusplus
}
#endif
