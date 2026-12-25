//! Character codes of Korean Windows (code page 949), which `CHAR` and `CODE` of Korean Excel use.
//! Other systems have no such table at hand and use Unicode code points.

#[cfg(windows)]
mod imp {
    #[link(name = "kernel32")]
    extern "system" {
        fn WideCharToMultiByte(cp: u32, flags: u32, wide: *const u16, wide_len: i32, out: *mut u8, out_len: i32, default: *const u8, used: *mut i32) -> i32;
        fn MultiByteToWideChar(cp: u32, flags: u32, bytes: *const u8, len: i32, out: *mut u16, out_len: i32) -> i32;
    }
    const KOREAN: u32 = 949;
    const NO_BEST_FIT: u32 = 0x400;
    const ERR_INVALID: u32 = 8;

    /// One or two bytes; None for a character the code page lacks.
    pub fn encode(c: char) -> Option<Vec<u8>> {
        let mut wide = [0u16; 2];
        let wide = c.encode_utf16(&mut wide);
        let mut out = [0u8; 8];
        let mut missing = 0i32;
        // SAFETY: both buffers are live for the call and their real lengths are passed.
        let n = unsafe {
            WideCharToMultiByte(KOREAN, NO_BEST_FIT, wide.as_ptr(), wide.len() as i32, out.as_mut_ptr(), out.len() as i32, std::ptr::null(), &mut missing)
        };
        (missing == 0 && (1..=2).contains(&n)).then(|| out[..n as usize].to_vec())
    }

    pub fn decode(bytes: &[u8]) -> Option<char> {
        let mut out = [0u16; 4];
        // SAFETY: as above.
        let n = unsafe { MultiByteToWideChar(KOREAN, ERR_INVALID, bytes.as_ptr(), bytes.len() as i32, out.as_mut_ptr(), out.len() as i32) };
        (n == 1).then(|| char::from_u32(u32::from(out[0]))).flatten()
    }
}

/// `CODE`: 65 for A, 45217 for 가, 63 (a question mark) for a character without a code.
pub fn code_of(c: char) -> u32 {
    if c.is_ascii() {
        return c as u32;
    }
    #[cfg(windows)]
    return imp::encode(c).map_or(63, |b| b.iter().fold(0, |n, x| n * 256 + u32::from(*x)));
    #[cfg(not(windows))]
    return c as u32;
}

/// `CHAR`: the character of a code from 1 to 65535.
pub fn char_of(n: u32) -> Option<char> {
    if (1..=128).contains(&n) {
        return char::from_u32(n);
    }
    #[cfg(windows)]
    return match n {
        // half of a two-byte character
        129..=254 => Some(' '),
        255 => Some('\u{ff}'),
        0x8100..=0xffff => Some(imp::decode(&[(n >> 8) as u8, (n & 255) as u8]).unwrap_or('?')),
        _ => None,
    };
    #[cfg(not(windows))]
    return char::from_u32(n).filter(|_| (1..=0xffff).contains(&n));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_codes_go_both_ways() {
        assert_eq!((code_of('A'), char_of(65)), (65, Some('A')));
        assert_eq!((char_of(0), char_of(70_000)), (None, None));
        if cfg!(windows) {
            for (c, n) in [('가', 45217), ('한', 51153), ('漢', 63955), ('①', 43239), ('똠', 35939)] {
                assert_eq!((code_of(c), char_of(n)), (n, Some(c)));
            }
            assert_eq!((code_of('é'), char_of(200), char_of(300)), (63, Some(' '), None));
        }
        assert_eq!(char_of(code_of('가')), Some('가'));
    }
}
