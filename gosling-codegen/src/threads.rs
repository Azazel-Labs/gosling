//! The runtime functions of Goose's that `gosling::__rt::threads` takes over.

use proc_macro2::TokenStream;
use quote::quote;

/// The body that calls ours, for the C function `f` declares.
pub(crate) fn body(f: &syn::ForeignItemFn) -> Option<TokenStream> {
    let name = f.sig.ident.to_string();
    if !(name.starts_with("gs_thread_") || name.starts_with("gs_q") || name == "gs_par_for") {
        return None;
    }
    let p: Vec<_> = f
        .sig
        .inputs
        .iter()
        .filter_map(|a| match a {
            syn::FnArg::Typed(t) => match &*t.pat {
                syn::Pat::Ident(i) => Some(&i.ident),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let t = quote!(__rt::threads);
    let program = quote!(*__program());
    Some(match (name.as_str(), &p[..]) {
        ("gs_thread_start", [_, _, entry, args, size, contained]) => {
            quote!(#t::start(#program, #entry.unwrap(), #args, #size as i64, #contained != 0, __worker) as _)
        }
        ("gs_thread_wait", [id, msg, len, file, line]) => {
            quote!(#t::wait(#program, #id as i64, #msg as _, #len as _, #file, #line) as _)
        }
        ("gs_qinit", [q]) => quote!(#t::qinit(#q as _)),
        // The program's end does it.
        ("gs_qfree", _) => quote!(),
        ("gs_qput", [q, data, size]) => quote!(#t::qput(#program, #q as _, #data, #size as i64) as _),
        ("gs_qget", [q]) => quote!(#t::qtake(#program, #q as _, None) as _),
        ("gs_qwait", [q, ms]) => quote!(#t::qtake(#program, #q as _, Some(#ms as i64)) as _),
        ("gs_qpoll", [q]) => quote!(#t::qtake(#program, #q as _, Some(0)) as _),
        ("gs_qlimit", [q, n, file, line]) => quote!(#t::qlimit(#q as _, #n as i64, #file, #line)),
        ("gs_par_for", [body, env, lo, hi]) => quote! {
            let job = (#body.unwrap(), #env);
            #t::par_for(__part, &raw const job as *mut ::core::ffi::c_void, #lo as i64, #hi as i64)
        },
        _ => return None,
    })
}
