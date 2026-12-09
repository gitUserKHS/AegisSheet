//! Platform cryptography: AES-256-GCM, PBKDF2-HMAC-SHA256 and secure random bytes.
//!
//! Nothing here is implemented by hand. Windows uses CNG (`bcrypt.dll`, part of every Windows
//! since Vista); other systems load OpenSSL's `libcrypto` at run time. When no backend is
//! available every call fails closed instead of falling back to anything weaker.

/// Overwrites a buffer in a way the optimiser cannot remove.
pub fn secure_zero(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

pub use imp::{aes256_gcm_decrypt, aes256_gcm_encrypt, available, pbkdf2_sha256, random_bytes};

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    type Handle = *mut c_void;
    type NtStatus = i32;

    #[repr(C)]
    struct AuthInfo {
        cb_size: u32,
        dw_info_version: u32,
        pb_nonce: *mut u8,
        cb_nonce: u32,
        pb_auth_data: *mut u8,
        cb_auth_data: u32,
        pb_tag: *mut u8,
        cb_tag: u32,
        pb_mac_context: *mut u8,
        cb_mac_context: u32,
        cb_aad: u32,
        cb_data: u64,
        dw_flags: u32,
    }

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptOpenAlgorithmProvider(ph: *mut Handle, alg: *const u16, imp: *const u16, flags: u32) -> NtStatus;
        fn BCryptCloseAlgorithmProvider(h: Handle, flags: u32) -> NtStatus;
        fn BCryptSetProperty(h: Handle, prop: *const u16, input: *const u8, cb: u32, flags: u32) -> NtStatus;
        fn BCryptGenerateSymmetricKey(alg: Handle, key: *mut Handle, obj: *mut u8, cb_obj: u32, secret: *const u8, cb_secret: u32, flags: u32) -> NtStatus;
        fn BCryptDestroyKey(key: Handle) -> NtStatus;
        fn BCryptEncrypt(
            key: Handle,
            input: *const u8,
            cb_input: u32,
            padding: *const c_void,
            iv: *mut u8,
            cb_iv: u32,
            output: *mut u8,
            cb_output: u32,
            result: *mut u32,
            flags: u32,
        ) -> NtStatus;
        fn BCryptDecrypt(
            key: Handle,
            input: *const u8,
            cb_input: u32,
            padding: *const c_void,
            iv: *mut u8,
            cb_iv: u32,
            output: *mut u8,
            cb_output: u32,
            result: *mut u32,
            flags: u32,
        ) -> NtStatus;
        fn BCryptDeriveKeyPBKDF2(
            prf: Handle,
            password: *const u8,
            cb_password: u32,
            salt: *const u8,
            cb_salt: u32,
            iterations: u64,
            out: *mut u8,
            cb_out: u32,
            flags: u32,
        ) -> NtStatus;
        fn BCryptGenRandom(alg: Handle, buf: *mut u8, cb: u32, flags: u32) -> NtStatus;
    }

    const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x8;
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Alg(Handle);
    impl Drop for Alg {
        fn drop(&mut self) {
            // SAFETY: the handle came from BCryptOpenAlgorithmProvider and is closed once.
            unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
    struct Key(Handle);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the handle came from BCryptGenerateSymmetricKey and is destroyed once.
            unsafe { BCryptDestroyKey(self.0) };
        }
    }

    fn open(alg: &str, flags: u32) -> Option<Alg> {
        let mut h: Handle = null_mut();
        let name = wide(alg);
        // SAFETY: `name` is NUL-terminated UTF-16 and `h` receives the handle.
        let st = unsafe { BCryptOpenAlgorithmProvider(&mut h, name.as_ptr(), null(), flags) };
        (st >= 0 && !h.is_null()).then_some(Alg(h))
    }

    fn gcm_key(key: &[u8; 32]) -> Option<(Alg, Key)> {
        let alg = open("AES", 0)?;
        let prop = wide("ChainingMode");
        let mode = wide("ChainingModeGCM");
        // SAFETY: property name and value are NUL-terminated UTF-16 buffers of the given size.
        let st = unsafe { BCryptSetProperty(alg.0, prop.as_ptr(), mode.as_ptr() as *const u8, (mode.len() * 2) as u32, 0) };
        if st < 0 {
            return None;
        }
        let mut k: Handle = null_mut();
        // SAFETY: CNG allocates the key object itself (null buffer); the secret is 32 bytes.
        let st = unsafe { BCryptGenerateSymmetricKey(alg.0, &mut k, null_mut(), 0, key.as_ptr(), 32, 0) };
        (st >= 0 && !k.is_null()).then_some((alg, Key(k)))
    }

    fn auth_info(nonce: &mut [u8; 12], aad: &[u8], tag: &mut [u8; 16]) -> AuthInfo {
        AuthInfo {
            cb_size: std::mem::size_of::<AuthInfo>() as u32,
            dw_info_version: 1,
            pb_nonce: nonce.as_mut_ptr(),
            cb_nonce: 12,
            pb_auth_data: if aad.is_empty() { null_mut() } else { aad.as_ptr() as *mut u8 },
            cb_auth_data: aad.len() as u32,
            pb_tag: tag.as_mut_ptr(),
            cb_tag: 16,
            pb_mac_context: null_mut(),
            cb_mac_context: 0,
            cb_aad: 0,
            cb_data: 0,
            dw_flags: 0,
        }
    }

    pub fn available() -> bool {
        open("AES", 0).is_some()
    }

    pub fn random_bytes(out: &mut [u8]) -> bool {
        if out.len() > u32::MAX as usize {
            return false;
        }
        // SAFETY: the buffer is valid for `out.len()` bytes; no algorithm handle is needed.
        unsafe { BCryptGenRandom(null_mut(), out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) >= 0 }
    }

    pub fn pbkdf2_sha256(pass: &[u8], salt: &[u8], iterations: u32, out: &mut [u8; 32]) -> bool {
        let Some(alg) = open("SHA256", BCRYPT_ALG_HANDLE_HMAC_FLAG) else { return false };
        // SAFETY: all buffers are valid for the lengths passed.
        unsafe {
            BCryptDeriveKeyPBKDF2(alg.0, pass.as_ptr(), pass.len() as u32, salt.as_ptr(), salt.len() as u32, iterations as u64, out.as_mut_ptr(), 32, 0) >= 0
        }
    }

    pub fn aes256_gcm_encrypt(key: &[u8; 32], nonce: &[u8; 12], plain: &[u8], aad: &[u8]) -> Option<(Vec<u8>, [u8; 16])> {
        if plain.len() > u32::MAX as usize - 16 || aad.len() > u32::MAX as usize {
            return None;
        }
        let (_alg, k) = gcm_key(key)?;
        let mut n = *nonce;
        let mut tag = [0u8; 16];
        let info = auth_info(&mut n, aad, &mut tag);
        let mut out = vec![0u8; plain.len()];
        let mut written = 0u32;
        // SAFETY: input/output buffers have the passed sizes; `info` points at live locals.
        let st = unsafe {
            BCryptEncrypt(
                k.0,
                plain.as_ptr(),
                plain.len() as u32,
                &info as *const AuthInfo as *const c_void,
                null_mut(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut written,
                0,
            )
        };
        (st >= 0 && written as usize == plain.len()).then_some((out, tag))
    }

    pub fn aes256_gcm_decrypt(key: &[u8; 32], nonce: &[u8; 12], ct: &[u8], tag: &[u8; 16], aad: &[u8]) -> Option<Vec<u8>> {
        if ct.len() > u32::MAX as usize - 16 || aad.len() > u32::MAX as usize {
            return None;
        }
        let (_alg, k) = gcm_key(key)?;
        let mut n = *nonce;
        let mut t = *tag;
        let info = auth_info(&mut n, aad, &mut t);
        let mut out = vec![0u8; ct.len()];
        let mut written = 0u32;
        // SAFETY: as in encrypt; CNG verifies the tag and fails on any mismatch.
        let st = unsafe {
            BCryptDecrypt(
                k.0,
                ct.as_ptr(),
                ct.len() as u32,
                &info as *const AuthInfo as *const c_void,
                null_mut(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut written,
                0,
            )
        };
        if st >= 0 && written as usize == ct.len() {
            Some(out)
        } else {
            super::secure_zero(&mut out);
            None
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! OpenSSL libcrypto loaded with dlopen, so building needs no OpenSSL headers or import
    //! library and a machine without libcrypto simply has encryption unavailable.
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    extern "C" {
        fn dlopen(file: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const RTLD_NOW: c_int = 2;

    type Ctx = *mut c_void;
    struct Api {
        ctx_new: unsafe extern "C" fn() -> Ctx,
        ctx_free: unsafe extern "C" fn(Ctx),
        aes_256_gcm: unsafe extern "C" fn() -> *const c_void,
        sha256: unsafe extern "C" fn() -> *const c_void,
        enc_init: unsafe extern "C" fn(Ctx, *const c_void, *mut c_void, *const u8, *const u8) -> c_int,
        enc_update: unsafe extern "C" fn(Ctx, *mut u8, *mut c_int, *const u8, c_int) -> c_int,
        enc_final: unsafe extern "C" fn(Ctx, *mut u8, *mut c_int) -> c_int,
        dec_init: unsafe extern "C" fn(Ctx, *const c_void, *mut c_void, *const u8, *const u8) -> c_int,
        dec_update: unsafe extern "C" fn(Ctx, *mut u8, *mut c_int, *const u8, c_int) -> c_int,
        dec_final: unsafe extern "C" fn(Ctx, *mut u8, *mut c_int) -> c_int,
        ctrl: unsafe extern "C" fn(Ctx, c_int, c_int, *mut c_void) -> c_int,
        pbkdf2: unsafe extern "C" fn(*const c_char, c_int, *const u8, c_int, c_int, *const c_void, c_int, *mut u8) -> c_int,
        rand: unsafe extern "C" fn(*mut u8, c_int) -> c_int,
    }
    // SAFETY: the API is a table of function pointers into a library that stays loaded.
    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    const EVP_CTRL_GCM_SET_IVLEN: c_int = 0x9;
    const EVP_CTRL_GCM_GET_TAG: c_int = 0x10;
    const EVP_CTRL_GCM_SET_TAG: c_int = 0x11;

    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(load).as_ref()
    }

    #[allow(clippy::missing_transmute_annotations)]
    fn load() -> Option<Api> {
        let names: [&CStr; 5] = [c"libcrypto.so.3", c"libcrypto.so", c"libcrypto.so.1.1", c"libcrypto.3.dylib", c"libcrypto.dylib"];
        // SAFETY: dlopen with a NUL-terminated name; the handle is never closed.
        let h = names.iter().map(|n| unsafe { dlopen(n.as_ptr(), RTLD_NOW) }).find(|h| !h.is_null())?;
        macro_rules! sym {
            ($name:expr) => {{
                // SAFETY: looked-up symbols are transmuted to their documented OpenSSL signatures.
                let p = unsafe { dlsym(h, $name.as_ptr()) };
                if p.is_null() {
                    return None;
                }
                unsafe { std::mem::transmute::<*mut c_void, _>(p) }
            }};
        }
        Some(Api {
            ctx_new: sym!(c"EVP_CIPHER_CTX_new"),
            ctx_free: sym!(c"EVP_CIPHER_CTX_free"),
            aes_256_gcm: sym!(c"EVP_aes_256_gcm"),
            sha256: sym!(c"EVP_sha256"),
            enc_init: sym!(c"EVP_EncryptInit_ex"),
            enc_update: sym!(c"EVP_EncryptUpdate"),
            enc_final: sym!(c"EVP_EncryptFinal_ex"),
            dec_init: sym!(c"EVP_DecryptInit_ex"),
            dec_update: sym!(c"EVP_DecryptUpdate"),
            dec_final: sym!(c"EVP_DecryptFinal_ex"),
            ctrl: sym!(c"EVP_CIPHER_CTX_ctrl"),
            pbkdf2: sym!(c"PKCS5_PBKDF2_HMAC"),
            rand: sym!(c"RAND_bytes"),
        })
    }

    struct CtxGuard<'a>(&'a Api, Ctx);
    impl Drop for CtxGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: the context came from EVP_CIPHER_CTX_new and is freed once.
            unsafe { (self.0.ctx_free)(self.1) };
        }
    }

    pub fn available() -> bool {
        api().is_some()
    }

    pub fn random_bytes(out: &mut [u8]) -> bool {
        if let Some(a) = api() {
            if out.len() <= c_int::MAX as usize {
                // SAFETY: the buffer is valid for out.len() bytes.
                return unsafe { (a.rand)(out.as_mut_ptr(), out.len() as c_int) } == 1;
            }
            return false;
        }
        // The kernel's CSPRNG is fine on its own when libcrypto is absent
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(out)).is_ok()
    }

    pub fn pbkdf2_sha256(pass: &[u8], salt: &[u8], iterations: u32, out: &mut [u8; 32]) -> bool {
        let Some(a) = api() else { return false };
        if pass.len() > c_int::MAX as usize || salt.len() > c_int::MAX as usize || iterations > c_int::MAX as u32 {
            return false;
        }
        // SAFETY: buffers are valid for the passed lengths; EVP_sha256 returns a static digest.
        unsafe {
            (a.pbkdf2)(
                pass.as_ptr() as *const c_char,
                pass.len() as c_int,
                salt.as_ptr(),
                salt.len() as c_int,
                iterations as c_int,
                (a.sha256)(),
                32,
                out.as_mut_ptr(),
            ) == 1
        }
    }

    pub fn aes256_gcm_encrypt(key: &[u8; 32], nonce: &[u8; 12], plain: &[u8], aad: &[u8]) -> Option<(Vec<u8>, [u8; 16])> {
        let a = api()?;
        if plain.len() > c_int::MAX as usize || aad.len() > c_int::MAX as usize {
            return None;
        }
        // SAFETY: every pointer is valid for the length passed alongside it; the context is freed by the guard.
        unsafe {
            let ctx = (a.ctx_new)();
            if ctx.is_null() {
                return None;
            }
            let g = CtxGuard(a, ctx);
            if (a.enc_init)(g.1, (a.aes_256_gcm)(), null_mut(), null(), null()) != 1
                || (a.ctrl)(g.1, EVP_CTRL_GCM_SET_IVLEN, 12, null_mut()) != 1
                || (a.enc_init)(g.1, null(), null_mut(), key.as_ptr(), nonce.as_ptr()) != 1
            {
                return None;
            }
            let mut len: c_int = 0;
            if !aad.is_empty() && (a.enc_update)(g.1, null_mut(), &mut len, aad.as_ptr(), aad.len() as c_int) != 1 {
                return None;
            }
            let mut out = vec![0u8; plain.len()];
            let mut n: c_int = 0;
            if !plain.is_empty() && (a.enc_update)(g.1, out.as_mut_ptr(), &mut n, plain.as_ptr(), plain.len() as c_int) != 1 {
                return None;
            }
            let mut tail = [0u8; 16];
            if (a.enc_final)(g.1, tail.as_mut_ptr(), &mut len) != 1 || len != 0 {
                return None;
            }
            let mut tag = [0u8; 16];
            if (a.ctrl)(g.1, EVP_CTRL_GCM_GET_TAG, 16, tag.as_mut_ptr() as *mut c_void) != 1 {
                return None;
            }
            Some((out, tag))
        }
    }

    pub fn aes256_gcm_decrypt(key: &[u8; 32], nonce: &[u8; 12], ct: &[u8], tag: &[u8; 16], aad: &[u8]) -> Option<Vec<u8>> {
        let a = api()?;
        if ct.len() > c_int::MAX as usize || aad.len() > c_int::MAX as usize {
            return None;
        }
        // SAFETY: as in encrypt; DecryptFinal verifies the tag.
        unsafe {
            let ctx = (a.ctx_new)();
            if ctx.is_null() {
                return None;
            }
            let g = CtxGuard(a, ctx);
            if (a.dec_init)(g.1, (a.aes_256_gcm)(), null_mut(), null(), null()) != 1
                || (a.ctrl)(g.1, EVP_CTRL_GCM_SET_IVLEN, 12, null_mut()) != 1
                || (a.dec_init)(g.1, null(), null_mut(), key.as_ptr(), nonce.as_ptr()) != 1
            {
                return None;
            }
            let mut len: c_int = 0;
            if !aad.is_empty() && (a.dec_update)(g.1, null_mut(), &mut len, aad.as_ptr(), aad.len() as c_int) != 1 {
                return None;
            }
            let mut out = vec![0u8; ct.len()];
            let mut n: c_int = 0;
            if !ct.is_empty() && (a.dec_update)(g.1, out.as_mut_ptr(), &mut n, ct.as_ptr(), ct.len() as c_int) != 1 {
                super::secure_zero(&mut out);
                return None;
            }
            let mut t = *tag;
            let mut tail = [0u8; 16];
            if (a.ctrl)(g.1, EVP_CTRL_GCM_SET_TAG, 16, t.as_mut_ptr() as *mut c_void) != 1 || (a.dec_final)(g.1, tail.as_mut_ptr(), &mut len) != 1 {
                super::secure_zero(&mut out);
                return None;
            }
            Some(out)
        }
    }
}
