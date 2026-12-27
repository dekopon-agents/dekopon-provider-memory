//! Turso links three versions of getrandom. All draw from the storage grant.
use dekopon_turso_sql_io::fill_entropy;

fn entropy02(dest: &mut [u8]) -> Result<(), getrandom02::Error> {
    if fill_entropy(dest) == dest.len() {
        Ok(())
    } else {
        Err(getrandom02::Error::UNSUPPORTED)
    }
}
getrandom02::register_custom_getrandom!(entropy02);

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom03::Error> {
    // SAFETY: getrandom passes a buffer of `len` writable bytes.
    let dest = unsafe { std::slice::from_raw_parts_mut(dest, len) };
    if fill_entropy(dest) == len {
        Ok(())
    } else {
        Err(getrandom03::Error::UNSUPPORTED)
    }
}

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v04_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom04::Error> {
    // SAFETY: getrandom passes a buffer of `len` writable bytes.
    let dest = unsafe { std::slice::from_raw_parts_mut(dest, len) };
    if fill_entropy(dest) == len {
        Ok(())
    } else {
        Err(getrandom04::Error::UNSUPPORTED)
    }
}
