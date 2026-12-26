//! Calls to Goose's runtime, which here is `gosling::__rt`'s.

use proc_macro2::TokenStream;
use quote::quote;

/// What of the runtime the C of a program calls by name, besides threads and queues. There is more in
/// `__rt`, which those come down to.
const NAMES: &str = "gs_abort gs_abort_msg gs_asfail_f gs_asfail_i gs_asfail_u gs_chunk gs_chunk_at gs_chunk_bounds \
    gs_divfail gs_divovf gs_exit gs_f64_digits gs_fmt_bool gs_fmt_f32 gs_fmt_f64 gs_fmt_i64 gs_fmt_quoted gs_fmt_u64 \
    gs_idxfail gs_os_append_file gs_os_arg gs_os_arg_count gs_os_clock_ns gs_os_file_exists gs_os_flush_stdout \
    gs_os_getenv gs_os_is_dir gs_os_list_dir gs_os_make_dir gs_os_random_bytes gs_os_random_u64 gs_os_read_file \
    gs_os_read_file_range gs_os_read_line gs_os_read_stdin gs_os_read_stdin_max gs_os_remove_dir gs_os_remove_file \
    gs_os_rename_file gs_os_resource_dir gs_os_sleep_ms gs_os_time_ns gs_os_write_file gs_os_write_file_atomic \
    gs_os_write_stderr gs_os_write_stdout gs_out_bytes gs_ovf gs_ovf_neg gs_panic gs_par_chunks gs_raise_main_stack \
    gs_scan_any gs_scan_pair gs_slice_pool_free gs_slice_pool_place gs_slice_pool_regrow gs_slice_pool_trim \
    gs_spans_alloc gs_spans_free gs_spans_regrow gs_stack_overflow";

/// What stands in for the function `f` of the runtime. None if it is not one.
pub(crate) fn body(f: &syn::ForeignItemFn, threaded: bool) -> Option<TokenStream> {
    let name = f.sig.ident.to_string();
    let params: Vec<_> = f
        .sig
        .inputs
        .iter()
        .filter_map(|a| match a {
            syn::FnArg::Typed(t) => match (&*t.pat, &*t.ty) {
                (syn::Pat::Ident(i), ty) => Some((&i.ident, ty)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let p: Vec<_> = params.iter().map(|p| p.0).collect();
    if name.starts_with("gs_rt_start") {
        let [_, _, reserve, gap, budget, main, worker, _] = p[..] else { return None };
        let tell = if threaded { quote!(__rt::threads::configure(*__program(), &*__regions());) } else { quote!() };
        return Some(quote! {
            (*__regions()).configure(#reserve as _, #gap as _, #budget as _, #main as _, #worker as _);
            #tell
        });
    }
    Some(match (name.as_str(), &p[..]) {
        ("gs_reserve_region", [stack]) => quote!((*__regions()).reserve(#stack as _)),
        ("gs_trim_memory", []) => quote!((*__regions()).trim()),
        ("gs_hardware_threads", []) => quote!((*__regions()).hardware_threads() as _),
        ("gs_stack_stats", [n]) => quote!((*__regions()).stats(#n as _)),
        ("gs_free_msg", [m]) => quote!(__rt::threads::free_msg(#m as _)),
        _ if NAMES.split_whitespace().any(|n| n == name) => {
            let args = params.iter().map(|(p, t)| match t {
                syn::Type::Path(t) if t.path.get_ident().is_some_and(|i| i.to_string().starts_with("sl_")) => {
                    quote!(#p.data as _, #p.len as _)
                }
                syn::Type::Path(t) if t.path.is_ident("gs_rref") => quote!(__rt::Builder::new(#p.hdr as _, #p.stk as _)),
                _ => quote!(#p as _),
            });
            let id = &f.sig.ident;
            let call = quote!(__rt::#id(#(#args),*));
            match &f.sig.output {
                syn::ReturnType::Type(_, t) if !matches!(**t, syn::Type::Never(_)) => quote!(#call as _),
                _ => call,
            }
        }
        _ => return None,
    })
}
