// SPDX-License-Identifier: GPL-3.0-or-later
//! Tables of C functions loaded at run time with dlopen. Mir's client library, EGL and GLES are
//! loaded this way, so the server builds without their development files and can say clearly what
//! is missing on a phone that does not have them (for example Mir 2 without libmirclient).

/// `dl_table!(Name, "libfoo.so.1", { fn foo(i32) -> i32; ... })` declares a struct `Name` whose
/// fields are the functions, and `Name::load()`, which opens the library and finds every symbol.
macro_rules! dl_table {
    ($name:ident, $lib:expr, { $( fn $f:ident ( $($arg:ty),* $(,)? ) $(-> $ret:ty)? ; )* }) => {
        #[allow(non_snake_case, dead_code)]
        pub struct $name {
            _lib: libloading::Library,
            $( pub $f: unsafe extern "C" fn($($arg),*) $(-> $ret)?, )*
        }

        impl $name {
            #[allow(non_snake_case)]
            pub fn load() -> anyhow::Result<Self> {
                // SAFETY: the libraries are system libraries with C interfaces; every symbol is
                // given the C signature from its header.
                unsafe {
                    let lib = libloading::Library::new($lib)
                        .map_err(|e| anyhow::anyhow!("cannot load {}: {}", $lib, e))?;
                    $(
                        let $f = *lib
                            .get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(
                                concat!(stringify!($f), "\0").as_bytes())
                            .map_err(|e| anyhow::anyhow!("{} has no {}: {}", $lib, stringify!($f), e))?;
                    )*
                    Ok(Self { _lib: lib, $( $f, )* })
                }
            }
        }
    };
}

pub(crate) use dl_table;
