//! Rewrites what `c` makes of the C:
//!
//! * Goose packs its data, so its pointers are often unaligned. C says so with aligned(1) typedefs,
//!   which do not survive translation; every load and store through a pointer becomes an explicit
//!   unaligned one. On x86-64 and arm64 that is the same instruction.
//! * Goose's per-program C statics become thread-local, so each Rust thread has its own instance.
//! * Functions use the Rust ABI and runtime imports are "C-unwind", so a failed check can unwind.
//! * Threads, queues and `par for` go to `gosling`'s own, which know about instances and panics.
//! * Functions Goose built for AVX2 or AVX-512 get those target features, and their intrinsics are
//!   core::arch's.
//! * Globals that are only ever one constant become that constant.
//! * `%` by a constant is one step, not three, and a product of small matrices goes by rows.
//! * A number read a byte at a time is one read.
//! * Variable-length integers and small copies do not branch on their length.
//! * C's `static inline` hints, which `c` drops, are put back.

use crate::{err, lanes, strided, threads, Result};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::{HashMap, HashSet};
use syn::visit_mut::{self, VisitMut};
use syn::{parse_quote, BinOp, Expr, ForeignItem, Item, Pat, Stmt, UnOp};

const STACKS: &str = "gs_stks";
const STATE: [&str; 4] =
    ["gs_nstks", "gs_gl", "gs_entry_state", "gs_program_initialized"];
pub(crate) const GLOBALS: &str = "gs_globals_main";

pub(crate) struct Raw {
    pub items: TokenStream,
    /// The same for processors that `items` is not for, each with its `cfg`.
    pub elsewhere: Vec<(TokenStream, TokenStream)>,
    /// The exported C functions, by symbol, with their Rust signatures.
    pub exports: HashMap<String, syn::Signature>,
}

/// `arm`: the 128-bit lane code, which is in SSE2's intrinsics, is to be ARM64's.
/// `object`: the state is a value the caller holds, not one the thread has.
pub(crate) fn lower(rs: &str, c: &str, arm: bool, object: bool) -> Result<Raw> {
    let mut file = syn::parse_file(rs).or_else(|e| err(format!("gosling: internal error: Rust that does not parse: {e}")))?;
    crate::constants::fold(&mut file.items);
    for item in &mut file.items {
        crate::remainder::Remainders.visit_item_mut(item);
        if let Item::Fn(f) = item {
            crate::matrix::products(f);
        }
    }
    let hints = inline_hints(c);
    let unpacked = unpacked_types(c);
    let libm = libm_names(c);
    let mut items = Vec::new();
    let mut exports = HashMap::new();
    let mut has_init = false;
    let mut queues: Vec<String> = Vec::new();
    let par = c.contains("#define GS_NEED_PAR 1");
    let threaded = c.contains("#define GS_NEED_THREADS 1");
    let mut state = HashMap::new();
    // The names of vector types, through the typedefs Goose's lane code has for them.
    let mut vectors = HashSet::new();
    for item in &file.items {
        match item {
            Item::Struct(s) if vector(&s.ident) => {
                if vectors.is_empty() {
                    items.extend::<Vec<Item>>(if arm {
                        vec![parse_quote!(use ::core::arch::aarch64::*;), parse_quote!(use __rt::neon::*;)]
                    } else {
                        vec![parse_quote!(use ::core::arch::x86_64::*;)]
                    });
                }
                vectors.insert(s.ident.to_string());
            }
            Item::Type(t) if matches!(&*t.ty, syn::Type::Path(p) if p.path.get_ident().is_some_and(|i| vectors.contains(&i.to_string()))) => {
                vectors.insert(t.ident.to_string());
            }
            _ => {}
        }
    }
    let sizes = strided::Sizes::new(&file.items, |n| !unpacked.contains(n));
    for mut item in file.items {
        match &mut item {
            Item::ForeignMod(m) => {
                items.extend(foreign(m, &libm, threaded));
                continue;
            }
            Item::Static(s) => {
                let name = s.ident.to_string();
                if name == "INIT_ARRAY" {
                    continue;
                }
                if threaded && name.starts_with("gs_q_") {
                    queues.push(name);
                    continue;
                }
                if name == GLOBALS || name == STACKS || STATE.contains(&name.as_str()) {
                    state.insert(name, (*s.ty).clone());
                    continue;
                }
            }
            Item::Use(u) if quote!(#u).to_string().contains(":: arch :: x86") => continue,
            // The stand-in immintrin.h's; core::arch has the real ones.
            Item::Struct(s) if vector(&s.ident) => continue,
            Item::Struct(s) if !unpacked.contains(&s.ident.to_string()) => pack(&mut s.attrs),
            Item::Union(u) if !unpacked.contains(&u.ident.to_string()) => pack(&mut u.attrs),
            Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                has_init |= name == "run_static_initializers";
                f.sig.abi = None;
                let exported = f.attrs.iter().any(|a| a.path().is_ident("no_mangle"));
                f.attrs.retain(|a| !a.path().is_ident("no_mangle") && !a.path().is_ident("export_name"));
                if exported && !matches!(name.as_str(), "goose_init" | "goose_exit" | "main") {
                    f.vis = syn::Visibility::Public(Default::default());
                    f.sig.ident = quote::format_ident!("__raw_{}", name);
                    exports.insert(name, f.sig.clone());
                } else {
                    f.vis = syn::Visibility::Inherited;
                    let own = if arm { crate::arm::body(&name, &f.sig) } else { lanes::body(&name, &f.sig) };
                    if arm && own.is_some() {
                        // It may have been slow, and out of line for that.
                        f.attrs.retain(|a| !a.path().is_ident("inline") && !a.path().is_ident("cold"));
                        f.attrs.push(parse_quote!(#[inline(always)]));
                    }
                    if let Some(body) = own.or_else(|| crate::helpers::body(&name)) {
                        *f.block = body;
                    }
                    if !vectors.is_empty() && !name.starts_with("gs_") {
                        lanes::order_masks(&mut f.block, &name);
                        strided::Strided { sizes: &sizes, n: 0 }.visit_block_mut(&mut f.block);
                    }
                    if let Some(features) = features(&name) {
                        Bits.visit_block_mut(&mut f.block);
                        // always_inline and target_feature do not go together in Rust.
                        let never = f.attrs.iter().any(|a| {
                            a.path().is_ident("inline") && quote!(#a).to_string().contains("never")
                        });
                        if !never && !name.contains("_simd") {
                            f.attrs.retain(|a| !a.path().is_ident("inline"));
                            f.attrs.push(parse_quote!(#[inline]));
                        }
                        f.attrs.push(parse_quote!(#[target_feature(enable = #features)]));
                    } else if !f.attrs.iter().any(|a| a.path().is_ident("inline")) {
                        match hints.get(&name) {
                            Some(true) => f.attrs.push(parse_quote!(#[inline(always)])),
                            Some(false) => f.attrs.push(parse_quote!(#[inline])),
                            None => {}
                        }
                    }
                }
            }
            _ => {}
        }
        Abi.visit_item_mut(&mut item);
        let mut p = Pointers { bad: None, vectors: &vectors };
        if !matches!(item, Item::Static(_) | Item::Const(_)) {
            p.visit_item_mut(&mut item);
        }
        if let Some(b) = p.bad {
            return err(format!("gosling: could not translate part of this program: {b}"));
        }
        if let (true, Item::Fn(f)) = (par, &mut item) {
            hoist_globals(f);
        }
        State { queues: &queues }.visit_item_mut(&mut item);
        crate::reads::Reads::default().visit_item_mut(&mut item);
        crate::branches::Branches::default().visit_item_mut(&mut item);
        items.push(item);
    }
    crate::recursion::unroll(&mut items);
    crate::recursion::inline_leaves(&mut items);
    let mut calls = Calls(&exports);
    for i in &mut items {
        // Not in the runtime's functions and ours, where such a name is a local's.
        let glue = |n: &str| (n.starts_with("gs_") || n.starts_with("gosling_")) && !n.ends_with("_g") && !n.contains("_g_");
        if !matches!(i, Item::Fn(f) if glue(&f.sig.ident.to_string())) {
            calls.visit_item_mut(i);
        }
    }
    for s in STATE.iter().chain([&GLOBALS, &STACKS]) {
        if !state.contains_key(*s) {
            return err(format!("gosling: the generated code has no `{s}`; is this the pinned goose?"));
        }
    }
    let globals = &state[GLOBALS];
    // The main program's count, and a worker's where its entry thunk opens its block.
    let count = |l: &str, before: &str| l.strip_prefix(before)?.split([',', ')']).next()?.trim().parse::<usize>().ok();
    let stacks = c.lines().find_map(|l| count(l, "    gs_rt_init(argc, argv, "));
    let stacks = stacks.map(|n| c.lines().filter_map(|l| count(l, "    gs_stack_block(")).fold(n.max(1), usize::max));
    let Some(stacks) = stacks else {
        return err("gosling: cannot tell how many data stacks this program has; is this the pinned goose?");
    };
    let statics = if has_init {
        quote! {
            static __STATICS: ::std::sync::Once = ::std::sync::Once::new();
            __STATICS.call_once(|| unsafe { run_static_initializers() });
        }
    } else {
        quote!()
    };
    let part_state = if object {
        quote! {
            // All it uses of it is the place for the globals.
            ::std::thread_local! {
                static __PART: ::core::mem::ManuallyDrop<__State> = const { ::core::mem::ManuallyDrop::new(__State::new()) };
            }
            let _use = __PART.with(|s| __Use::of(&**s));
        }
    } else {
        quote!()
    };
    let names: Vec<_> = STATE.iter().map(|s| quote::format_ident!("{s}")).collect();
    let types: Vec<_> = STATE.iter().map(|s| &state[*s]).collect();
    let inits = STATE.iter().map(|s| match *s {
        "gs_gl" => quote!(::core::ptr::null_mut()),
        _ => quote!(0),
    });
    // Where the state is: `__STATE` of this thread, or of the object whose method is being run.
    let at = |field: TokenStream| {
        if object { quote!(unsafe { (*__CURRENT.with(|c| c.get())).#field }) } else { quote!(__STATE.with(|s| s.#field)) }
    };
    let queues = queues.len();
    // A program may have queues and no workers.
    let (run, release) = if rs.contains("fn gs_thread_run(") {
        (quote!(gs_thread_run(Some(entry), args)), quote!(gs_thread_release()))
    } else {
        (quote!(entry(args)), quote!())
    };
    let at_program = at(quote!(program.get()));
    let own_state = if object {
        // `__State` gives itself back.
        quote!(let state = ::std::boxed::Box::new(__State::new()); let _own = __Use::of(&*state);)
    } else {
        quote!()
    };
    let (program, begin, finish, check, worker) = if threaded {
        (
            quote!(program: ::core::cell::UnsafeCell<*const __rt::threads::Program>,),
            quote!(*__program() = __rt::threads::new(#queues);),
            quote! {
                if __rt::threads::worker() { #release }
                __rt::threads::end(::core::mem::replace(&mut *__program(), ::core::ptr::null()));
            },
            quote!(unsafe { __rt::threads::check(*__program()) }),
            quote! {
                #[inline(always)]
                fn __program() -> *mut *const __rt::threads::Program { #at_program }
                #[inline(always)]
                unsafe fn __queue<T>(i: usize) -> *mut T { __rt::threads::slot(*__program(), i) as *mut T }
                /// The body of a worker's thread.
                unsafe fn __worker(program: *const __rt::threads::Program, entry: unsafe fn(*mut u8), args: *mut u8) {
                    struct End;
                    impl Drop for End {
                        fn drop(&mut self) { unsafe { __stop() } }
                    }
                    #own_state
                    *__program() = program;
                    let _end = End;
                    *__regions() = __rt::threads::regions(program);
                    #run;
                }
            },
        )
    } else {
        Default::default()
    };
    // Part of a `par for` runs on a pool thread, for a program whose globals are another thread's.
    // Goose hands those threads the program's gs_gl; where it goes by the static's name, so do we.
    let shared = if par { quote!(unsafe { *gs_gl() as *mut #globals }) } else { quote!(__own_globals()) };
    let share = if par { quote!(*gs_gl() = __own_globals() as *mut ::core::ffi::c_void;) } else { quote!() };
    let program_init = if threaded { quote!(program: ::core::cell::UnsafeCell::new(::core::ptr::null()),) } else { quote!() };
    let at_names = STATE.iter().map(|s| {
        let s = quote::format_ident!("{s}");
        at(quote!(#s.get()))
    });
    let (at_regions, at_sink) = (at(quote!(regions.get() as *mut __rt::Regions)), at(quote!(sink.get())));
    let (at_stacks, at_globals) = (at(quote!(stacks.get() as *mut gs_stack)), at(quote!(globals.get() as *mut #globals)));
    // A part of a `par for` sets the program's globals for its thread, which may have others.
    let part = if par { quote! {
        unsafe fn __part(lo: i64, hi: i64, chunk: i64, job: *mut ::core::ffi::c_void) {
            struct Back(*mut ::core::ffi::c_void);
            impl Drop for Back {
                fn drop(&mut self) { unsafe { *gs_gl() = self.0; } }
            }
            #part_state
            let _back = Back(*gs_gl());
            let (body, env) = *(job as *const (unsafe fn(i64, i64, i64, *mut ::core::ffi::c_void), *mut ::core::ffi::c_void));
            body(lo, hi, chunk, env)
        }
    } } else { quote!() };
    let (home, at_exit) = if object {
        (quote! {
            ::std::thread_local! {
                /// The object that this thread runs a method of.
                static __CURRENT: ::core::cell::Cell<*const __State> = const { ::core::cell::Cell::new(::core::ptr::null()) };
            }
            /// What of the current object's memory outlives a call.
            #[inline]
            pub fn __memory() -> __rt::Memory {
                let p = __own_globals() as *const u8;
                __rt::Memory(__regions(), p, p.wrapping_add(::core::mem::size_of::<#globals>()))
            }
            /// Makes an object the current one, until dropped.
            struct __Use(*const __State);
            impl __Use {
                #[inline(always)]
                fn of(s: *const __State) -> Self { __Use(__CURRENT.with(|c| c.replace(s))) }
            }
            impl Drop for __Use {
                #[inline(always)]
                fn drop(&mut self) { __CURRENT.with(|c| c.set(self.0)) }
            }
            // It may go to another thread: nothing in it is about the one that made it.
            unsafe impl Send for __State {}
            impl Drop for __State {
                fn drop(&mut self) {
                    let _use = __Use::of(self);
                    unsafe { __stop() }
                }
            }
        }, quote!())
    } else {
        (quote! {
            ::std::thread_local! {
                static __STATE: __State = const { __State::new() };
                static __AT_EXIT: __AtExit = const { __AtExit };
            }
            /// Gives back this thread's instance when the thread ends.
            struct __AtExit;
            impl Drop for __AtExit {
                fn drop(&mut self) { unsafe { __stop() } }
            }
        }, quote!(let _ = __AT_EXIT.try_with(|_| ());))
    };
    let (call_field, call_param, call_use, call_value, call_leave) = if object {
        (
            // Dropped after `drop` has run, for which it has to be there.
            quote!(#[allow(dead_code)] used: __Use,),
            quote!(state: &mut __State),
            quote!(let used = __Use::of(state);),
            quote!(used),
            quote! {
                let me = ::core::mem::ManuallyDrop::new(self);
                __CURRENT.with(|c| c.set(me.used.0));
            },
        )
    } else {
        (quote!(), quote!(), quote!(), quote!(), quote!(::core::mem::forget(self);))
    };
    let items = quote! {
        #part
        #(#items)*
        #worker

        // Generic over the pointer rather than the pointee, so that a nested read does not make
        // rustc expect `*const` where the code has `*mut`.
        trait __Ptr { type To: Copy; fn get(self) -> *const Self::To; }
        impl<T: Copy> __Ptr for *const T { type To = T; #[inline(always)] fn get(self) -> *const T { self } }
        impl<T: Copy> __Ptr for *mut T { type To = T; #[inline(always)] fn get(self) -> *const T { self } }
        impl<T: Copy> __Ptr for &T { type To = T; #[inline(always)] fn get(self) -> *const T { self } }
        impl<T: Copy> __Ptr for &mut T { type To = T; #[inline(always)] fn get(self) -> *const T { self } }
        #[inline(always)]
        unsafe fn __rd<P: __Ptr>(p: P) -> P::To { ::core::ptr::read_unaligned(p.get()) }
        #[inline(always)]
        fn __mp<P: __Ptr>(p: P) -> *mut P::To { p.get() as *mut P::To }
        #[inline(always)]
        unsafe fn __wr<T: Copy>(p: *mut T, v: T) { ::core::ptr::write_unaligned(p, v) }
        #[inline(always)]
        unsafe fn __at<T, const N: usize>(p: *const [T; N], i: usize) -> *mut T {
            (p as *mut T).add(i)
        }

        pub struct __State {
            #(#names: ::core::cell::UnsafeCell<#types>,)*
            #program
            regions: ::core::cell::UnsafeCell<::core::mem::ManuallyDrop<__rt::Regions>>,
            sink: ::core::cell::UnsafeCell<__rt::Sink>,
            stacks: ::core::cell::UnsafeCell<::core::mem::MaybeUninit<[gs_stack; #stacks]>>,
            globals: ::core::cell::UnsafeCell<::core::mem::MaybeUninit<__Globals>>,
        }
        impl __State {
            pub const fn new() -> Self {
                __State {
                    #(#names: ::core::cell::UnsafeCell::new(#inits),)*
                    #program_init
                    regions: ::core::cell::UnsafeCell::new(::core::mem::ManuallyDrop::new(__rt::Regions::new())),
                    sink: ::core::cell::UnsafeCell::new((::core::ptr::null_mut(), __rt::no_sink)),
                    stacks: ::core::cell::UnsafeCell::new(::core::mem::MaybeUninit::zeroed()),
                    globals: ::core::cell::UnsafeCell::new(::core::mem::MaybeUninit::zeroed()),
                }
            }
        }
        // Globals sit in thread-local storage themselves, so reaching one is a single access. Only
        // big ones (long fixed arrays) go to the heap, as every thread would pay for them.
        const __BIG: bool = ::core::mem::size_of::<#globals>() > 16 * 1024;
        trait __Pick { type To; }
        impl __Pick for [(); 0] { type To = #globals; }
        impl __Pick for [(); 1] { type To = *mut #globals; }
        type __Globals = <[(); __BIG as usize] as __Pick>::To;
        #home
        #(
            #[inline(always)]
            fn #names() -> *mut #types { #at_names }
        )*
        #[inline(always)]
        fn __regions() -> *mut __rt::Regions { #at_regions }
        #[inline(always)]
        pub fn __sink() -> *mut __rt::Sink { #at_sink }
        #[inline(always)]
        fn __stacks() -> *mut gs_stack { #at_stacks }
        #[inline(always)]
        fn __globals() -> *mut #globals { #shared }
        #[inline(always)]
        fn __own_globals() -> *mut #globals {
            let p = #at_globals;
            if __BIG { unsafe { *(p as *mut *mut #globals) } } else { p }
        }

        #[cold]
        #[inline(never)]
        unsafe fn __start() {
            if *gs_entry_state() != 0 {
                ::core::panic!("goose: an exported function was called from a function its own goose! block was calling");
            }
            #at_exit
            #statics
            if __BIG {
                let layout = ::core::alloc::Layout::new::<#globals>();
                let globals = ::std::alloc::alloc_zeroed(layout) as *mut #globals;
                if globals.is_null() { ::std::alloc::handle_alloc_error(layout); }
                *(#at_globals as *mut *mut #globals) = globals;
            } else {
                ::core::ptr::write_bytes(__own_globals(), 0, 1);
            }
            #share
            ::core::ptr::write_bytes(__stacks(), 0, #stacks);
            #begin
            goose_init(0, ::core::ptr::null_mut());
        }

        #[cold]
        #[inline(never)]
        unsafe fn __stop() {
            #finish
            *gs_entry_state() = 0;
            *gs_program_initialized() = 0;
            *gs_nstks() = 0;
            *gs_gl() = ::core::ptr::null_mut();
            if __BIG && !__own_globals().is_null() {
                ::std::alloc::dealloc(__own_globals() as *mut u8, ::core::alloc::Layout::new::<#globals>());
                *(#at_globals as *mut *mut #globals) = ::core::ptr::null_mut();
            }
            (*__regions()).release();
        }

        /// Held across a call into Goose. If the call panics the instance is dropped, since its
        /// stacks were left mid-flight, and the next call starts a fresh one.
        pub struct __Call { #call_field }
        impl __Call {
            #[inline(always)]
            pub fn enter(#call_param) -> Self {
                #call_use
                unsafe {
                    if *gs_entry_state() != 1 { __enter_cold() }
                }
                __Call { #call_value }
            }
            #[inline(always)]
            pub fn leave(self) {
                #check
                #call_leave
            }
        }
        #[cold]
        #[inline(never)]
        unsafe fn __enter_cold() {
            if *gs_entry_state() != 0 { __start(); }
            struct Failed;
            impl Drop for Failed {
                fn drop(&mut self) { unsafe { __stop() } }
            }
            let failed = Failed;
            __start();
            ::core::mem::forget(failed);
        }
        impl Drop for __Call {
            fn drop(&mut self) { unsafe { __stop() } }
        }
    };
    Ok(Raw { items, elsewhere: vec![], exports })
}

/// The types the C defines outside `#pragma pack(1)`, by name. `c` forgets the pragma for a
/// struct that was declared before it was defined, so packing is decided here, not there.
fn unpacked_types(c: &str) -> HashSet<String> {
    let (mut out, mut packed, mut open) = (HashSet::new(), false, false);
    for l in c.lines() {
        if l.starts_with("#pragma pack(push") {
            packed = true;
        } else if l.starts_with("#pragma pack(pop") {
            packed = false;
        } else if !packed {
            if let Some(n) = l.strip_prefix("typedef ").unwrap_or(l).strip_prefix("struct ").and_then(|r| r.split_once(" {")) {
                out.insert(n.0.trim().to_string());
            }
            open |= l.starts_with("typedef struct");
            if open {
                if let Some((_, n)) = l.rsplit_once('}') {
                    out.insert(n.trim().trim_end_matches(';').to_string());
                    open = false;
                }
            }
        }
    }
    out
}

fn pack(attrs: &mut Vec<syn::Attribute>) {
    for a in attrs {
        if a.path().is_ident("repr") {
            *a = parse_quote!(#[repr(C, packed)]);
        }
    }
}

/// `static inline` and GS_INLINE functions of the C, the latter (always_inline) marked true.
fn inline_hints(c: &str) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    for l in c.lines() {
        let Some(rest) = l.strip_prefix("static ") else { continue };
        let always = rest.contains("GS_INLINE ");
        if !(always || rest.starts_with("inline ")) {
            continue;
        }
        if let Some((head, _)) = rest.split_once('(') {
            let name: String =
                head.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
            *out.entry(name).or_insert(false) |= always;
        }
    }
    out
}

fn vector(id: &syn::Ident) -> bool {
    let s = id.to_string();
    ["__m128", "__m256", "__m512"].iter().any(|p| s.strip_prefix(p).is_some_and(|r| matches!(r, "" | "i" | "d")))
}

/// What GS_SIMD_TARGET1 and 2 say of the functions they mark: a version of a Goose function, or an
/// operation on that width's lanes.
fn features(name: &str) -> Option<&'static str> {
    let version = |n: &str| name.ends_with(n) || name.contains(&format!("{n}_"));
    if name.starts_with("gs_x256_") || version("_simd1") {
        Some("avx2,fma,bmi1,bmi2,lzcnt,popcnt")
    } else if name.starts_with("gs_x512_") || version("_simd2") {
        Some("avx2,fma,bmi1,bmi2,lzcnt,popcnt,avx512f,avx512dq,avx512cd,avx512bw,avx512vl")
    } else {
        None
    }
}

/// `GS_LIBM double gs_sin(double x) GS_LIBM1(sin)`: Goose's own names for libm's functions, bound
/// with asm labels, which `c` drops.
fn libm_names(c: &str) -> HashMap<String, String> {
    c.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("GS_LIBM ")?;
            let name = rest.split_once('(')?.0.rsplit(' ').next()?;
            let symbol = rest.rsplit_once('(')?.1.split(')').next()?;
            Some((name.to_string(), symbol.to_string()))
        })
        .collect()
}

fn foreign(m: &mut syn::ItemForeignMod, names: &HashMap<String, String>, threaded: bool) -> Vec<Item> {
    // libc and libm never unwind, and LLVM knows them by name; the program's own extern functions may.
    let known: HashSet<&str> = "memcpy memmove memset memcmp memchr strlen strcmp malloc calloc realloc free aligned_alloc \
        sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh exp exp2 expm1 log log2 log10 log1p pow \
        sqrt cbrt hypot floor ceil round trunc rint nearbyint fmod remainder fabs fmin fmax fdim fma copysign ldexp \
        scalbn frexp modf erf erfc tgamma lgamma sinf cosf tanf asinf acosf atanf atan2f sinhf coshf tanhf asinhf \
        acoshf atanhf expf exp2f expm1f logf log2f log10f log1pf powf sqrtf cbrtf hypotf floorf ceilf roundf truncf \
        rintf nearbyintf fmodf remainderf fabsf fminf fmaxf fdimf fmaf copysignf ldexpf scalbnf frexpf modff erff \
        erfcf tgammaf lgammaf"
        .split_whitespace()
        .collect();
    let (mut c, mut unwind) = (Vec::new(), Vec::new());
    let mut opaque: Vec<Item> = Vec::new();
    for mut it in m.items.drain(..) {
        match &mut it {
            ForeignItem::Fn(f) if f.sig.ident.to_string().starts_with("gosling_zero_") => {
                let (id, out) = (&f.sig.ident, &f.sig.output);
                opaque.push(parse_quote!(#[inline(always)] unsafe fn #id() #out { ::core::mem::zeroed() }));
            }
            ForeignItem::Fn(f) if f.sig.ident == "gosling_simd_level" => {
                opaque.push(parse_quote!(#[inline(always)] unsafe fn gosling_simd_level() -> ::core::ffi::c_int { __rt::simd_level() }));
            }
            ForeignItem::Fn(f) if f.sig.ident == "gosling_opaque" => {
                opaque.push(parse_quote!(#[inline(always)] unsafe fn gosling_opaque(x: uint64_t) -> uint64_t {
                    let mut x = x;
                    #[cfg(not(any(miri, target_family = "wasm")))]
                    ::core::arch::asm!("/* {0} */", inout(reg) x, options(pure, nomem, nostack, preserves_flags));
                    x
                }));
            }
            // For Goose code to name in an `extern pure fn`. In a `simd fn` they are the instructions: see `Bits`.
            ForeignItem::Fn(f)
                if ["gosling_deposit", "gosling_extract", "gosling_fast_deposit"].iter().any(|n| f.sig.ident == n) =>
            {
                let (id, sig) = (&f.sig.ident, &f.sig);
                let args = sig.inputs.iter().filter_map(|a| match a {
                    syn::FnArg::Typed(a) => Some(&a.pat),
                    _ => None,
                });
                opaque.push(parse_quote!(#[inline(always)] unsafe #sig { __rt::#id(#(#args),*) as _ }));
            }
            ForeignItem::Fn(f) if f.sig.ident == "memmove" => {
                opaque.push(parse_quote!(#[inline(always)] unsafe fn memmove(to: *mut ::core::ffi::c_void, from: *const ::core::ffi::c_void, n: size_t) {
                    ::core::ptr::copy(from as *const u8, to as *mut u8, n as usize)
                }));
            }
            // The C is for a 64-bit system, and `size_t` there is not what it is on a 32-bit one.
            ForeignItem::Fn(f)
                if ["memcpy", "memset", "memcmp", "memchr", "strlen"].iter().any(|n| f.sig.ident == n) =>
            {
                let (id, sig) = (&f.sig.ident, &f.sig);
                let mut real = sig.clone();
                Sizes.visit_signature_mut(&mut real);
                let args = sig.inputs.iter().filter_map(|a| match a {
                    syn::FnArg::Typed(a) => Some(&a.pat),
                    _ => None,
                });
                opaque.push(parse_quote!(#[inline(always)] unsafe #sig {
                    unsafe extern "C" { #real; }
                    #id(#(#args as _),*) as _
                }));
            }
            // One instruction where the function has the feature.
            ForeignItem::Fn(f) if f.sig.ident == "fma" => {
                opaque.push(parse_quote!(#[inline(always)] unsafe fn fma(a: f64, b: f64, c: f64) -> f64 { a.mul_add(b, c) }));
            }
            ForeignItem::Fn(f) if f.sig.ident == "fmaf" => {
                opaque.push(parse_quote!(#[inline(always)] unsafe fn fmaf(a: f32, b: f32, c: f32) -> f32 { a.mul_add(b, c) }));
            }
            // The same, where a call to libm would stay one. LLVM makes it that where there is none.
            ForeignItem::Fn(f) if rounding(&f.sig.ident.to_string()).is_some() => {
                let (id, (method, ty)) = (&f.sig.ident, rounding(&f.sig.ident.to_string()).unwrap());
                let (method, ty) = (quote::format_ident!("{method}"), quote::format_ident!("{ty}"));
                opaque.push(parse_quote!(#[inline(always)] unsafe fn #id(a: #ty) -> #ty { a.#method() }));
            }
            ForeignItem::Fn(f) if threads::body(f).is_some() => {
                let (body, mut sig) = (threads::body(f).unwrap(), f.sig.clone());
                Abi.visit_signature_mut(&mut sig);
                opaque.push(parse_quote!(unsafe #sig { #body }));
            }
            // Where the shims of `api::prepare` hand over what cannot be returned.
            ForeignItem::Fn(f) if f.sig.ident.to_string().starts_with("gosling_sink_") => {
                let id = &f.sig.ident;
                let Some(syn::FnArg::Typed(a)) = f.sig.inputs.first() else { continue };
                let ty = &a.ty;
                let (p, n) = match &**ty {
                    // Goose's names for its slices.
                    syn::Type::Path(p) if p.path.get_ident().is_some_and(|i| i.to_string().starts_with("sl_")) => {
                        (quote!(s.data), quote!(s.len as i64))
                    }
                    _ => (quote!(s), quote!(1)),
                };
                opaque.push(parse_quote!(unsafe fn #id(s: #ty) {
                    let (out, fill) = *__sink();
                    fill(out, #p as *const u8, #n)
                }));
            }
            ForeignItem::Fn(f) if !names.contains_key(&f.sig.ident.to_string()) && crate::runtime::body(f, threaded).is_some() => {
                let (body, mut sig) = (crate::runtime::body(f, threaded).unwrap(), f.sig.clone());
                Abi.visit_signature_mut(&mut sig);
                let cold = matches!(&sig.output, syn::ReturnType::Type(_, t) if matches!(**t, syn::Type::Never(_)));
                let how: syn::Attribute = if cold { parse_quote!(#[cold]) } else { parse_quote!(#[inline(always)]) };
                opaque.push(parse_quote!(#how unsafe #sig { #body }));
            }
            // From the stand-in immintrin.h.
            ForeignItem::Fn(f) if f.sig.ident.to_string().starts_with("_mm") => {}
            ForeignItem::Fn(f) => {
                let diverges = matches!(&f.sig.output, syn::ReturnType::Type(_, t) if matches!(**t, syn::Type::Never(_)));
                if diverges {
                    f.attrs.push(parse_quote!(#[cold]));
                }
                let libm = names.get(&f.sig.ident.to_string());
                if let Some(symbol) = libm {
                    f.attrs.push(parse_quote!(#[link_name = #symbol]));
                }
                if libm.is_some() || known.contains(f.sig.ident.to_string().as_str()) { c.push(it) } else { unwind.push(it) }
            }
            // Types only ever pointed to. `extern type` is not stable.
            ForeignItem::Type(t) => {
                let id = &t.ident;
                opaque.push(Item::Verbatim(quote! { #[repr(C)] #[derive(Clone, Copy)] pub struct #id([u8; 0]); }));
            }
            _ => c.push(it),
        }
    }
    opaque.extend([
        Item::Verbatim(quote! { unsafe extern "C" { #(#c)* } }),
        Item::Verbatim(quote! { unsafe extern "C-unwind" { #(#unwind)* } }),
    ]);
    opaque
}

/// Rust's name for a function of C's that is an instruction on many processors.
fn rounding(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "floor" => ("floor", "f64"),
        "floorf" => ("floor", "f32"),
        "ceil" => ("ceil", "f64"),
        "ceilf" => ("ceil", "f32"),
        "trunc" => ("trunc", "f64"),
        "truncf" => ("trunc", "f32"),
        _ => return None,
    })
}

/// The bit operations of ours that AVX2 and AVX-512 versions have an instruction for.
struct Bits;
impl VisitMut for Bits {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        if let Expr::Path(p) = e {
            if p.path.is_ident("gosling_deposit") {
                *e = parse_quote!(::core::arch::x86_64::_pdep_u64);
            } else if p.path.is_ident("gosling_extract") {
                *e = parse_quote!(::core::arch::x86_64::_pext_u64);
            }
            return;
        }
        visit_mut::visit_expr_mut(self, e);
    }
}

/// `size_t` is as big as an address.
struct Sizes;
impl VisitMut for Sizes {
    fn visit_path_mut(&mut self, p: &mut syn::Path) {
        if p.is_ident("size_t") {
            *p = parse_quote!(usize);
        }
        visit_mut::visit_path_mut(self, p);
    }
}

/// Function pointer types follow the functions to the Rust ABI.
struct Abi;
impl VisitMut for Abi {
    fn visit_type_bare_fn_mut(&mut self, t: &mut syn::TypeBareFn) {
        t.abi = None;
        visit_mut::visit_type_bare_fn_mut(self, t);
    }
}

pub(crate) fn bare(mut e: &Expr) -> &Expr {
    loop {
        match e {
            Expr::Paren(p) => e = &p.expr,
            Expr::Group(g) => e = &g.expr,
            _ => return e,
        }
    }
}

pub(crate) fn strip(mut e: &mut Expr) -> &mut Expr {
    loop {
        match e {
            Expr::Paren(p) => e = &mut p.expr,
            Expr::Group(g) => e = &mut g.expr,
            _ => return e,
        }
    }
}

struct Pointers<'a> {
    bad: Option<String>,
    vectors: &'a HashSet<String>,
}
impl Pointers<'_> {
    fn take_deref(e: &mut Expr) -> Option<Expr> {
        match strip(e) {
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => Some((*u.expr).clone()),
            _ => None,
        }
    }
    /// An expression naming memory rather than reading it.
    fn place(&mut self, e: &mut Expr) {
        match strip(e) {
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => self.visit_expr_mut(&mut u.expr),
            Expr::Field(f) => self.place(&mut f.base),
            Expr::Index(x) => {
                self.visit_expr_mut(&mut x.index);
                if let Some(mut p) = Self::take_deref(&mut x.expr) {
                    self.visit_expr_mut(&mut p);
                    let i = &x.index;
                    *strip(e) = parse_quote!(*__at(#p, #i));
                } else {
                    self.place(&mut x.expr);
                }
            }
            other => self.visit_expr_mut(other),
        }
    }
}
impl VisitMut for Pointers<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        match e {
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => {
                self.visit_expr_mut(&mut u.expr);
                let p = &u.expr;
                *e = parse_quote!(__rd(#p));
            }
            Expr::Assign(a) => {
                self.visit_expr_mut(&mut a.right);
                self.place(&mut a.left);
                if let Some(p) = Self::take_deref(&mut a.left) {
                    let v = &a.right;
                    // The value first: that is the order `*p = v` evaluates in.
                    *e = parse_quote!({ let __v = #v; __wr(#p, __v) });
                }
            }
            Expr::Binary(b) if compound(&b.op).is_some() => {
                self.visit_expr_mut(&mut b.right);
                self.place(&mut b.left);
                if let Some(p) = Self::take_deref(&mut b.left) {
                    let (v, op) = (&b.right, compound(&b.op).unwrap());
                    // `+=` on a variable of the place's type, so a bare literal takes that type.
                    let compound = &b.op;
                    *e = if matches!(**v, Expr::Lit(_)) {
                        parse_quote!({ let __p = __mp(#p); let mut __t = __rd(__p); __t #compound #v; __wr(__p, __t) })
                    } else {
                        parse_quote!({ let __v = #v; let __p = __mp(#p); __wr(__p, __rd(__p) #op __v) })
                    };
                }
            }
            Expr::Struct(x) if x.path.get_ident().is_some_and(vector) => {
                let t = &x.path;
                *e = parse_quote!(::core::mem::zeroed::<#t>());
            }
            // A cast from a vector type to itself, which only scalars may have in Rust.
            Expr::Cast(k)
                if matches!(&*k.ty, syn::Type::Path(p) if p.path.get_ident().is_some_and(|i| self.vectors.contains(&i.to_string()))) =>
            {
                self.visit_expr_mut(&mut k.expr);
                let x = &k.expr;
                *e = parse_quote!((#x));
            }
            // `(f as unsafe fn(..))(args)`: calling f does the same, whatever ABI it now has.
            Expr::Call(c) => {
                if let Expr::Cast(k) = strip(&mut c.func) {
                    if matches!(*k.ty, syn::Type::BareFn(_)) && matches!(strip(&mut k.expr), Expr::Path(_)) {
                        *c.func = strip(&mut k.expr).clone();
                    }
                }
                visit_mut::visit_expr_mut(self, e);
            }
            Expr::Reference(r) => self.place(&mut r.expr),
            Expr::RawAddr(r) => self.place(&mut r.expr),
            Expr::Field(f) => self.place(&mut f.base),
            Expr::Index(_) => {
                self.place(e);
                if let Some(p) = Self::take_deref(e) {
                    *e = parse_quote!(__rd(#p));
                }
            }
            Expr::MethodCall(m) if m.method == "as_mut_ptr" || m.method == "as_ptr" => {
                self.place(&mut m.receiver)
            }
            Expr::Macro(m) => {
                if m.mac.path.is_ident("compile_error") {
                    self.bad = Some(m.mac.tokens.to_string());
                }
            }
            _ => visit_mut::visit_expr_mut(self, e),
        }
    }
    fn visit_stmt_mut(&mut self, s: &mut Stmt) {
        if let Stmt::Local(l) = s {
            // `let ref mut x = PLACE` would make a reference to a maybe unaligned place.
            if let (Pat::Ident(p), Some(init)) = (&mut l.pat, &mut l.init) {
                if p.by_ref.is_some() {
                    self.place(&mut init.expr);
                    p.by_ref = None;
                    p.mutability = None;
                    let x = &init.expr;
                    init.expr = Box::new(parse_quote!(&raw mut #x));
                    return;
                }
            }
        }
        if let Stmt::Macro(m) = s {
            if m.mac.path.is_ident("compile_error") {
                self.bad = Some(m.mac.tokens.to_string());
            }
        }
        visit_mut::visit_stmt_mut(self, s);
    }
}

fn compound(op: &BinOp) -> Option<BinOp> {
    Some(match op {
        BinOp::AddAssign(_) => parse_quote!(+),
        BinOp::SubAssign(_) => parse_quote!(-),
        BinOp::MulAssign(_) => parse_quote!(*),
        BinOp::DivAssign(_) => parse_quote!(/),
        BinOp::RemAssign(_) => parse_quote!(%),
        BinOp::BitXorAssign(_) => parse_quote!(^),
        BinOp::BitAndAssign(_) => parse_quote!(&),
        BinOp::BitOrAssign(_) => parse_quote!(|),
        BinOp::ShlAssign(_) => parse_quote!(<<),
        BinOp::ShrAssign(_) => parse_quote!(>>),
        _ => return None,
    })
}

/// Goose code may name an export of its own as an `extern fn`.
struct Calls<'a>(&'a HashMap<String, syn::Signature>);
impl VisitMut for Calls<'_> {
    fn visit_expr_path_mut(&mut self, p: &mut syn::ExprPath) {
        if let Some(sig) = p.path.get_ident().and_then(|i| self.0.get(&i.to_string())) {
            let id = &sig.ident;
            p.path = parse_quote!(#id);
        }
    }
}

/// Where the globals are takes a load to find out in a program with a `par for`. Once per call: only
/// starting the program changes it.
fn hoist_globals(f: &mut syn::ItemFn) {
    struct Globals(bool);
    impl VisitMut for Globals {
        fn visit_expr_mut(&mut self, e: &mut Expr) {
            visit_mut::visit_expr_mut(self, e);
            if matches!(e, Expr::Path(p) if p.path.is_ident(GLOBALS)) {
                *e = parse_quote!((*__gl));
                self.0 = true;
            }
        }
    }
    let starts = quote!(#f).to_string().contains("gs_gl =");
    let mut g = Globals(false);
    if !starts {
        g.visit_block_mut(&mut f.block);
    }
    if g.0 {
        f.block.stmts.insert(0, parse_quote!(let __gl = __globals();));
    }
}

/// Uses of the program's own C statics go through the thread's instance.
struct State<'a> {
    queues: &'a [String],
}
impl VisitMut for State<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        if let Expr::Path(p) = e {
            if let Some(id) = p.path.get_ident() {
                if id == GLOBALS {
                    *e = parse_quote!((*__globals()));
                } else if id == STACKS {
                    *e = parse_quote!(__stacks());
                } else if STATE.iter().any(|s| id == s) {
                    *e = parse_quote!((*#id()));
                } else if let Some(i) = self.queues.iter().position(|q| id == q) {
                    *e = parse_quote!((*__queue(#i)));
                }
            }
            return;
        }
        visit_mut::visit_expr_mut(self, e);
    }
}
